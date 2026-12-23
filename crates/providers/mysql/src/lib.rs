//! Native MySQL database provider using `mysql_async`.

pub mod catalog;
pub mod error;
pub mod types;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine,
    DatabaseInfo, DatabaseProvider, DatabaseSession, DbError, DbResult, NamespaceInfo,
    ProviderDescriptor, QueryCanceller, QueryEvent, QueryExecutionHandle, QueryOptions,
    RoutineInfo, SessionInfo, TableDetails, TableInfo, TlsMode, TransactionState,
};
use futures::StreamExt;
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Opts, OptsBuilder, Row, SslOpts};
use tokio::sync::{Mutex, RwLock, mpsc};
use tracing::debug;

use crate::error::map_mysql_error;
use crate::types::{columns_to_meta, decode_row};

/// Cancels an active MySQL query via `KILL QUERY <connection_id>` on a control connection.
struct MySqlCanceller {
    control_opts: Opts,
    connection_id: u64,
}

#[async_trait]
impl QueryCanceller for MySqlCanceller {
    async fn cancel(&self) -> DbResult<()> {
        let mut ctrl = Conn::new(self.control_opts.clone())
            .await
            .map_err(map_mysql_error)?;
        ctrl.query_drop(format!("KILL QUERY {}", self.connection_id))
            .await
            .map_err(map_mysql_error)?;
        let _ = ctrl.disconnect().await;
        Ok(())
    }
}

fn should_clear_catalog_on_error(err: &DbError) -> bool {
    !matches!(err, DbError::QueryError(_))
}

fn clear_catalog_on_error(guard: &mut Option<Conn>, err: &DbError) {
    if should_clear_catalog_on_error(err) {
        *guard = None;
    }
}

/// Persistent MySQL session.
pub struct MySqlSession {
    conn: Arc<Mutex<Option<Conn>>>,
    /// Dedicated lazy connection for catalog/prefetch queries so background metadata
    /// introspection never blocks user SQL queries on `self.conn`.
    catalog_conn: Arc<Mutex<Option<Conn>>>,
    opts: Opts,
    connection_id: u64,
    tx_state: Arc<RwLock<TransactionState>>,
}

impl MySqlSession {
    async fn lock_catalog_conn(&self) -> DbResult<tokio::sync::MutexGuard<'_, Option<Conn>>> {
        let mut guard = self.catalog_conn.lock().await;
        if guard.is_none() {
            let mut c = Conn::new(self.opts.clone())
                .await
                .map_err(map_mysql_error)?;
            let _ = c.query_drop("SET SESSION TRANSACTION READ ONLY").await;
            *guard = Some(c);
        }
        Ok(guard)
    }
}

#[async_trait]
impl CatalogProvider for MySqlSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let mut guard = self.lock_catalog_conn().await?;
        let res = catalog::list_databases(guard.as_mut().expect("catalog conn initialized")).await;
        if let Err(ref e) = res {
            clear_catalog_on_error(&mut guard, e);
        }
        res
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        catalog::list_namespaces(database).await
    }

    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        let mut guard = self.lock_catalog_conn().await?;
        let res = catalog::list_tables(
            guard.as_mut().expect("catalog conn initialized"),
            database,
            namespace,
        )
        .await;
        if let Err(ref e) = res {
            clear_catalog_on_error(&mut guard, e);
        }
        res
    }

    async fn list_routines(&self, database: &str, namespace: &str) -> DbResult<Vec<RoutineInfo>> {
        let mut guard = self.lock_catalog_conn().await?;
        let res = catalog::list_routines(
            guard.as_mut().expect("catalog conn initialized"),
            database,
            namespace,
        )
        .await;
        if let Err(ref e) = res {
            clear_catalog_on_error(&mut guard, e);
        }
        res
    }

    async fn get_table_details(
        &self,
        database: &str,
        namespace: &str,
        table: &str,
    ) -> DbResult<TableDetails> {
        let mut guard = self.lock_catalog_conn().await?;
        let res = catalog::get_table_details(
            guard.as_mut().expect("catalog conn initialized"),
            database,
            namespace,
            table,
        )
        .await;
        if let Err(ref e) = res {
            clear_catalog_on_error(&mut guard, e);
        }
        res
    }
}

