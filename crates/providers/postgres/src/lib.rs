//! Native PostgreSQL database provider using `tokio-postgres` and `rustls`.

pub mod catalog;
pub mod error;
pub mod tls;
pub mod types;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine,
    DatabaseInfo, DatabaseProvider, DatabaseSession, DbResult, NamespaceInfo, ProviderDescriptor,
    QueryCanceller, QueryEvent, QueryExecutionHandle, QueryOptions, RoutineInfo, SessionInfo,
    TableDetails, TableInfo, TlsMode, TransactionState,
};
use futures::StreamExt;
use tokio::sync::{mpsc, RwLock};
use tokio_postgres::{CancelToken, Client, Config, NoTls};
use tracing::{debug, warn};

use crate::error::map_pg_error;
use crate::tls::build_rustls_connector;
use crate::types::{columns_to_meta, decode_row};

/// PostgreSQL query canceller backed by `tokio_postgres::CancelToken`.
struct PostgresCanceller {
    token: CancelToken,
    tls: dbmng_database::TlsConfig,
}

#[async_trait]
impl QueryCanceller for PostgresCanceller {
    async fn cancel(&self) -> DbResult<()> {
        match self.tls.mode {
            TlsMode::Disable => self
                .token
                .cancel_query(NoTls)
                .await
                .map_err(map_pg_error),
            _ => {
                let connector = build_rustls_connector(&self.tls)?;
                self.token
                    .cancel_query(connector)
                    .await
                    .map_err(map_pg_error)
            }
        }
    }
}

/// Persistent PostgreSQL session.
pub struct PostgresSession {
    client: Arc<Client>,
    config: ConnectionConfig,
    credentials: ConnectionCredentials,
    current_db: String,
    db_clients: Arc<RwLock<HashMap<String, Arc<Client>>>>,
    tx_state: Arc<RwLock<TransactionState>>,
}

impl PostgresSession {
    async fn client_for_database(&self, database: &str) -> DbResult<Arc<Client>> {
        if database.is_empty() || database == self.current_db {
            return Ok(Arc::clone(&self.client));
        }
        {
            let guard = self.db_clients.read().await;
            if let Some(existing) = guard.get(database)
                && !existing.is_closed()
            {
                return Ok(Arc::clone(existing));
            }
        }
        let mut target_cfg = self.config.clone();
        target_cfg.database = Some(database.to_string());
        let new_client = Arc::new(PostgresProvider::connect_raw(&target_cfg, &self.credentials).await?);
        self.db_clients
            .write()
            .await
            .insert(database.to_string(), Arc::clone(&new_client));
        Ok(new_client)
    }

    fn update_tx_state_for_sql(sql: &str, tx_state: &mut TransactionState) {
        let trimmed = sql.trim_start().to_ascii_uppercase();
        if trimmed.starts_with("BEGIN") || trimmed.starts_with("START TRANSACTION") {
            *tx_state = TransactionState::InTransaction;
        } else if trimmed.starts_with("COMMIT") || trimmed.starts_with("END") {
            *tx_state = TransactionState::Idle;
        } else if trimmed.starts_with("ROLLBACK") && !trimmed.contains("TO SAVEPOINT") {
            *tx_state = TransactionState::Idle;
        }
    }
}

#[async_trait]
impl CatalogProvider for PostgresSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        catalog::list_databases(&self.client).await
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        let client = self.client_for_database(database).await?;
        catalog::list_namespaces(&client, database).await
    }

    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        let client = self.client_for_database(database).await?;
        catalog::list_tables(&client, database, namespace).await
    }

    async fn list_routines(&self, database: &str, namespace: &str) -> DbResult<Vec<RoutineInfo>> {
        let client = self.client_for_database(database).await?;
        catalog::list_routines(&client, database, namespace).await
    }

    async fn get_table_details(
        &self,
        database: &str,
        namespace: &str,
        table: &str,
    ) -> DbResult<TableDetails> {
        let client = self.client_for_database(database).await?;
        catalog::get_table_details(&client, namespace, table).await
    }
}

