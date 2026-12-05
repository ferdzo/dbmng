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
