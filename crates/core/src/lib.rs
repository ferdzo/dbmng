//! Headless application core for dbmng.
//!
//! Owns provider registration, profile/credential resolution, live sessions,
//! query execution with bounded streaming backpressure, cancellation, history
//! recording, and graceful shutdown. Zero UI/GPUI dependencies.

mod execution;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use dbmng_clickhouse::ClickHouseProvider;
use dbmng_cockroachdb::CockroachDbProvider;
use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseEngine, DatabaseSession, DbError, DbResult,
    ProviderDescriptor, ProviderRegistry, QueryCanceller, QueryOptions, SessionInfo,
};
use dbmng_mariadb::MariaDbProvider;
use dbmng_mssql::MssqlProvider;
use dbmng_mysql::MySqlProvider;
use dbmng_postgres::PostgresProvider;
use dbmng_sqlite::SqliteProvider;
use dbmng_storage::{
    default_data_dir, CredentialStore, LocalStore, QueryHistoryEntry, SavedQuery, StorageError,
};
use dbmng_tidb::TiDbProvider;
use thiserror::Error;
use uuid::Uuid;

pub use execution::{ExecutionEvent, ExecutionStream};

pub type SessionId = Uuid;
pub type ExecutionId = Uuid;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("Database error: {0}")]
    Database(#[from] DbError),
    #[error("Storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("Connection not found: {0}")]
    ConnectionNotFound(String),
    #[error("Ambiguous connection name '{0}' matches multiple profiles; specify its UUID instead")]
    AmbiguousConnection(String),
    #[error("Session not found: {0}")]
    SessionNotFound(SessionId),
    #[error("Invalid SQL or empty input: {0}")]
    InvalidInput(String),
}

pub type CoreResult<T> = Result<T, CoreError>;