#[async_trait]
impl DatabaseSession for MySqlSession {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::MySql
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::mysql()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        let mut guard = self.conn.lock().await;
        let conn = guard
            .as_mut()
            .ok_or_else(|| DbError::ConnectionLost("MySQL session is closed".into()))?;
        let row: Option<(String, Option<String>, u64)> = conn
            .query_first("SELECT VERSION(), DATABASE(), CONNECTION_ID()")
            .await
            .map_err(map_mysql_error)?;
        let (server_version, current_database, conn_id) =
            row.unwrap_or_else(|| ("MySQL".into(), None, self.connection_id));

        Ok(SessionInfo {
            server_version,
            current_namespace: current_database.clone(),
            current_database,
            transaction_state: *self.tx_state.read().await,
            backend_pid: Some(conn_id),
        })
    }

    async fn ping(&self) -> DbResult<()> {
        let mut guard = self.conn.lock().await;
        let conn = guard
            .as_mut()
            .ok_or_else(|| DbError::ConnectionLost("MySQL session is closed".into()))?;
        conn.ping().await.map_err(map_mysql_error)
    }

    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle> {
        let (tx, rx) = mpsc::channel(options.channel_capacity.max(1));
        let conn_arc = Arc::clone(&self.conn);
        let sql_owned = sql.to_string();
        let tx_state = Arc::clone(&self.tx_state);

        let canceller: Arc<dyn QueryCanceller> = Arc::new(MySqlCanceller {
            control_opts: self.opts.clone(),
            connection_id: self.connection_id,
        });

        tokio::spawn(async move {
            let started = Instant::now();
            let batch_size = options.batch_size.max(1);
            let mut guard = conn_arc.lock().await;
            let Some(conn) = guard.as_mut() else {
                let _ = tx
                    .send(QueryEvent::Error(DbError::ConnectionLost(
                        "MySQL session is closed".into(),
                    )))
                    .await;
                return;
            };

            match conn.query_iter(&sql_owned).await {
                Ok(mut result_set) => {
                    let cols_meta = columns_to_meta(result_set.columns_ref());
                    if cols_meta.is_empty() {
                        let affected = result_set.affected_rows();
                        let _ = result_set.drop_result().await;
                        {
                            let mut guard = tx_state.write().await;
                            guard.update_for_sql(&sql_owned);
                        }
                        let _ = tx
                            .send(QueryEvent::Complete {
                                rows_affected: Some(affected),
                                total_rows_streamed: 0,
                                duration_ms: started.elapsed().as_millis() as u64,
                            })
                            .await;
                        return;
                    }

                    if tx.send(QueryEvent::Columns(cols_meta)).await.is_err() {
                        let _ = result_set.drop_result().await;
                        return;
                    }

                    let mut total_rows = 0usize;
                    let mut batch = Vec::with_capacity(batch_size);
                    let mut stopped_early = false;

                    match result_set.stream::<Row>().await {
                        Ok(Some(mut stream)) => {
                            while let Some(item) = stream.next().await {
                                match item {
                                    Ok(row) => {
                                        batch.push(decode_row(row));
                                        total_rows += 1;

                                        if batch.len() >= batch_size {
                                            let to_send = std::mem::replace(
                                                &mut batch,
                                                Vec::with_capacity(batch_size),
                                            );
                                            if tx
                                                .send(QueryEvent::RowsBatch(to_send))
                                                .await
                                                .is_err()
                                            {
                                                debug!("MySQL receiver dropped; stopping stream");
                                                stopped_early = true;
                                                break;
                                            }
                                        }

                                        if let Some(limit) = options.max_rows
                                            && total_rows >= limit
                                        {
                                            stopped_early = true;
                                            break;
                                        }
                                    }
                                    Err(e) => {
                                        let _ =
                                            tx.send(QueryEvent::Error(map_mysql_error(e))).await;
                                        return;
                                    }
                                }
                            }
                            drop(stream);
                        }
                        Ok(None) => {}
                        Err(e) => {
                            let _ = tx.send(QueryEvent::Error(map_mysql_error(e))).await;
                            return;
                        }
                    }

                    // Drain any remaining unread rows on the wire if we stopped early so the
                    // persistent connection stays clean for subsequent queries.
                    let _ = result_set.drop_result().await;

                    if !batch.is_empty() && !stopped_early {
                        if tx.send(QueryEvent::RowsBatch(batch)).await.is_err() {
                            return;
                        }
                    } else if !batch.is_empty() && stopped_early && options.max_rows.is_some() {
                        let _ = tx.send(QueryEvent::RowsBatch(batch)).await;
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
                    let _ = tx.send(QueryEvent::Error(map_mysql_error(e))).await;
                }
            }
        });

        Ok(QueryExecutionHandle {
            events: rx,
            canceller: Some(canceller),
        })
    }

    async fn begin_transaction(&self) -> DbResult<()> {
        let mut guard = self.conn.lock().await;
        let conn = guard
            .as_mut()
            .ok_or_else(|| DbError::ConnectionLost("MySQL session is closed".into()))?;
        conn.query_drop("START TRANSACTION")
            .await
            .map_err(map_mysql_error)?;
        *self.tx_state.write().await = TransactionState::InTransaction;
        Ok(())
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        let mut guard = self.conn.lock().await;
        let conn = guard
            .as_mut()
            .ok_or_else(|| DbError::ConnectionLost("MySQL session is closed".into()))?;
        conn.query_drop("COMMIT").await.map_err(map_mysql_error)?;
        *self.tx_state.write().await = TransactionState::Idle;
        Ok(())
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        let mut guard = self.conn.lock().await;
        let conn = guard
            .as_mut()
            .ok_or_else(|| DbError::ConnectionLost("MySQL session is closed".into()))?;
        conn.query_drop("ROLLBACK").await.map_err(map_mysql_error)?;
        *self.tx_state.write().await = TransactionState::Idle;
        Ok(())
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        let sql = format!("USE {}", DatabaseEngine::MySql.quote_identifier(namespace));
        let mut guard = self.conn.lock().await;
        let conn = guard
            .as_mut()
            .ok_or_else(|| DbError::ConnectionLost("MySQL session is closed".into()))?;
        conn.query_drop(&sql).await.map_err(map_mysql_error)?;
        drop(guard);
        if let Ok(mut cat) = self.catalog_conn.try_lock()
            && let Some(ref mut c) = *cat
            && let Err(e) = c.query_drop(&sql).await
        {
            clear_catalog_on_error(&mut cat, &map_mysql_error(e));
        }
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        if let Some(c) = self.conn.lock().await.take() {
            let _ = c.disconnect().await;
        }
        if let Some(c) = self.catalog_conn.lock().await.take() {
            let _ = c.disconnect().await;
        }
        Ok(())
    }
}

