//! ClickHouse database provider powered by the official `clickhouse` (`clickhouse-rs`)
//! client, with typed `RowBinary` catalog introspection, streaming
//! `JSONCompactEachRowWithNamesAndTypes` ad-hoc execution, native `SHOW CREATE TABLE` DDL,
//! and `KILL QUERY` cancellation.

mod stream;

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use clickhouse::{Client, Compression, Row};
use dbmng_database::{
    CatalogProvider, ColumnInfo, ConnectionConfig, ConnectionCredentials, DatabaseCapabilities,
    DatabaseEngine, DatabaseInfo, DatabaseProvider, DatabaseSession, DbError, DbResult, IndexInfo,
    NamespaceInfo, ProviderDescriptor, QueryCanceller, QueryEvent, QueryExecutionHandle,
    QueryOptions, RoutineInfo, RoutineKind, SessionInfo, TableDetails, TableInfo, TableKind,
    TlsMode, TransactionState,
};
use serde::Deserialize;
use tokio::sync::{RwLock, mpsc};
use uuid::Uuid;

use crate::stream::{should_stream_rows, stream_compact_rows};

const COMPACT_STREAM_FORMAT: &str = "JSONCompactEachRowWithNamesAndTypes";

#[derive(Row, Deserialize)]
struct TableRow {
    name: String,
    engine: String,
    total_rows: Option<u64>,
}

#[derive(Row, Deserialize)]
struct ColumnRow {
    name: String,
    #[serde(rename = "type")]
    col_type: String,
    default_expression: String,
    is_in_primary_key: u8,
    comment: String,
}

pub(crate) fn map_ch_error(err: clickhouse::error::Error) -> DbError {
    match err {
        clickhouse::error::Error::Network(e) => DbError::ConnectionFailed(e.to_string()),
        clickhouse::error::Error::TimedOut => {
            DbError::Timeout("ClickHouse request timed out".into())
        }
        clickhouse::error::Error::BadResponse(msg) => DbError::query_message(msg.trim()),
        other => DbError::query_message(other.to_string()),
    }
}

struct ClickHouseCanceller {
    client: Client,
    query_id: String,
}

#[async_trait]
impl QueryCanceller for ClickHouseCanceller {
    async fn cancel(&self) -> DbResult<()> {
        self.client
            .query("KILL QUERY WHERE query_id = ? SYNC")
            .bind(&self.query_id)
            .execute()
            .await
            .map_err(map_ch_error)?;
        Ok(())
    }
}

/// Persistent ClickHouse session backed by the official `clickhouse::Client`.
pub struct ClickHouseSession {
    client: Client,
    /// Separate client without `readonly=1` so `KILL QUERY` cancellation is not self-blocked.
    cancel_client: Client,
    current_db: Arc<RwLock<String>>,
}

impl ClickHouseSession {
    async fn client_for_current_db(&self) -> Client {
        let db = self.current_db.read().await.clone();
        self.client.clone().with_database(db)
    }
}

