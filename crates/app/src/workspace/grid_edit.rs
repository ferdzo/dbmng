use std::sync::Arc;

use dbmng_core::{ExecutionEvent, ExecutionOptions, SessionId};
use dbmng_database::{DbError, QueryEvent, QueryOptions};
use dbmng_result_engine::{
    EditableTableContext, ExecutionStatus, StagedValue, generate_staged_sql,
};
use dbmng_sql_engine::extract_single_table_select;
use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::*;
use uuid::Uuid;

use super::DbmngWorkspace;
use super::state::ResultsViewTab;

pub(super) struct StagedReviewState {
    pub(super) tab_id: Uuid,
    pub(super) table_label: String,
    pub(super) conn_name: String,
    pub(super) summary: String,
    pub(super) statements: Vec<String>,
    pub(super) error: Option<String>,
    pub(super) has_deletes: bool,
}

impl DbmngWorkspace {
    pub(super) fn resolve_tab_edit_context(
        &mut self,
        tab_id: Uuid,
        conn_id: Uuid,
        session_id: SessionId,
        stmt_sql: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(conn_cfg) = self.connections.iter().find(|c| c.id == conn_id).cloned() else {
            return;
        };
        if conn_cfg.read_only {
            return;
        }
        let engine = conn_cfg.engine;
        let Some(target) = extract_single_table_select(stmt_sql, engine) else {
            return;
        };

        let Some(tab_idx) = self.tab_index_by_id(tab_id) else {
            return;
        };
        let is_dedicated = self.tabs[tab_idx].dedicated_session.is_some();
        let session_info = if is_dedicated {
            self.tabs[tab_idx]
                .dedicated_session
                .as_ref()
                .and_then(|d| d.session_info.clone())
        } else {
            self.live_connections
                .get(&conn_id)
                .and_then(|l| l.session_info.clone())
        };

        let database = session_info
            .as_ref()
            .and_then(|i| i.current_database.clone())
            .or_else(|| conn_cfg.database.clone())
            .unwrap_or_default();
        let namespace = target
            .namespace
            .clone()
            .or_else(|| {
                session_info
                    .as_ref()
                    .and_then(|i| i.current_namespace.clone())
            })
            .unwrap_or_else(|| database.clone());

        let result_cols = self.tabs[tab_idx]
            .table
            .read(cx)
            .delegate()
            .buffer
            .columns
            .clone();
        if result_cols.is_empty() {
            return;
        }

        let cached_details = self
            .live_connections
            .get(&conn_id)
            .and_then(|live| {
                live.catalog
                    .get_table_details(&database, &namespace, &target.table)
            })
            .cloned();

        let table_name = target.table.clone();
        let target_ns = target.namespace.clone();
        if let Some(details) = cached_details {
            let edit_ctx = EditableTableContext::from_table_details(
                engine,
                target_ns,
                table_name.clone(),
                &result_cols,
                &details,
            );
            if let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) {
                tab.table.update(cx, |t, cx| {
                    t.delegate_mut().set_sql_context(engine, Some(table_name));
                    t.delegate_mut().edit_ctx = edit_ctx;
                    t.refresh(cx);
                });
                cx.notify();
            }
            return;
        }

        let expected_col_names: Vec<String> = result_cols.iter().map(|c| c.name.clone()).collect();
        let core = Arc::clone(&self.runtime.core);
        let rt_handle = self.runtime.rt.handle();
        let db_fetch = database.clone();
        let ns_fetch = namespace.clone();
        let tbl_fetch = table_name.clone();
        let task = rt_handle.spawn(async move {
            core.table_details(session_id, &db_fetch, &ns_fetch, &tbl_fetch, false)
                .await
        });

