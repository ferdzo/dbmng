use dbmng_core::SessionId;
use dbmng_result_engine::build_table_browse_query;
use dbmng_sql_engine::{build_kill_query_sql, resolve_table_aliases, session_monitor_spec};
use gpui_kit::*;
use uuid::Uuid;

use crate::er_diagram::{ErDiagramEvent, ErDiagramView};

use super::DbmngWorkspace;
use super::state::*;

impl DbmngWorkspace {
    pub(super) fn open_er_diagram(
        &mut self,
        conn_id: Uuid,
        database: String,
        namespace: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = self.live_connections.get(&conn_id) else {
            self.status_message = Some("Connection is not active.".to_string());
            cx.notify();
            return;
        };
        let conn_name = live.config.name.clone();
        let session_id = live.session_id;
        let palette = self.palette;

        let er = cx.new(|cx| {
            ErDiagramView::new(
                conn_id,
                conn_name,
                session_id,
                database.clone(),
                namespace.clone(),
                palette,
                window,
                cx,
            )
        });
        let sub = cx.subscribe_in(&er, window, |this, _, ev, window, cx| match ev {
            ErDiagramEvent::BrowseTable {
                conn_id,
                database,
                namespace,
                table,
            } => {
                this.er_diagram = None;
                this._er_sub = None;
                this.browse_table(
                    *conn_id,
                    database.clone(),
                    namespace.clone(),
                    table.clone(),
                    window,
                    cx,
                );
            }
            ErDiagramEvent::InspectTable {
                conn_id,
                database,
                namespace,
                table,
            } => {
                this.er_diagram = None;
                this._er_sub = None;
                this.inspect_table(
                    *conn_id,
                    database.clone(),
                    namespace.clone(),
                    table.clone(),
                    InspectorSection::Columns,
                    false,
                    window,
                    cx,
                );
            }
            ErDiagramEvent::CopyExport { text, label } => {
                this.copy_text(text.clone(), label, cx);
            }
            ErDiagramEvent::Refresh => {
                if let Some(er) = this.er_diagram.clone() {
                    let (sid, db, ns) = {
                        let view = er.read(cx);
                        (
                            view.session_id,
                            view.database.clone(),
                            view.namespace.clone(),
                        )
                    };
                    this.load_er_diagram_data(er, sid, db, ns, cx);
                }
            }
            ErDiagramEvent::Close => {
                this.er_diagram = None;
                this._er_sub = None;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }
        });

        self.er_diagram = Some(er.clone());
        self._er_sub = Some(sub);
        self.load_er_diagram_data(er, session_id, database, namespace, cx);
        cx.notify();
    }

    pub(super) fn load_er_diagram_data(
        &self,
        er: Entity<ErDiagramView>,
        session_id: SessionId,
        database: String,
        namespace: Option<String>,
        cx: &mut Context<Self>,
    ) {
        er.update(cx, |view, cx| view.set_loading(true, cx));
        let core = self.runtime.core.clone();
        let tokio_handle = self.runtime.rt.handle();
        let task = tokio_handle.spawn(async move {
            core.build_er_diagram(session_id, &database, namespace.as_deref(), None)
                .await
        });
        cx.spawn(async move |_, cx| {
            let res = task.await;
            er.update(cx, |view, cx| match res {
                Ok(Ok(data)) => view.set_data(data, cx),
                Ok(Err(e)) => view.set_error(e.to_string(), cx),
                Err(e) => view.set_error(format!("ER diagram task failed: {e}"), cx),
            });
        })
        .detach();
    }