#[async_trait]
impl CatalogProvider for ClickHouseSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let current = self.current_db.read().await.clone();
        let names: Vec<String> = self
            .client
            .query("SELECT name FROM system.databases ORDER BY name")
            .fetch_all()
            .await
            .map_err(map_ch_error)?;

        Ok(names
            .into_iter()
            .map(|name| {
                let is_current = name == current;
                DatabaseInfo { name, is_current }
            })
            .collect())
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        let is_system = matches!(
            database,
            "system" | "INFORMATION_SCHEMA" | "information_schema"
        );
        Ok(vec![NamespaceInfo {
            database: database.to_string(),
            name: database.to_string(),
            is_system,
        }])
    }

    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        let db = if namespace.is_empty() {
            database
        } else {
            namespace
        };
        let rows: Vec<TableRow> = self
            .client
            .query(
                "SELECT name, engine, total_rows \
                 FROM system.tables \
                 WHERE database = ? \
                 ORDER BY name",
            )
            .bind(db)
            .fetch_all()
            .await
            .map_err(map_ch_error)?;

        Ok(rows
            .into_iter()
            .map(|row| {
                let kind = if row.engine == "MaterializedView" {
                    TableKind::MaterializedView
                } else if row.engine == "View" || row.engine == "LiveView" {
                    TableKind::View
                } else {
                    TableKind::Table
                };
                let estimated_rows = row.total_rows.and_then(|n| i64::try_from(n).ok());
                TableInfo {
                    database: db.to_string(),
                    namespace: db.to_string(),
                    name: row.name,
                    kind,
                    estimated_rows,
                    comment: None,
                }
            })
            .collect())
    }

    async fn list_routines(&self, database: &str, namespace: &str) -> DbResult<Vec<RoutineInfo>> {
        let db = if namespace.is_empty() {
            database
        } else {
            namespace
        };
        let names: Vec<String> = self
            .client
            .query(
                "SELECT name FROM system.functions WHERE origin = 'SQLUserDefined' ORDER BY name",
            )
            .fetch_all()
            .await
            .unwrap_or_default();

        Ok(names
            .into_iter()
            .map(|name| RoutineInfo {
                database: db.to_string(),
                namespace: db.to_string(),
                name,
                kind: RoutineKind::Function,
                return_type: None,
                arguments: None,
            })
            .collect())
    }

    async fn get_table_details(
        &self,
        database: &str,
        namespace: &str,
        table: &str,
    ) -> DbResult<TableDetails> {
        let db = if namespace.is_empty() {
            database
        } else {
            namespace
        };
        let rows: Vec<ColumnRow> = self
            .client
            .query(
                "SELECT name, type, default_expression, is_in_primary_key, comment \
                 FROM system.columns \
                 WHERE database = ? AND table = ? \
                 ORDER BY position",
            )
            .bind(db)
            .bind(table)
            .fetch_all()
            .await
            .map_err(map_ch_error)?;

        let mut pk_cols = Vec::new();
        let columns: Vec<ColumnInfo> = rows
            .into_iter()
            .enumerate()
            .map(|(ix, row)| {
                let nullable = row.col_type.starts_with("Nullable(");
                let default_value =
                    (!row.default_expression.is_empty()).then_some(row.default_expression);
                let is_primary_key = row.is_in_primary_key != 0;
                if is_primary_key {
                    pk_cols.push(row.name.clone());
                }
                let comment = (!row.comment.is_empty()).then_some(row.comment);
                ColumnInfo {
                    name: row.name,
                    data_type: row.col_type,
                    nullable,
                    default_value,
                    is_primary_key,
                    ordinal_position: (ix + 1) as i32,
                    comment,
                }
            })
            .collect();

        let mut indexes = Vec::new();
        if !pk_cols.is_empty() {
            indexes.push(IndexInfo {
                name: "PRIMARY KEY".to_string(),
                columns: pk_cols,
                is_unique: false,
                is_primary: true,
                index_type: Some("MergeTree".to_string()),
            });
        }

        let q_db = DatabaseEngine::ClickHouse.quote_identifier(db);
        let q_tbl = DatabaseEngine::ClickHouse.quote_identifier(table);
        let ddl = self
            .client
            .query_raw(&format!("SHOW CREATE TABLE {q_db}.{q_tbl}"))
            .fetch_one::<String>()
            .await
            .ok()
            .map(|s| {
                let t = s.trim();
                if t.ends_with(';') {
                    t.to_string()
                } else {
                    format!("{t};")
                }
            });

        Ok(TableDetails {
            columns,
            foreign_keys: Vec::new(),
            indexes,
            constraints: Vec::new(),
            triggers: Vec::new(),
            ddl,
        })
    }
}

#[async_trait]
impl DatabaseSession for ClickHouseSession {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::ClickHouse
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::clickhouse()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        let client = self.client_for_current_db().await;
        let (version, db): (String, String) = client
            .query("SELECT version(), currentDatabase()")
            .fetch_one()
            .await
            .map_err(map_ch_error)?;

