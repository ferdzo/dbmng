//! Native MariaDB database provider reusing the MySQL wire-protocol implementation
//! with MariaDB-specific capabilities (`RETURNING` support) and provider metadata.

use std::sync::Arc;

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine,
    DatabaseInfo, DatabaseProvider, DatabaseSession, DbResult, NamespaceInfo, ProviderDescriptor,
    QueryExecutionHandle, QueryOptions, RoutineInfo, SessionInfo, TableDetails, TableInfo,
};
use dbmng_mysql::MySqlProvider;

/// Persistent MariaDB session wrapping the underlying MySQL-protocol session with
/// MariaDB engine identity and capabilities.
pub struct MariaDbSession {
    inner: Arc<dyn DatabaseSession>,
}

#[async_trait]
impl CatalogProvider for MariaDbSession {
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
impl DatabaseSession for MariaDbSession {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::MariaDb
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::mariadb()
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

/// MariaDB database provider.
#[derive(Debug, Default)]
pub struct MariaDbProvider {
    inner: MySqlProvider,
}

impl MariaDbProvider {
    pub fn new() -> Self {
        Self {
            inner: MySqlProvider::new(),
        }
    }
}

#[async_trait]
impl DatabaseProvider for MariaDbProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::MariaDb
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            engine: DatabaseEngine::MariaDb,
            display_name: "MariaDB",
            description: "Relational database",
            aliases: &["mariadb", "maria", "mysql"],
            icon_asset: "engines/mariadb.svg",
            brand_color_hex: 0xC0765A,
            default_port: 3306,
            default_username: "root",
            is_file_based: false,
            capabilities: DatabaseCapabilities::mariadb(),
        }
    }

    async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<String> {
        self.inner.test_connection(config, credentials).await
    }

    async fn connect(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        let inner = self.inner.connect(config, credentials).await?;
        Ok(Arc::new(MariaDbSession { inner }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mariadb_descriptor_and_capabilities() {
        let provider = MariaDbProvider::new();
        assert_eq!(provider.engine(), DatabaseEngine::MariaDb);
        let desc = provider.descriptor();
        assert_eq!(desc.display_name, "MariaDB");
        assert_eq!(desc.default_port, 3306);
        assert!(!desc.is_file_based);
        assert!(desc.capabilities.supports_returning);
        assert_eq!(desc.capabilities.identifier_quote, '`');
    }
}