    pub(super) fn open_session_monitor(
        &mut self,
        conn_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cfg) = self.connections.iter().find(|c| c.id == conn_id).cloned() else {
            return;
        };
        let Some(spec) = session_monitor_spec(cfg.engine) else {
            self.status_message = Some(format!(
                "Session Monitor is not supported for {}.",
                cfg.engine.display_name()
            ));
            cx.notify();
            return;
        };
        let sql = spec.list_sql.to_string();
        self.add_tab(format!("Sessions · {}", cfg.name), sql.clone(), window, cx);
        if let Some(tab) = self.tabs.get_mut(self.active_tab_idx) {
            tab.connection_id = Some(conn_id);
        }
        if !self.live_connections.contains_key(&conn_id) {
            self.connect_or_activate(conn_id, cx);
            self.status_message = Some(format!(
                "Connecting to {} — run the query once connected to inspect active sessions.",
                cfg.name
            ));
            cx.notify();
            return;
        }
        self.execute_sql(sql, cx);
    }

    pub(super) fn kill_selected_session(&mut self, cx: &mut Context<Self>) {
        let engine = self.active_engine();
        let Some(spec) = session_monitor_spec(engine) else {
            self.status_message = Some("Kill Query is not supported for this engine.".into());
            cx.notify();
            return;
        };
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let Some((row_ix, _)) = tab.table.read(cx).selected_cell() else {
            self.status_message = Some("Select a session row in the results grid first.".into());
            cx.notify();
            return;
        };
        let target_id = {
            let tbl = tab.table.read(cx);
            let buf = &tbl.delegate().buffer;
            let Some(col_idx) = buf
                .columns
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(spec.id_column))
            else {
                self.status_message = Some(format!(
                    "Current result has no '{}' column — open Session Monitor first.",
                    spec.id_column
                ));
                cx.notify();
                return;
            };
            let vis_row = buf.current_page_range().start + row_ix;
            let Some(val) = buf.visible_row(vis_row).and_then(|r| r.get(col_idx)) else {
                return;
            };
            val.to_display_string()
        };

        match build_kill_query_sql(engine, &target_id) {
            Ok(kill_sql) => self.execute_script(vec![kill_sql, spec.list_sql.to_string()], cx),
            Err(err) => {
                self.status_message = Some(err);
                cx.notify();
            }
        }
    }

    pub(super) fn jump_to_foreign_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((conn_id, _, _, _)) = self.active_tab_session() else {
            return;
        };
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let Some((row_ix, col_ix)) = tab.table.read(cx).selected_cell() else {
            self.status_message = Some("Select a foreign-key cell first.".into());
            cx.notify();
            return;
        };
        if col_ix == 0 {
            return;
        }
        let data_col = col_ix - 1;
        let (col_name, cell_val, stmt_sql) = {
            let tbl = tab.table.read(cx);
            let buf = &tbl.delegate().buffer;
            let Some(col) = buf.columns.get(data_col) else {
                return;
            };
            let vis_row = buf.current_page_range().start + row_ix;
            let Some(val) = buf.visible_row(vis_row).and_then(|r| r.get(data_col)) else {
                return;
            };
            let sql = tab
                .result_sets
                .get(tab.active_result_set_idx)
                .map(|rs| rs.sql.clone())
                .unwrap_or_else(|| tab.editor.read(cx).value().to_string());
            (col.name.clone(), val.clone(), sql)
        };
        if cell_val.is_null() {
            self.status_message = Some("Selected foreign-key cell is NULL.".into());
            cx.notify();
            return;
        }
        let engine = self.active_engine();
        let table_refs = resolve_table_aliases(&stmt_sql, engine);
        let Some(live) = self.live_connections.get(&conn_id) else {
            return;
        };

        let mut target: Option<(String, String, String)> = None;
        for tr in &table_refs {
            for fk in live
                .catalog
                .find_foreign_keys(tr.namespace.as_deref(), &tr.table)
            {
                if let Some(pos) = fk
                    .columns
                    .iter()
                    .position(|c| c.eq_ignore_ascii_case(&col_name))
                    && let Some(ref_col) = fk.referenced_columns.get(pos)
                {
                    target = Some((
                        fk.referenced_namespace.clone(),
                        fk.referenced_table.clone(),
                        ref_col.clone(),
                    ));
                    break;
                }
            }
            if target.is_some() {
                break;
            }
        }

        let Some((ref_ns, ref_table, ref_col)) = target else {
            self.status_message = Some(format!(
                "No cached foreign key found for column '{col_name}'."
            ));
            cx.notify();
            return;
        };

        let literal = match &cell_val {
            dbmng_database::DbValue::Int16(n) => n.to_string(),
            dbmng_database::DbValue::Int32(n) => n.to_string(),
            dbmng_database::DbValue::Int64(n) => n.to_string(),
            dbmng_database::DbValue::UInt64(n) => n.to_string(),
            dbmng_database::DbValue::Float32(f) => f.to_string(),
            dbmng_database::DbValue::Float64(f) => f.to_string(),
            dbmng_database::DbValue::Decimal(d) => d.to_string(),
            dbmng_database::DbValue::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            other => format!("'{}'", other.to_display_string().replace('\'', "''")),
        };
        let where_clause = format!("{} = {literal}", engine.quote_identifier(&ref_col));
        let query = build_table_browse_query(
            engine,
            (!ref_ns.is_empty()).then_some(ref_ns.as_str()),
            &ref_table,
            100,
            0,
            None,
            Some(&where_clause),
        );
        let tab_title = format!("{ref_table} ({ref_col}={})", cell_val.to_display_string());
        self.add_tab(tab_title, query.clone(), window, cx);
        if let Some(new_tab) = self.tabs.get_mut(self.active_tab_idx) {
            new_tab.connection_id = Some(conn_id);
        }
        self.execute_sql(query, cx);
    }
}