        Ok(SessionInfo {
            server_version: format!("ClickHouse {version}"),
            current_database: Some(db.clone()),
            current_namespace: Some(db),
            backend_pid: None,
            transaction_state: TransactionState::Idle,
        })
    }

    async fn ping(&self) -> DbResult<()> {
        let _: u8 = self
            .client
            .query("SELECT 1")
            .fetch_one()
            .await
            .map_err(map_ch_error)?;
        Ok(())
    }

    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle> {
        let cap = options.channel_capacity.max(8);
        let (tx, rx) = mpsc::channel(cap);
        let query_id = Uuid::new_v4().to_string();
        let batch_size = options.batch_size.max(1);
        let max_rows = options.max_rows;

        let base_client = self.client_for_current_db().await;
        let exec_client = base_client.with_header("X-ClickHouse-Query-Id", &query_id);
        let canceller = Arc::new(ClickHouseCanceller {
            client: self.cancel_client.clone(),
            query_id,
        });
        let sql_owned = sql.trim().trim_end_matches(';').to_string();

        tokio::spawn(async move {
            let started = Instant::now();
            if should_stream_rows(&sql_owned) {
                match exec_client
                    .query_raw(&sql_owned)
                    .fetch_bytes(COMPACT_STREAM_FORMAT)
                {
                    Ok(cursor) => {
                        stream_compact_rows(cursor, batch_size, max_rows, started, &tx).await;
                    }
                    Err(err) => {
                        let _ = tx.send(QueryEvent::Error(map_ch_error(err))).await;
                    }
                }
            } else {
                match exec_client.query_raw(&sql_owned).execute().await {
                    Ok(()) => {
                        let _ = tx
                            .send(QueryEvent::Complete {
                                rows_affected: None,
                                total_rows_streamed: 0,
                                duration_ms: started.elapsed().as_millis() as u64,
                            })
                            .await;
                    }
                    Err(err) => {
                        let _ = tx.send(QueryEvent::Error(map_ch_error(err))).await;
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
        Err(DbError::Unsupported(
            "ClickHouse does not support multi-statement interactive transactions over HTTP."
                .into(),
        ))
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "ClickHouse does not support interactive transactions.".into(),
        ))
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "ClickHouse does not support interactive transactions.".into(),
        ))
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        *self.current_db.write().await = namespace.to_string();
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        Ok(())
    }
}

fn has_non_empty(opt: &Option<String>) -> bool {
    opt.as_deref().is_some_and(|s| !s.trim().is_empty())
}

fn validate_clickhouse_tls(tls: &dbmng_database::TlsConfig) -> DbResult<()> {
    if has_non_empty(&tls.ca_cert_path)
        || has_non_empty(&tls.client_cert_path)
        || has_non_empty(&tls.client_key_path)
    {
        return Err(DbError::TlsError(
            "ClickHouse provider does not support custom CA or client TLS certificate paths".into(),
        ));
    }
    Ok(())
}

/// ClickHouse database provider.
#[derive(Debug, Default)]
pub struct ClickHouseProvider;

impl ClickHouseProvider {
    pub fn new() -> Self {
        Self
    }

    fn build_url(config: &ConnectionConfig) -> String {
        let scheme = match config.tls.mode {
            TlsMode::Disable => "http",
            _ => "https",
        };
        let raw_host = config.host.trim();
        let host = if raw_host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("[{raw_host}]")
        } else {
            raw_host.to_string()
        };
        format!("{scheme}://{host}:{}", config.port)
    }

    fn build_client(
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
        initial_db: &str,
        read_only: bool,
    ) -> Client {
        let url = Self::build_url(config);

        let mut client = Client::default()
            .with_url(url)
            .with_database(initial_db)
            .with_compression(Compression::Lz4)
            .with_product_info("dbmng", env!("CARGO_PKG_VERSION"));

        if !config.username.is_empty() {
            client = client.with_user(&config.username);
        }
        if let Some(ref pwd) = credentials.password
            && !pwd.is_empty()
        {
            client = client.with_password(pwd);
        }
        if read_only {
            client = client.with_setting("readonly", "1");
        }
        client
    }
}

