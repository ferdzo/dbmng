//! Native DuckDB database provider backed by the official bundled `duckdb` crate.

mod catalog;
mod types;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use dbmng_database::{
    ColumnMeta, ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine,
    DatabaseProvider, DatabaseSession, DbError, DbResult, DbValue, ProviderDescriptor,
    QueryCanceller, QueryEvent, QueryExecutionHandle, QueryOptions, SessionInfo,
    StructuredDbError, TransactionState,
};
use duckdb::{AccessMode, Config, Connection, InterruptHandle};
use tokio::sync::{RwLock, mpsc};

use crate::types::{decode_value_ref, logical_type_name};

pub(crate) fn map_duckdb_err(err: duckdb::Error) -> DbError {
    let msg = err.to_string();
    if msg.contains("INTERRUPT Error") || msg.contains("Interrupted!") {
        return DbError::Cancelled;
    }
    DbError::QueryError(StructuredDbError::new(msg))
}

fn resolve_duckdb_path(config: &ConnectionConfig) -> String {
    config
        .database
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let h = config.host.trim();
            if h.is_empty() || h == "127.0.0.1" || h == "localhost" {
                None
            } else {
                Some(h)
            }
        })
        .unwrap_or(":memory:")
        .to_string()
}

fn open_connection(path: &str, read_only: bool) -> DbResult<Connection> {
    if path == ":memory:" {
        return Connection::open_in_memory().map_err(map_duckdb_err);
    }
    if read_only && !Path::new(path).exists() {
        return Err(DbError::ConnectionFailed(format!(
            "DuckDB database file does not exist: {path}"
        )));
    }
    let mut cfg = Config::default();
    if read_only {
        cfg = cfg
            .access_mode(AccessMode::ReadOnly)
            .map_err(map_duckdb_err)?;
    }
    Connection::open_with_flags(path, cfg).map_err(map_duckdb_err)
}

/// Cancels an active DuckDB query via `duckdb::InterruptHandle`.
struct DuckDbCanceller {
    handle: Arc<InterruptHandle>,
}

#[async_trait]
impl QueryCanceller for DuckDbCanceller {
    async fn cancel(&self) -> DbResult<()> {
        self.handle.interrupt();
        Ok(())
    }
}

/// Persistent DuckDB session running blocking `duckdb` calls off the async executor.
pub struct DuckDbSession {
    pub(crate) conn: Arc<Mutex<Connection>>,
    path: String,
    pub(crate) active_db: Arc<RwLock<String>>,
    active_schema: Arc<RwLock<String>>,
    tx_state: Arc<RwLock<TransactionState>>,
}

impl DuckDbSession {
    fn update_tx_state_for_sql(sql: &str, tx_state: &mut TransactionState) {
        let trimmed = sql.trim_start().to_ascii_uppercase();
        if trimmed.starts_with("BEGIN") || trimmed.starts_with("START TRANSACTION") {
            *tx_state = TransactionState::InTransaction;
        } else if trimmed.starts_with("COMMIT") || trimmed.starts_with("END") {
            *tx_state = TransactionState::Idle;
        } else if trimmed.starts_with("ROLLBACK") || trimmed.starts_with("ABORT") {
            *tx_state = TransactionState::Idle;
        }
    }
}

