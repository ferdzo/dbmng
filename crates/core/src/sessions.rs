use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex as StdMutex, RwLock};

use dbmng_database::{
    CatalogCache, ConnectionConfig, ConnectionCredentials, DatabaseSession, MutexExt, RwLockExt,
    SessionInfo,
};
use uuid::Uuid;

use crate::ssh_tunnel::{open_ssh_tunnel, ActiveSshTunnel};
use crate::{ActiveExecution, ConnectionRef, CoreError, CoreResult, DbmngCore, SessionId};

pub(crate) struct ManagedSession {
    pub config: ConnectionConfig,
    pub session: Arc<dyn DatabaseSession>,
    pub catalog: RwLock<CatalogCache>,
    pub tunnel: StdMutex<Option<ActiveSshTunnel>>,
}

impl ManagedSession {
    pub(crate) async fn close(&self) {
        let _ = self.session.close().await;
        let tunnel = self.tunnel.lock_ignore_poison().take();
        if let Some(t) = tunnel {
            t.close().await;
        }
    }
}

impl DbmngCore {
    /// Open a live database session from a profile ref or ad-hoc SQLite target.
    pub async fn open_session(
        &self,
        target: ConnectionRef<'_>,
        database_override: Option<&str>,
    ) -> CoreResult<SessionId> {
        let mut config = self.resolve_connection(target)?;
        if let Some(db) = database_override
            && !db.is_empty()
        {
            config.database = Some(db.to_string());
        }
        let creds = self.resolve_credentials(&config);
        self.open_session_with_config(config, creds).await
    }

    /// Open a live database session with an explicit config and credentials.
    pub async fn open_session_with_config(
        &self,
        config: ConnectionConfig,
        credentials: ConnectionCredentials,
    ) -> CoreResult<SessionId> {
        let provider = self.registry.get(config.engine)?;
        let (effective_cfg, tunnel) =
            if let Some(ssh) = config.ssh_tunnel.as_ref().filter(|t| t.enabled && !config.engine.is_file_based()) {
                let active = open_ssh_tunnel(
                    ssh,
                    credentials.ssh_secret.as_deref(),
                    &config.host,
                    config.port,
                )
                .await?;
                let mut tunneled = config.clone();
                tunneled.host = "127.0.0.1".to_string();
                tunneled.port = active.local_port();
                (tunneled, Some(active))
            } else {
                (config.clone(), None)
            };

        let session = match provider.connect(&effective_cfg, &credentials).await {
            Ok(s) => s,
            Err(e) => {
                if let Some(t) = tunnel {
                    t.close().await;
                }
                return Err(e.into());
            }
        };
        let session_id = Uuid::new_v4();
        let namespace_model = session.capabilities().namespace_model;
        let managed = Arc::new(ManagedSession {
            config,
            session,
            catalog: RwLock::new(CatalogCache::new(namespace_model)),
            tunnel: StdMutex::new(tunnel),
        });
        let mut map = self.sessions.write_ignore_poison();
        map.insert(session_id, managed);
        Ok(session_id)
    }

    pub(crate) fn managed_session(&self, session_id: SessionId) -> CoreResult<Arc<ManagedSession>> {
        let map = self.sessions.read_ignore_poison();
        map.get(&session_id)
            .cloned()
            .ok_or(CoreError::SessionNotFound(session_id))
    }

    pub fn session_handle(&self, session_id: SessionId) -> CoreResult<Arc<dyn DatabaseSession>> {
        Ok(Arc::clone(&self.managed_session(session_id)?.session))
    }

    pub async fn session_info(&self, session_id: SessionId) -> CoreResult<SessionInfo> {
        let session = self.session_handle(session_id)?;
        Ok(session.session_info().await?)
    }

    pub async fn switch_namespace(&self, session_id: SessionId, namespace: &str) -> CoreResult<()> {
        let session = self.session_handle(session_id)?;
        session.switch_namespace(namespace).await?;
        Ok(())
    }

    pub async fn begin_tx(&self, session_id: SessionId) -> CoreResult<()> {
        let session = self.session_handle(session_id)?;
        session.begin_transaction().await?;
        Ok(())
    }

    pub async fn commit_tx(&self, session_id: SessionId) -> CoreResult<()> {
        let session = self.session_handle(session_id)?;
        session.commit_transaction().await?;
        Ok(())
    }

    pub async fn rollback_tx(&self, session_id: SessionId) -> CoreResult<()> {
        let session = self.session_handle(session_id)?;
        session.rollback_transaction().await?;
        Ok(())
    }

    pub async fn close_session(&self, session_id: SessionId) -> CoreResult<()> {
        let managed = {
            let mut map = self.sessions.write_ignore_poison();
            map.remove(&session_id)
        };
        let matching_execs: Vec<Arc<ActiveExecution>> = {
            let map = self.active_executions.lock_ignore_poison();
            map.values()
                .filter(|entry| entry.session_id == Some(session_id))
                .cloned()
                .collect()
        };
        for exec in matching_execs {
            exec.cancel_flag.store(true, Ordering::SeqCst);
            exec.cancel_notify.notify_waiters();
            let canceller = exec.canceller.lock_ignore_poison().clone();
            if let Some(c) = canceller {
                let _ = c.cancel().await;
            }
        }
        if let Some(m) = managed {
            m.close().await;
        }
        Ok(())
    }
}