        cx.spawn(async move |this, cx| {
            let Ok(Ok(details)) = task.await else {
                return;
            };
            let _ = this.update(cx, |ws, cx| {
                if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                    live.catalog.set_table_details(
                        database,
                        namespace,
                        table_name.clone(),
                        details.clone(),
                    );
                }
                let Some(tab) = ws.tabs.iter().find(|t| t.id == tab_id) else {
                    return;
                };
                if tab.active_execution.is_some() {
                    return;
                }
                let current_col_names: Vec<String> = tab
                    .table
                    .read(cx)
                    .delegate()
                    .buffer
                    .columns
                    .iter()
                    .map(|c| c.name.clone())
                    .collect();
                if current_col_names != expected_col_names {
                    return;
                }
                let edit_ctx = EditableTableContext::from_table_details(
                    engine,
                    target_ns,
                    table_name.clone(),
                    &result_cols,
                    &details,
                );
                tab.table.update(cx, |t, cx| {
                    t.delegate_mut().set_sql_context(engine, Some(table_name));
                    t.delegate_mut().edit_ctx = edit_ctx;
                    t.refresh(cx);
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn stage_value_viewer_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cell) = self.value_viewer_cell.clone() else {
            return;
        };
        if !cell.editable {
            return;
        }
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let new_text = self.value_viewer_editor.read(cx).value().to_string();
        let table = tab.table.clone();

        if let Some(insert_idx) = cell.insert_row_idx {
            let page_len = table.read(cx).delegate().buffer.current_page_range().len();
            table.update(cx, |t, cx| {
                t.delegate_mut().changes.set_inserted_cell(
                    insert_idx,
                    cell.col_idx,
                    StagedValue::Text(new_text),
                );
                t.refresh(cx);
            });
            self.sync_value_viewer_from_table(
                &table,
                page_len + insert_idx,
                cell.col_idx + 1,
                window,
                cx,
            );
            self.status_message = Some("Staged new row value.".into());
        } else if let Some(raw_row_idx) = cell.raw_row_idx {
            let row_ix = cell.row_num.saturating_sub(1);
            let page_start = table.read(cx).delegate().buffer.current_page_range().start;
            table.update(cx, |t, cx| {
                if let Some(orig) = t
                    .delegate()
                    .buffer
                    .raw_row(raw_row_idx)
                    .and_then(|r| r.get(cell.col_idx))
                    .cloned()
                {
                    t.delegate_mut().changes.stage_cell_edit(
                        raw_row_idx,
                        cell.col_idx,
                        StagedValue::Text(new_text),
                        &orig,
                    );
                }
                t.refresh(cx);
            });
            self.sync_value_viewer_from_table(
                &table,
                row_ix.saturating_sub(page_start),
                cell.col_idx + 1,
                window,
                cx,
            );
            self.status_message = Some("Staged cell edit.".into());
        }
        cx.notify();
    }

    pub(super) fn stage_value_viewer_null(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cell) = self.value_viewer_cell.clone() else {
            return;
        };
        if !cell.editable || !cell.nullable {
            return;
        }
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let table = tab.table.clone();

        if let Some(insert_idx) = cell.insert_row_idx {
            let page_len = table.read(cx).delegate().buffer.current_page_range().len();
            table.update(cx, |t, cx| {
                t.delegate_mut().changes.set_inserted_cell(
                    insert_idx,
                    cell.col_idx,
                    StagedValue::Null,
                );
                t.refresh(cx);
            });
            self.sync_value_viewer_from_table(
                &table,
                page_len + insert_idx,
                cell.col_idx + 1,
                window,
                cx,
            );
            self.status_message = Some("Staged NULL for new row cell.".into());
        } else if let Some(raw_row_idx) = cell.raw_row_idx {
            let row_ix = cell.row_num.saturating_sub(1);
            let page_start = table.read(cx).delegate().buffer.current_page_range().start;
            table.update(cx, |t, cx| {
                if let Some(orig) = t
                    .delegate()
                    .buffer
                    .raw_row(raw_row_idx)
                    .and_then(|r| r.get(cell.col_idx))
                    .cloned()
                {
                    t.delegate_mut().changes.stage_cell_edit(
                        raw_row_idx,
                        cell.col_idx,
                        StagedValue::Null,
                        &orig,
                    );
                }
                t.refresh(cx);
            });
            self.sync_value_viewer_from_table(
                &table,
                row_ix.saturating_sub(page_start),
                cell.col_idx + 1,
                window,
                cx,
            );
            self.status_message = Some("Staged NULL value.".into());
        }
        cx.notify();
    }

    pub(super) fn revert_value_viewer_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cell) = self.value_viewer_cell.clone() else {
            return;
        };
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let table = tab.table.clone();

        if let Some(insert_idx) = cell.insert_row_idx {
            let page_len = table.read(cx).delegate().buffer.current_page_range().len();
            table.update(cx, |t, cx| {
                t.delegate_mut()
                    .changes
                    .revert_inserted_cell(insert_idx, cell.col_idx);
                t.refresh(cx);
            });
            self.sync_value_viewer_from_table(
                &table,
                page_len + insert_idx,
                cell.col_idx + 1,
                window,
                cx,
            );
        } else if let Some(raw_row_idx) = cell.raw_row_idx {
            let row_ix = cell.row_num.saturating_sub(1);
            let page_start = table.read(cx).delegate().buffer.current_page_range().start;
            table.update(cx, |t, cx| {
                t.delegate_mut()
                    .changes
                    .revert_cell(raw_row_idx, cell.col_idx);
                t.refresh(cx);
            });
            self.sync_value_viewer_from_table(
                &table,
                row_ix.saturating_sub(page_start),
                cell.col_idx + 1,
                window,
                cx,
            );
        }
        self.status_message = Some("Reverted cell edit.".into());
        cx.notify();
    }