#[async_trait]
impl DatabaseSession for DuckDbSession {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::DuckDb
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::duckdb()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        let conn = Arc::clone(&self.conn);
        let fallback_db = self.active_db.read().await.clone();
        let fallback_schema = self.active_schema.read().await.clone();
        let tx_state = *self.tx_state.read().await;
        let path_hint = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("DuckDB connection lock poisoned".into()))?;
            let (version, cur_db, cur_schema): (String, String, String) = guard
                .query_row(
                    "SELECT version(), current_database(), current_schema()",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap_or_else(|_| ("1".into(), fallback_db, fallback_schema));
            Ok(SessionInfo {
                server_version: format!("DuckDB {version} ({path_hint})"),
                current_database: Some(cur_db),
                current_namespace: Some(cur_schema),
                transaction_state: tx_state,
                backend_pid: None,
            })
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }

    async fn ping(&self) -> DbResult<()> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("DuckDB connection lock poisoned".into()))?;
            guard
                .query_row("SELECT 1", [], |_| Ok(()))
                .map_err(map_duckdb_err)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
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

        let canceller: Option<Arc<dyn QueryCanceller>> = conn_arc.lock().ok().map(|c| {
            Arc::new(DuckDbCanceller {
                handle: c.interrupt_handle(),
            }) as Arc<dyn QueryCanceller>
        });

        tokio::task::spawn_blocking(move || {
            let started = Instant::now();
            let batch_size = options.batch_size.max(1);
            let guard = match conn_arc.lock() {
                Ok(g) => g,
                Err(_) => {
                    let _ = tx.blocking_send(QueryEvent::Error(DbError::ConnectionFailed(
                        "DuckDB connection lock poisoned".into(),
                    )));
                    return;
                }
            };

            match guard.prepare(&sql_owned) {
                Ok(mut stmt) => match stmt.query([]) {
                    Ok(mut rows) => {
                        let (cols, logical_types) = match rows.as_ref() {
                            Some(stmt_ref) => {
                                let count = stmt_ref.column_count();
                                let mut cols = Vec::with_capacity(count);
                                let mut types = Vec::with_capacity(count);
                                for i in 0..count {
                                    let name = stmt_ref
                                        .column_name(i)
                                        .map(String::as_str)
                                        .unwrap_or("column")
                                        .to_string();
                                    let lt_id = stmt_ref.column_logical_type(i).id();
                                    cols.push(ColumnMeta {
                                        name,
                                        native_type: logical_type_name(lt_id).to_string(),
                                        nullable: Some(true),
                                        ordinal: i,
                                    });
                                    types.push(lt_id);
                                }
                                (cols, types)
                            }
                            None => (Vec::new(), Vec::new()),
                        };

                        let col_count = cols.len();
                        if col_count == 0 {
                            let mut ts = tx_state.blocking_write();
                            Self::update_tx_state_for_sql(&sql_owned, &mut ts);
                            let _ = tx.blocking_send(QueryEvent::Complete {
                                rows_affected: None,
                                total_rows_streamed: 0,
                                duration_ms: started.elapsed().as_millis() as u64,
                            });
                            return;
                        }

                        if tx.blocking_send(QueryEvent::Columns(cols)).is_err() {
                            return;
                        }

                        let mut batch = Vec::with_capacity(batch_size);
                        let mut total_rows = 0usize;

                        loop {
                            match rows.next() {
                                Ok(Some(row)) => {
                                    let mut decoded = Vec::with_capacity(col_count);
                                    for (i, &lt_id) in logical_types.iter().enumerate() {
                                        let val = row
                                            .get_ref(i)
                                            .map(|v| decode_value_ref(v, lt_id))
                                            .unwrap_or(DbValue::Null);
                                        decoded.push(val);
                                    }
                                    batch.push(decoded);
                                    total_rows += 1;

                                    if batch.len() >= batch_size {
                                        let to_send = std::mem::replace(
                                            &mut batch,
                                            Vec::with_capacity(batch_size),
                                        );
                                        if tx.blocking_send(QueryEvent::RowsBatch(to_send)).is_err()
                                        {
                                            return;
                                        }
                                    }

                                    if let Some(limit) = options.max_rows
                                        && total_rows >= limit
                                    {
                                        break;
                                    }
                                }
                                Ok(None) => break,
                                Err(e) => {
                                    let _ = tx.blocking_send(QueryEvent::Error(map_duckdb_err(e)));
                                    return;
                                }
                            }
                        }

                        if !batch.is_empty()
                            && tx.blocking_send(QueryEvent::RowsBatch(batch)).is_err()
                        {
                            return;
                        }

                        let mut ts = tx_state.blocking_write();
                        Self::update_tx_state_for_sql(&sql_owned, &mut ts);
                        let _ = tx.blocking_send(QueryEvent::Complete {
                            rows_affected: None,
                            total_rows_streamed: total_rows,
                            duration_ms: started.elapsed().as_millis() as u64,
                        });
                    }
                    Err(e) => {
                        let _ = tx.blocking_send(QueryEvent::Error(map_duckdb_err(e)));
                    }
                },
                Err(prepare_err) => {
                    // DuckDB's prepare() only accepts a single statement; fall back to
                    // execute_batch() for multi-statement scripts.
                    let msg = prepare_err.to_string();
                    if msg.contains("Cannot prepare multiple statements")
                        || sql_owned.contains(';')
                    {
                        match guard.execute_batch(&sql_owned) {
                            Ok(()) => {
                                let mut ts = tx_state.blocking_write();
                                Self::update_tx_state_for_sql(&sql_owned, &mut ts);
                                let _ = tx.blocking_send(QueryEvent::Complete {
                                    rows_affected: None,
                                    total_rows_streamed: 0,
                                    duration_ms: started.elapsed().as_millis() as u64,
                                });
                            }
                            Err(e) => {
                                let _ = tx.blocking_send(QueryEvent::Error(map_duckdb_err(e)));
                            }
                        }
                    } else {
                        let _ = tx.blocking_send(QueryEvent::Error(map_duckdb_err(prepare_err)));
                    }
                }
            }
        });

        Ok(QueryExecutionHandle {
            events: rx,
            canceller,
        })
    }

    async fn begin_transaction(&self) -> DbResult<()> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("DuckDB connection lock poisoned".into()))?;
            guard
                .execute_batch("BEGIN TRANSACTION")
                .map_err(map_duckdb_err)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))??;
        *self.tx_state.write().await = TransactionState::InTransaction;
        Ok(())
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("DuckDB connection lock poisoned".into()))?;
            guard.execute_batch("COMMIT").map_err(map_duckdb_err)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))??;
        *self.tx_state.write().await = TransactionState::Idle;
        Ok(())
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("DuckDB connection lock poisoned".into()))?;
            guard.execute_batch("ROLLBACK").map_err(map_duckdb_err)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))??;
        *self.tx_state.write().await = TransactionState::Idle;
        Ok(())
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        let conn = Arc::clone(&self.conn);
        let ns = namespace.to_string();
        let quoted = DatabaseEngine::DuckDb.quote_identifier(&ns);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("DuckDB connection lock poisoned".into()))?;
            guard
                .execute_batch(&format!("USE {quoted}"))
                .map_err(map_duckdb_err)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))??;
        *self.active_schema.write().await = ns;
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        Ok(())
    }
}

