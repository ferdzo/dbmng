use std::sync::Arc;

use dbmng_database::DatabaseEngine;
use dbmng_result_engine::build_table_browse_query;
use dbmng_sql_engine::{diagnose, quote_qualified};
use gpui_kit::component::input::EditorState;
use gpui_kit::*;
use uuid::Uuid;

use super::DbmngWorkspace;
use super::state::*;

impl DbmngWorkspace {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn inspect_table(
        &mut self,
        conn_id: Uuid,
        database: String,
        namespace: String,
        table: String,
        initial_section: InspectorSection,
        force_refresh: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = self.live_connections.get(&conn_id) else {
            self.status_message =
                Some("Connect to the database first to inspect table structure.".into());
            cx.notify();
            return;
        };

        let engine = live.config.engine;
        let cached = if force_refresh {
            None
        } else {
            live.catalog
                .get_table_details(&database, &namespace, &table)
                .cloned()
        };
        let session = Arc::clone(&live.session);
        let needs_fetch = cached.is_none();

        let initial_ddl = cached
            .as_ref()
            .and_then(|d| d.render_ddl(engine, Some(&namespace), &table))
            .unwrap_or_else(|| {
                if needs_fetch {
                    "-- Loading DDL from database...".to_string()
                } else {
                    "-- DDL unavailable for this object.".to_string()
                }
            });

        let ddl_editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .default_value(initial_ddl)
        });

        self.inspected_table = Some(InspectedTable {
            conn_id,
            database: database.clone(),
            namespace: namespace.clone(),
            table: table.clone(),
            section: initial_section,
            loading: needs_fetch,
            details: cached,
            error: None,
            ddl_editor: ddl_editor.clone(),
        });
        self.results_open = true;
        cx.notify();

        if !needs_fetch {
            return;
        }

        let rt = Arc::clone(&self.runtime);
        let db_bg = database.clone();
        let ns_bg = namespace.clone();
        let tbl_bg = table.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        rt.rt.spawn(async move {
            let res = session.get_table_details(&db_bg, &ns_bg, &tbl_bg).await;
            let _ = tx.send(res);
        });

        cx.spawn_in(window, async move |this, cx| {
            let res = rx.await;
            let _ = this.update_in(cx, |ws, window, cx| {
                match res {
                    Ok(Ok(details)) => {
                        if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                            live.catalog.set_table_details(
                                &database,
                                &namespace,
                                &table,
                                details.clone(),
                            );
                        }
                        if let Some(insp) = ws.inspected_table.as_mut()
                            && insp.conn_id == conn_id
                            && insp.database == database
                            && insp.namespace == namespace
                            && insp.table == table
                        {
                            let ddl_text = details
                                .render_ddl(engine, Some(&namespace), &table)
                                .unwrap_or_else(|| {
                                    "-- DDL unavailable for this object.".to_string()
                                });
                            insp.ddl_editor
                                .update(cx, |e, cx| e.set_value(ddl_text, window, cx));
                            insp.details = Some(details);
                            insp.loading = false;
                            insp.error = None;
                        }
                    }
                    Ok(Err(e)) => {
                        if let Some(insp) = ws.inspected_table.as_mut()
                            && insp.conn_id == conn_id
                            && insp.database == database
                            && insp.namespace == namespace
                            && insp.table == table
                        {
                            insp.loading = false;
                            insp.error = Some(e.to_string());
                            insp.ddl_editor.update(cx, |ed, cx| {
                                ed.set_value(format!("-- Failed to load DDL: {e}"), window, cx);
                            });
                        }
                    }
                    Err(_) => {
                        if let Some(insp) = ws.inspected_table.as_mut() {
                            insp.loading = false;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_inspected_ddl_in_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(insp) = self.inspected_table.as_ref() else {
            return;
        };
        let conn_id = insp.conn_id;
        let database = insp.database.clone();
        let engine = self
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .map(|c| c.engine)
            .unwrap_or(DatabaseEngine::Postgres);
        let title = format!("{}.ddl.sql", insp.table);
        let ddl = insp
            .details
            .as_ref()
            .and_then(|d| d.render_ddl(engine, Some(&insp.namespace), &insp.table))
            .unwrap_or_else(|| insp.ddl_editor.read(cx).value().to_string());
        self.add_tab(title, ddl, window, cx);
        if let Some(tab) = self.tabs.last_mut() {
            tab.connection_id = Some(conn_id);
        }
        if self.needs_tab_db_switch(conn_id, &database) {
            self.switch_tab_database(conn_id, database, cx);
        }
        cx.notify();
    }

    pub(super) fn browse_redis_prefix(
        &mut self,
        conn_id: Uuid,
        database: String,
        prefix: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .map(|c| c.engine)
            .unwrap_or(DatabaseEngine::Redis);
        let (title, cmd) = match prefix.as_deref() {
            Some(p) if !p.is_empty() && p != "(root)" => {
                let mut glob = String::with_capacity(p.len() + 2);
                for ch in p.chars() {
                    if matches!(ch, '\\' | '*' | '?' | '[' | ']') {
                        glob.push('\\');
                    }
                    glob.push(ch);
                }
                glob.push_str(":*");
                (
                    format!("{p}:*"),
                    format!("SCAN 0 MATCH {} COUNT 100", engine.quote_identifier(&glob)),
                )
            }
            _ => (format!("{database} keys"), "SCAN 0 COUNT 100".to_string()),
        };
        self.add_tab(title, cmd.clone(), window, cx);
        let mut diag_sync = None;
        if let Some(tab) = self.tabs.last_mut() {
            tab.connection_id = Some(conn_id);
            let diags = diagnose(&cmd, engine);
            diag_sync = Some((tab.editor.clone(), diags.clone()));
            tab.diagnostics = diags;
        }
        if let Some((editor, diags)) = diag_sync {
            super::tabs::sync_editor_diagnostics(&editor, &diags, cx);
        }
        self.sync_completion_state();
        if self.needs_tab_db_switch(conn_id, &database) {
            self.switch_tab_database_and_run(conn_id, database, Some(cmd), cx);
        } else {
            self.execute_sql(cmd, cx);
        }
    }

    pub(super) fn browse_table(
        &mut self,
        conn_id: Uuid,
        database: String,
        namespace: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .map(|c| c.engine)
            .unwrap_or_else(|| self.active_engine());
        let sql = if engine.query_language() == dbmng_database::QueryLanguage::RedisCommand {
            let key_type = self.live_connections.get(&conn_id).and_then(|live| {
                live.catalog
                    .get_tables(&database, &namespace)
                    .and_then(|ts| ts.iter().find(|t| t.name == table))
                    .and_then(|t| t.comment.as_deref())
                    .or_else(|| {
                        live.catalog
                            .get_table_details(&database, &namespace, &table)
                            .and_then(|d| d.columns.first().map(|c| c.data_type.as_str()))
                    })
                    .map(str::to_string)
            });
            let quoted = engine.quote_identifier(&table);
            match key_type.as_deref() {
                Some("hash") => format!("HGETALL {quoted}"),
                Some("list") => format!("LRANGE {quoted} 0 99"),
                Some("set") => format!("SMEMBERS {quoted}"),
                Some("zset") => format!("ZRANGE {quoted} 0 99 WITHSCORES"),
                Some("stream") => format!("XRANGE {quoted} - + COUNT 100"),
                Some("ReJSON-RL" | "json") => format!("JSON.GET {quoted}"),
                _ => format!("GET {quoted}"),
            }
        } else {
            build_table_browse_query(
                engine,
                Some(&namespace),
                &table,
                self.preferences.page_size,
                0,
                None,
                None,
            )
        };
        self.add_tab(table, sql.clone(), window, cx);
        let mut diag_sync = None;
        if let Some(tab) = self.tabs.last_mut() {
            tab.connection_id = Some(conn_id);
            let diags = diagnose(&sql, engine);
            diag_sync = Some((tab.editor.clone(), diags.clone()));
            tab.diagnostics = diags;
        }
        if let Some((editor, diags)) = diag_sync {
            super::tabs::sync_editor_diagnostics(&editor, &diags, cx);
        }
        self.sync_completion_state();
        if self.needs_tab_db_switch(conn_id, &database) {
            self.switch_tab_database_and_run(conn_id, database, Some(sql), cx);
        } else {
            self.execute_sql(sql, cx);
        }
    }

    pub(super) fn open_select_template(
        &mut self,
        conn_id: Uuid,
        database: String,
        namespace: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .map(|c| c.engine)
            .unwrap_or_else(|| self.active_engine());
        let qualified = quote_qualified(engine, Some(&namespace), &table);
        let sql = format!("SELECT *\nFROM {qualified}\nLIMIT 100;\n");
        self.add_tab(format!("{table}.sql"), sql, window, cx);
        if let Some(tab) = self.tabs.last_mut() {
            tab.connection_id = Some(conn_id);
        }
        self.sync_completion_state();
        if self.needs_tab_db_switch(conn_id, &database) {
            self.switch_tab_database(conn_id, database, cx);
        }
    }

    pub(super) fn count_table_rows(
        &mut self,
        conn_id: Uuid,
        database: String,
        namespace: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .map(|c| c.engine)
            .unwrap_or_else(|| self.active_engine());
        let qualified = quote_qualified(engine, Some(&namespace), &table);
        let sql = format!("SELECT COUNT(*) AS row_count FROM {qualified};");
        self.add_tab(format!("count_{table}"), sql.clone(), window, cx);
        if let Some(tab) = self.tabs.last_mut() {
            tab.connection_id = Some(conn_id);
        }
        self.sync_completion_state();
        if self.needs_tab_db_switch(conn_id, &database) {
            self.switch_tab_database_and_run(conn_id, database, Some(sql), cx);
        } else {
            self.execute_sql(sql, cx);
        }
    }
}
