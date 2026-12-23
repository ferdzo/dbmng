use std::sync::Arc;

use dbmng_database::{ConnectionCredentials, NamespaceModel, TransactionState};
use gpui_kit::*;
use uuid::Uuid;

use super::DbmngWorkspace;
use super::state::*;

impl DbmngWorkspace {
    /// Switch the active tab's database. On `DatabaseAsSchema` engines (MySQL/MariaDB/SQLite)
    /// this runs `USE <db>` via `set_active_namespace`; on `DatabaseAndSchema` engines
    /// (PostgreSQL) it opens an isolated session connected to `target_db` for this tab.
    pub(super) fn switch_tab_database(
        &mut self,
        conn_id: Uuid,
        target_db: String,
        cx: &mut Context<Self>,
    ) {
        self.switch_tab_database_and_run(conn_id, target_db, None, cx);
    }

    pub(super) fn switch_tab_database_and_run(
        &mut self,
        conn_id: Uuid,
        target_db: String,
        sql_after: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.namespace_menu_open = false;
        let Some(live) = self.live_connections.get(&conn_id) else {
            return;
        };
        if live.catalog.namespace_model == NamespaceModel::DatabaseAsSchema {
            self.set_active_namespace(conn_id, target_db, cx);
            if let Some(sql) = sql_after {
                self.execute_sql(sql, cx);
            }
            return;
        }
        // Guard against active transaction before switching PostgreSQL database
        if let Some((_, _, Some(info), _)) = self.active_tab_session()
            && info.transaction_state != TransactionState::Idle
        {
            self.status_message = Some(
                "Commit or rollback the active transaction before switching databases.".into(),
            );
            cx.notify();
            return;
        }
        let Some(tab_id) = self.tabs.get(self.active_tab_idx).map(|t| t.id) else {
            return;
        };
        let mut cfg = live.config.clone();
        cfg.database = Some(target_db.clone());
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
        self.status_message = Some(format!("Switching tab to database '{target_db}'..."));
        cx.notify();

        let rx = self.runtime.spawn_connect(cfg, creds);
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| match rx.await {
            Ok(Ok((session_id, session))) => {
                let (info_tx, info_rx) = tokio::sync::oneshot::channel();
                let sess_clone = Arc::clone(&session);
                let db_for_ns = target_db.clone();
                rt.rt.spawn(async move {
                    let info = sess_clone.session_info().await.ok();
                    let namespaces = sess_clone
                        .list_namespaces(&db_for_ns)
                        .await
                        .unwrap_or_default();
                    let _ = info_tx.send((info, namespaces));
                });
                let (session_info, namespaces) = info_rx.await.unwrap_or((None, Vec::new()));
                let _ = this.update(cx, |ws, cx| {
                    if let Some(live) = ws.live_connections.get_mut(&conn_id)
                        && !namespaces.is_empty()
                    {
                        live.catalog.set_namespaces(target_db.clone(), namespaces);
                    }
                    let mut target_idx = None;
                    if let Some((idx, tab)) =
                        ws.tabs.iter_mut().enumerate().find(|(_, t)| t.id == tab_id)
                    {
                        if let Some(old) = tab.dedicated_session.take() {
                            ws.runtime.spawn_close_session(old.session_id);
                        }
                        tab.dedicated_session = Some(TabSession {
                            conn_id,
                            session_id,
                            session,
                            session_info,
                        });
                        target_idx = Some(idx);
                    }
                    ws.status_message = Some(format!("Switched tab database to '{target_db}'"));
                    if let (Some(sql), Some(idx)) = (sql_after, target_idx) {
                        ws.active_tab_idx = idx;
                        ws.execute_sql(sql, cx);
                    }
                    cx.notify();
                });
            }
            Ok(Err(e)) => {
                let _ = this.update(cx, |ws, cx| {
                    ws.status_message = Some(format!("Failed to switch database: {e}"));
                    cx.notify();
                });
            }
            Err(_) => {}
        })
        .detach();
    }

    pub(super) fn set_active_namespace(
        &mut self,
        conn_id: Uuid,
        namespace: String,
        cx: &mut Context<Self>,
    ) {
        self.namespace_menu_open = false;
        let active_tab_id = self.tabs.get(self.active_tab_idx).map(|t| t.id);
        let use_dedicated = self
            .tabs
            .get(self.active_tab_idx)
            .and_then(|t| t.dedicated_session.as_ref())
            .is_some_and(|d| d.conn_id == conn_id);

        let session = if use_dedicated {
            let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
                return;
            };
            let Some(ded) = tab.dedicated_session.as_mut() else {
                return;
            };
            let is_db_as_schema =
                ded.session.capabilities().namespace_model == NamespaceModel::DatabaseAsSchema;
            if let Some(info) = ded.session_info.as_mut() {
                info.current_namespace = Some(namespace.clone());
                if is_db_as_schema {
                    info.current_database = Some(namespace.clone());
                }
            }
            Arc::clone(&ded.session)
        } else {
            let Some(live) = self.live_connections.get_mut(&conn_id) else {
                return;
            };
            let is_db_as_schema =
                live.session.capabilities().namespace_model == NamespaceModel::DatabaseAsSchema;
            if let Some(info) = live.session_info.as_mut() {
                info.current_namespace = Some(namespace.clone());
                if is_db_as_schema {
                    info.current_database = Some(namespace.clone());
                }
            }
            Arc::clone(&live.session)
        };

        let rt = Arc::clone(&self.runtime);
        let ns_label = namespace.clone();
        self.status_message = Some(format!("Switched schema to {ns_label}"));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            rt.rt.spawn(async move {
                let res = session.switch_namespace(&namespace).await;
                let info = session.session_info().await.ok();
                let _ = tx.send((res, info));
            });

            if let Ok((res, info)) = rx.await {
                let _ = this.update(cx, |ws, cx| {
                    if let Some(i) = info {
                        if use_dedicated {
                            if let Some(tid) = active_tab_id
                                && let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tid)
                                && let Some(ded) = tab.dedicated_session.as_mut()
                            {
                                ded.session_info = Some(i);
                            }
                        } else if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                            live.session_info = Some(i);
                        }
                    }
                    if let Err(e) = res {
                        ws.status_message = Some(format!("Failed to switch schema: {e}"));
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn needs_tab_db_switch(&self, conn_id: Uuid, database: &str) -> bool {
        if database.trim().is_empty() {
            return false;
        }
        let Some(live) = self.live_connections.get(&conn_id) else {
            return false;
        };
        if live.catalog.namespace_model != NamespaceModel::DatabaseAndSchema {
            return false;
        }
        let dedicated_db = self
            .tabs
            .get(self.active_tab_idx)
            .and_then(|t| t.dedicated_session.as_ref())
            .filter(|d| d.conn_id == conn_id)
            .and_then(|d| d.session_info.as_ref())
            .and_then(|i| i.current_database.as_deref());
        let current = dedicated_db
            .or_else(|| {
                live.session_info
                    .as_ref()
                    .and_then(|i| i.current_database.as_deref())
            })
            .or(live.config.database.as_deref());
        current != Some(database)
    }
}
