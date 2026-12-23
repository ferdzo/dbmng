use std::sync::Arc;

use dbmng_database::{CatalogCache, ConnectionConfig, ConnectionCredentials};
use gpui_kit::*;
use uuid::Uuid;

use crate::connection_modal::{ConnectionModal, ConnectionModalEvent};

use super::DbmngWorkspace;
use super::state::*;

impl DbmngWorkspace {
    pub(super) fn open_connection_modal(
        &mut self,
        existing: Option<ConnectionConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_menu = None;
        let existing_with_pwd = existing.map(|cfg| {
            let pwd = self
                .credentials
                .get_password(&cfg.credential_key())
                .ok()
                .flatten();
            let ssh_secret = self
                .credentials
                .get_password(&cfg.ssh_credential_key())
                .ok()
                .flatten();
            (cfg, pwd, ssh_secret)
        });

        let palette = self.palette;
        let modal = cx.new(|cx| {
            ConnectionModal::new(
                existing_with_pwd,
                palette,
                Arc::clone(&self.runtime),
                window,
                cx,
            )
        });

        let sub = cx.subscribe_in(&modal, window, |this, _, event, window, cx| match event {
            ConnectionModalEvent::Saved {
                config,
                password,
                ssh_secret,
                connect_immediately,
            } => {
                if let Ok(guard) = this.store.lock() {
                    let _ = guard.save_connection(config);
                }
                if let Some(pwd) = password {
                    let _ = this.credentials.set_password(&config.credential_key(), pwd);
                } else {
                    let _ = this.credentials.delete_password(&config.credential_key());
                }
                if let Some(secret) = ssh_secret {
                    let _ = this
                        .credentials
                        .set_password(&config.ssh_credential_key(), secret);
                } else {
                    let _ = this
                        .credentials
                        .delete_password(&config.ssh_credential_key());
                }
                if let Some(pos) = this.connections.iter().position(|c| c.id == config.id) {
                    this.connections[pos] = config.clone();
                } else {
                    this.connections.push(config.clone());
                }
                let conn_id = config.id;
                let connect_now = *connect_immediately;
                let was_live = this.live_connections.contains_key(&conn_id);
                let had_dedicated = this.tabs.iter().any(|t| {
                    t.dedicated_session
                        .as_ref()
                        .is_some_and(|ded| ded.conn_id == conn_id)
                });
                if was_live || had_dedicated {
                    this.close_sessions_for_connection(conn_id);
                }
                this.status_message = Some(format!("Saved connection '{}'", config.name));
                this.connection_modal = None;
                this._modal_sub = None;
                this.restore_workspace_focus(window, cx);
                if connect_now || was_live {
                    this.connect_or_activate(conn_id, cx);
                }
                cx.notify();
            }
            ConnectionModalEvent::Cancelled => {
                this.connection_modal = None;
                this._modal_sub = None;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }
        });

        self.connection_modal = Some(modal.clone());
        self._modal_sub = Some(sub);
        modal.update(cx, |modal, cx| {
            modal.focus_initial(window, cx);
        });
        cx.notify();
    }

    pub(super) fn delete_connection(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(cfg) = self.connections.iter().find(|c| c.id == id).cloned() {
            let _ = self.credentials.delete_password(&cfg.credential_key());
            let _ = self.credentials.delete_password(&cfg.ssh_credential_key());
        }
        if let Ok(guard) = self.store.lock() {
            let _ = guard.delete_connection(id);
        }
        self.expanded_connections.remove(&id);
        self.connections.retain(|c| c.id != id);
        if self.active_connection_id == Some(id) {
            self.active_connection_id = None;
        }
        for tab in &mut self.tabs {
            if tab.connection_id == Some(id) {
                tab.connection_id = None;
            }
        }
        self.close_sessions_for_connection(id);
        self.persist_workspace_state(cx);
        self.status_message = Some("Connection deleted.".into());
        cx.notify();
    }

    pub(super) fn toggle_connection_node(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.selected_tree_key = Some(format!("conn:{id}"));
        if self.live_connections.contains_key(&id) {
            self.active_connection_id = Some(id);
            if !self.expanded_connections.insert(id) {
                self.expanded_connections.remove(&id);
            }
            self.sync_completion_state();
            self.persist_workspace_state(cx);
            cx.notify();
            return;
        }
        self.connect_or_activate(id, cx);
    }

    pub(super) fn connect_or_activate(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.live_connections.contains_key(&id) {
            self.active_connection_id = Some(id);
            self.expanded_connections.insert(id);
            self.sync_completion_state();
            self.persist_workspace_state(cx);
            cx.notify();
            return;
        }

        let Some(cfg) = self.connections.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        let pwd = self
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
            password: pwd,
            ssh_secret,
        };

