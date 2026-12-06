//! Native CockroachDB provider reusing the PostgreSQL wire-protocol implementation
//! with CockroachDB defaults (port 26257, `root` user, `defaultdb`) and metadata.

use std::sync::Arc;

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine,
    DatabaseInfo, DatabaseProvider, DatabaseSession, DbResult, NamespaceInfo, ProviderDescriptor,
    QueryExecutionHandle, QueryOptions, RoutineInfo, SessionInfo, TableDetails, TableInfo,
};
use dbmng_postgres::PostgresProvider;

/// Persistent CockroachDB session wrapping the underlying PostgreSQL-protocol session.
pub struct CockroachDbSession {
    inner: Arc<dyn DatabaseSession>,
}

#[async_trait]
impl CatalogProvider for CockroachDbSession {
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
impl DatabaseSession for CockroachDbSession {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::CockroachDb
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::cockroachdb()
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

/// CockroachDB database provider.
#[derive(Debug, Default)]
pub struct CockroachDbProvider {
    inner: PostgresProvider,
}

impl CockroachDbProvider {
    pub fn new() -> Self {
        Self {
            inner: PostgresProvider::new(),
        }
    }

    fn normalize_config(config: &ConnectionConfig) -> ConnectionConfig {
        let mut cfg = config.clone();
        if cfg
            .database
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            cfg.database = Some("defaultdb".to_string());
        }
        cfg
    }
}

#[async_trait]
impl DatabaseProvider for CockroachDbProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::CockroachDb
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            engine: DatabaseEngine::CockroachDb,
            display_name: "CockroachDB",
            description: "Distributed SQL database",
            aliases: &["cockroachdb", "cockroach", "crdb"],
            icon_asset: "engines/cockroachdb.svg",
            brand_color_hex: 0x6933FF,
            default_port: 26257,
            default_username: "root",
            is_file_based: false,
            capabilities: DatabaseCapabilities::cockroachdb(),
        }
    }

    async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<String> {
        let cfg = Self::normalize_config(config);
        self.inner.test_connection(&cfg, credentials).await
    }

    async fn connect(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        let cfg = Self::normalize_config(config);
        let inner = self.inner.connect(&cfg, credentials).await?;
        Ok(Arc::new(CockroachDbSession { inner }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cockroachdb_descriptor_and_capabilities() {
        let provider = CockroachDbProvider::new();
        assert_eq!(provider.engine(), DatabaseEngine::CockroachDb);
        let desc = provider.descriptor();
        assert_eq!(desc.display_name, "CockroachDB");
        assert_eq!(desc.default_port, 26257);
        assert_eq!(desc.default_username, "root");
        assert!(!desc.is_file_based);
        assert!(desc.capabilities.supports_transactions);
        assert_eq!(desc.capabilities.identifier_quote, '"');
    }
}