/// MySQL database provider.
#[derive(Debug, Default)]
pub struct MySqlProvider;

impl MySqlProvider {
    pub fn new() -> Self {
        Self
    }

    fn build_opts(config: &ConnectionConfig, credentials: &ConnectionCredentials) -> Opts {
        let mut builder = OptsBuilder::default()
            .ip_or_hostname(&config.host)
            .tcp_port(config.port)
            .user(Some(&config.username))
            .pass(credentials.password.as_deref())
            .db_name(config.database.as_deref().filter(|s| !s.is_empty()));

        match config.tls.mode {
            TlsMode::Disable => {
                builder = builder.ssl_opts(None::<SslOpts>);
            }
            TlsMode::Prefer | TlsMode::Require => {
                let ssl = SslOpts::default()
                    .with_danger_accept_invalid_certs(true)
                    .with_danger_skip_domain_validation(true);
                builder = builder.ssl_opts(Some(ssl));
            }
            TlsMode::VerifyCa => {
                let mut ssl = SslOpts::default().with_danger_skip_domain_validation(true);
                if let Some(ca) = &config.tls.ca_cert_path {
                    ssl = ssl.with_root_certs(vec![PathBuf::from(ca).into()]);
                }
                builder = builder.ssl_opts(Some(ssl));
            }
            TlsMode::VerifyFull => {
                let mut ssl = SslOpts::default();
                if let Some(ca) = &config.tls.ca_cert_path {
                    ssl = ssl.with_root_certs(vec![PathBuf::from(ca).into()]);
                }
                builder = builder.ssl_opts(Some(ssl));
            }
        }

        Opts::from(builder)
    }
}

