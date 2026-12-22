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
        self.open_session_with_read_only(target, database_override, false)
            .await
    }

    /// Open a live database session from a profile ref or ad-hoc SQLite target,
    /// optionally forcing database-level read-only mode on the session.
    pub async fn open_session_with_read_only(
        &self,
        target: ConnectionRef<'_>,
        database_override: Option<&str>,
        read_only: bool,
    ) -> CoreResult<SessionId> {
        let mut config = self.resolve_connection(target)?;
        if let Some(db) = database_override
            && !db.is_empty()
        {
            config.database = Some(db.to_string());
        }
        config.read_only = config.read_only || read_only;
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

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::{QueryEvent, QueryOptions};

    #[tokio::test]
    async fn open_session_with_read_only_enforces_db_read_only_on_sqlite_file() {
        let db_path = std::env::temp_dir().join(format!("dbmng-ro-test-{}.sqlite", Uuid::new_v4()));
        let db_str = db_path.to_string_lossy().to_string();

        let core = DbmngCore::open_in_memory().unwrap();
        let rw_sid = core
            .open_session(ConnectionRef::SqlitePath(&db_str), None)
            .await
            .unwrap();
        let rw_sess = core.session_handle(rw_sid).unwrap();
        let mut setup = rw_sess
            .execute_query(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, val TEXT); INSERT INTO items VALUES (1, 'a');",
                QueryOptions::default(),
            )
            .await
            .unwrap();
        while let Some(ev) = setup.events.recv().await {
            if let QueryEvent::Error(e) = ev {
                panic!("setup query failed: {e}");
            }
        }
        core.close_session(rw_sid).await.unwrap();

        let ro_sid = core
            .open_session_with_read_only(ConnectionRef::SqlitePath(&db_str), None, true)
            .await
            .unwrap();
        let ro_sess = core.session_handle(ro_sid).unwrap();

        // Reads succeed.
        let mut sel = ro_sess
            .execute_query("SELECT val FROM items WHERE id = 1", QueryOptions::default())
            .await
            .unwrap();
        let mut saw_row = false;
        while let Some(ev) = sel.events.recv().await {
            match ev {
                QueryEvent::RowsBatch(rows) => saw_row = !rows.is_empty(),
                QueryEvent::Error(e) => panic!("read query failed: {e}"),
                _ => {}
            }
        }
        assert!(saw_row);

        // Writes are rejected at the SQLite connection level even without SQL-level guard.
        let mut ins = ro_sess
            .execute_query(
                "INSERT INTO items VALUES (2, 'b')",
                QueryOptions::default(),
            )
            .await
            .unwrap();
        let mut saw_err = false;
        while let Some(ev) = ins.events.recv().await {
            if matches!(ev, QueryEvent::Error(_)) {
                saw_err = true;
            }
        }
        assert!(saw_err, "SQLite read-only connection must reject writes");

        core.close_session(ro_sid).await.unwrap();
        let _ = std::fs::remove_file(&db_path);
    }
}
