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
        DatabaseEngine::MariaDb.descriptor()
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
    use tokio::net::TcpListener;

    #[test]
    fn mariadb_descriptor_and_capabilities() {
        let provider = MariaDbProvider::new();
        assert_eq!(provider.engine(), DatabaseEngine::MariaDb);
        let desc = provider.descriptor();
        assert_eq!(desc.display_name, "MariaDB");
        assert_eq!(desc.default_port, 3306);
        assert!(!desc.is_file_based);
        assert!(desc.capabilities.supports_returning);
        assert!(desc.capabilities.supports_transactions);
        assert_eq!(desc.capabilities.identifier_quote, '`');
    }

    #[tokio::test]
    async fn connect_and_test_return_error_on_closed_port() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let mut cfg = ConnectionConfig::new(
            "Closed MariaDB",
            DatabaseEngine::MariaDb,
            "127.0.0.1",
            port,
            "root",
            None,
        );
        cfg.connect_timeout_secs = 2;

        let provider = MariaDbProvider::new();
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
