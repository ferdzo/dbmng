//! Native MariaDB database provider reusing the MySQL wire-protocol implementation
//! with MariaDB-specific capabilities (`RETURNING` support) and provider metadata.

use std::sync::Arc;

use async_trait::async_trait;
use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine,
    DatabaseProvider, DatabaseSession, DbResult, DelegatingSession, ProviderDescriptor,
};
use dbmng_mysql::MySqlProvider;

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
        Ok(Arc::new(DelegatingSession::new(
            DatabaseEngine::MariaDb,
            DatabaseCapabilities::mariadb(),
            inner,
        )))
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
