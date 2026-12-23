use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::mpsc;

use crate::{
    ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine, DatabaseInfo,
    DbError, DbResult, NamespaceInfo, QueryEvent, RoutineInfo, SessionInfo, TableDetails,
    TableInfo,
};

/// Handle for cancelling an in-flight query.
#[async_trait]
pub trait QueryCanceller: Send + Sync {
    async fn cancel(&self) -> DbResult<()>;
}

/// Handle returned by `DatabaseSession::execute_query` for consuming streaming results
/// with bounded channel backpressure and optional cancellation.
pub struct QueryExecutionHandle {
    pub events: mpsc::Receiver<QueryEvent>,
    pub canceller: Option<Arc<dyn QueryCanceller>>,
}

/// Options controlling query execution and streaming backpressure.
#[derive(Debug, Clone)]
pub struct QueryOptions {
    /// Bounded channel buffer capacity (number of batches in flight).
    pub channel_capacity: usize,
    /// Number of rows grouped into each `QueryEvent::RowsBatch`.
    pub batch_size: usize,
    /// Optional hard limit on rows streamed by the provider.
    pub max_rows: Option<usize>,
}

impl Default for QueryOptions {
    fn default() -> Self {
        Self {
            channel_capacity: 64,
            batch_size: 256,
            max_rows: None,
        }
    }
}

/// Metadata introspection interface implemented per database session.
#[async_trait]
pub trait CatalogProvider: Send + Sync {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>>;
    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>>;
    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>>;
    async fn list_routines(&self, database: &str, namespace: &str) -> DbResult<Vec<RoutineInfo>>;
    async fn get_table_details(
        &self,
        database: &str,
        namespace: &str,
        table: &str,
    ) -> DbResult<TableDetails>;
}

/// A live, persistent database session supporting streaming queries, transactions,
/// cancellation, and lazy catalog introspection.
#[async_trait]
pub trait DatabaseSession: CatalogProvider + Send + Sync {
    fn engine(&self) -> DatabaseEngine;
    fn capabilities(&self) -> DatabaseCapabilities;
    async fn session_info(&self) -> DbResult<SessionInfo>;
    async fn ping(&self) -> DbResult<()>;

    /// Execute SQL and stream rows incrementally via a bounded channel.
    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle>;

    /// Transaction helpers.
    async fn begin_transaction(&self) -> DbResult<()>;
    async fn commit_transaction(&self) -> DbResult<()>;
    async fn rollback_transaction(&self) -> DbResult<()>;

    /// Switch the active schema or database namespace for this session.
    async fn switch_namespace(&self, namespace: &str) -> DbResult<()>;

    /// Close the session cleanly.
    async fn close(&self) -> DbResult<()>;
}

/// Static metadata describing a registered database provider for UI pickers,
/// connection form defaults, icons, and search.
#[derive(Debug, Clone)]
pub struct ProviderDescriptor {
    pub engine: DatabaseEngine,
    pub display_name: &'static str,
    pub description: &'static str,
    pub aliases: &'static [&'static str],
    pub icon_asset: &'static str,
    pub brand_color_hex: u32,
    pub default_port: u16,
    pub default_username: &'static str,
    pub is_file_based: bool,
    pub capabilities: DatabaseCapabilities,
}

/// Factory for creating and testing connections for a specific database engine.
#[async_trait]
pub trait DatabaseProvider: Send + Sync {
    fn engine(&self) -> DatabaseEngine;
    fn descriptor(&self) -> ProviderDescriptor;

    fn capabilities(&self) -> DatabaseCapabilities {
        self.descriptor().capabilities
    }

    async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<String>;

    async fn connect(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>>;
}

/// Registry decoupling the application from concrete database provider crates.
#[derive(Default)]
pub struct ProviderRegistry {
    order: Vec<DatabaseEngine>,
    providers: HashMap<DatabaseEngine, Arc<dyn DatabaseProvider>>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, provider: Arc<dyn DatabaseProvider>) {
        let engine = provider.engine();
        if !self.providers.contains_key(&engine) {
            self.order.push(engine);
        }
        self.providers.insert(engine, provider);
    }

    pub fn get(&self, engine: DatabaseEngine) -> DbResult<Arc<dyn DatabaseProvider>> {
        self.providers
            .get(&engine)
            .cloned()
            .ok_or_else(|| DbError::Unsupported(format!("No provider registered for {engine}")))
    }

