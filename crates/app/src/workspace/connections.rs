use std::sync::Arc;

use dbmng_core::SessionId;
use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseEngine, DatabaseSession, SessionInfo, TransactionState,
};
use gpui_kit::*;
use uuid::Uuid;


use super::state::*;
use super::DbmngWorkspace;

type ActiveTabSession<'a> = (Uuid, Arc<dyn DatabaseSession>, Option<&'a SessionInfo>, bool);

impl DbmngWorkspace {
    pub(super) fn active_tab_connection_id(&self) -> Option<Uuid> {
        self.tabs
            .get(self.active_tab_idx)
            .and_then(|t| t.connection_id)
    }

    /// Returns `(conn_id, session, session_info, is_dedicated)` for the active SQL tab.
    /// If the tab has an independent dedicated session for its bound connection, uses that;
    /// otherwise falls back to the connection's shared live session.
    pub(super) fn active_tab_session(&self) -> Option<ActiveTabSession<'_>> {
        let tab = self.tabs.get(self.active_tab_idx)?;
        let conn_id = tab.connection_id?;
        if let Some(ded) = tab.dedicated_session.as_ref()
            && ded.conn_id == conn_id
        {
            return Some((
                conn_id,
                Arc::clone(&ded.session),
                ded.session_info.as_ref(),
                true,
            ));
        }
        let live = self.live_connections.get(&conn_id)?;
        Some((
            conn_id,
            Arc::clone(&live.session),
            live.session_info.as_ref(),
            false,
        ))
    }

    /// Return the managed `DbmngCore` `SessionId` for a specific tab index (dedicated or shared).
    pub(super) fn tab_session_id(&self, tab_idx: usize) -> Option<(Uuid, SessionId, bool)> {
        let tab = self.tabs.get(tab_idx)?;
        let conn_id = tab.connection_id?;
        if let Some(ded) = tab.dedicated_session.as_ref()
            && ded.conn_id == conn_id
        {
            return Some((conn_id, ded.session_id, true));
        }
        let live = self.live_connections.get(&conn_id)?;
        Some((conn_id, live.session_id, false))
    }

    /// Return the managed `DbmngCore` `SessionId` for the active tab (dedicated or shared).
    pub(super) fn active_tab_session_id(&self) -> Option<(Uuid, SessionId, bool)> {
        self.tab_session_id(self.active_tab_idx)
    }

    pub(super) fn open_dedicated_session_for_active_tab(&mut self, cx: &mut Context<Self>) {
        self.tab_conn_menu_open = false;
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let Some(conn_id) = tab.connection_id else {
            self.status_message = Some("Bind this tab to a connection first.".into());
            cx.notify();
            return;
        };
        let Some(cfg) = self.connections.iter().find(|c| c.id == conn_id).cloned() else {
            return;
        };
        let password = self
            .credentials
            .get_password(&cfg.credential_key())
            .ok()
            .flatten();
        let ssh_secret = self
            .credentials
            .get_password(&cfg.ssh_credential_key())
            .ok()
            .flatten();
        let creds = ConnectionCredentials {
            password,
            ssh_secret,
        };
        self.status_message = Some(format!(
            "Opening independent session on {}...",
            cfg.name
        ));
        cx.notify();

        let rx = self.runtime.spawn_connect(cfg.clone(), creds);
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| match rx.await {
            Ok(Ok((session_id, session))) => {
                let (info_tx, info_rx) = tokio::sync::oneshot::channel();
                let sess_clone = Arc::clone(&session);
                rt.rt.spawn(async move {
                    let _ = info_tx.send(sess_clone.session_info().await.ok());
                });
                let session_info = info_rx.await.ok().flatten();
                let _ = this.update(cx, |ws, cx| {
                    if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if let Some(old) = tab.dedicated_session.take() {
                            ws.runtime.spawn_close_session(old.session_id);
                        }
                        let pid_label = session_info
                            .as_ref()
                            .and_then(|i| i.backend_pid)
                            .map(|p| format!(" (PID {p})"))
                            .unwrap_or_default();
                        tab.dedicated_session = Some(TabSession {
                            conn_id,
                            session_id,
                            session,
                            session_info,
                        });
                        ws.status_message = Some(format!(
                            "Opened independent session for '{}'{}",
                            tab.title, pid_label
                        ));
                    }
                    cx.notify();
                });
            }
            Ok(Err(e)) => {
                let _ = this.update(cx, |ws, cx| {
                    ws.status_message = Some(format!("Failed to open independent session: {e}"));
                    cx.notify();
                });
            }
            Err(_) => {}
        })
        .detach();
    }

    pub(super) fn release_dedicated_session_for_active_tab(&mut self, cx: &mut Context<Self>) {
        self.tab_conn_menu_open = false;
        let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
            return;
        };
        if let Some(ded) = tab.dedicated_session.as_ref() {
            let tx_state = ded
                .session_info
                .as_ref()
                .map(|i| i.transaction_state)
                .unwrap_or(TransactionState::Idle);
            if tx_state != TransactionState::Idle {
                self.status_message = Some(
                    "Commit or rollback the active transaction before closing this independent session."
                        .into(),
                );
                cx.notify();
                return;
            }
        }
        if let Some(old) = tab.dedicated_session.take() {
            self.runtime.spawn_close_session(old.session_id);
            self.status_message = Some("Switched tab back to shared connection session.".into());
            cx.notify();
        }
    }

    pub(super) fn active_tab_live(&self) -> Option<&LiveConnection> {
        self.active_tab_connection_id()
            .and_then(|id| self.live_connections.get(&id))
    }

    pub(super) fn active_tab_config(&self) -> Option<&ConnectionConfig> {
        self.active_tab_connection_id()
            .and_then(|id| self.connections.iter().find(|c| c.id == id))
    }

    pub(super) fn engine_for_connection_id(&self, conn_id: Option<Uuid>) -> DatabaseEngine {
        if let Some(id) = conn_id {
            if let Some(live) = self.live_connections.get(&id) {
                return live.config.engine;
            }
            if let Some(cfg) = self.connections.iter().find(|c| c.id == id) {
                return cfg.engine;
            }
        }
        DatabaseEngine::Postgres
    }

    pub(super) fn tab_engine(&self, tab_id: Uuid) -> DatabaseEngine {
        let conn_id = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.connection_id)
            .or(self.active_connection_id);
        self.engine_for_connection_id(conn_id)
    }

    pub(super) fn active_engine(&self) -> DatabaseEngine {
        self.engine_for_connection_id(
            self.active_tab_connection_id()
                .or(self.active_connection_id),
        )
    }

    pub(super) fn assign_tab_connection(&mut self, conn_id: Uuid, cx: &mut Context<Self>) {
        self.tab_conn_menu_open = false;
        // Never silently switch away from an open transaction on the active tab
        // (whether running on a dedicated session or the shared connection session).
        if let Some((current_conn_id, _, Some(info), _)) = self.active_tab_session()
            && info.transaction_state != TransactionState::Idle
            && current_conn_id != conn_id
        {
            self.status_message = Some(
                "Commit or rollback the active transaction before switching connections.".into(),
            );
            cx.notify();
            return;
        }
        if let Some(tab) = self.tabs.get_mut(self.active_tab_idx) {
            if let Some(ded) = tab.dedicated_session.take_if(|d| d.conn_id != conn_id) {
                self.runtime.spawn_close_session(ded.session_id);
            }
            tab.connection_id = Some(conn_id);
        }
        self.sync_completion_state();
        self.refresh_active_tab_diagnostics(cx);
        self.persist_workspace_state(cx);
        if let Some(cfg) = self.connections.iter().find(|c| c.id == conn_id) {
            let state_hint = if self.live_connections.contains_key(&conn_id) {
                "connected"
            } else {
                "disconnected — click Connect to open session"
            };
            self.status_message = Some(format!("Tab bound to {} ({state_hint})", cfg.name));
        }
        cx.notify();
    }

    pub(super) fn sync_completion_state(&self) {
        let engine = self.active_engine();
        let catalog = self.active_tab_live().map(|live| live.catalog.clone());
        self.completion_state.update(engine, catalog);
    }


}
