use std::sync::Arc;

use dbmng_core::{ExecutionEvent, ExecutionOptions};
use dbmng_database::{DbError, QueryEvent, QueryOptions};
use dbmng_result_engine::{ExecutionStatus, ResultBuffer};
use gpui_kit::*;
use uuid::Uuid;

use super::DbmngWorkspace;
use super::state::*;

impl DbmngWorkspace {
    pub(super) fn execute_script_confirmed(
        &mut self,
        tab_id: Uuid,
        statements: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_idx) = self.tab_index_by_id(tab_id) else {
            self.status_message = Some("Target query tab was closed.".into());
            cx.notify();
            return;
        };
        let is_running = self.tabs.get(tab_idx).is_some_and(|tab| {
            tab.active_execution.is_some()
                || tab.table.read(cx).delegate().buffer.status == ExecutionStatus::Running
        });
        if is_running {
            self.status_message =
                Some("A query is already running in this tab — stop it first.".into());
            cx.notify();
            return;
        }
        let Some((conn_id, session_id, is_dedicated)) = self.tab_session_id(tab_idx) else {
            let has_conn = self
                .tabs
                .get(tab_idx)
                .and_then(|t| t.connection_id)
                .is_some();
            if has_conn {
                self.status_message =
                    Some("Selected connection is disconnected — connect it to execute SQL.".into());
            } else {
                self.status_message = Some(
                    "No connection selected for this tab — pick a connection in the toolbar."
                        .into(),
                );
            }
            cx.notify();
            return;
        };

        // Switching to SQL execution closes any open Table Inspector and resets Value Viewer
        // so stale cell data from a previous query is never shown.
        self.inspected_table = None;
        self.reset_value_viewer();
        let Some(tab) = self.tabs.get_mut(tab_idx) else {
            return;
        };
        let max_buffered = self.preferences.max_buffered_rows;
        let page_size = self.preferences.page_size;
        let total_stmts = statements.len();

        tab.result_sets = statements
            .iter()
            .enumerate()
            .map(|(i, sql)| ScriptResultSet {
                statement_index: i,
                sql: sql.clone(),
                buffer: ResultBuffer::new(max_buffered, page_size),
            })
            .collect();
        tab.active_result_set_idx = 0;
        tab.table.update(cx, |t, cx| {
            t.delegate_mut().clear_edit_state();
            t.delegate_mut().buffer = ResultBuffer::new(max_buffered, page_size);
            t.delegate_mut().buffer.begin_execution();
            t.delegate_mut().rebuild_columns();
            t.refresh(cx);
        });
        tab.results_tab = ResultsViewTab::Result;
        self.results_open = true;
        self.status_message = Some(if total_stmts > 1 {
            format!("Executing statement 1/{total_stmts}...")
        } else {
            "Executing query...".into()
        });
        cx.notify();

        let rt = Arc::clone(&self.runtime);
        let max_rows = Some(max_buffered);

