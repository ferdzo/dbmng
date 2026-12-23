use std::sync::Arc;

use dbmng_database::NamespaceModel;
use gpui_kit::*;
use uuid::Uuid;

use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn toggle_expand_database(
        &mut self,
        conn_id: Uuid,
        db_name: String,
        cx: &mut Context<Self>,
    ) {
        self.active_connection_id = Some(conn_id);
        self.selected_tree_key = Some(format!("db:{conn_id}:{db_name}"));
        if let Some(live) = self.live_connections.get(&conn_id)
            && live.catalog.namespace_model == NamespaceModel::DatabaseAsSchema
        {
            self.set_active_namespace(conn_id, db_name.clone(), cx);
        }
        let key = (conn_id, db_name.clone());
        if !self.expanded_dbs.insert(key.clone()) {
            self.expanded_dbs.remove(&key);
            cx.notify();
            return;
        }

        let Some(live) = self.live_connections.get(&conn_id) else {
            return;
        };
        let session = Arc::clone(&live.session);
        let model = live.catalog.namespace_model;
        let rt = Arc::clone(&self.runtime);

        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let db_for_task = db_name.clone();
            rt.rt.spawn(async move {
                let namespaces = session
                    .list_namespaces(&db_for_task)
                    .await
                    .unwrap_or_default();
                let mut tables_init = None;
                let mut routines_init = None;
                if model == NamespaceModel::DatabaseAsSchema {
                    tables_init = Some(
                        session
                            .list_tables(&db_for_task, &db_for_task)
                            .await
                            .unwrap_or_default(),
                    );
                    routines_init = Some(
                        session
                            .list_routines(&db_for_task, &db_for_task)
                            .await
                            .unwrap_or_default(),
                    );
                }
                let _ = tx.send((namespaces, tables_init, routines_init));
            });

            if let Ok((namespaces, tables_init, routines_init)) = rx.await {
                let _ = this.update(cx, |ws, cx| {
                    let auto_expand_ns = namespaces
                        .iter()
                        .find(|n| n.name == "public")
                        .map(|n| n.name.clone());

                    let mut prefetch_names = Vec::new();
                    if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                        live.catalog.set_namespaces(db_name.clone(), namespaces);
                        if let Some(tbls) = tables_init {
                            prefetch_names = tbls.iter().take(40).map(|t| t.name.clone()).collect();
                            live.catalog
                                .set_tables(db_name.clone(), db_name.clone(), tbls);
                        }
                        if let Some(rtns) = routines_init {
                            live.catalog
                                .set_routines(db_name.clone(), db_name.clone(), rtns);
                        }
                    }
                    ws.sync_completion_state();
                    if !prefetch_names.is_empty() {
                        ws.prefetch_table_columns(
                            conn_id,
                            db_name.clone(),
                            db_name.clone(),
                            prefetch_names,
                            cx,
                        );
                    }

                    if model == NamespaceModel::DatabaseAndSchema
                        && let Some(ns) = auto_expand_ns
                    {
                        ws.toggle_expand_namespace(conn_id, db_name, ns, cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn toggle_expand_namespace(
        &mut self,
        conn_id: Uuid,
        db_name: String,
        ns_name: String,
        cx: &mut Context<Self>,
    ) {
        self.active_connection_id = Some(conn_id);
        self.selected_tree_key = Some(format!("ns:{conn_id}:{db_name}:{ns_name}"));
        self.set_active_namespace(conn_id, ns_name.clone(), cx);
        let key = (conn_id, db_name.clone(), ns_name.clone());
        if !self.expanded_namespaces.insert(key.clone()) {
            self.expanded_namespaces.remove(&key);
            cx.notify();
            return;
        }

        let Some(live) = self.live_connections.get(&conn_id) else {
            return;
        };
        let session = Arc::clone(&live.session);
        let rt = Arc::clone(&self.runtime);

        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let db_c = db_name.clone();
            let ns_c = ns_name.clone();
            rt.rt.spawn(async move {
                let tables = session.list_tables(&db_c, &ns_c).await.unwrap_or_default();
                let routines = session
                    .list_routines(&db_c, &ns_c)
                    .await
                    .unwrap_or_default();
                let _ = tx.send((tables, routines));
            });

            if let Ok((tables, routines)) = rx.await {
                let _ = this.update(cx, |ws, cx| {
                    let names: Vec<String> =
                        tables.iter().take(40).map(|t| t.name.clone()).collect();
                    if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                        live.catalog
                            .set_tables(db_name.clone(), ns_name.clone(), tables);
                        live.catalog
                            .set_routines(db_name.clone(), ns_name.clone(), routines);
                    }
                    ws.sync_completion_state();
                    ws.prefetch_table_columns(conn_id, db_name, ns_name, names, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn prefetch_table_columns(
        &self,
        conn_id: Uuid,
        db_name: String,
        ns_name: String,
        table_names: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if table_names.is_empty() {
            return;
        }
        let Some(live) = self.live_connections.get(&conn_id) else {
            return;
        };
        // Only prefetch SQL table columns for SQL engines (avoids firing hundreds of
        // per-key metadata calls when expanding a Redis/Valkey key prefix).
        if !live.session.capabilities().is_sql() {
            return;
        }
        let session = Arc::clone(&live.session);
        let rt = Arc::clone(&self.runtime);

        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let (db_c, ns_c) = (db_name.clone(), ns_name.clone());
            rt.rt.spawn(async move {
                let mut loaded = Vec::new();
                for tbl in table_names {
                    if let Ok(details) = session.get_table_details(&db_c, &ns_c, &tbl).await {
                        loaded.push((tbl, details));
                    }
                }
                let _ = tx.send(loaded);
            });

            if let Ok(loaded) = rx.await {
                let _ = this.update(cx, |ws, _cx| {
                    if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                        for (tbl, details) in loaded {
                            live.catalog.set_table_details(
                                db_name.clone(),
                                ns_name.clone(),
                                tbl,
                                details,
                            );
                        }
                    }
                    ws.sync_completion_state();
                });
            }
        })
        .detach();
    }

    pub(super) fn toggle_expand_table(
        &mut self,
        conn_id: Uuid,
        db_name: String,
        ns_name: String,
        table_name: String,
        cx: &mut Context<Self>,
    ) {
        self.active_connection_id = Some(conn_id);
        self.selected_tree_key = Some(format!("tbl:{conn_id}:{db_name}:{ns_name}:{table_name}"));
        let key = (
            conn_id,
            db_name.clone(),
            ns_name.clone(),
            table_name.clone(),
        );
        if !self.expanded_tables.insert(key.clone()) {
            self.expanded_tables.remove(&key);
            cx.notify();
            return;
        }

        let Some(live) = self.live_connections.get(&conn_id) else {
            return;
        };
        if live
            .catalog
            .get_table_details(&db_name, &ns_name, &table_name)
            .is_some()
        {
            cx.notify();
            return;
        }

        let session = Arc::clone(&live.session);
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let (d, n, t) = (db_name.clone(), ns_name.clone(), table_name.clone());
            rt.rt.spawn(async move {
                let details = session.get_table_details(&d, &n, &t).await;
                let _ = tx.send(details);
            });

            if let Ok(Ok(details)) = rx.await {
                let _ = this.update(cx, |ws, cx| {
                    if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                        live.catalog
                            .set_table_details(db_name, ns_name, table_name, details);
                    }
                    ws.sync_completion_state();
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
