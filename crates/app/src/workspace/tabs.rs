use std::rc::Rc;
use std::sync::Arc;

use chrono::Utc;
use dbmng_result_engine::ResultBuffer;
use dbmng_sql_engine::{SqlDiagnostic, diagnose};
use dbmng_storage::SavedQuery;
use gpui_kit::component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_kit::component::input::{EditorState, InputEvent, InputState, RopeExt};
use gpui_kit::component::table::{TableEvent, TableState};
use gpui_kit::*;
use uuid::Uuid;

use crate::completion::SqlCompletionProvider;
use crate::result_table::ResultTableDelegate;

use super::DbmngWorkspace;
use super::state::*;

pub(super) fn sync_editor_diagnostics(
    editor: &Entity<EditorState>,
    diagnostics: &[SqlDiagnostic],
    cx: &mut Context<DbmngWorkspace>,
) {
    editor.update(cx, |state, cx| {
        let rope = state.text().clone();
        let text_len = rope.len();
        if let Some(diag_set) = state.diagnostics_mut() {
            diag_set.reset(&rope);
            for d in diagnostics {
                let start = d.range.start.min(text_len);
                let end = d.range.end.min(text_len).max(start);
                let start_pos = rope.offset_to_position(start);
                let end_pos = rope.offset_to_position(end);
                diag_set.push(
                    Diagnostic::new(start_pos..end_pos, d.message.clone())
                        .with_severity(DiagnosticSeverity::Error)
                        .with_source("SQL"),
                );
            }
            cx.notify();
        }
    });
}

impl DbmngWorkspace {
    pub(super) fn refresh_active_tab_diagnostics(&mut self, cx: &mut Context<Self>) {
        let engine = self.active_engine();
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let editor = tab.editor.clone();
        let diags = if editor.read(cx).text().len() > LARGE_SQL_THRESHOLD {
            Vec::new()
        } else {
            let sql = editor.read(cx).value().to_string();
            diagnose(&sql, engine)
        };
        if let Some(tab) = self.tabs.get_mut(self.active_tab_idx) {
            tab.diagnostics = diags.clone();
        }
        sync_editor_diagnostics(&editor, &diags, cx);
    }