#[async_trait]
impl DatabaseSession for PostgresSession {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::Postgres
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::postgres()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        let row = self
            .client
            .query_one(
                "SELECT version(), current_database(), current_schema(), pg_backend_pid()::bigint",
                &[],
            )
            .await
            .map_err(map_pg_error)?;

        Ok(SessionInfo {
            server_version: row.get(0),
            current_database: row.get(1),
            current_namespace: row.get(2),
            transaction_state: *self.tx_state.read().await,
            backend_pid: row.get::<_, Option<i64>>(3).map(|p| p as u64),
        })
    }

    async fn ping(&self) -> DbResult<()> {
        self.client
            .simple_query("SELECT 1")
            .await
            .map_err(map_pg_error)?;
        Ok(())
    }

    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle> {
        let (tx, rx) = mpsc::channel(options.channel_capacity.max(1));
        let client = Arc::clone(&self.client);
        let sql_owned = sql.to_string();
        let tx_state = Arc::clone(&self.tx_state);

        let canceller: Arc<dyn QueryCanceller> = Arc::new(PostgresCanceller {
            token: self.client.cancel_token(),
            tls: self.config.tls.clone(),
        });

        tokio::spawn(async move {
            let started = Instant::now();
            let batch_size = options.batch_size.max(1);

            match client.prepare(&sql_owned).await {
                Ok(stmt) => {
                    if stmt.columns().is_empty() {
                        // DDL / DML statement without returning rows
                        match client.execute(&stmt, &[]).await {
                            Ok(affected) => {
                                {
                                    let mut guard = tx_state.write().await;
                                    Self::update_tx_state_for_sql(&sql_owned, &mut guard);
                                }
                                let _ = tx
                                    .send(QueryEvent::Complete {
                                        rows_affected: Some(affected),
                                        total_rows_streamed: 0,
                                        duration_ms: started.elapsed().as_millis() as u64,
                                    })
                                    .await;
                            }
                            Err(e) => {
                                {
                                    let mut guard = tx_state.write().await;
                                    if *guard == TransactionState::InTransaction {
                                        *guard = TransactionState::FailedTransaction;
                                    }
                                }
                                let _ = tx.send(QueryEvent::Error(map_pg_error(e))).await;
                            }
                        }
                    } else {
                        let cols = columns_to_meta(stmt.columns());
                        if tx.send(QueryEvent::Columns(cols)).await.is_err() {
                            return;
                        }

                        let params: [&(dyn tokio_postgres::types::ToSql + Sync); 0] = [];
                        match client.query_raw(&stmt, params).await {
                            Ok(stream) => {
                                tokio::pin!(stream);
                                let mut batch = Vec::with_capacity(batch_size);
                                let mut total_rows = 0usize;

                                while let Some(item) = stream.next().await {
                                    match item {
                                        Ok(row) => {
                                            batch.push(decode_row(&row));
                                            total_rows += 1;

                                            if batch.len() >= batch_size {
                                                let to_send = std::mem::replace(
                                                    &mut batch,
                                                    Vec::with_capacity(batch_size),
                                                );
                                                if tx.send(QueryEvent::RowsBatch(to_send)).await.is_err()
                                                {
                                                    debug!("Query receiver dropped; stopping stream");
                                                    return;
                                                }
                                            }

                                            if let Some(limit) = options.max_rows
                                                && total_rows >= limit
                                            {
                                                break;
                                            }
                                        }
                                        Err(e) => {
                                            {
                                                let mut guard = tx_state.write().await;
                                                if *guard == TransactionState::InTransaction {
                                                    *guard = TransactionState::FailedTransaction;
                                                }
                                            }
                                            let _ =
                                                tx.send(QueryEvent::Error(map_pg_error(e))).await;
                                            return;
                                        }
                                    }
                                }

                                if !batch.is_empty()
                                    && tx.send(QueryEvent::RowsBatch(batch)).await.is_err()
                                {
                                    return;
                                }

                                let _ = tx
                                    .send(QueryEvent::Complete {
                                        rows_affected: None,
                                        total_rows_streamed: total_rows,
                                        duration_ms: started.elapsed().as_millis() as u64,
                                    })
                                    .await;
                            }
                            Err(e) => {
                                {
                                    let mut guard = tx_state.write().await;
                                    if *guard == TransactionState::InTransaction {
                                        *guard = TransactionState::FailedTransaction;
                                    }
                                }
                                let _ = tx.send(QueryEvent::Error(map_pg_error(e))).await;
                            }
                        }
                    }
                }
                Err(prep_err) => {
                    // Fallback to simple_query if the user sent a multi-statement script
                    // (PostgreSQL extended protocol rejects multiple commands in a single prepare with 42601)
                    let is_multi_stmt = prep_err
                        .as_db_error()
                        .map(|d| d.message().contains("multiple commands"))
                        .unwrap_or(false);

                    if is_multi_stmt {
                        match client.batch_execute(&sql_owned).await {
                            Ok(()) => {
                                {
                                    let mut guard = tx_state.write().await;
                                    Self::update_tx_state_for_sql(&sql_owned, &mut guard);
                                }
                                let _ = tx
                                    .send(QueryEvent::Complete {
                                        rows_affected: None,
                                        total_rows_streamed: 0,
                                        duration_ms: started.elapsed().as_millis() as u64,
                                    })
                                    .await;
                            }
                            Err(e) => {
                                let _ = tx.send(QueryEvent::Error(map_pg_error(e))).await;
                            }
                        }
                    } else {
                        {
                            let mut guard = tx_state.write().await;
                            if *guard == TransactionState::InTransaction {
                                *guard = TransactionState::FailedTransaction;
                            }
                        }
                        let _ = tx.send(QueryEvent::Error(map_pg_error(prep_err))).await;
                    }
                }
            }
        });

        Ok(QueryExecutionHandle {
            events: rx,
            canceller: Some(canceller),
        })
    }

    async fn begin_transaction(&self) -> DbResult<()> {
        self.client
            .batch_execute("BEGIN")
            .await
            .map_err(map_pg_error)?;
        *self.tx_state.write().await = TransactionState::InTransaction;
        Ok(())
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        self.client
            .batch_execute("COMMIT")
            .await
            .map_err(map_pg_error)?;
        *self.tx_state.write().await = TransactionState::Idle;
        Ok(())
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        self.client
            .batch_execute("ROLLBACK")
            .await
            .map_err(map_pg_error)?;
        *self.tx_state.write().await = TransactionState::Idle;
        Ok(())
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        let sql = format!(
            "SET search_path TO {}",
            DatabaseEngine::Postgres.quote_identifier(namespace)
        );
        self.client
            .batch_execute(&sql)
            .await
            .map_err(map_pg_error)?;
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        Ok(())
    }
}

