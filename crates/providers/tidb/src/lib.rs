//! Native TiDB provider reusing the MySQL wire-protocol implementation
//! with TiDB defaults (port 4000, `root` user) and capabilities.

use std::sync::Arc;

use async_trait::async_trait;
use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine,
    DatabaseProvider, DatabaseSession, DbResult, DelegatingSession, ProviderDescriptor,
};
use dbmng_mysql::MySqlProvider;

/// TiDB database provider.
#[derive(Debug, Default)]
pub struct TiDbProvider {
    inner: MySqlProvider,
}

impl TiDbProvider {
    pub fn new() -> Self {
        Self {
            inner: MySqlProvider::new(),
        }
    }
}

#[async_trait]
impl DatabaseProvider for TiDbProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::TiDb
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            engine: DatabaseEngine::TiDb,
            display_name: "TiDB",
            description: "Distributed HTAP SQL database",
            aliases: &["tidb", "pingcap"],
            icon_asset: "engines/tidb.svg",
            brand_color_hex: 0xE30C34,
            default_port: 4000,
            default_username: "root",
            is_file_based: false,
            capabilities: DatabaseCapabilities::tidb(),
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
            DatabaseEngine::TiDb,
            DatabaseCapabilities::tidb(),
            inner,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidb_descriptor_and_capabilities() {
        let provider = TiDbProvider::new();
        assert_eq!(provider.engine(), DatabaseEngine::TiDb);
        let desc = provider.descriptor();
        assert_eq!(desc.display_name, "TiDB");
        assert_eq!(desc.default_port, 4000);
        assert_eq!(desc.default_username, "root");
        assert!(!desc.is_file_based);
        assert!(desc.capabilities.supports_transactions);
        assert_eq!(desc.capabilities.identifier_quote, '`');
    }
}