        cx.spawn(async move |this, cx| {
            let opts = ExecutionOptions {
                query: QueryOptions {
                    channel_capacity: 32,
                    batch_size: 256,
                    max_rows,
                },
                read_only: false,
            };

            let stream_res = rt.rt.spawn({
                let core = Arc::clone(&rt.core);
                async move { core.execute_statements(session_id, statements, opts).await }
            });

            let mut stream = match stream_res.await {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    let err_msg = e.to_string();
                    let _ = this.update(cx, |ws, cx| {
                        if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.table.update(cx, |t, cx| {
                                t.delegate_mut().buffer.consume_event(QueryEvent::Error(
                                    DbError::Internal(err_msg.clone()),
                                ));
                                t.refresh(cx);
                            });
                            let snap = tab.table.read(cx).delegate().buffer.clone();
                            if let Some(rs) = tab.result_sets.get_mut(0) {
                                rs.buffer = snap;
                            }
                            tab.results_tab = ResultsViewTab::Messages;
                        }
                        ws.status_message = Some(format!("Query error: {err_msg}"));
                        cx.notify();
                    });
                    return;
                }
                Err(e) => {
                    let err_msg = format!("Query task failed: {e}");
                    let _ = this.update(cx, |ws, cx| {
                        if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.active_execution = None;
                            tab.table.update(cx, |t, cx| {
                                t.delegate_mut().buffer.consume_event(QueryEvent::Error(
                                    DbError::Internal(err_msg.clone()),
                                ));
                                t.refresh(cx);
                            });
                            let snap = tab.table.read(cx).delegate().buffer.clone();
                            if let Some(rs) = tab.result_sets.get_mut(0) {
                                rs.buffer = snap;
                            }
                            tab.results_tab = ResultsViewTab::Messages;
                        }
                        ws.status_message = Some(err_msg);
                        cx.notify();
                    });
                    return;
                }
            };

            let exec_id = stream.execution_id;
            let _ = this.update(cx, |ws, cx| {
                if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.active_execution = Some(exec_id);
                }
                cx.notify();
            });

            let mut current_stmt_idx = 0usize;
            let mut total_duration_ms = 0u64;
            let mut stopped_on_error = false;
            let mut last_rows_idx: Option<usize> = None;

            while let Some(ev) = stream.events.recv().await {
                match ev {
                    ExecutionEvent::StatementStarted { index, .. } => {
                        current_stmt_idx = index;
                        if index > 0 {
                            let _ = this.update(cx, |ws, cx| {
                                if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                                    tab.active_result_set_idx = index;
                                    tab.table.update(cx, |t, cx| {
                                        t.delegate_mut().buffer =
                                            ResultBuffer::new(max_buffered, page_size);
                                        t.delegate_mut().buffer.begin_execution();
                                        t.delegate_mut().rebuild_columns();
                                        t.refresh(cx);
                                    });
                                }
                                ws.status_message = Some(format!(
                                    "Executing statement {}/{total_stmts}...",
                                    index + 1
                                ));
                                cx.notify();
                            });
                        }
                    }
                    ExecutionEvent::Query(qev) => {
                        if let QueryEvent::Complete { duration_ms, .. } = &qev {
                            total_duration_ms += *duration_ms;
                        }
                        let is_cols_or_done = matches!(
                            qev,
                            QueryEvent::Columns(_)
                                | QueryEvent::Complete { .. }
                                | QueryEvent::Error(_)
                        );
                        let stmt_idx = current_stmt_idx;
                        let _ = this.update(cx, |ws, cx| {
                            if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                                let more = tab.table.update(cx, |t, cx| {
                                    let m = t.delegate_mut().buffer.consume_event(qev);
                                    if is_cols_or_done {
                                        t.delegate_mut().rebuild_columns();
                                    }
                                    t.refresh(cx);
                                    m
                                });
                                if !more {
                                    let snap = tab.table.read(cx).delegate().buffer.clone();
                                    let status = snap.status;
                                    let has_cols = !snap.columns.is_empty();
                                    let rows_affected = snap.rows_affected;
                                    let total_rows = snap.total_rows_seen;
                                    let dur_ms = snap.duration_ms;
                                    let err_s = snap.error.as_ref().map(|e| format!("Error: {e}"));
                                    if has_cols {
                                        last_rows_idx = Some(stmt_idx);
                                    }
                                    if let Some(rs) = tab.result_sets.get_mut(stmt_idx) {
                                        rs.buffer = snap;
                                    }
                                    if status == ExecutionStatus::Failed
                                        || status == ExecutionStatus::Cancelled
                                    {
                                        stopped_on_error = true;
                                        tab.results_tab = ResultsViewTab::Messages;
                                    } else if total_stmts == 1
                                        && !has_cols
                                        && rows_affected.is_some()
                                    {
                                        tab.results_tab = ResultsViewTab::Messages;
                                    }
                                    if total_stmts == 1 {
                                        ws.status_message = match status {
                                            ExecutionStatus::Completed => {
                                                Some(format!("{total_rows} rows · {dur_ms} ms"))
                                            }
                                            ExecutionStatus::Cancelled => {
                                                Some("Query cancelled.".into())
                                            }
                                            ExecutionStatus::Failed => err_s,
                                            _ => None,
                                        };
                                    } else if status == ExecutionStatus::Failed {
                                        ws.status_message = Some(format!(
                                            "Stopped on error at statement {}/{total_stmts}",
                                            stmt_idx + 1
                                        ));
                                    } else if status == ExecutionStatus::Cancelled {
                                        ws.status_message = Some(format!(
                                            "Cancelled at statement {}/{total_stmts}",
                                            stmt_idx + 1
                                        ));
                                    }
                                }
                                cx.notify();
                            }
                        });
                    }
                    ExecutionEvent::StatementFinished { success, .. } => {
                        if !success {
                            stopped_on_error = true;
                        }
                    }
                    ExecutionEvent::ScriptCompleted { .. } => {}
                }
            }

            // Refresh session info & history once after script finishes
            let updated_info = rt
                .rt
                .spawn({
                    let core = Arc::clone(&rt.core);
                    async move { core.session_info(session_id).await.ok() }
                })
                .await
                .ok()
                .flatten();

            let _ = this.update(cx, |ws, cx| {
                if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id)
                    && tab.active_execution == Some(exec_id)
                {
                    tab.active_execution = None;
                }
                if let Some(info) = updated_info {
                    if is_dedicated {
                        if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id)
                            && let Some(ded) = tab.dedicated_session.as_mut()
                        {
                            ded.session_info = Some(info);
                        }
                    } else if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                        live.session_info = Some(info);
                    }
                }
                if let Ok(guard) = ws.store.lock() {
                    ws.query_history = guard.list_history(100).unwrap_or_default();
                }
                if total_stmts > 1 && !stopped_on_error {
                    if let Some(show_idx) = last_rows_idx
                        && let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id)
                        && let Some(rs) = tab.result_sets.get(show_idx)
                    {
                        let buf = rs.buffer.clone();
                        tab.active_result_set_idx = show_idx;
                        tab.results_tab = ResultsViewTab::Result;
                        tab.table.update(cx, |t, cx| {
                            t.delegate_mut().clear_edit_state();
                            t.delegate_mut().buffer = buf;
                            t.delegate_mut().rebuild_columns();
                            t.refresh(cx);
                        });
                    } else if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.results_tab = ResultsViewTab::Messages;
                    }
                    ws.status_message = Some(format!(
                        "Completed {total_stmts} statements · {total_duration_ms} ms"
                    ));
                }
                if !stopped_on_error
                    && let Some(show_idx) = last_rows_idx
                    && let Some(stmt_sql) = ws
                        .tabs
                        .iter()
                        .find(|t| t.id == tab_id)
                        .and_then(|t| t.result_sets.get(show_idx))
                        .map(|rs| rs.sql.clone())
                {
                    ws.resolve_tab_edit_context(tab_id, conn_id, session_id, &stmt_sql, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_active_query(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx)
            && let Some(exec_id) = tab.active_execution
        {
            self.status_message = Some("Cancelling query...".into());
            cx.notify();
            let core = Arc::clone(&self.runtime.core);
            self.runtime.rt.spawn(async move {
                let _ = core.cancel(exec_id).await;
            });
        }
    }

    pub(super) fn run_tx_command(&mut self, action: &'static str, cx: &mut Context<Self>) {
        let Some((conn_id, session_id, is_dedicated)) = self.active_tab_session_id() else {
            return;
        };
        let tab_id = self.tabs.get(self.active_tab_idx).map(|t| t.id);
        let rt = Arc::clone(&self.runtime);

        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let core = Arc::clone(&rt.core);
            rt.rt.spawn(async move {
                let res = match action {
                    "BEGIN" => core.begin_tx(session_id).await,
                    "COMMIT" => core.commit_tx(session_id).await,
                    "ROLLBACK" => core.rollback_tx(session_id).await,
                    _ => Ok(()),
                };
                let info = core.session_info(session_id).await.ok();
                let _ = tx.send((res, info));
            });

            if let Ok((res, info)) = rx.await {
                let _ = this.update(cx, |ws, cx| {
                    if let Some(i) = info {
                        if is_dedicated {
                            if let Some(tid) = tab_id
                                && let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tid)
                                && let Some(ded) = tab.dedicated_session.as_mut()
                            {
                                ded.session_info = Some(i);
                            }
                        } else if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                            live.session_info = Some(i);
                        }
                    }
                    ws.status_message = Some(match res {
                        Ok(()) => format!("Transaction {action} succeeded."),
                        Err(e) => format!("Transaction {action} failed: {e}"),
                    });
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
