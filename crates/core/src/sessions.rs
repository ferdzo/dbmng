use std::sync::{Arc, RwLock};

use dbmng_database::{
    CatalogCache, ConnectionConfig, ConnectionCredentials, DatabaseSession, DbResult, SessionInfo,
};
use uuid::Uuid;

use crate::{ConnectionRef, CoreError, CoreResult, DbmngCore, SessionId};

pub(crate) struct ManagedSession {
    pub config: ConnectionConfig,
    pub session: Arc<dyn DatabaseSession>,
    pub catalog: RwLock<CatalogCache>,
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
        let session = provider.connect(&config, &credentials).await?;
        let session_id = Uuid::new_v4();
        let namespace_model = session.capabilities().namespace_model;
        let managed = Arc::new(ManagedSession {
            config,
            session,
            catalog: RwLock::new(CatalogCache::new(namespace_model)),
        });
        let mut map = self.sessions.write().unwrap_or_else(|e| e.into_inner());
        map.insert(session_id, managed);
        Ok(session_id)
    }

    /// Connect directly and return the raw `Arc<dyn DatabaseSession>` (transition helper for desktop).
    pub async fn connect_raw(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        let provider = self.registry.get(config.engine)?;
        provider.connect(config, credentials).await
    }

    pub(crate) fn managed_session(&self, session_id: SessionId) -> CoreResult<Arc<ManagedSession>> {
        let map = self.sessions.read().unwrap_or_else(|e| e.into_inner());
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
            let mut map = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            map.remove(&session_id)
        };
        if let Some(m) = managed {
            let _ = m.session.close().await;
        }
        Ok(())
    }
}