/// PostgreSQL database provider.
#[derive(Debug, Default)]
pub struct PostgresProvider;

impl PostgresProvider {
    pub fn new() -> Self {
        Self
    }

    fn build_pg_config(
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
        dbname_override: Option<&str>,
    ) -> Config {
        let mut pg = Config::new();
        pg.host(&config.host);
        pg.port(config.port);
        pg.user(&config.username);
        if let Some(db) = dbname_override {
            if !db.is_empty() {
                pg.dbname(db);
            }
        } else if let Some(db) = &config.database
            && !db.is_empty()
        {
            pg.dbname(db);
        }
        if let Some(pwd) = &credentials.password {
            pg.password(pwd);
        }
        pg.connect_timeout(Duration::from_secs(config.connect_timeout_secs.max(1)));
        pg.application_name("dbmng");
        pg
    }

    async fn connect_with_pg_config(
        pg_cfg: Config,
        tls: &dbmng_database::TlsConfig,
    ) -> DbResult<Client> {
        match tls.mode {
            TlsMode::Disable => {
                let (client, connection) = pg_cfg.connect(NoTls).await.map_err(map_pg_error)?;
                tokio::spawn(async move {
                    if let Err(e) = connection.await {
                        warn!("PostgreSQL connection task ended: {e}");
                    }
                });
                Ok(client)
            }
            TlsMode::Prefer => {
                let connector = build_rustls_connector(tls)?;
                match pg_cfg.connect(connector).await {
                    Ok((client, connection)) => {
                        tokio::spawn(async move {
                            if let Err(e) = connection.await {
                                warn!("PostgreSQL TLS connection task ended: {e}");
                            }
                        });
                        Ok(client)
                    }
                    Err(_) => {
                        // Fallback to plaintext for `Prefer`
                        let (client, connection) =
                            pg_cfg.connect(NoTls).await.map_err(map_pg_error)?;
                        tokio::spawn(async move {
                            if let Err(e) = connection.await {
                                warn!("PostgreSQL fallback connection task ended: {e}");
                            }
                        });
                        Ok(client)
                    }
                }
            }
            TlsMode::Require | TlsMode::VerifyCa | TlsMode::VerifyFull => {
                let connector = build_rustls_connector(tls)?;
                let (client, connection) = pg_cfg.connect(connector).await.map_err(map_pg_error)?;
                tokio::spawn(async move {
                    if let Err(e) = connection.await {
                        warn!("PostgreSQL TLS connection task ended: {e}");
                    }
                });
                Ok(client)
            }
        }
    }