#[async_trait]
impl DatabaseProvider for ClickHouseProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::ClickHouse
    }

    fn descriptor(&self) -> ProviderDescriptor {
        DatabaseEngine::ClickHouse.descriptor()
    }

    async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<String> {
        let session = self.connect(config, credentials).await?;
        let info = session.session_info().await?;
        Ok(info.server_version)
    }

    async fn connect(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        validate_clickhouse_tls(&config.tls)?;
        let initial_db = config
            .database
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string();

        let client = Self::build_client(config, credentials, &initial_db, config.read_only);
        let cancel_client = if config.read_only {
            Self::build_client(config, credentials, &initial_db, false)
        } else {
            client.clone()
        };
        let session = ClickHouseSession {
            client,
            cancel_client,
            current_db: Arc::new(RwLock::new(initial_db)),
        };
        session.ping().await?;
        Ok(Arc::new(session))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::DbValue;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn clickhouse_descriptor_metadata() {
        let provider = ClickHouseProvider::new();
        assert_eq!(provider.engine(), DatabaseEngine::ClickHouse);
        let desc = provider.descriptor();
        assert_eq!(desc.display_name, "ClickHouse");
        assert_eq!(desc.default_port, 8123);
        assert_eq!(desc.default_username, "default");
    }

    #[tokio::test]
    async fn streams_compact_rows_over_official_clickhouse_client() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 4096];
            let _ = sock.read(&mut req_buf).await;

            let body = "[\"id\",\"name\"]\n[\"UInt64\",\"String\"]\n[\"1\",\"alpha\"]\n[\"2\",\"beta\"]\n[\"3\",\"gamma\"]\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = Client::default()
            .with_url(format!("http://{addr}"))
            .with_compression(Compression::None);
        let session = ClickHouseSession {
            cancel_client: client.clone(),
            client,
            current_db: Arc::new(RwLock::new("default".to_string())),
        };

        let mut handle = session
            .execute_query(
                "SELECT id, name FROM t WHERE url = 'https://example.com?a=1'",
                QueryOptions {
                    max_rows: Some(2),
                    batch_size: 1,
                    ..QueryOptions::default()
                },
            )
            .await
            .unwrap();

        let mut cols = Vec::new();
        let mut rows = Vec::new();
        let mut completed = false;
        while let Some(ev) = handle.events.recv().await {
            match ev {
                QueryEvent::Columns(c) => cols = c,
                QueryEvent::RowsBatch(b) => rows.extend(b),
                QueryEvent::Complete { .. } => completed = true,
                QueryEvent::Error(e) => panic!("unexpected error: {e}"),
            }
        }
        let _ = server.await;

        assert!(completed);
        assert_eq!(cols.len(), 2);
        assert_eq!(cols[0].name, "id");
        assert_eq!(cols[0].native_type, "UInt64");
        assert_eq!(rows.len(), 2, "must honor max_rows=2");
        assert_eq!(
            rows[0],
            vec![DbValue::UInt64(1), DbValue::Text("alpha".into())]
        );
        assert_eq!(
            rows[1],
            vec![DbValue::UInt64(2), DbValue::Text("beta".into())]
        );
    }

    #[test]
    fn brackets_bare_ipv6_hosts() {
        let mut cfg = ConnectionConfig::new(
            "CH IPv6",
            DatabaseEngine::ClickHouse,
            "::1",
            8123,
            "default",
            Some("default".into()),
        );
        assert_eq!(ClickHouseProvider::build_url(&cfg), "http://[::1]:8123");
        cfg.tls.mode = TlsMode::Require;
        assert_eq!(ClickHouseProvider::build_url(&cfg), "https://[::1]:8123");
        cfg.host = "ch.example.com".into();
        assert_eq!(
            ClickHouseProvider::build_url(&cfg),
            "https://ch.example.com:8123"
        );
    }

    #[tokio::test]
    async fn rejects_unsupported_tls_cert_paths() {
        let provider = ClickHouseProvider::new();
        for (ca, cert, key) in [
            (Some("/tmp/ca.pem"), None, None),
            (None, Some("/tmp/client.pem"), None),
            (None, None, Some("/tmp/client.key")),
        ] {
            let mut cfg = ConnectionConfig::new(
                "CH TLS",
                DatabaseEngine::ClickHouse,
                "127.0.0.1",
                8443,
                "default",
                Some("default".into()),
            );
            cfg.tls.mode = TlsMode::VerifyFull;
            cfg.tls.ca_cert_path = ca.map(str::to_string);
            cfg.tls.client_cert_path = cert.map(str::to_string);
            cfg.tls.client_key_path = key.map(str::to_string);
            let err = match provider
                .connect(&cfg, &ConnectionCredentials::default())
                .await
            {
                Ok(_) => panic!("expected DbError::TlsError"),
                Err(e) => e,
            };
            assert!(matches!(err, DbError::TlsError(_)), "got {err:?}");
        }
    }
}
