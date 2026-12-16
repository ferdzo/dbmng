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