#[async_trait]
impl DatabaseProvider for MySqlProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::MySql
    }

    fn descriptor(&self) -> ProviderDescriptor {
        DatabaseEngine::MySql.descriptor()
    }

    async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<String> {
        let opts = Self::build_opts(config, credentials);
        let mut conn = Conn::new(opts).await.map_err(map_mysql_error)?;
        let version: String = conn
            .query_first("SELECT VERSION()")
            .await
            .map_err(map_mysql_error)?
            .unwrap_or_else(|| "MySQL".into());
        let _ = conn.disconnect().await;
        Ok(version)
    }

    async fn connect(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        let opts = Self::build_opts(config, credentials);
        let mut conn = Conn::new(opts.clone()).await.map_err(map_mysql_error)?;
        if config.read_only {
            conn.query_drop("SET SESSION TRANSACTION READ ONLY")
                .await
                .map_err(map_mysql_error)?;
        }
        let connection_id = u64::from(conn.id());
        Ok(Arc::new(MySqlSession {
            conn: Arc::new(Mutex::new(Some(conn))),
            catalog_conn: Arc::new(Mutex::new(None)),
            opts,
            connection_id,
            tx_state: Arc::new(RwLock::new(TransactionState::Idle)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_opts_maps_fields_and_tls_modes() {
        let make_cfg = |mode: TlsMode, db: Option<&str>, ca: Option<&str>| {
            let mut cfg = ConnectionConfig::new(
                "MySQL Test",
                DatabaseEngine::MySql,
                "db.internal",
                3307,
                "alice",
                db.map(str::to_string),
            );
            cfg.tls.mode = mode;
            cfg.tls.ca_cert_path = ca.map(str::to_string);
            cfg
        };
        let creds = ConnectionCredentials {
            password: Some("s3cr3t".into()),
            ..Default::default()
        };

        let disable =
            MySqlProvider::build_opts(&make_cfg(TlsMode::Disable, Some("app"), None), &creds);
        assert_eq!(disable.ip_or_hostname(), "db.internal");
        assert_eq!(disable.tcp_port(), 3307);
        assert_eq!(disable.user(), Some("alice"));
        assert_eq!(disable.pass(), Some("s3cr3t"));
        assert_eq!(disable.db_name(), Some("app"));
        assert!(disable.ssl_opts().is_none());

        let empty_db =
            MySqlProvider::build_opts(&make_cfg(TlsMode::Disable, Some(""), None), &creds);
        assert_eq!(empty_db.db_name(), None);

        for mode in [TlsMode::Prefer, TlsMode::Require] {
            let opts = MySqlProvider::build_opts(&make_cfg(mode, None, None), &creds);
            let ssl = opts.ssl_opts().expect("ssl_opts expected");
            assert!(ssl.accept_invalid_certs());
            assert!(ssl.skip_domain_validation());
        }

        let verify_ca = MySqlProvider::build_opts(
            &make_cfg(TlsMode::VerifyCa, None, Some("/etc/ssl/ca.pem")),
            &creds,
        );
        let ssl_ca = verify_ca.ssl_opts().expect("ssl_opts expected");
        assert!(!ssl_ca.accept_invalid_certs());
        assert!(ssl_ca.skip_domain_validation());
        assert_eq!(ssl_ca.root_certs().len(), 1);

        let verify_full = MySqlProvider::build_opts(
            &make_cfg(TlsMode::VerifyFull, None, Some("/etc/ssl/ca.pem")),
            &creds,
        );
        let ssl_full = verify_full.ssl_opts().expect("ssl_opts expected");
        assert!(!ssl_full.accept_invalid_certs());
        assert!(!ssl_full.skip_domain_validation());
        assert_eq!(ssl_full.root_certs().len(), 1);
    }

    #[test]
    fn clear_catalog_on_error_only_drops_on_non_query_errors() {
        assert!(should_clear_catalog_on_error(&DbError::ConnectionLost(
            "dropped".into()
        )));
        assert!(should_clear_catalog_on_error(&DbError::Timeout(
            "timed out".into()
        )));
        assert!(!should_clear_catalog_on_error(&DbError::query_message(
            "bad SQL"
        )));
    }
}