/// Reference to a saved profile or an ad-hoc SQLite target.
#[derive(Debug, Clone)]
pub enum ConnectionRef<'a> {
    Id(Uuid),
    Name(&'a str),
    SqlitePath(&'a str),
}

impl<'a> ConnectionRef<'a> {
    /// Parse a CLI-style connection target:
    /// - `:memory:` or a path ending in `.db`/`.sqlite`/`.sqlite3` or existing file -> `SqlitePath`
    /// - valid UUID -> `Id`
    /// - otherwise -> `Name`
    pub fn parse(raw: &'a str) -> Self {
        let trimmed = raw.trim();
        if trimmed == ":memory:"
            || trimmed.ends_with(".db")
            || trimmed.ends_with(".sqlite")
            || trimmed.ends_with(".sqlite3")
            || trimmed.contains('/')
            || trimmed.contains('\\')
        {
            return Self::SqlitePath(trimmed);
        }
        if let Ok(id) = Uuid::parse_str(trimmed) {
            return Self::Id(id);
        }
        Self::Name(trimmed)
    }
}

pub(crate) struct ManagedSession {
    pub config: ConnectionConfig,
    pub session: Arc<dyn DatabaseSession>,
}

pub(crate) struct ActiveExecution {
    pub cancel_flag: Arc<std::sync::atomic::AtomicBool>,
    pub canceller: Arc<Mutex<Option<Arc<dyn QueryCanceller>>>>,
}

/// Shared headless application core used by desktop UI, CLI, and MCP.
pub struct DbmngCore {
    registry: Arc<ProviderRegistry>,
    store: Arc<Mutex<LocalStore>>,
    credentials: Arc<CredentialStore>,
    sessions: Arc<RwLock<HashMap<SessionId, Arc<ManagedSession>>>>,
    active_executions: Arc<Mutex<HashMap<ExecutionId, Arc<ActiveExecution>>>>,
}

impl DbmngCore {
    /// Open using the default OS data directory (`~/.local/share/dbmng`).
    pub fn open_default() -> CoreResult<Self> {
        let data_dir = default_data_dir();
        Self::open(data_dir)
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
        let tmp_creds = std::env::temp_dir().join(format!("dbmng-test-creds-{}.json", Uuid::new_v4()));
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

    // --- Providers & Profiles ---

    pub fn providers(&self) -> Vec<ProviderDescriptor> {
        self.registry.descriptors()
    }

    pub fn list_connections(&self) -> CoreResult<Vec<ConnectionConfig>> {
        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.list_connections()?)
    }

    pub fn resolve_connection(&self, target: ConnectionRef<'_>) -> CoreResult<ConnectionConfig> {
        match target {
            ConnectionRef::SqlitePath(path) => {
                let name = if path == ":memory:" {
                    "SQLite :memory:".to_string()
                } else {
                    Path::new(path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(path)
                        .to_string()
                };
                Ok(ConnectionConfig::new(
                    name,
                    DatabaseEngine::Sqlite,
                    "",
                    0,
                    "",
                    Some(path.to_string()),
                ))
            }
            ConnectionRef::Id(id) => {
                let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .get_connection(id)?
                    .ok_or_else(|| CoreError::ConnectionNotFound(id.to_string()))
            }
            ConnectionRef::Name(name) => {
                let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
                let matches = guard.find_connections_by_name(name)?;
                match matches.len() {
                    0 => Err(CoreError::ConnectionNotFound(name.to_string())),
                    1 => Ok(matches.into_iter().next().unwrap()),
                    _ => Err(CoreError::AmbiguousConnection(name.to_string())),
                }
            }
        }
    }

    pub fn save_connection(
        &self,
        config: &ConnectionConfig,
        password: Option<&str>,
    ) -> CoreResult<()> {
        {
            let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
            guard.save_connection(config)?;
        }
        if let Some(pwd) = password {
            self.credentials
                .set_password(&config.credential_key(), pwd)?;
        }
        Ok(())
    }

    pub fn delete_connection(&self, id: Uuid) -> CoreResult<()> {
        let key = format!("dbmng:conn:{id}");
        {
            let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
            guard.delete_connection(id)?;
        }
        let _ = self.credentials.delete_password(&key);
        Ok(())
    }

    pub fn resolve_credentials(&self, config: &ConnectionConfig) -> ConnectionCredentials {
        let password = self
            .credentials
            .get_password(&config.credential_key())
            .ok()
            .flatten();
        ConnectionCredentials { password }
    }

    /// Test a connection and return `(server_version, discovered_databases)`.
    pub async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<(String, Vec<String>)> {
        let provider = self.registry.get(config.engine)?;
        let session = provider.connect(config, credentials).await?;
        let version = session
            .session_info()
            .await
            .ok()
            .map(|info| info.server_version)
            .unwrap_or_else(|| "Connected".to_string());
        let databases = session
            .list_databases()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|d| d.name)
            .collect();
        let _ = session.close().await;
        Ok((version, databases))
    }

    // --- Sessions ---

    /// Open a live database session from a profile ref or ad-hoc SQLite target.
    pub async fn open_session(
        &self,
        target: ConnectionRef<'_>,
        database_override: Option<&str>,
    ) -> CoreResult<SessionId> {
        let mut config = self.resolve_connection(target)?;
        if let Some(db) = database_override
            && !db.is_empty()
        {
            config.database = Some(db.to_string());
        }
        let creds = self.resolve_credentials(&config);
        self.open_session_with_config(config, creds).await
    }

    /// Open a live database session with an explicit config and credentials.
    pub async fn open_session_with_config(
        &self,
        config: ConnectionConfig,
        credentials: ConnectionCredentials,
    ) -> CoreResult<SessionId> {
        let provider = self.registry.get(config.engine)?;
        let session = provider.connect(&config, &credentials).await?;
        let session_id = Uuid::new_v4();
        let managed = Arc::new(ManagedSession { config, session });
        let mut map = self.sessions.write().unwrap_or_else(|e| e.into_inner());
        map.insert(session_id, managed);
        Ok(session_id)
    }

    /// Connect directly and return the raw `Arc<dyn DatabaseSession>` (transition helper for desktop).
    pub async fn connect_raw(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        let provider = self.registry.get(config.engine)?;
        provider.connect(config, credentials).await
    }

    pub fn session_handle(&self, session_id: SessionId) -> CoreResult<Arc<dyn DatabaseSession>> {
        let map = self.sessions.read().unwrap_or_else(|e| e.into_inner());
        map.get(&session_id)
            .map(|m| Arc::clone(&m.session))
            .ok_or(CoreError::SessionNotFound(session_id))
    }

    pub async fn session_info(&self, session_id: SessionId) -> CoreResult<SessionInfo> {
        let session = self.session_handle(session_id)?;
        Ok(session.session_info().await?)
    }

    pub async fn switch_namespace(&self, session_id: SessionId, namespace: &str) -> CoreResult<()> {
        let session = self.session_handle(session_id)?;
        session.switch_namespace(namespace).await?;
        Ok(())
    }

    pub async fn close_session(&self, session_id: SessionId) -> CoreResult<()> {
        let managed = {
            let mut map = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            map.remove(&session_id)
        };
        if let Some(m) = managed {
            let _ = m.session.close().await;
        }
        Ok(())
    }

    // --- Execution & Cancellation ---

    /// Execute one or more SQL statements on `session_id`, streaming events with bounded
    /// backpressure. Automatically cancels the server-side query if the returned
    /// `ExecutionStream` is dropped early.
    pub async fn execute_sql(
        &self,
        session_id: SessionId,
        sql: &str,
        options: QueryOptions,
    ) -> CoreResult<ExecutionStream> {
        let managed = {
            let map = self.sessions.read().unwrap_or_else(|e| e.into_inner());
            map.get(&session_id)
                .cloned()
                .ok_or(CoreError::SessionNotFound(session_id))?
        };
        execution::spawn_sql_execution(
            managed,
            sql,
            options,
            Arc::clone(&self.store),
            Arc::clone(&self.active_executions),
        )
    }

    /// Cancel an in-flight execution by ID.
    pub async fn cancel(&self, execution_id: ExecutionId) -> CoreResult<()> {
        let entry = {
            let map = self
                .active_executions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.get(&execution_id).cloned()
        };
        if let Some(entry) = entry {
            entry
                .cancel_flag
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let canceller = entry
                .canceller
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(c) = canceller {
                let _ = c.cancel().await;
            }
        }
        Ok(())
    }

    // --- Saved Queries & History ---

    pub fn list_saved_queries(&self) -> CoreResult<Vec<SavedQuery>> {
        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.list_saved_queries()?)
    }

    pub fn list_history(&self, limit: usize) -> CoreResult<Vec<QueryHistoryEntry>> {
        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.list_history(limit)?)
    }

    /// Cancel all in-flight executions and close all live sessions cleanly.
    pub async fn shutdown(&self) {
        let exec_ids: Vec<ExecutionId> = {
            let map = self
                .active_executions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.keys().copied().collect()
        };
        for id in exec_ids {
            let _ = self.cancel(id).await;
        }

        let sessions: Vec<Arc<ManagedSession>> = {
            let mut map = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, s)| s).collect()
        };
        for managed in sessions {
            let _ = managed.session.close().await;
        }
    }
}

pub fn build_provider_registry() -> ProviderRegistry {
    let mut registry = ProviderRegistry::new();
    registry.register(Arc::new(PostgresProvider::new()));
    registry.register(Arc::new(MySqlProvider::new()));
    registry.register(Arc::new(MariaDbProvider::new()));
    registry.register(Arc::new(SqliteProvider::new()));
    registry.register(Arc::new(CockroachDbProvider::new()));
    registry.register(Arc::new(TiDbProvider::new()));
    registry.register(Arc::new(ClickHouseProvider::new()));
    registry.register(Arc::new(MssqlProvider::new()));
    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::{DbValue, QueryEvent};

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
}