    pub(super) fn add_tab(
        &mut self,
        title: String,
        initial_sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab_id = Uuid::new_v4();
        let completion_provider =
            Rc::new(SqlCompletionProvider::new(self.completion_state.clone()));

        let is_large = initial_sql.len() > LARGE_SQL_THRESHOLD;
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx).default_value(initial_sql.clone());
            if is_large {
                // Disable soft-wrap on large files so gpui-base doesn't synchronously shape
                // thousands of lines on the UI thread; viewport virtualization handles the rest.
                state = state.soft_wrap(false);
            } else {
                state = state.language("sql");
            }
            state.lsp_mut().completion_provider = Some(completion_provider);
            state
        });
        let weak_editor = editor.downgrade();
        let comp_state = self.completion_state.clone();
        editor.update(cx, |state, cx| {
            state.create_line_decorations_collection(
                Rc::new(ActiveStatementDecorator {
                    editor: weak_editor,
                    completion_state: comp_state,
                }),
                cx,
            );
        });

        let filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter fetched results..."));

        let sub_editor = cx.subscribe(&editor, move |this, editor, event, cx| {
            if matches!(event, InputEvent::Change) {
                let diags = if editor.read(cx).text().len() > LARGE_SQL_THRESHOLD {
                    Vec::new()
                } else {
                    let sql = editor.read(cx).value().to_string();
                    diagnose(&sql, this.active_engine())
                };
                sync_editor_diagnostics(&editor, &diags, cx);
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.diagnostics = diags;
                    tab.dirty = true;
                }
                cx.notify();
            }
        });

        let sub_filter = cx.subscribe(&filter_input, move |this, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                if let Some(tab) = this.tabs.iter().find(|t| t.id == tab_id) {
                    tab.table.update(cx, |table, cx| {
                        table.delegate_mut().buffer.set_filter(text);
                        table.refresh(cx);
                    });
                }
                cx.notify();
            }
        });

        let buffer = ResultBuffer::new(
            self.preferences.max_buffered_rows,
            self.preferences.page_size,
        );
        let palette = self.palette;
        let table = cx.new(|cx| {
            TableState::new(ResultTableDelegate::new(buffer, palette), window, cx)
                .col_resizable(true)
                .sortable(true)
                .cell_selectable(true)
        });

        let sub_table = cx.subscribe_in(
            &table,
            window,
            |this, table, event, window, cx| match event {
                TableEvent::SelectCell(row_ix, col_ix) => {
                    if *col_ix > 0 {
                        this.sync_value_viewer_from_table(table, *row_ix, *col_ix, window, cx);
                    }
                }
                TableEvent::DoubleClickedCell(row_ix, col_ix) if *col_ix > 0 => {
                    this.value_viewer_open = true;
                    this.sync_value_viewer_from_table(table, *row_ix, *col_ix, window, cx);
                }
                _ => {}
            },
        );

        let inherited_conn_id = self
            .active_tab_connection_id()
            .or(self.active_connection_id);
        let diags = if initial_sql.len() > LARGE_SQL_THRESHOLD {
            Vec::new()
        } else {
            diagnose(&initial_sql, self.active_engine())
        };
        sync_editor_diagnostics(&editor, &diags, cx);
        self.tabs.push(QueryTab {
            id: tab_id,
            saved_query_id: None,
            connection_id: inherited_conn_id,
            dedicated_session: None,
            file_path: None,
            file_mtime: None,
            external_change_detected: false,
            large_file_preview: None,
            active_execution: None,
            title,
            editor,
            dirty: false,
            table,
            result_sets: Vec::new(),
            active_result_set_idx: 0,
            results_tab: ResultsViewTab::Result,
            diagnostics: diags,
            filter_input,
            _subscriptions: vec![sub_editor, sub_filter, sub_table],
        });
        self.active_tab_idx = self.tabs.len() - 1;
        self.reset_value_viewer();
        cx.notify();
    }

    pub(super) fn tab_index_by_id(&self, tab_id: Uuid) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == tab_id)
    }

    fn clear_pending_modals_for_tab(&mut self, tab_id: Uuid) {
        if self.pending_close_tab == Some(tab_id) {
            self.pending_close_tab = None;
        }
        if self.save_dialog_tab.is_some_and(|(id, _)| id == tab_id) {
            self.save_dialog_tab = None;
        }
        if self
            .pending_destructive_exec
            .as_ref()
            .is_some_and(|(id, _, _)| *id == tab_id)
        {
            self.pending_destructive_exec = None;
        }
        if self
            .pending_staged_review
            .as_ref()
            .is_some_and(|r| r.tab_id == tab_id)
        {
            self.pending_staged_review = None;
        }
        if self
            .pending_var_prompt
            .as_ref()
            .is_some_and(|(id, _, _)| *id == tab_id)
        {
            self.pending_var_prompt = None;
            self.var_prompt_inputs.clear();
        }
    }

    fn teardown_tab(&mut self, tab: &mut QueryTab, cx: &App) {
        let sql = tab.editor.read(cx).value().to_string();
        if !sql.trim().is_empty() {
            self.closed_tabs.push(ClosedTabSnapshot {
                title: tab.title.clone(),
                sql,
            });
            while self.closed_tabs.len() > 20 {
                self.closed_tabs.remove(0);
            }
        }
        if let Some(exec_id) = tab.active_execution.take() {
            let core = Arc::clone(&self.runtime.core);
            self.runtime.rt.spawn(async move {
                let _ = core.cancel(exec_id).await;
            });
        }
        if let Some(ded) = tab.dedicated_session.take() {
            self.runtime.spawn_close_session(ded.session_id);
        }
        self.clear_pending_modals_for_tab(tab.id);
    }

    pub(super) fn close_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(idx) {
            let sql = tab.editor.read(cx).value().to_string();
            if tab.dirty && !sql.trim().is_empty() {
                self.pending_close_tab = Some(tab.id);
                cx.notify();
                return;
            }
        }
        self.force_close_tab(idx, window, cx);
    }

    pub(super) fn force_close_tab_by_id(
        &mut self,
        tab_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_pending_modals_for_tab(tab_id);
        if let Some(idx) = self.tab_index_by_id(tab_id) {
            self.force_close_tab(idx, window, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn force_close_tab(
        &mut self,
        idx: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if idx >= self.tabs.len() {
            return;
        }
        let mut tab = self.tabs.remove(idx);
        self.teardown_tab(&mut tab, cx);
        self.active_tab_idx = if self.tabs.is_empty() {
            0
        } else {
            self.active_tab_idx.min(self.tabs.len() - 1)
        };
        self.reset_value_viewer();
        self.persist_workspace_state(cx);
        cx.notify();
    }

    pub(super) fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(snap) = self.closed_tabs.pop() {
            self.add_tab(snap.title, snap.sql, window, cx);
            self.status_message = Some("Reopened closed tab.".into());
            cx.notify();
        }
    }

    pub(super) fn close_all_tabs(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dirty_id) = self.tabs.iter().find_map(|tab| {
            let sql = tab.editor.read(cx).value().to_string();
            (tab.dirty && !sql.trim().is_empty()).then_some(tab.id)
        }) {
            self.pending_close_tab = Some(dirty_id);
            cx.notify();
            return;
        }
        let mut tabs = std::mem::take(&mut self.tabs);
        for tab in &mut tabs {
            self.teardown_tab(tab, cx);
        }
        self.active_tab_idx = 0;
        self.reset_value_viewer();
        self.persist_workspace_state(cx);
        cx.notify();
    }

    pub(super) fn save_current_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_save_dialog(self.active_tab_idx, false, window, cx);
    }

    pub(super) fn open_save_dialog(
        &mut self,
        tab_idx: usize,
        close_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let sql = tab.editor.read(cx).value().to_string();
        if sql.trim().is_empty() {
            self.status_message = Some("Nothing to save — query tab is empty.".into());
            cx.notify();
            return;
        }

        // Guard against overwriting a huge file with its truncated preview!
        if tab.large_file_preview.is_some() {
            self.status_message = Some(
                "Large-file preview is read-only to protect your full SQL dump on disk.".into(),
            );
            cx.notify();
            return;
        }
        // If backed by a real SQL file on disk, save directly to that file!
        if let Some(path) = tab.file_path.clone() {
            self.write_tab_to_path(tab_id, path, close_after_save, window, cx);
            return;
        }

        // If already linked to a SavedQuery, update it in place without prompting.
        if let Some(existing_id) = tab.saved_query_id {
            let title = tab.title.clone();
            self.commit_save_query(
                tab_id,
                Some(existing_id),
                title,
                close_after_save,
                window,
                cx,
            );
            return;
        }

        let default_name = tab.title.clone();
        self.save_dialog_tab = Some((tab_id, close_after_save));
        self.save_name_input
            .update(cx, |s, cx| s.set_value(default_name, window, cx));
        self.save_name_input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(super) fn commit_save_query(
        &mut self,
        tab_id: Uuid,
        existing_id: Option<Uuid>,
        name: String,
        close_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clean_name = name.trim().to_string();
        if clean_name.is_empty() {
            return;
        }
        let Some(tab_idx) = self.tab_index_by_id(tab_id) else {
            self.save_dialog_tab = None;
            return;
        };
        let Some(tab) = self.tabs.get_mut(tab_idx) else {
            self.save_dialog_tab = None;
            return;
        };
        let sql = tab.editor.read(cx).value().to_string();
        let conn_id = tab.connection_id;
        let id = existing_id.unwrap_or_else(Uuid::new_v4);
        tab.saved_query_id = Some(id);
        tab.title = clean_name.clone();
        tab.dirty = false;

        let saved = SavedQuery {
            id,
            name: clean_name,
            connection_id: conn_id.or(self.active_connection_id),
            sql,
            updated_at: Utc::now(),
        };
        if let Ok(guard) = self.store.lock() {
            let _ = guard.save_query(&saved);
            self.saved_queries = guard.list_saved_queries().unwrap_or_default();
        }
        self.save_dialog_tab = None;
        self.status_message = Some(format!("Saved '{}' to Saved Queries", saved.name));
        self.persist_workspace_state(cx);
        if close_after_save {
            self.force_close_tab(tab_idx, window, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn duplicate_tab(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.get(idx) {
            let title = format!("{} (copy)", tab.title);
            let sql = tab.editor.read(cx).value().to_string();
            self.add_tab(title, sql, window, cx);
        }
    }

    pub(super) fn close_other_tabs(&mut self, keep_idx: usize, cx: &mut Context<Self>) {
        if keep_idx >= self.tabs.len() || self.tabs.len() <= 1 {
            return;
        }
        let keep_id = self.tabs[keep_idx].id;
        if let Some(dirty_id) = self.tabs.iter().find_map(|tab| {
            if tab.id == keep_id {
                return None;
            }
            let sql = tab.editor.read(cx).value().to_string();
            (tab.dirty && !sql.trim().is_empty()).then_some(tab.id)
        }) {
            self.pending_close_tab = Some(dirty_id);
            cx.notify();
            return;
        }
        let kept = self.tabs.remove(keep_idx);
        let mut to_close = std::mem::take(&mut self.tabs);
        for tab in &mut to_close {
            self.teardown_tab(tab, cx);
        }
        self.tabs.push(kept);
        self.active_tab_idx = 0;
        self.reset_value_viewer();
        self.persist_workspace_state(cx);
        cx.notify();
    }

    pub(super) fn delete_saved_query(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Ok(guard) = self.store.lock() {
            let _ = guard.delete_saved_query(id);
            self.saved_queries = guard.list_saved_queries().unwrap_or_default();
        }
        self.status_message = Some("Deleted saved query.".into());
        cx.notify();
    }

    pub(super) fn restore_workspace_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            let editor_focus = tab.editor.read(cx).focus_handle(cx);
            window.focus(&editor_focus, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
    }
}
