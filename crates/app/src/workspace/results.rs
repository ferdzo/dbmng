use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use dbmng_result_engine::{ExecutionStatus, ExportFormat};
use dbmng_storage::ThemePreference;
use gpui_kit::*;

use crate::theme::apply_graphite_theme;

use super::DbmngWorkspace;
use super::state::*;

impl DbmngWorkspace {
    pub(super) fn select_result_set(&mut self, idx: usize, cx: &mut Context<Self>) {
        // Switching to SQL execution closes any open Table Inspector so results are visible.
        self.inspected_table = None;
        self.reset_value_viewer();
        let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
            return;
        };
        let Some(rs) = tab.result_sets.get(idx) else {
            return;
        };
        let buf = rs.buffer.clone();
        let stmt_sql = rs.sql.clone();
        let tab_id = tab.id;
        let should_resolve = buf.status == ExecutionStatus::Completed && !buf.columns.is_empty();
        tab.active_result_set_idx = idx;
        tab.results_tab = ResultsViewTab::Result;
        tab.table.update(cx, |t, cx| {
            t.delegate_mut().clear_edit_state();
            t.delegate_mut().buffer = buf;
            t.delegate_mut().rebuild_columns();
            t.refresh(cx);
        });
        if should_resolve
            && let Some((conn_id, session_id, _)) = self.tab_session_id(self.active_tab_idx)
        {
            self.resolve_tab_edit_context(tab_id, conn_id, session_id, &stmt_sql, cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preferences.theme = match self.preferences.theme {
            ThemePreference::Dark => ThemePreference::Light,
            ThemePreference::Light => ThemePreference::Dark,
        };
        self.palette = apply_graphite_theme(self.preferences.theme, Some(window), cx);
        let palette = self.palette;
        if let Some(er) = &self.er_diagram {
            er.update(cx, |view, cx| view.set_palette(palette, cx));
        }
        for tab in &self.tabs {
            tab.table.update(cx, |t, cx| {
                t.delegate_mut().palette = palette;
                t.refresh(cx);
            });
        }
        if let Ok(guard) = self.store.lock() {
            let _ = guard.save_preferences(&self.preferences);
        }
        cx.notify();
    }

    pub(super) fn copy_text(&mut self, text: String, label: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status_message = Some(format!("Copied {label} to clipboard."));
        cx.notify();
    }

    pub(super) fn copy_selected_cell(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let (cell_text, fallback_row) = {
            let table = tab.table.read(cx);
            let buf = &table.delegate().buffer;
            let cell = table.selected_cell().and_then(|(row_ix, col_ix)| {
                if col_ix == 0 {
                    return None;
                }
                let visible_idx = buf.current_page_range().start + row_ix;
                buf.visible_row(visible_idx)
                    .and_then(|row| row.get(col_ix - 1))
                    .map(|v| v.to_display_string())
            });
            let row = table
                .selected_row()
                .or_else(|| table.selected_cell().map(|(r, _)| r))
                .and_then(|row_ix| {
                    let visible_idx = buf.current_page_range().start + row_ix;
                    buf.format_row_tsv(visible_idx)
                });
            (cell, row)
        };
        if let Some(text) = cell_text {
            self.copy_text(text, "cell", cx);
        } else if let Some(text) = fallback_row {
            self.copy_text(text, "row (TSV)", cx);
        } else {
            self.status_message = Some("Select a cell or row in the result grid first.".into());
            cx.notify();
        }
    }

    pub(super) fn copy_selected_row(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tsv = {
            let table = tab.table.read(cx);
            table
                .selected_row()
                .or_else(|| table.selected_cell().map(|(r, _)| r))
                .and_then(|row_ix| {
                    let buf = &table.delegate().buffer;
                    let visible_idx = buf.current_page_range().start + row_ix;
                    buf.format_row_tsv(visible_idx)
                })
        };
        if let Some(text) = tsv {
            self.copy_text(text, "row (TSV)", cx);
        } else {
            self.status_message = Some("Select a cell or row in the result grid first.".into());
            cx.notify();
        }
    }

    pub(super) fn copy_selected_row_json(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let json = {
            let table = tab.table.read(cx);
            table
                .selected_row()
                .or_else(|| table.selected_cell().map(|(r, _)| r))
                .and_then(|row_ix| {
                    let buf = &table.delegate().buffer;
                    let visible_idx = buf.current_page_range().start + row_ix;
                    buf.format_row_json(visible_idx)
                })
        };
        if let Some(text) = json {
            self.copy_text(text, "row (JSON)", cx);
        } else {
            self.status_message = Some("Select a cell or row in the result grid first.".into());
            cx.notify();
        }
    }

    pub(super) fn export_result(&mut self, format: ExportFormat, cx: &mut Context<Self>) {
        self.export_menu_open = false;
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let buffer = tab.table.read(cx).delegate().buffer.clone();
        if buffer.columns.is_empty() {
            self.status_message = Some("No result rows to export.".into());
            cx.notify();
            return;
        }
        let table_name = tab.title.trim().trim_end_matches(".sql").replace(' ', "_");
        let engine = self.active_engine();
        let start_dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = format!(
            "dbmng_export_{}.{}",
            Utc::now().format("%Y%m%d_%H%M%S"),
            format.extension()
        );

        let rx = cx.prompt_for_new_path(&start_dir, Some(&suggested));
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |ws, cx| {
                ws.status_message = Some(format!(
                    "Exporting {} to {}...",
                    format.label(),
                    path.display()
                ));
                cx.notify();
            });

            let write_path = path.clone();
            let write_res = rt
                .rt
                .spawn_blocking(move || {
                    buffer.export_to_file(&write_path, format, &table_name, engine)
                })
                .await;

            let msg = match write_res {
                Ok(Ok(())) => format!("Exported {} to {}", format.label(), path.display()),
                Ok(Err(e)) => format!("{} export failed: {e}", format.label()),
                Err(e) => format!("{} export task failed: {e}", format.label()),
            };
            let _ = this.update(cx, |ws, cx| {
                ws.status_message = Some(msg);
                cx.notify();
            });
        })
        .detach();
    }
}