    pub fn descriptor(&self, engine: DatabaseEngine) -> Option<ProviderDescriptor> {
        self.providers.get(&engine).map(|p| p.descriptor())
    }

    pub fn descriptors(&self) -> Vec<ProviderDescriptor> {
        self.order
            .iter()
            .filter_map(|engine| self.providers.get(engine).map(|p| p.descriptor()))
            .collect()
    }

    pub fn supported_engines(&self) -> Vec<DatabaseEngine> {
        self.order.clone()
    }
}

/// Generic session wrapper that delegates all operations to an inner `DatabaseSession`
/// while overriding the reported `DatabaseEngine` and `DatabaseCapabilities`.
pub struct DelegatingSession {
    engine: DatabaseEngine,
    capabilities: DatabaseCapabilities,
    inner: Arc<dyn DatabaseSession>,
}

impl DelegatingSession {
    pub fn new(
        engine: DatabaseEngine,
        capabilities: DatabaseCapabilities,
        inner: Arc<dyn DatabaseSession>,
    ) -> Self {
        Self {
            engine,
            capabilities,
            inner,
        }
    }
}

#[async_trait]
impl CatalogProvider for DelegatingSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        self.inner.list_databases().await
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        self.inner.list_namespaces(database).await
    }

    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        self.inner.list_tables(database, namespace).await
    }

    async fn list_routines(&self, database: &str, namespace: &str) -> DbResult<Vec<RoutineInfo>> {
        self.inner.list_routines(database, namespace).await
    }

    async fn get_table_details(
        &self,
        database: &str,
        namespace: &str,
        table: &str,
    ) -> DbResult<TableDetails> {
        self.inner
            .get_table_details(database, namespace, table)
            .await
    }
}

#[async_trait]
impl DatabaseSession for DelegatingSession {
    fn engine(&self) -> DatabaseEngine {
        self.engine
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        self.capabilities.clone()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        self.inner.session_info().await
    }

    async fn ping(&self) -> DbResult<()> {
        self.inner.ping().await
    }

    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle> {
        self.inner.execute_query(sql, options).await
    }

    async fn begin_transaction(&self) -> DbResult<()> {
        self.inner.begin_transaction().await
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        self.inner.commit_transaction().await
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        self.inner.rollback_transaction().await
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        self.inner.switch_namespace(namespace).await
    }

    async fn close(&self) -> DbResult<()> {
        self.inner.close().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MockSession {
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl MockSession {
        fn new() -> (Self, Arc<Mutex<Vec<String>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    calls: Arc::clone(&calls),
                },
                calls,
            )
        }

        fn record(&self, name: &str) {
            self.calls.lock().unwrap().push(name.to_string());
        }
    }

    #[async_trait]
    impl CatalogProvider for MockSession {
        async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
            self.record("list_databases");
            Ok(vec![])
        }

