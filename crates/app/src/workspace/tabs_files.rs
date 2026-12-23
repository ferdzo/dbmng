use std::path::PathBuf;
use std::sync::Arc;

use dbmng_storage::{PersistedTab, WorkspaceState};
use gpui_kit::*;
use uuid::Uuid;

use super::DbmngWorkspace;
use super::state::*;

pub(super) fn should_persist_tab_sql(
    has_file_path: bool,
    dirty: bool,
    is_large_preview: bool,
    text_len: usize,
) -> bool {
    !(has_file_path && !dirty) && !is_large_preview && text_len <= MAX_EDITOR_FILE_BYTES as usize
}

impl DbmngWorkspace {
    pub(super) fn persist_workspace_state(&self, cx: &App) {
        let tabs: Vec<PersistedTab> = self
            .tabs
            .iter()
            .map(|t| {
                let text_len = t.editor.read(cx).text().len();
                // Don't bloat SQLite workspace_state with clean disk-backed files or oversized dumps,
                // while preserving unsaved edits on files up to MAX_EDITOR_FILE_BYTES (256 KB).
                let persisted_sql = if should_persist_tab_sql(
                    t.file_path.is_some(),
                    t.dirty,
                    t.large_file_preview.is_some(),
                    text_len,
                ) {
                    t.editor.read(cx).value().to_string()
                } else {
                    String::new()
                };
                PersistedTab {
                    title: t.title.clone(),
                    sql: persisted_sql,
                    connection_id: t.connection_id,
                    file_path: t
                        .file_path
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned()),
                    dirty: t.dirty,
                }
            })
            .collect();
        let state = WorkspaceState {
            active_connection_id: self.active_connection_id,
            active_tab_index: self.active_tab_idx,
            tabs,
            sidebar_width: None,
            editor_height_ratio: None,
            results_open: Some(self.results_open),
        };
        if let Ok(guard) = self.store.lock() {
            let _ = guard.save_workspace_state(&state);
        }
    }

    pub(super) fn open_sql_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open SQL File".into()),
        });
        let rt = Arc::clone(&self.runtime);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };

            let path_bg = path.clone();
            let (read_tx, read_rx) = tokio::sync::oneshot::channel();
            rt.rt.spawn_blocking(move || {
                let _ = read_tx.send(read_sql_file_safe(&path_bg));
            });

            match read_rx.await {
                Ok(Ok(loaded)) => {
                    let title = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "query.sql".into());
                    let (content, mtime, size, preview_meta) = match loaded {
                        LoadedSqlFile::Full {
                            content,
                            mtime,
                            size,
                        } => (content, mtime, size, None),
                        LoadedSqlFile::LargePreview {
                            preview,
                            mtime,
                            size,
                            reason,
                        } => (preview, mtime, size, Some((size, reason))),
                    };
                    let is_large = size as usize > LARGE_SQL_THRESHOLD || preview_meta.is_some();
                    let _ = this.update_in(cx, |ws, window, cx| {
                        // Reuse existing tab if this file is already open
                        if let Some(existing_idx) = ws
                            .tabs
                            .iter()
                            .position(|t| t.file_path.as_ref() == Some(&path))
                        {
                            ws.active_tab_idx = existing_idx;
                            ws.check_external_file_change(existing_idx, cx);
                            cx.notify();
                            return;
                        }
                        ws.add_tab(title, content, window, cx);
                        if let Some(last) = ws.tabs.last_mut() {
                            last.file_path = Some(path.clone());
                            last.file_mtime = mtime;
                            last.dirty = false;
                            last.external_change_detected = false;
                            last.large_file_preview = preview_meta.clone();
                        }
                        ws.persist_workspace_state(cx);
                        ws.status_message = Some(if let Some((_, ref reason)) = preview_meta {
                            format!(
                                "Opened {} in safe preview mode ({reason}) — click 'Run Full File' to stream-execute from disk",
                                path.display()
                            )
                        } else if is_large {
                            format!(
                                "Opened {} ({:.1} MB — large-file mode: live diagnostics paused)",
                                path.display(),
                                size as f64 / (1024.0 * 1024.0)
                            )
                        } else {
                            format!("Opened {}", path.display())
                        });
                        cx.notify();
                    });
                }
                Ok(Err(msg)) => {
                    let _ = this.update(cx, |ws, cx| {
                        ws.status_message = Some(msg);
                        cx.notify();
                    });
                }
                Err(_) => {}
            }
        })
        .detach();
    }

    pub(super) fn save_sql_file_as(
        &mut self,
        tab_id: Uuid,
        close_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_idx) = self.tab_index_by_id(tab_id) else {
            return;
        };
        let Some(tab) = self.tabs.get(tab_idx) else {
            return;
        };
        if tab.large_file_preview.is_some() {
            self.status_message = Some(
                "Large-file preview is read-only to protect your full SQL dump on disk.".into(),
            );
            cx.notify();
            return;
        }
        let suggested = tab
            .file_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| {
                let base = tab.title.trim().replace(' ', "_");
                if base.ends_with(".sql") {
                    base
                } else {
                    format!("{base}.sql")
                }
            });
        let start_dir = tab
            .file_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));

        let rx = cx.prompt_for_new_path(&start_dir, Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.write_tab_to_path(tab_id, path, close_after_save, window, cx);
            });
        })
        .detach();
    }

    pub(super) fn write_tab_to_path(
        &mut self,
        tab_id: Uuid,
        path: PathBuf,
        close_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_idx) = self.tab_index_by_id(tab_id) else {
            self.save_dialog_tab = None;
            return;
        };
        let Some(tab) = self.tabs.get_mut(tab_idx) else {
            return;
        };
        let sql = tab.editor.read(cx).value().to_string();
        match std::fs::write(&path, &sql) {
            Ok(()) => {
                let mtime = std::fs::metadata(&path)
                    .ok()
                    .and_then(|m| m.modified().ok());
                let title = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| tab.title.clone());
                tab.title = title;
                tab.file_path = Some(path.clone());
                tab.file_mtime = mtime;
                tab.dirty = false;
                tab.external_change_detected = false;
                self.save_dialog_tab = None;
                self.persist_workspace_state(cx);
                self.status_message = Some(format!("Saved {}", path.display()));
                if close_after_save {
                    self.force_close_tab(tab_idx, window, cx);
                } else {
                    cx.notify();
                }
            }
            Err(e) => {
                self.status_message = Some(format!("Failed to save file: {e}"));
                cx.notify();
            }
        }
    }

    pub(super) fn check_external_file_change(&mut self, tab_idx: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(tab_idx) else {
            return;
        };
        let Some(path) = tab.file_path.as_ref() else {
            return;
        };
        if let Ok(meta) = std::fs::metadata(path)
            && let Ok(disk_mtime) = meta.modified()
            && tab.file_mtime.is_some_and(|known| disk_mtime > known)
        {
            tab.external_change_detected = true;
            cx.notify();
        }
    }

    pub(super) fn reload_tab_from_disk(
        &mut self,
        tab_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(tab_idx) else {
            return;
        };
        let Some(path) = tab.file_path.clone() else {
            return;
        };
        match read_sql_file_safe(&path) {
            Ok(LoadedSqlFile::Full { content, mtime, .. }) => {
                let is_large = content.len() > LARGE_SQL_THRESHOLD;
                tab.editor.update(cx, |e, cx| {
                    if is_large {
                        e.set_soft_wrap(false, window, cx);
                    }
                    e.set_value(content, window, cx);
                });
                tab.file_mtime = mtime;
                tab.dirty = false;
                tab.external_change_detected = false;
                tab.large_file_preview = None;
                self.persist_workspace_state(cx);
                self.status_message = Some(format!("Reloaded {} from disk", path.display()));
                cx.notify();
            }
            Ok(LoadedSqlFile::LargePreview {
                preview,
                mtime,
                size,
                reason,
            }) => {
                tab.editor
                    .update(cx, |e, cx| e.set_value(preview, window, cx));
                tab.file_mtime = mtime;
                tab.dirty = false;
                tab.external_change_detected = false;
                tab.large_file_preview = Some((size, reason));
                self.persist_workspace_state(cx);
                self.status_message =
                    Some(format!("Reloaded {} preview from disk", path.display()));
                cx.notify();
            }
            Err(e) => {
                self.status_message = Some(format!("Reload failed: {e}"));
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::{LARGE_SQL_THRESHOLD, MAX_EDITOR_FILE_BYTES};
    use super::should_persist_tab_sql;

    #[test]
    fn persists_dirty_files_between_128kb_and_256kb() {
        let between = LARGE_SQL_THRESHOLD + 1024;
        assert!(between <= MAX_EDITOR_FILE_BYTES as usize);
        assert!(should_persist_tab_sql(true, true, false, between));
        assert!(should_persist_tab_sql(
            true,
            true,
            false,
            MAX_EDITOR_FILE_BYTES as usize
        ));
    }

    #[test]
    fn omits_clean_disk_files_previews_and_oversized_buffers() {
        assert!(!should_persist_tab_sql(true, false, false, 128));
        assert!(!should_persist_tab_sql(true, true, true, 128));
        assert!(!should_persist_tab_sql(
            false,
            true,
            false,
            MAX_EDITOR_FILE_BYTES as usize + 1
        ));
        assert!(should_persist_tab_sql(false, false, false, 1024));
    }
}
