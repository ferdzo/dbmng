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
        DatabaseEngine::TiDb.descriptor()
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
    use tokio::net::TcpListener;

    #[test]
    fn tidb_descriptor_and_capabilities() {
        let provider = TiDbProvider::new();
        assert_eq!(provider.engine(), DatabaseEngine::TiDb);
        let desc = provider.descriptor();
        assert_eq!(desc.display_name, "TiDB");
        assert_eq!(desc.default_port, 4000);
        assert_eq!(desc.default_username, "root");
        assert!(!desc.is_file_based);
        assert!(!desc.capabilities.supports_returning);
        assert!(desc.capabilities.supports_transactions);
        assert_eq!(desc.capabilities.identifier_quote, '`');
    }

    #[tokio::test]
    async fn connect_and_test_return_error_on_closed_port() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let mut cfg = ConnectionConfig::new(
            "Closed TiDB",
            DatabaseEngine::TiDb,
            "127.0.0.1",
            port,
            "root",
            None,
        );
        cfg.connect_timeout_secs = 2;

        let provider = TiDbProvider::new();
        assert!(
            provider
                .test_connection(&cfg, &ConnectionCredentials::default())
                .await
                .is_err()
        );
        assert!(
            provider
                .connect(&cfg, &ConnectionCredentials::default())
                .await
                .is_err()
        );
    }
}