        async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
            self.record(&format!("list_namespaces:{database}"));
            Ok(vec![])
        }

        async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
            self.record(&format!("list_tables:{database}.{namespace}"));
            Ok(vec![])
        }

        async fn list_routines(
            &self,
            database: &str,
            namespace: &str,
        ) -> DbResult<Vec<RoutineInfo>> {
            self.record(&format!("list_routines:{database}.{namespace}"));
            Ok(vec![])
        }

        async fn get_table_details(
            &self,
            database: &str,
            namespace: &str,
            table: &str,
        ) -> DbResult<TableDetails> {
            self.record(&format!("get_table_details:{database}.{namespace}.{table}"));
            Ok(TableDetails::default())
        }
    }

    #[async_trait]
    impl DatabaseSession for MockSession {
        fn engine(&self) -> DatabaseEngine {
            DatabaseEngine::Postgres
        }

        fn capabilities(&self) -> DatabaseCapabilities {
            DatabaseCapabilities::postgres()
        }

        async fn session_info(&self) -> DbResult<SessionInfo> {
            self.record("session_info");
            Ok(SessionInfo {
                server_version: "mock".into(),
                current_database: None,
                current_namespace: None,
                transaction_state: crate::TransactionState::Idle,
                backend_pid: None,
            })
        }

        async fn ping(&self) -> DbResult<()> {
            self.record("ping");
            Ok(())
        }

        async fn execute_query(
            &self,
            sql: &str,
            _options: QueryOptions,
        ) -> DbResult<QueryExecutionHandle> {
            self.record(&format!("execute_query:{sql}"));
            let (_tx, rx) = mpsc::channel(1);
            Ok(QueryExecutionHandle {
                events: rx,
                canceller: None,
            })
        }

        async fn begin_transaction(&self) -> DbResult<()> {
            self.record("begin_transaction");
            Ok(())
        }

        async fn commit_transaction(&self) -> DbResult<()> {
            self.record("commit_transaction");
            Ok(())
        }

        async fn rollback_transaction(&self) -> DbResult<()> {
            self.record("rollback_transaction");
            Ok(())
        }

        async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
            self.record(&format!("switch_namespace:{namespace}"));
            Ok(())
        }

        async fn close(&self) -> DbResult<()> {
            self.record("close");
            Ok(())
        }
    }

    struct StubProvider(DatabaseEngine);

    #[async_trait]
    impl DatabaseProvider for StubProvider {
        fn engine(&self) -> DatabaseEngine {
            self.0
        }

        fn descriptor(&self) -> ProviderDescriptor {
            self.0.descriptor()
        }

        async fn test_connection(
            &self,
            _config: &ConnectionConfig,
            _credentials: &ConnectionCredentials,
        ) -> DbResult<String> {
            Ok("ok".into())
        }

        async fn connect(
            &self,
            _config: &ConnectionConfig,
            _credentials: &ConnectionCredentials,
        ) -> DbResult<Arc<dyn DatabaseSession>> {
            let (s, _) = MockSession::new();
            Ok(Arc::new(s))
        }
    }

    #[tokio::test]
    async fn delegating_session_overrides_metadata_and_forwards_all_calls() {
        let (mock, calls) = MockSession::new();
        let delegating = DelegatingSession::new(
            DatabaseEngine::CockroachDb,
            DatabaseCapabilities::cockroachdb(),
            Arc::new(mock),
        );

        assert_eq!(delegating.engine(), DatabaseEngine::CockroachDb);
        assert_eq!(
            delegating.capabilities(),
            DatabaseCapabilities::cockroachdb()
        );

        delegating.list_databases().await.unwrap();
        delegating.list_namespaces("db").await.unwrap();
        delegating.list_tables("db", "ns").await.unwrap();
        delegating.list_routines("db", "ns").await.unwrap();
        delegating.get_table_details("db", "ns", "t").await.unwrap();
        delegating.session_info().await.unwrap();
        delegating.ping().await.unwrap();
        delegating
            .execute_query("SELECT 1", QueryOptions::default())
            .await
            .unwrap();
        delegating.begin_transaction().await.unwrap();
        delegating.commit_transaction().await.unwrap();
        delegating.rollback_transaction().await.unwrap();
        delegating.switch_namespace("alt").await.unwrap();
        delegating.close().await.unwrap();

        let recorded = calls.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![
                "list_databases",
                "list_namespaces:db",
                "list_tables:db.ns",
                "list_routines:db.ns",
                "get_table_details:db.ns.t",
                "session_info",
                "ping",
                "execute_query:SELECT 1",
                "begin_transaction",
                "commit_transaction",
                "rollback_transaction",
                "switch_namespace:alt",
                "close",
            ]
        );
    }

    #[test]
    fn provider_registry_preserves_order_and_resolves_engines() {
        let mut reg = ProviderRegistry::new();
        reg.register(Arc::new(StubProvider(DatabaseEngine::Sqlite)));
        reg.register(Arc::new(StubProvider(DatabaseEngine::Postgres)));
        // Re-registering does not duplicate in order list.
        reg.register(Arc::new(StubProvider(DatabaseEngine::Sqlite)));

        assert_eq!(
            reg.supported_engines(),
            vec![DatabaseEngine::Sqlite, DatabaseEngine::Postgres]
        );
        assert!(reg.get(DatabaseEngine::Sqlite).is_ok());
        assert!(reg.get(DatabaseEngine::Postgres).is_ok());
        assert!(matches!(
            reg.get(DatabaseEngine::Oracle),
            Err(DbError::Unsupported(_))
        ));
    }
}