        self.connecting_id = Some(id);
        self.status_message = Some(format!("Connecting to {}...", cfg.name));
        cx.notify();

        let rx = self.runtime.spawn_connect(cfg.clone(), creds);
        let rt = Arc::clone(&self.runtime);

        cx.spawn(async move |this, cx| {
            let connect_res = rx.await;
            match connect_res {
                Ok(Ok((session_id, session))) => {
                    let (info_tx, info_rx) = tokio::sync::oneshot::channel();
                    let sess_clone = Arc::clone(&session);
                    rt.rt.spawn(async move {
                        let info = sess_clone.session_info().await.ok();
                        let dbs = sess_clone.list_databases().await.unwrap_or_default();
                        let _ = info_tx.send((info, dbs));
                    });
                    let (session_info, dbs) = info_rx.await.unwrap_or((None, Vec::new()));

                    let current_db_name = dbs
                        .iter()
                        .find(|d| d.is_current)
                        .map(|d| d.name.clone())
                        .or_else(|| cfg.database.clone());

                    let _ = this.update(cx, |ws, cx| {
                        let model = session.capabilities().namespace_model;
                        let mut catalog = CatalogCache::new(model);
                        catalog.set_databases(dbs);

                        if let Some(prev) = ws.live_connections.insert(
                            id,
                            LiveConnection {
                                config: cfg.clone(),
                                session_id,
                                session: Arc::clone(&session),
                                session_info,
                                catalog,
                            },
                        ) {
                            ws.runtime.spawn_close_session(prev.session_id);
                        }
                        ws.active_connection_id = Some(id);
                        if let Some(tab) = ws.tabs.get_mut(ws.active_tab_idx)
                            && tab.connection_id.is_none()
                        {
                            tab.connection_id = Some(id);
                        }
                        ws.expanded_connections.insert(id);
                        ws.connecting_id = None;
                        ws.status_message = Some(format!("Connected to {}", cfg.name));
                        ws.sync_completion_state();
                        ws.persist_workspace_state(cx);

                        if let Some(db_name) = current_db_name {
                            ws.toggle_expand_database(id, db_name, cx);
                        }
                        cx.notify();
                    });
                }
                Ok(Err(e)) => {
                    let _ = this.update(cx, |ws, cx| {
                        ws.connecting_id = None;
                        ws.status_message = Some(format!("Connection failed: {e}"));
                        cx.notify();
                    });
                }
                Err(_) => {
                    let _ = this.update(cx, |ws, cx| {
                        ws.connecting_id = None;
                        ws.status_message = Some("Connection task interrupted.".into());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub(super) fn close_sessions_for_connection(&mut self, id: Uuid) {
        if let Some(live) = self.live_connections.remove(&id) {
            self.runtime.spawn_close_session(live.session_id);
        }
        for tab in &mut self.tabs {
            if let Some(ded) = tab.dedicated_session.take_if(|d| d.conn_id == id) {
                self.runtime.spawn_close_session(ded.session_id);
            }
        }
        self.expanded_dbs.retain(|(cid, _)| *cid != id);
        self.expanded_namespaces.retain(|(cid, _, _)| *cid != id);
        self.expanded_tables.retain(|(cid, _, _, _)| *cid != id);
        self.sync_completion_state();
    }

    pub(super) fn disconnect_connection(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(name) = self
            .live_connections
            .get(&id)
            .map(|l| l.config.name.clone())
        {
            self.status_message = Some(format!("Disconnected from {name}"));
        }
        self.close_sessions_for_connection(id);
        self.expanded_connections.remove(&id);
        cx.notify();
    }

    pub(super) fn refresh_active_catalog(&mut self, cx: &mut Context<Self>) {
        let Some(conn_id) = self.active_connection_id else {
            return;
        };
        let Some(live) = self.live_connections.get_mut(&conn_id) else {
            return;
        };
        live.catalog.clear();
        let session = Arc::clone(&live.session);
        self.expanded_dbs.retain(|(cid, _)| *cid != conn_id);
        self.expanded_namespaces
            .retain(|(cid, _, _)| *cid != conn_id);
        self.expanded_tables
            .retain(|(cid, _, _, _)| *cid != conn_id);
        self.status_message = Some("Refreshing catalog...".into());
        cx.notify();

        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            rt.rt.spawn(async move {
                let dbs = session.list_databases().await.unwrap_or_default();
                let _ = tx.send(dbs);
            });
            if let Ok(dbs) = rx.await {
                let current_db = dbs.iter().find(|d| d.is_current).map(|d| d.name.clone());
                let _ = this.update(cx, |ws, cx| {
                    if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                        live.catalog.set_databases(dbs);
                    }
                    ws.sync_completion_state();
                    ws.status_message = Some("Catalog refreshed.".into());
                    if let Some(db) = current_db {
                        ws.toggle_expand_database(conn_id, db, cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
