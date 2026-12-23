//! Native CockroachDB provider reusing the PostgreSQL wire-protocol implementation
//! with CockroachDB defaults (port 26257, `root` user, `defaultdb`) and metadata.

use std::sync::Arc;

use async_trait::async_trait;
use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine,
    DatabaseProvider, DatabaseSession, DbResult, DelegatingSession, ProviderDescriptor,
};
use dbmng_postgres::PostgresProvider;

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
        DatabaseEngine::CockroachDb.descriptor()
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
        Ok(Arc::new(DelegatingSession::new(
            DatabaseEngine::CockroachDb,
            DatabaseCapabilities::cockroachdb(),
            inner,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::TlsMode;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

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

    #[test]
    fn normalize_config_defaults_empty_database_to_defaultdb() {
        for db in [None, Some(""), Some("   ")] {
            let cfg = ConnectionConfig::new(
                "CRDB",
                DatabaseEngine::CockroachDb,
                "127.0.0.1",
                26257,
                "root",
                db.map(str::to_string),
            );
            assert_eq!(
                CockroachDbProvider::normalize_config(&cfg)
                    .database
                    .as_deref(),
                Some("defaultdb")
            );
        }

        let explicit = ConnectionConfig::new(
            "CRDB",
            DatabaseEngine::CockroachDb,
            "127.0.0.1",
            26257,
            "root",
            Some("analytics".into()),
        );
        assert_eq!(
            CockroachDbProvider::normalize_config(&explicit)
                .database
                .as_deref(),
            Some("analytics")
        );
    }

    #[tokio::test]
    async fn tls_require_rejects_server_declining_ssl() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = [0u8; 8];
            sock.read_exact(&mut req).await.unwrap();
            assert_eq!(req, [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]);
            sock.write_all(b"N").await.unwrap();
            let mut extra = [0u8; 1];
            let n = tokio::time::timeout(Duration::from_millis(250), sock.read(&mut extra))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(0);
            assert_eq!(n, 0, "must not fall back to plaintext after TLS refusal");
        });

        let mut cfg = ConnectionConfig::new(
            "TLS Mock CRDB",
            DatabaseEngine::CockroachDb,
            "127.0.0.1",
            addr.port(),
            "root",
            None,
        );
        cfg.tls.mode = TlsMode::Require;
        cfg.connect_timeout_secs = 2;

        let res = CockroachDbProvider::new()
            .connect(&cfg, &ConnectionCredentials::default())
            .await;
        assert!(res.is_err());
        server.await.unwrap();
    }
}
