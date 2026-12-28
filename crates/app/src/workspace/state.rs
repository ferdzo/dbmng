use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use dbmng_core::{ExecutionId, SessionId};
use dbmng_database::{
    CatalogCache, ConnectionConfig, DatabaseEngine, DatabaseSession, SessionInfo, TableDetails,
};
use dbmng_result_engine::{ExportFormat, ResultBuffer};
use dbmng_sql_engine::{SqlDiagnostic, statement_at_cursor};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{EditorState, InputState, LineDecoration, LineDecorationProvider};
use gpui_kit::component::table::TableState;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::*;
use uuid::Uuid;

use crate::completion::CompletionState;
use crate::result_table::ResultTableDelegate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TopMenu {
    File,
    View,
    Database,
    Query,
}

#[derive(Debug, Clone)]
pub(super) struct ClosedTabSnapshot {
    pub(super) title: String,
    pub(super) sql: String,
}

#[derive(Debug, Clone)]
pub(super) enum PaletteAction {
    Connect(Uuid),
    BrowseTable {
        conn_id: Uuid,
        database: String,
        namespace: String,
        table: String,
    },
    InspectTable {
        conn_id: Uuid,
        database: String,
        namespace: String,
        table: String,
    },
    ViewErDiagram {
        conn_id: Uuid,
        database: String,
        namespace: Option<String>,
    },
    OpenSavedQuery {
        name: String,
        sql: String,
    },
    NewTab,
    NewConnection,
    RefreshCatalog,
    CompareSchemas,
    SessionMonitor,
    ToggleTheme,
    ToggleSidebar,
    FormatSql,
    ExplainStatement {
        analyze: bool,
    },
    ExportResult(ExportFormat),
}

