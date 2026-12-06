use std::sync::Arc;

use dbmng_clickhouse::ClickHouseProvider;
use dbmng_cockroachdb::CockroachDbProvider;
use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseSession, DbResult, ProviderRegistry,
};
use dbmng_mariadb::MariaDbProvider;
use dbmng_mssql::MssqlProvider;
use dbmng_mysql::MySqlProvider;
use dbmng_postgres::PostgresProvider;
use dbmng_sqlite::SqliteProvider;
use dbmng_tidb::TiDbProvider;
use tokio::runtime::{Builder, Runtime};

/// Dedicated multi-threaded Tokio runtime for all non-blocking database I/O.
pub struct AppRuntime {
    pub rt: Runtime,
    pub registry: Arc<ProviderRegistry>,
}

impl AppRuntime {
    pub fn new() -> anyhow::Result<Self> {
        let rt = Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("dbmng-tokio")
            .enable_all()
            .build()?;

        let mut registry = ProviderRegistry::new();
        registry.register(Arc::new(PostgresProvider::new()));
        registry.register(Arc::new(MySqlProvider::new()));
        registry.register(Arc::new(MariaDbProvider::new()));
        registry.register(Arc::new(SqliteProvider::new()));
        registry.register(Arc::new(CockroachDbProvider::new()));
        registry.register(Arc::new(TiDbProvider::new()));
        registry.register(Arc::new(ClickHouseProvider::new()));
        registry.register(Arc::new(MssqlProvider::new()));

        Ok(Self {
            rt,
            registry: Arc::new(registry),
        })
    }

    pub fn spawn_test_connection(
        &self,
        config: ConnectionConfig,
        credentials: ConnectionCredentials,
    ) -> tokio::sync::oneshot::Receiver<DbResult<(String, Vec<String>)>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let registry = Arc::clone(&self.registry);
        self.rt.spawn(async move {
            let res = match registry.get(config.engine) {
                Ok(provider) => match provider.connect(&config, &credentials).await {
                    Ok(session) => {
                        let version = session
                            .session_info()
                            .await
                            .ok()
                            .map(|info| info.server_version)
                            .unwrap_or_else(|| "Connected".to_string());
                        let databases = session
                            .list_databases()
                            .await
                            .unwrap_or_default()
                            .into_iter()
                            .map(|d| d.name)
                            .collect();
                        let _ = session.close().await;
                        Ok((version, databases))
                    }
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            };
            let _ = tx.send(res);
        });
        rx
    }

    pub fn spawn_connect(
        &self,
        config: ConnectionConfig,
        credentials: ConnectionCredentials,
    ) -> tokio::sync::oneshot::Receiver<DbResult<Arc<dyn DatabaseSession>>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let registry = Arc::clone(&self.registry);
        self.rt.spawn(async move {
            let res = match registry.get(config.engine) {
                Ok(provider) => provider.connect(&config, &credentials).await,
                Err(e) => Err(e),
            };
            let _ = tx.send(res);
        });
        rx
    }
}
