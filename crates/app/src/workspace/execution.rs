use std::sync::Arc;

use dbmng_core::{ExecutionEvent, ExecutionOptions};
use dbmng_database::{
    
    DbError, QueryEvent, QueryOptions,
};
use dbmng_result_engine::ExecutionStatus;
use dbmng_sql_engine::{
    build_explain_sql, detect_destructive_statements,
    extract_variables, format_sql,
    split_statements, statement_at_cursor,
};
use gpui_kit::*;
use uuid::Uuid;


use super::state::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn stream_execute_sql_file(&mut self, tab_idx: usize, cx: &mut Context<Self>) {
        let Some((_, session_id, _)) = self.tab_session_id(tab_idx) else {
            self.status_message =
                Some("Connect this tab to a database before running the SQL file.".into());
            cx.notify();
            return;
        };
        let Some(tab) = self.tabs.get_mut(tab_idx) else {
            return;
        };
        let is_running = tab.active_execution.is_some()
            || tab.table.read(cx).delegate().buffer.status == ExecutionStatus::Running;
        if is_running {
            self.status_message =
                Some("A query is already running in this tab — stop it first.".into());
            cx.notify();
            return;
        }
        let Some(path) = tab.file_path.clone() else {
            return;
        };
        let tab_id = tab.id;
        tab.table.update(cx, |t, cx| {
            t.delegate_mut().buffer.begin_execution();
            t.delegate_mut().rebuild_columns();
            t.refresh(cx);
        });
        tab.results_tab = ResultsViewTab::Messages;
        self.results_open = true;
        self.status_message = Some(format!("Streaming {}...", path.display()));
        cx.notify();

        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
            let started = std::time::Instant::now();
            let total_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let opts = ExecutionOptions {
                query: QueryOptions {
                    channel_capacity: 8,
                    batch_size: 256,
                    max_rows: Some(100),
                },
                read_only: false,
            };

            let stream_res = rt.rt.spawn({
                let core = Arc::clone(&rt.core);
                let path = path.clone();
                async move { core.execute_file(session_id, &path, opts, false).await }
            });

            let mut my_exec_id = None;
            let mut final_msg = None;
            let mut terminal_event: Option<QueryEvent> = None;
            match stream_res.await {
                Ok(Ok(mut stream)) => {
                    let exec_id = stream.execution_id;
                    my_exec_id = Some(exec_id);
                    let _ = this.update(cx, |ws, cx| {
                        if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.active_execution = Some(exec_id);
                        }
                        cx.notify();
                    });

                    let mut executed = 0usize;
                    while let Some(ev) = stream.events.recv().await {
                        match ev {
                            ExecutionEvent::Query(QueryEvent::Error(DbError::Cancelled)) => {
                                final_msg = Some(format!(
                                    "Stream execution cancelled after {executed} statements."
                                ));
                                terminal_event = Some(QueryEvent::Error(DbError::Cancelled));
                                break;
                            }
                            ExecutionEvent::Query(QueryEvent::Error(e)) => {
                                let err_text = e.to_string();
                                final_msg = Some(format!(
                                    "Stopped at statement #{}: {err_text}",
                                    executed + 1
                                ));
                                terminal_event = Some(QueryEvent::Error(e));
                                break;
                            }
                            ExecutionEvent::StatementFinished { success, .. } => {
                                if success {
                                    executed += 1;
                                    if executed.is_multiple_of(25) {
                                        let msg = format!(
                                            "Streaming {}: {executed} statements ({:.1} MB)...",
                                            path.display(),
                                            total_bytes as f64 / (1024.0 * 1024.0)
                                        );
                                        let _ = this.update(cx, |ws, cx| {
                                            ws.status_message = Some(msg);
                                            cx.notify();
                                        });
                                    }
                                } else {
                                    break;
                                }
                            }
                            ExecutionEvent::ScriptCompleted { .. }
                                if final_msg.is_none() => {
                                    final_msg = Some(format!(
                                        "Streamed {} successfully ({executed} statements · {:.1} MB)",
                                        path.display(),
                                        total_bytes as f64 / (1024.0 * 1024.0)
                                    ));
                                    terminal_event = Some(QueryEvent::Complete {
                                        rows_affected: Some(executed as u64),
                                        total_rows_streamed: 0,
                                        duration_ms: started.elapsed().as_millis() as u64,
                                    });
                                }
                            _ => {}
                        }
                    }
                    if terminal_event.is_none() {
                        terminal_event = Some(QueryEvent::Complete {
                            rows_affected: Some(executed as u64),
                            total_rows_streamed: 0,
                            duration_ms: started.elapsed().as_millis() as u64,
                        });
                    }
                }
                Ok(Err(e)) => {
                    let msg = format!("Failed to stream file: {e}");
                    final_msg = Some(msg.clone());
                    terminal_event = Some(QueryEvent::Error(DbError::Internal(msg)));
                }
                Err(e) => {
                    let msg = format!("Stream task failed: {e}");
                    final_msg = Some(msg.clone());
                    terminal_event = Some(QueryEvent::Error(DbError::Internal(msg)));
                }
            }

            let _ = this.update(cx, |ws, cx| {
                if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if my_exec_id.is_none() || tab.active_execution == my_exec_id {
                        tab.active_execution = None;
                    }
                    if let Some(ev) = terminal_event {
                        tab.table.update(cx, |t, cx| {
                            t.delegate_mut().buffer.consume_event(ev);
                            t.delegate_mut().rebuild_columns();
                            t.refresh(cx);
                        });
                    }
                }
                if let Some(msg) = final_msg {
                    ws.status_message = Some(msg);
                }
                cx.notify();
            });
        })
        .detach();
    }


    pub(super) fn select_current_statement(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let (full_sql, cursor) = {
            let editor = tab.editor.read(cx);
            (editor.value().to_string(), editor.cursor())
        };
        let engine = self.active_engine();
        if let Some(stmt) = statement_at_cursor(&full_sql, cursor, engine) {
            let editor = tab.editor.clone();
            editor.update(cx, |e, cx| {
                e.set_selected_range(stmt.range, cx);
            });
            cx.notify();
        }
    }

    pub(super) fn format_active_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        if tab.large_file_preview.is_some() {
            self.status_message = Some("Formatting is disabled in large-file preview mode.".into());
            cx.notify();
            return;
        }
        let engine = self.active_engine();
        if engine.query_language() != dbmng_database::QueryLanguage::Sql {
            self.status_message = Some("SQL formatting is not applicable to this engine.".into());
            cx.notify();
            return;
        }

        let (full_sql, sel_range) = {
            let editor = tab.editor.read(cx);
            (editor.value().to_string(), editor.selected_range())
        };
        if full_sql.trim().is_empty() {
            return;
        }

        let editor = tab.editor.clone();
        if !sel_range.is_empty()
            && sel_range.end <= full_sql.len()
            && full_sql.is_char_boundary(sel_range.start)
            && full_sql.is_char_boundary(sel_range.end)
        {
            let formatted_slice = format_sql(&full_sql[sel_range.clone()], engine);
            if formatted_slice == full_sql[sel_range.clone()] {
                return;
            }
            let mut updated =
                String::with_capacity(full_sql.len() + formatted_slice.len());
            updated.push_str(&full_sql[..sel_range.start]);
            updated.push_str(&formatted_slice);
            updated.push_str(&full_sql[sel_range.end..]);
            let new_end = sel_range.start + formatted_slice.len();
            editor.update(cx, |e, cx| {
                e.set_value(updated, window, cx);
                e.set_selected_range(sel_range.start..new_end, cx);
            });
            self.status_message = Some("Formatted selected SQL.".into());
        } else {
            let formatted = format_sql(&full_sql, engine);
            if formatted == full_sql {
                return;
            }
            editor.update(cx, |e, cx| {
                e.set_value(formatted, window, cx);
            });
            self.status_message = Some("Formatted SQL.".into());
        }
        cx.notify();
    }


    pub(super) fn run_statement_at_cursor(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let engine = self.active_engine();
        let (selected, full_sql, cursor) = {
            let editor = tab.editor.read(cx);
            (
                editor.selected_value().trim().to_string(),
                editor.value().to_string(),
                editor.cursor(),
            )
        };

        let statements: Vec<String> = if !selected.is_empty() {
            let stmts = split_statements(&selected, engine);
            if stmts.is_empty() {
                vec![selected]
            } else {
                stmts.into_iter().map(|s| s.sql).collect()
            }
        } else if let Some(stmt) = statement_at_cursor(&full_sql, cursor, engine) {
            vec![stmt.sql]
        } else {
            let trimmed = full_sql.trim().to_string();
            if trimmed.is_empty() {
                Vec::new()
            } else {
                vec![trimmed]
            }
        };

        if statements.is_empty() {
            self.status_message = Some("Nothing to execute.".into());
            cx.notify();
            return;
        }
        self.execute_script(statements, cx);
    }

    pub(super) fn explain_statement_at_cursor(&mut self, analyze: bool, cx: &mut Context<Self>) {
        let Some((_, session, _, _)) = self.active_tab_session() else {
            self.status_message =
                Some("Connect this tab to a database before running EXPLAIN.".into());
            cx.notify();
            return;
        };
        if !session.capabilities().supports_explain {
            self.status_message = Some(format!(
                "EXPLAIN is not supported for {}.",
                session.engine().display_name()
            ));
            cx.notify();
            return;
        }
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let engine = session.engine();
        let (selected, full_sql, cursor) = {
            let editor = tab.editor.read(cx);
            (
                editor.selected_value().trim().to_string(),
                editor.value().to_string(),
                editor.cursor(),
            )
        };
        let target_stmt = if !selected.is_empty() {
            split_statements(&selected, engine)
                .into_iter()
                .next()
                .map(|s| s.sql)
                .unwrap_or(selected)
        } else if let Some(stmt) = statement_at_cursor(&full_sql, cursor, engine) {
            stmt.sql
        } else {
            full_sql.trim().to_string()
        };

        match build_explain_sql(&target_stmt, engine, analyze) {
            Ok(explain_sql) => self.execute_sql(explain_sql, cx),
            Err(err) => {
                self.status_message = Some(err);
                cx.notify();
            }
        }
    }

    pub(super) fn run_all_statements(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        // Stream large on-disk SQL files directly from disk instead of parsing the whole buffer on the UI thread.
        if tab.large_file_preview.is_some()
            || (tab.file_path.is_some()
                && !tab.dirty
                && tab.editor.read(cx).text().len() > LARGE_SQL_THRESHOLD)
        {
            self.stream_execute_sql_file(self.active_tab_idx, cx);
            return;
        }
        let full_sql = tab.editor.read(cx).value().to_string();
        let engine = self.active_engine();
        let stmts: Vec<String> = split_statements(&full_sql, engine)
            .into_iter()
            .map(|s| s.sql)
            .filter(|s| !s.trim().is_empty())
            .collect();
        if stmts.is_empty() {
            self.status_message = Some("Nothing to execute.".into());
            cx.notify();
            return;
        }
        self.execute_script(stmts, cx);
    }

    pub(super) fn execute_sql(&mut self, sql: String, cx: &mut Context<Self>) {
        self.execute_script(vec![sql], cx);
    }

    /// Execute one or more SQL statements sequentially through the managed `DbmngCore`
    /// execution stream (unifying read-only policy, history recording, and cancellation).
    pub(super) fn execute_script(&mut self, statements: Vec<String>, cx: &mut Context<Self>) {
        let Some(tab_id) = self.tabs.get(self.active_tab_idx).map(|t| t.id) else {
            return;
        };
        let engine = self.tab_engine(tab_id);
        let mut var_names = Vec::new();
        for stmt in &statements {
            for name in extract_variables(stmt, engine) {
                if !var_names.contains(&name) {
                    var_names.push(name);
                }
            }
        }
        if !var_names.is_empty() {
            self.pending_var_prompt = Some((tab_id, statements, var_names));
            self.var_prompt_inputs.clear();
            cx.notify();
            return;
        }
        self.execute_script_after_vars(tab_id, statements, cx);
    }

    pub(super) fn execute_script_after_vars(
        &mut self,
        tab_id: Uuid,
        statements: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let engine = self.tab_engine(tab_id);
        let warnings = detect_destructive_statements(&statements, engine);
        if !warnings.is_empty() {
            self.pending_destructive_exec = Some((tab_id, statements, warnings));
            cx.notify();
            return;
        }
        self.execute_script_confirmed(tab_id, statements, cx);
    }

}