#[derive(Debug, Clone)]
pub(super) struct PaletteEntry {
    pub(super) label: String,
    pub(super) detail: String,
    pub(super) badge: &'static str,
    pub(super) engine: Option<DatabaseEngine>,
    pub(super) conn_status: Option<(&'static str, bool, bool)>,
    pub(super) action: PaletteAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ActivityView {
    Explorer,
    Saved,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResultsViewTab {
    Result,
    Messages,
}

pub(super) struct ScriptResultSet {
    pub(super) statement_index: usize,
    pub(super) sql: String,
    pub(super) buffer: ResultBuffer,
}

/// Maximum SQL file size loaded in full into the interactive editor (256 KB).
/// Larger files or files with huge single lines open instantly in safe Preview + Stream-Execute mode
/// so the editor and GPU text shaper can never freeze or crash on dumps (1 MB – multi-GB).
pub(super) const MAX_EDITOR_FILE_BYTES: u64 = 256 * 1024;
/// Maximum single line length for full interactive editing (16 KB) to prevent text-shaper OOM/freezes.
const MAX_EDITOR_LINE_BYTES: usize = 16 * 1024;
/// Preview window size for large SQL files/dumps (64 KB).
pub(super) const LARGE_PREVIEW_BYTES: usize = 64 * 1024;
/// Threshold above which per-frame statement scanning, full-file `sqlparser` diagnostics,
/// `tree-sitter` highlighting, soft-wrap, and SQLite workspace-state SQL snapshots are skipped (128 KB).
pub(super) const LARGE_SQL_THRESHOLD: usize = 128 * 1024;

pub(super) enum LoadedSqlFile {
    Full {
        content: String,
        mtime: Option<SystemTime>,
        size: u64,
    },
    LargePreview {
        preview: String,
        mtime: Option<SystemTime>,
        size: u64,
        reason: String,
    },
}

/// Read only the first `LARGE_PREVIEW_BYTES` of a huge SQL file, capping line lengths so
/// GPUI's text shaper stays fast and memory stays tiny regardless of file size (even multi-GB).
pub(super) fn read_sql_preview(
    path: &std::path::Path,
    size: u64,
    mtime: Option<SystemTime>,
    reason: String,
) -> Result<LoadedSqlFile, String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; LARGE_PREVIEW_BYTES.min(size as usize)];
    let n = file.read(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(n);
    let raw = String::from_utf8_lossy(&buf);
    let mut preview = String::with_capacity(n.min(LARGE_PREVIEW_BYTES));
    for line in raw.lines() {
        if line.len() > 2000 {
            let truncated: String = line.chars().take(2000).collect();
            preview.push_str(&truncated);
            preview.push_str("  /* ... line truncated in preview ... */\n");
        } else {
            preview.push_str(line);
            preview.push('\n');
        }
    }
    if size as usize > n {
        preview.push_str(&format!(
            "\n-- [Preview truncated at {:.0} KB of {:.1} MB — use 'Run Full File' to stream-execute from disk]\n",
            n as f64 / 1024.0,
            size as f64 / (1024.0 * 1024.0)
        ));
    }
    Ok(LoadedSqlFile::LargePreview {
        preview,
        mtime,
        size,
        reason,
    })
}

/// Safely inspect and read a SQL file. Never crashes or OOMs on huge dumps or huge single lines.
pub(super) fn read_sql_file_safe(path: &std::path::Path) -> Result<LoadedSqlFile, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let size = meta.len();
    let mtime = meta.modified().ok();
    if size > MAX_EDITOR_FILE_BYTES {
        return read_sql_preview(
            path,
            size,
            mtime,
            format!("{:.1} MB file", size as f64 / (1024.0 * 1024.0)),
        );
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let content = String::from_utf8_lossy(&bytes).into_owned();
    if let Some(longest) = content.lines().map(str::len).max()
        && longest > MAX_EDITOR_LINE_BYTES
    {
        return read_sql_preview(
            path,
            size,
            mtime,
            format!("contains {:.0} KB single line", longest as f64 / 1024.0),
        );
    }
    Ok(LoadedSqlFile::Full {
        content,
        mtime,
        size,
    })
}

/// Highlights every line of the active SQL statement (across multiple lines/pages)
/// by default as the cursor moves, plus a Play marker in the gutter on its first line.
pub(super) struct ActiveStatementDecorator {
    pub(super) editor: WeakEntity<EditorState>,
    pub(super) completion_state: CompletionState,
}

impl LineDecorationProvider for ActiveStatementDecorator {
    fn line_decorations(&self, rows: std::ops::Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let engine = self.completion_state.engine();
        let Ok(Some((start_row, end_row, has_error))) = self.editor.read_with(cx, |e, _| {
            // Zero-allocation fast path: never materialize a multi-hundred-KB Rope on every frame.
            if e.text().len() > LARGE_SQL_THRESHOLD {
                return None;
            }
            let sql = e.value().to_string();
            if sql.trim().is_empty() {
                return None;
            }
            let cursor = e.cursor();
            let stmt = statement_at_cursor(&sql, cursor, engine)?;
            let bytes = sql.as_bytes();
            let start_byte = stmt.range.start.min(bytes.len());
            let end_byte = stmt.range.end.min(bytes.len());
            let trimmed_end = if end_byte > start_byte && bytes[end_byte - 1] == b'\n' {
                end_byte - 1
            } else {
                end_byte
            };
            let start_row = bytes[..start_byte].iter().filter(|&&b| b == b'\n').count();
            let end_row = bytes[..trimmed_end].iter().filter(|&&b| b == b'\n').count();
            let has_error = e.diagnostics().is_some_and(|ds| {
                ds.range(start_byte..end_byte.max(start_byte + 1))
                    .next()
                    .is_some()
            });
            Some((start_row, end_row, has_error))
        }) else {
            return Vec::new();
        };

        let (bg, icon, icon_color) = if has_error {
            (
                cx.theme().danger.opacity(0.10),
                IconName::CircleAlert,
                cx.theme().danger,
            )
        } else {
            (
                cx.theme().selection.opacity(0.32),
                IconName::Play,
                cx.theme().success,
            )
        };
        let vis_start = rows.start.max(start_row);
        let vis_end = rows.end.min(end_row + 1);
        if vis_start >= vis_end {
            return Vec::new();
        }

        (vis_start..vis_end)
            .map(|row| {
                let mut deco = LineDecoration::new(row).with_background(bg);
                if row == start_row {
                    deco = deco.with_gutter_icon(icon.path(), icon_color);
                }
                deco
            })
            .collect()
    }

    fn has_gutter_icons(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone)]
pub(super) struct InspectedCell {
    pub(super) row_num: usize,
    pub(super) column_name: String,
    pub(super) native_type: String,
    pub(super) raw_text: String,
    pub(super) pretty_json: Option<String>,
    pub(super) is_null: bool,
    pub(super) full_column_text: Option<String>,
    pub(super) full_column_rows: usize,
    pub(super) raw_row_idx: Option<usize>,
    pub(super) insert_row_idx: Option<usize>,
    pub(super) col_idx: usize,
    pub(super) editable: bool,
    pub(super) nullable: bool,
    pub(super) has_staged_edit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InspectorSection {
    Columns,
    Keys,
    Indexes,
    Triggers,
    Ddl,
}

pub(super) struct InspectedTable {
    pub(super) conn_id: Uuid,
    pub(super) database: String,
    pub(super) namespace: String,
    pub(super) table: String,
    pub(super) section: InspectorSection,
    pub(super) loading: bool,
    pub(super) details: Option<TableDetails>,
    pub(super) error: Option<String>,
    pub(super) ddl_editor: Entity<EditorState>,
}

/// Independent database session dedicated to a single SQL tab (isolated transactions,
/// temp tables, and search_path/USE state).
pub(super) struct TabSession {
    pub(super) conn_id: Uuid,
    pub(super) session_id: SessionId,
    pub(super) session: Arc<dyn DatabaseSession>,
    pub(super) session_info: Option<SessionInfo>,
}

pub(super) struct QueryTab {
    pub(super) id: Uuid,
    pub(super) saved_query_id: Option<Uuid>,
    pub(super) connection_id: Option<Uuid>,
    pub(super) dedicated_session: Option<TabSession>,
    pub(super) file_path: Option<PathBuf>,
    pub(super) file_mtime: Option<SystemTime>,
    pub(super) external_change_detected: bool,
    /// Present when a huge SQL file is opened in safe preview mode `(size_bytes, reason)`.
    pub(super) large_file_preview: Option<(u64, String)>,
    /// Active managed execution ID in `DbmngCore` (query script or streaming disk file).
    pub(super) active_execution: Option<ExecutionId>,
    pub(super) title: String,
    pub(super) editor: Entity<EditorState>,
    pub(super) dirty: bool,
    pub(super) table: Entity<TableState<ResultTableDelegate>>,
    pub(super) result_sets: Vec<ScriptResultSet>,
    pub(super) active_result_set_idx: usize,
    pub(super) results_tab: ResultsViewTab,
    pub(super) diagnostics: Vec<SqlDiagnostic>,
    pub(super) filter_input: Entity<InputState>,
    pub(super) _subscriptions: Vec<Subscription>,
}

pub(super) struct LiveConnection {
    pub(super) config: ConnectionConfig,
    pub(super) session_id: SessionId,
    pub(super) session: Arc<dyn DatabaseSession>,
    pub(super) session_info: Option<SessionInfo>,
    pub(super) catalog: CatalogCache,
}

#[cfg(test)]
mod tests {
    use super::{LoadedSqlFile, read_sql_file_safe};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_sql_path(name: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "dbmng-state-test-{name}-{}-{id}.sql",
            std::process::id()
        ))
    }

    #[test]
    fn read_sql_file_safe_handles_full_large_long_line_and_missing() {
        let small_path = temp_sql_path("small");
        std::fs::write(&small_path, "SELECT 1;\n").unwrap();
        match read_sql_file_safe(&small_path).unwrap() {
            LoadedSqlFile::Full { content, size, .. } => {
                assert_eq!(content, "SELECT 1;\n");
                assert_eq!(size, 10);
            }
            LoadedSqlFile::LargePreview { .. } => panic!("expected Full"),
        }
        let _ = std::fs::remove_file(&small_path);

        let big_path = temp_sql_path("big");
        let big_content = "SELECT 1;\n".repeat(30_000); // > 256 KB
        std::fs::write(&big_path, &big_content).unwrap();
        match read_sql_file_safe(&big_path).unwrap() {
            LoadedSqlFile::LargePreview { preview, size, .. } => {
                assert_eq!(size as usize, big_content.len());
                assert!(preview.contains("Run Full File"));
            }
            LoadedSqlFile::Full { .. } => panic!("expected LargePreview for >256KB file"),
        }
        let _ = std::fs::remove_file(&big_path);

        let long_line_path = temp_sql_path("long-line");
        let long_line = format!("SELECT '{}';\n", "a".repeat(20_000));
        std::fs::write(&long_line_path, &long_line).unwrap();
        match read_sql_file_safe(&long_line_path).unwrap() {
            LoadedSqlFile::LargePreview { preview, .. } => {
                assert!(preview.contains("line truncated in preview"));
            }
            LoadedSqlFile::Full { .. } => panic!("expected LargePreview for >16KB line"),
        }
        let _ = std::fs::remove_file(&long_line_path);

        let missing = temp_sql_path("does-not-exist");
        assert!(read_sql_file_safe(&missing).is_err());
    }
}
