//! Headless application core for dbmng.
//!
//! Owns provider registration, profile/credential resolution, live sessions,
//! query execution with bounded streaming backpressure, cancellation, history
//! recording, and graceful shutdown. Zero UI/GPUI dependencies.

mod catalog;
mod er_diagram;
mod error;
mod execution;
mod file_runner;
mod profiles;
mod providers;
mod schema_diff;
mod sessions;
mod ssh_tunnel;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use dbmng_database::{MutexExt, ProviderRegistry, QueryCanceller, RwLockExt};
use dbmng_storage::{CredentialStore, LocalStore, QueryHistoryEntry, SavedQuery, default_data_dir};
use tracing::warn;
use uuid::Uuid;

pub use er_diagram::{
    ER_HEADER_HEIGHT, ER_MAX_VISIBLE_COLS, ER_NODE_WIDTH, ER_ROW_HEIGHT, ErColumn, ErDiagramData,
    ErEdge, ErTableNode, edge_anchor_points,
};
pub use error::{CoreError, CoreResult};
pub use execution::{ExecutionEvent, ExecutionOptions, ExecutionStream};
pub use profiles::ConnectionRef;
pub use providers::build_provider_registry;
pub use schema_diff::{
    ColumnChange, DestructiveChange, DestructiveKind, SchemaDiff, SchemaScope, SchemaSnapshot,
    SnapshotTable, TableDiff, ViewChange, compute_schema_diff,
};
use sessions::ManagedSession;

pub type SessionId = Uuid;
pub type ExecutionId = Uuid;

pub(crate) struct ActiveExecution {
    pub session_id: Option<SessionId>,
    pub cancel_flag: Arc<std::sync::atomic::AtomicBool>,
    pub cancel_notify: Arc<tokio::sync::Notify>,
    pub canceller: Arc<Mutex<Option<Arc<dyn QueryCanceller>>>>,
}

/// Shared headless application core used by desktop UI, CLI, and MCP.
pub struct DbmngCore {
    pub(crate) registry: Arc<ProviderRegistry>,
    pub(crate) store: Arc<Mutex<LocalStore>>,
    pub(crate) credentials: Arc<CredentialStore>,
    pub(crate) sessions: Arc<RwLock<HashMap<SessionId, Arc<ManagedSession>>>>,
    pub(crate) active_executions: Arc<Mutex<HashMap<ExecutionId, Arc<ActiveExecution>>>>,
}

impl DbmngCore {
    /// Open using the default OS data directory (`~/.local/share/dbmng`).
    pub fn open_default() -> CoreResult<Self> {
        Self::open(default_data_dir())
    }

    /// Open using an explicit data directory.
    pub fn open(data_dir: PathBuf) -> CoreResult<Self> {
        let store = LocalStore::open(&data_dir.join("dbmng.db"))?;
        let credentials = CredentialStore::new(data_dir);
        Ok(Self::from_parts(
            Arc::new(Mutex::new(store)),
            Arc::new(credentials),
        ))
    }

    /// Open with an in-memory SQLite store and temp-file credentials (for tests).
    pub fn open_in_memory() -> CoreResult<Self> {
        let store = LocalStore::open_in_memory()?;
        let tmp_creds =
            std::env::temp_dir().join(format!("dbmng-test-creds-{}.json", Uuid::new_v4()));
        let credentials = CredentialStore::file_only(tmp_creds);
        Ok(Self::from_parts(
            Arc::new(Mutex::new(store)),
            Arc::new(credentials),
        ))
    }