    pub(super) fn add_staged_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let table = tab.table.clone();
        let (page_len, first_editable_col, insert_idx) = {
            let mut result = None;
            table.update(cx, |t, cx| {
                let d = t.delegate_mut();
                let Some(edit_ctx) = d.edit_ctx.as_ref() else {
                    return;
                };
                let first_col = edit_ctx
                    .columns
                    .iter()
                    .position(|c| c.as_ref().is_some_and(|col| !col.is_primary_key))
                    .or_else(|| edit_ctx.columns.iter().position(Option::is_some))
                    .unwrap_or(0);
                let page_len = d.buffer.current_page_range().len();
                let ins_idx = d.changes.add_inserted_row();
                t.refresh(cx);
                result = Some((page_len, first_col, ins_idx));
            });
            match result {
                Some(v) => v,
                None => return,
            }
        };

        self.value_viewer_open = true;
        self.sync_value_viewer_from_table(
            &table,
            page_len + insert_idx,
            first_editable_col + 1,
            window,
            cx,
        );
        self.status_message = Some("Added staged row — edit values and Review SQL.".into());
        cx.notify();
    }

    pub(super) fn delete_selected_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let table = tab.table.clone();
        let selected = {
            let t = table.read(cx);
            t.selected_row()
                .or_else(|| t.selected_cell().map(|(r, _)| r))
        };
        let Some(row_ix) = selected else {
            self.status_message = Some("Select a row in the result grid first.".into());
            cx.notify();
            return;
        };

        let mut msg = None;
        table.update(cx, |t, cx| {
            let d = t.delegate_mut();
            if d.edit_ctx.is_none() {
                return;
            }
            let page = d.buffer.current_page_range();
            let page_len = page.len();
            if row_ix >= page_len {
                let insert_idx = row_ix - page_len;
                d.changes.remove_inserted_row(insert_idx);
                msg = Some("Removed staged row.".to_string());
            } else if let Some(raw_idx) = d.buffer.raw_row_index(page.start + row_ix) {
                let deleted = d.changes.toggle_delete_row(raw_idx);
                msg = Some(if deleted {
                    "Marked row for deletion.".to_string()
                } else {
                    "Unmarked row deletion.".to_string()
                });
            }
            t.refresh(cx);
        });

        if let Some(m) = msg {
            self.status_message = Some(m);
            self.value_viewer_cell = None;
            self.refresh_value_viewer_editor(window, cx);
            cx.notify();
        }
    }

    pub(super) fn discard_staged_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_staged_review = None;
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            let table = tab.table.clone();
            table.update(cx, |t, cx| {
                t.delegate_mut().changes.clear();
                t.refresh(cx);
            });
            if let Some((r, c)) = table.read(cx).selected_cell()
                && c > 0
            {
                let page_len = table.read(cx).delegate().buffer.current_page_range().len();
                if r < page_len {
                    self.sync_value_viewer_from_table(&table, r, c, window, cx);
                } else {
                    self.value_viewer_cell = None;
                    self.refresh_value_viewer_editor(window, cx);
                }
            }
        }
        self.status_message = Some("Discarded staged changes.".into());
        cx.notify();
    }

    pub(super) fn open_staged_review(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let conn_name = tab
            .connection_id
            .and_then(|cid| self.connections.iter().find(|c| c.id == cid))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "current connection".to_string());

        let review = {
            let t = tab.table.read(cx);
            let d = t.delegate();
            let Some(edit_ctx) = d.edit_ctx.as_ref() else {
                return;
            };
            if d.changes.is_empty() {
                return;
            }
            let summary = d.changes.summary();
            let has_deletes = d.changes.has_deletes();
            let table_label = edit_ctx.qualified_table();
            match generate_staged_sql(edit_ctx, &d.buffer, &d.changes) {
                Ok(statements) => StagedReviewState {
                    tab_id,
                    table_label,
                    conn_name,
                    summary,
                    statements,
                    error: None,
                    has_deletes,
                },
                Err(err) => StagedReviewState {
                    tab_id,
                    table_label,
                    conn_name,
                    summary,
                    statements: Vec::new(),
                    error: Some(err),
                    has_deletes,
                },
            }
        };

        self.pending_staged_review = Some(review);
        cx.notify();
    }

    pub(super) fn apply_staged_changes(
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
        let Some((_, session_id, _)) = self.tab_session_id(tab_idx) else {
            self.status_message =
                Some("Connection is unavailable — reconnect before applying changes.".into());
            cx.notify();
            return;
        };
        let stmt_count = statements.len();
        let refresh_sql = self.tabs[tab_idx]
            .result_sets
            .get(self.tabs[tab_idx].active_result_set_idx)
            .map(|rs| rs.sql.clone());
        let rt = Arc::clone(&self.runtime);

        self.status_message = Some(format!("Applying {stmt_count} staged statement(s)..."));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let opts = ExecutionOptions {
                query: QueryOptions {
                    channel_capacity: 16,
                    batch_size: 256,
                    max_rows: Some(100),
                },
                read_only: false,
            };
            let stream_res = rt.rt.spawn({
                let core = Arc::clone(&rt.core);
                async move {
                    core.execute_statements_transactional(session_id, statements, opts)
                        .await
                }
            });

            let mut error_msg: Option<String> = None;
            match stream_res.await {
                Ok(Ok(mut stream)) => {
                    while let Some(ev) = stream.events.recv().await {
                        if let ExecutionEvent::Query(QueryEvent::Error(err)) = ev {
                            error_msg = Some(err.to_string());
                        }
                    }
                }
                Ok(Err(e)) => error_msg = Some(e.to_string()),
                Err(e) => error_msg = Some(format!("Apply task failed: {e}")),
            }

            let _ = this.update(cx, |ws, cx| {
                if let Some(err) = error_msg {
                    if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.table.update(cx, |t, cx| {
                            t.delegate_mut().buffer.error = Some(DbError::Internal(err.clone()));
                            t.delegate_mut().buffer.status = ExecutionStatus::Failed;
                            t.refresh(cx);
                        });
                        tab.results_tab = ResultsViewTab::Messages;
                    }
                    ws.status_message = Some(format!("Apply failed (rolled back): {err}"));
                    cx.notify();
                    return;
                }

                if let Some(tab) = ws.tabs.iter().find(|t| t.id == tab_id) {
                    tab.table.update(cx, |t, cx| {
                        t.delegate_mut().changes.clear();
                        t.refresh(cx);
                    });
                }
                ws.reset_value_viewer();
                ws.status_message = Some(format!("Applied {stmt_count} staged statement(s)."));
                if let Some(sql) = refresh_sql
                    && ws.tab_index_by_id(tab_id).is_some()
                {
                    ws.execute_script_confirmed(tab_id, vec![sql], cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn render_staged_review_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(review) = self.pending_staged_review.as_ref() else {
            return div().into_any_element();
        };
        let p = self.palette;
        let tab_id = review.tab_id;
        let table_label = review.table_label.clone();
        let conn_name = review.conn_name.clone();
        let summary = review.summary.clone();
        let error = review.error.clone();
        let statements = review.statements.clone();
        let has_deletes = review.has_deletes;
        let sql_preview = statements.join("\n");
        let can_apply = error.is_none() && !statements.is_empty();

        div()
            .id("staged-review-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, window, cx| {
                this.pending_staged_review = None;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("staged-review-dialog")
                    .w(px(580.0))
                    .max_h(px(480.0))
                    .bg(p.elevated)
                    .border_1()
                    .border_color(p.border_strong)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if has_deletes { p.warning } else { p.fg_primary })
                                    .child("Review staged changes"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.fg_secondary)
                                    .child(format!("{table_label} · {conn_name} · {summary}")),
                            ),
                    )
                    .child(if let Some(err) = error {
                        div()
                            .p_3()
                            .bg(p.panel)
                            .border_1()
                            .border_color(p.error)
                            .text_size(px(12.0))
                            .text_color(p.error)
                            .child(err)
                            .into_any_element()
                    } else {
                        div()
                            .p_3()
                            .bg(p.panel)
                            .border_1()
                            .border_color(p.border_subtle)
                            .max_h(px(280.0))
                            .overflow_y_scrollbar()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .children(statements.iter().enumerate().map(|(i, stmt)| {
                                div()
                                    .id(("staged-sql-line", i))
                                    .text_size(px(11.5))
                                    .font_family("monospace")
                                    .text_color(p.fg_primary)
                                    .child(stmt.clone())
                            }))
                            .into_any_element()
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(if can_apply {
                                Button::new("staged-review-copy")
                                    .ghost()
                                    .small()
                                    .label("Copy SQL")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy_text(sql_preview.clone(), "staged SQL", cx);
                                    }))
                                    .into_any_element()
                            } else {
                                div().into_any_element()
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("staged-review-cancel")
                                            .ghost()
                                            .small()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pending_staged_review = None;
                                                this.restore_workspace_focus(window, cx);
                                                cx.notify();
                                            })),
                                    )
                                    .child(if can_apply {
                                        let apply_bg = if has_deletes { p.error } else { p.accent };
                                        div()
                                            .id("staged-review-apply")
                                            .focusable()
                                            .h(px(28.0))
                                            .px(px(12.0))
                                            .bg(apply_bg)
                                            .hover(|s| s.bg(apply_bg.opacity(0.9)))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.fg_inverse)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if let Some(rev) = this.pending_staged_review.take()
                                                {
                                                    this.restore_workspace_focus(window, cx);
                                                    this.apply_staged_changes(
                                                        tab_id,
                                                        rev.statements,
                                                        cx,
                                                    );
                                                }
                                            }))
                                            .child("Apply in Transaction")
                                            .into_any_element()
                                    } else {
                                        div().into_any_element()
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }
}