    async fn connect_raw(
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Client> {
        let explicit_db = config
            .database
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if let Some(db) = explicit_db {
            let pg_cfg = Self::build_pg_config(config, credentials, Some(db));
            return Self::connect_with_pg_config(pg_cfg, &config.tls).await;
        }

        // No database specified: connect to the standard `postgres` maintenance database first
        // instead of letting tokio-postgres treat the username as a database name.
        let maintenance_cfg = Self::build_pg_config(config, credentials, Some("postgres"));
        match Self::connect_with_pg_config(maintenance_cfg, &config.tls).await {
            Ok(client) => Ok(client),
            Err(first_err) => {
                let msg = first_err.to_string().to_ascii_lowercase();
                if (msg.contains("does not exist") || msg.contains("3d000"))
                    && !config.username.eq_ignore_ascii_case("postgres")
                {
                    let fallback_cfg =
                        Self::build_pg_config(config, credentials, Some(&config.username));
                    Self::connect_with_pg_config(fallback_cfg, &config.tls).await
                } else {
                    Err(first_err)
                }
            }
        }
    }
}

#[async_trait]
impl DatabaseProvider for PostgresProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::Postgres
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            engine: DatabaseEngine::Postgres,
            display_name: "PostgreSQL",
            description: "Relational database",
            aliases: &["postgres", "postgresql", "pg", "psql"],
            icon_asset: "engines/postgresql.svg",
            brand_color_hex: 0x5294E2,
            default_port: 5432,
            default_username: "postgres",
            is_file_based: false,
            capabilities: DatabaseCapabilities::postgres(),
        }
    }

    async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<String> {
        let client = Self::connect_raw(config, credentials).await?;
        let row = client
            .query_one("SELECT version()", &[])
            .await
            .map_err(map_pg_error)?;
        let version: String = row.get(0);
        Ok(version)
    }

    async fn connect(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        let client = Self::connect_raw(config, credentials).await?;
        if config.read_only {
            client
                .batch_execute("SET default_transaction_read_only = on")
                .await
                .map_err(map_pg_error)?;
        }
        let current_db: String = client
            .query_one("SELECT current_database()", &[])
            .await
            .map(|r| r.get::<_, String>(0))
            .unwrap_or_else(|_| config.database.clone().unwrap_or_default());
        Ok(Arc::new(PostgresSession {
            client: Arc::new(client),
            config: config.clone(),
            credentials: credentials.clone(),
            current_db,
            db_clients: Arc::new(RwLock::new(HashMap::new())),
            tx_state: Arc::new(RwLock::new(TransactionState::Idle)),
        }))
    }
}