    /// Construct from existing `LocalStore` and `CredentialStore` handles.
    pub fn from_parts(store: Arc<Mutex<LocalStore>>, credentials: Arc<CredentialStore>) -> Self {
        Self {
            registry: Arc::new(build_provider_registry()),
            store,
            credentials,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            active_executions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn registry(&self) -> &Arc<ProviderRegistry> {
        &self.registry
    }

    pub fn store(&self) -> &Arc<Mutex<LocalStore>> {
        &self.store
    }

    pub fn credentials(&self) -> &Arc<CredentialStore> {
        &self.credentials
    }

    pub fn list_saved_queries(&self) -> CoreResult<Vec<SavedQuery>> {
        let guard = self.store.lock_ignore_poison();
        Ok(guard.list_saved_queries()?)
    }

    pub fn list_history(&self, limit: usize) -> CoreResult<Vec<QueryHistoryEntry>> {
        let guard = self.store.lock_ignore_poison();
        Ok(guard.list_history(limit)?)
    }

    /// Cancel all in-flight executions and close all live sessions cleanly.
    pub async fn shutdown(&self) {
        let exec_ids: Vec<ExecutionId> = {
            let map = self.active_executions.lock_ignore_poison();
            map.keys().copied().collect()
        };
        for id in exec_ids {
            let _ = self.cancel(id).await;
        }

        let sessions: Vec<Arc<ManagedSession>> = {
            let mut map = self.sessions.write_ignore_poison();
            map.drain().map(|(_, s)| s).collect()
        };
        let mut close_tasks = tokio::task::JoinSet::new();
        for managed in sessions {
            close_tasks.spawn(async move {
                if tokio::time::timeout(Duration::from_secs(3), managed.close())
                    .await
                    .is_err()
                {
                    warn!(
                        session_name = %managed.config.name,
                        "Timed out closing database session during shutdown"
                    );
                }
            });
        }
        while close_tasks.join_next().await.is_some() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::{ConnectionConfig, DatabaseEngine, DbValue, QueryEvent, QueryOptions};

    #[tokio::test]
    async fn headless_sqlite_query_streams_rows_and_records_history() {
        let core = DbmngCore::open_in_memory().expect("in-memory core");
        let session = core
            .open_session(ConnectionRef::parse(":memory:"), None)
            .await
            .expect("open sqlite :memory:");

        let mut stream = core
            .execute_sql(
                session,
                "CREATE TABLE items (id INTEGER, name TEXT);
                 INSERT INTO items VALUES (1, 'alpha'), (2, 'beta');
                 SELECT id, name FROM items ORDER BY id;",
                QueryOptions::default(),
            )
            .await
            .expect("execute sql");

        let mut select_rows = Vec::new();
        let mut statements_started = 0usize;
        let mut script_completed = false;

        while let Some(ev) = stream.events.recv().await {
            match ev {
                ExecutionEvent::StatementStarted { .. } => statements_started += 1,
                ExecutionEvent::Query(QueryEvent::RowsBatch(batch)) => {
                    select_rows.extend(batch);
                }
                ExecutionEvent::ScriptCompleted {
                    total_statements, ..
                } => {
                    assert_eq!(total_statements, 3);
                    script_completed = true;
                }
                _ => {}
            }
        }

        assert_eq!(statements_started, 3);
        assert!(script_completed);
        assert_eq!(select_rows.len(), 2);
        assert_eq!(select_rows[0][1], DbValue::Text("alpha".into()));
        assert_eq!(select_rows[1][1], DbValue::Text("beta".into()));

        let history = core.list_history(10).expect("list history");
        assert_eq!(history.len(), 3);
        assert!(history.iter().all(|h| h.success));

        core.shutdown().await;
        assert!(core.session_handle(session).is_err());
    }

    #[tokio::test]
    async fn resolve_saved_profile_by_name_case_insensitive() {
        let core = DbmngCore::open_in_memory().expect("in-memory core");
        let cfg = ConnectionConfig::new(
            "Local Dev",
            DatabaseEngine::Sqlite,
            "",
            0,
            "",
            Some(":memory:".to_string()),
        );
        core.save_connection(&cfg, None).expect("save");

        let resolved = core
            .resolve_connection(ConnectionRef::parse("local dev"))
            .expect("resolve by name");
        assert_eq!(resolved.id, cfg.id);
    }

    #[tokio::test]
    async fn read_only_mode_blocks_writes_and_allows_selects() {
        let core = DbmngCore::open_in_memory().expect("in-memory core");
        let session = core
            .open_session(ConnectionRef::parse(":memory:"), None)
            .await
            .expect("open sqlite :memory:");

        let ro = ExecutionOptions {
            query: QueryOptions::default(),
            read_only: true,
        };

        assert!(
            core.execute_sql_with_options(session, "SELECT 1", ro.clone())
                .await
                .is_ok()
        );

        let err = core
            .execute_sql_with_options(session, "CREATE TABLE nope (id INT)", ro)
            .await
            .err()
            .expect("should block DDL in read-only mode");
        assert!(matches!(err, CoreError::ReadOnlyViolation(_)));
    }

    #[tokio::test]
    async fn catalog_and_file_runner_work_end_to_end() {
        let core = DbmngCore::open_in_memory().expect("in-memory core");
        let session = core
            .open_session(ConnectionRef::parse(":memory:"), None)
            .await
            .expect("open sqlite :memory:");

        let sql_path = std::env::temp_dir().join(format!("dbmng-test-{}.sql", Uuid::new_v4()));
        std::fs::write(
            &sql_path,
            "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL);\n\
             INSERT INTO users VALUES (1, 'a@example.com');\n",
        )
        .expect("write temp sql");

        let mut stream = core
            .execute_file(session, &sql_path, ExecutionOptions::default(), true)
            .await
            .expect("execute file");
        while let Some(_ev) = stream.events.recv().await {}
        let _ = std::fs::remove_file(&sql_path);

        let tables = core
            .list_tables(session, "main", "main", true)
            .await
            .expect("list tables");
        assert!(tables.iter().any(|t| t.name == "users"));

        let details = core
            .table_details(session, "main", "main", "users", false)
            .await
            .expect("table details");
        assert_eq!(details.columns.len(), 2);
        assert!(details.columns[0].is_primary_key);

        core.shutdown().await;
    }

    #[tokio::test]
    async fn headless_sqlite_create_trigger_executes_and_fires() {
        let core = DbmngCore::open_in_memory().expect("in-memory core");
        let session = core
            .open_session(ConnectionRef::parse(":memory:"), None)
            .await
            .expect("open sqlite :memory:");

        let script = r#"
            CREATE TABLE orders (id INTEGER PRIMARY KEY, amount INTEGER);
            CREATE TABLE audit (order_id INTEGER, bucket TEXT);
            CREATE TRIGGER trg_orders_insert
            AFTER INSERT ON orders
            BEGIN
                INSERT INTO audit (order_id, bucket)
                VALUES (NEW.id, CASE WHEN NEW.amount >= 100 THEN 'large' ELSE 'small' END);
                SELECT CASE WHEN NEW.amount > 0 THEN 1 ELSE 0 END;
            END;
            INSERT INTO orders (id, amount) VALUES (7, 150);
            SELECT order_id, bucket FROM audit;
        "#;

        let mut stream = core
            .execute_sql(session, script, QueryOptions::default())
            .await
            .expect("execute trigger script");

        let mut audit_rows = Vec::new();
        let mut errors = Vec::new();
        let mut total_statements = 0usize;

        while let Some(ev) = stream.events.recv().await {
            match ev {
                ExecutionEvent::Query(QueryEvent::RowsBatch(batch)) => {
                    audit_rows.extend(batch);
                }
                ExecutionEvent::Query(QueryEvent::Error(err)) => {
                    errors.push(err.to_string());
                }
                ExecutionEvent::ScriptCompleted {
                    total_statements: count,
                    ..
                } => {
                    total_statements = count;
                }
                _ => {}
            }
        }

        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        assert_eq!(total_statements, 5);
        assert_eq!(audit_rows.len(), 1);
        assert_eq!(audit_rows[0][0], DbValue::Int64(7));
        assert_eq!(audit_rows[0][1], DbValue::Text("large".into()));

        core.shutdown().await;
    }

    #[tokio::test]
    async fn headless_sqlite_transactional_statements_commit_and_rollback() {
        let core = DbmngCore::open_in_memory().expect("in-memory core");
        let session = core
            .open_session(ConnectionRef::parse(":memory:"), None)
            .await
            .expect("open sqlite :memory:");

        let mut setup = core
            .execute_sql(
                session,
                "CREATE TABLE accounts (id INTEGER PRIMARY KEY, name TEXT UNIQUE NOT NULL, balance INTEGER NOT NULL);
                 INSERT INTO accounts VALUES (1, 'alice', 100), (2, 'bob', 50);",
                QueryOptions::default(),
            )
            .await
            .expect("setup");
        while setup.events.recv().await.is_some() {}

        // 1. Valid batch commits atomically.
        let mut ok_stream = core
            .execute_statements_transactional(
                session,
                vec![
                    "UPDATE accounts SET balance = 80 WHERE id = 1;".to_string(),
                    "INSERT INTO accounts VALUES (3, 'carol', 20);".to_string(),
                    "DELETE FROM accounts WHERE id = 2;".to_string(),
                ],
                ExecutionOptions::default(),
            )
            .await
            .expect("tx commit");
        let mut ok_errors = Vec::new();
        while let Some(ev) = ok_stream.events.recv().await {
            if let ExecutionEvent::Query(QueryEvent::Error(e)) = ev {
                ok_errors.push(e.to_string());
            }
        }
        assert!(ok_errors.is_empty(), "unexpected errors: {ok_errors:?}");

        // 2. Failing batch (duplicate UNIQUE name) rolls back statement #1.
        let mut fail_stream = core
            .execute_statements_transactional(
                session,
                vec![
                    "UPDATE accounts SET balance = 999 WHERE id = 1;".to_string(),
                    "INSERT INTO accounts VALUES (4, 'alice', 10);".to_string(),
                ],
                ExecutionOptions::default(),
            )
            .await
            .expect("tx rollback");
        let mut saw_error = false;
        while let Some(ev) = fail_stream.events.recv().await {
            if matches!(ev, ExecutionEvent::Query(QueryEvent::Error(_))) {
                saw_error = true;
            }
        }
        assert!(saw_error, "expected UNIQUE constraint error");

        let mut verify = core
            .execute_sql(
                session,
                "SELECT id, name, balance FROM accounts ORDER BY id;",
                QueryOptions::default(),
            )
            .await
            .expect("verify");
        let mut rows = Vec::new();
        while let Some(ev) = verify.events.recv().await {
            if let ExecutionEvent::Query(QueryEvent::RowsBatch(batch)) = ev {
                rows.extend(batch);
            }
        }
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0], DbValue::Int64(1));
        assert_eq!(rows[0][2], DbValue::Int64(80));
        assert_eq!(rows[1][0], DbValue::Int64(3));

        core.shutdown().await;
    }
}
