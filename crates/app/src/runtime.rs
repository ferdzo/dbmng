use std::sync::Arc;
use std::time::Duration;

use dbmng_core::DbmngCore;
use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseSession, DbResult, ProviderRegistry,
};
use tokio::runtime::{Builder, Runtime};

/// Dedicated multi-threaded Tokio runtime bridging GPUI with the headless `DbmngCore`.
pub struct AppRuntime {
    pub rt: Runtime,
    pub core: Arc<DbmngCore>,
    pub registry: Arc<ProviderRegistry>,
}

impl AppRuntime {
    pub fn new(core: Arc<DbmngCore>) -> anyhow::Result<Self> {
        let rt = Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("dbmng-tokio")
            .enable_all()
            .build()?;

        let registry = Arc::clone(core.registry());
        Ok(Self { rt, core, registry })
    }

    pub fn spawn_test_connection(
        &self,
        config: ConnectionConfig,
        credentials: ConnectionCredentials,
    ) -> tokio::sync::oneshot::Receiver<DbResult<(String, Vec<String>)>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let core = Arc::clone(&self.core);
        self.rt.spawn(async move {
            let res = core.test_connection(&config, &credentials).await;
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
        let core = Arc::clone(&self.core);
        self.rt.spawn(async move {
            let res = core.connect_raw(&config, &credentials).await;
            let _ = tx.send(res);
        });
        rx
    }

    pub fn shutdown(&self) {
        let core = Arc::clone(&self.core);
        self.rt.block_on(async move {
            let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;
        });
    }
}