/// DuckDB database provider.
#[derive(Debug, Default)]
pub struct DuckDbProvider;

impl DuckDbProvider {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl DatabaseProvider for DuckDbProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::DuckDb
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            engine: DatabaseEngine::DuckDb,
            display_name: "DuckDB",
            description: "Embedded analytical SQL database",
            aliases: &["duckdb", "duck", "ddb"],
            icon_asset: "engines/duckdb.svg",
            brand_color_hex: 0xFFF000,
            default_port: 0,
            default_username: "",
            is_file_based: true,
            capabilities: DatabaseCapabilities::duckdb(),
        }
    }

    async fn test_connection(
        &self,
        config: &ConnectionConfig,
        _credentials: &ConnectionCredentials,
    ) -> DbResult<String> {
        let path = resolve_duckdb_path(config);
        let read_only = config.read_only;
        tokio::task::spawn_blocking(move || {
            let conn = open_connection(&path, read_only)?;
            let version: String = conn
                .query_row("SELECT version()", [], |r| r.get(0))
                .map_err(map_duckdb_err)?;
            Ok(format!("DuckDB {version}"))
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }

    async fn connect(
        &self,
        config: &ConnectionConfig,
        _credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        let path = resolve_duckdb_path(config);
        let read_only = config.read_only;
        let path_clone = path.clone();
        let (conn, initial_db, initial_schema) = tokio::task::spawn_blocking(move || {
            let conn = open_connection(&path_clone, read_only)?;
            let (db, schema): (String, String) = conn
                .query_row("SELECT current_database(), current_schema()", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .unwrap_or_else(|_| ("memory".into(), "main".into()));
            Ok::<_, DbError>((conn, db, schema))
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))??;

        Ok(Arc::new(DuckDbSession {
            conn: Arc::new(Mutex::new(conn)),
            path,
            active_db: Arc::new(RwLock::new(initial_db)),
            active_schema: Arc::new(RwLock::new(initial_schema)),
            tx_state: Arc::new(RwLock::new(TransactionState::Idle)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_config() -> ConnectionConfig {
        ConnectionConfig::new(
            "In-Memory DuckDB",
            DatabaseEngine::DuckDb,
            "",
            0,
            "",
            Some(":memory:".into()),
        )
    }

    #[tokio::test]
    async fn duckdb_test_connection_and_session_info() {
        let provider = DuckDbProvider::new();
        let version = provider
            .test_connection(&mem_config(), &ConnectionCredentials::default())
            .await
            .unwrap();
        assert!(version.starts_with("DuckDB "));

        let session = provider
            .connect(&mem_config(), &ConnectionCredentials::default())
            .await
            .unwrap();
        session.ping().await.unwrap();
        let info = session.session_info().await.unwrap();
        assert_eq!(info.current_database.as_deref(), Some("memory"));
        assert_eq!(info.current_namespace.as_deref(), Some("main"));
        assert_eq!(info.transaction_state, TransactionState::Idle);
    }

    #[tokio::test]
    async fn duckdb_streaming_rich_types_and_catalog_introspection() {
        let provider = DuckDbProvider::new();
        let session = provider
            .connect(&mem_config(), &ConnectionCredentials::default())
            .await
            .unwrap();

        let ddl = "CREATE TABLE accounts ( \
                       id INTEGER PRIMARY KEY, \
                       name VARCHAR NOT NULL, \
                       balance DECIMAL(10, 2), \
                       big HUGEINT, \
                       uid UUID, \
                       tags VARCHAR[], \
                       meta STRUCT(tier VARCHAR, active BOOLEAN), \
                       raw BLOB \
                   ); \
                   CREATE VIEW active_accounts AS SELECT id, name FROM accounts; \
                   INSERT INTO accounts VALUES ( \
                       1, \
                       'Alice', \
                       42.50, \
                       170141183460469231731687303715884105727, \
                       '550e8400-e29b-41d4-a716-446655440000', \
                       ['pro', 'early'], \
                       {'tier': 'gold', 'active': true}, \
                       '\\xDE\\xAD\\xBE\\xEF'::BLOB \
                   );";
        let mut h = session
            .execute_query(ddl, QueryOptions::default())
            .await
            .unwrap();
        while let Some(ev) = h.events.recv().await {
            if let QueryEvent::Error(e) = ev {
                panic!("DDL failed: {e}");
            }
        }

        let dbs = session.list_databases().await.unwrap();
        assert!(dbs.iter().any(|d| d.name == "memory"));

        let namespaces = session.list_namespaces("memory").await.unwrap();
        assert!(namespaces.iter().any(|n| n.name == "main" && !n.is_system));

        let tables = session.list_tables("memory", "main").await.unwrap();
        assert_eq!(tables.len(), 2);
        assert!(tables.iter().any(|t| t.name == "accounts"));
        assert!(tables.iter().any(|t| t.name == "active_accounts"));

        let details = session
            .get_table_details("memory", "main", "accounts")
            .await
            .unwrap();
        assert_eq!(details.columns.len(), 8);
        assert!(details.columns[0].is_primary_key);
        assert_eq!(details.columns[1].name, "name");
        let fetched_ddl = details.ddl.as_deref().expect("DuckDB DDL should be present");
        assert!(fetched_ddl.contains("CREATE TABLE accounts"));

        let mut h = session
            .execute_query(
                "SELECT id, name, balance, big, uid, tags, meta, raw FROM accounts",
                QueryOptions::default(),
            )
            .await
            .unwrap();

        let mut got_rows = Vec::new();
        while let Some(ev) = h.events.recv().await {
            match ev {
                QueryEvent::RowsBatch(rows) => got_rows.extend(rows),
                QueryEvent::Error(e) => panic!("query failed: {e}"),
                _ => {}
            }
        }
        assert_eq!(got_rows.len(), 1);
        assert_eq!(got_rows[0][0], DbValue::Int32(1));
        assert_eq!(got_rows[0][1], DbValue::Text("Alice".into()));
        assert_eq!(got_rows[0][2].to_display_string(), "42.50");
        assert!(matches!(got_rows[0][3], DbValue::Custom { .. }));
        assert_eq!(
            got_rows[0][4],
            DbValue::Uuid(uuid::Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap())
        );
        assert!(matches!(got_rows[0][5], DbValue::Array(_)));
        assert!(matches!(got_rows[0][6], DbValue::Json(_)));
        assert_eq!(got_rows[0][7], DbValue::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]));
    }

    #[tokio::test]
    async fn duckdb_transactions_and_read_only_file() {
        let dir = std::env::temp_dir();
        let db_path = dir.join(format!("dbmng_duckdb_test_{}.duckdb", uuid::Uuid::new_v4()));
        let path_str = db_path.to_string_lossy().into_owned();

        let rw_cfg = ConnectionConfig::new(
            "File DuckDB",
            DatabaseEngine::DuckDb,
            "",
            0,
            "",
            Some(path_str.clone()),
        );
        let provider = DuckDbProvider::new();
        let session = provider
            .connect(&rw_cfg, &ConnectionCredentials::default())
            .await
            .unwrap();

        let mut h = session
            .execute_query(
                "CREATE TABLE items (id INTEGER); INSERT INTO items VALUES (1);",
                QueryOptions::default(),
            )
            .await
            .unwrap();
        while let Some(ev) = h.events.recv().await {
            if let QueryEvent::Error(e) = ev {
                panic!("setup failed: {e}");
            }
        }

        session.begin_transaction().await.unwrap();
        let mut h = session
            .execute_query("INSERT INTO items VALUES (2)", QueryOptions::default())
            .await
            .unwrap();
        while let Some(ev) = h.events.recv().await {
            if let QueryEvent::Error(e) = ev {
                panic!("insert failed: {e}");
            }
        }
        session.rollback_transaction().await.unwrap();
        drop(session);

        // Re-open in read-only mode and confirm rollback worked and writes fail.
        let mut ro_cfg = rw_cfg.clone();
        ro_cfg.read_only = true;
        let ro_session = provider
            .connect(&ro_cfg, &ConnectionCredentials::default())
            .await
            .unwrap();
        let mut h = ro_session
            .execute_query("SELECT COUNT(*) FROM items", QueryOptions::default())
            .await
            .unwrap();
        let mut count = None;
        while let Some(ev) = h.events.recv().await {
            if let QueryEvent::RowsBatch(rows) = ev {
                count = rows.first().and_then(|r| r.first()).cloned();
            }
        }
        assert_eq!(count, Some(DbValue::Int64(1)));

        let mut h = ro_session
            .execute_query("INSERT INTO items VALUES (3)", QueryOptions::default())
            .await
            .unwrap();
        let mut saw_err = false;
        while let Some(ev) = h.events.recv().await {
            if matches!(ev, QueryEvent::Error(_)) {
                saw_err = true;
            }
        }
        assert!(saw_err, "read-only DuckDB connection must reject writes");

        drop(ro_session);
        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_file(format!("{path_str}.wal"));
    }
}
