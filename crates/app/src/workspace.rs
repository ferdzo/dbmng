use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use chrono::Utc;
use dbmng_core::{ExecutionEvent, ExecutionId, ExecutionOptions, SessionId};
use dbmng_database::{
    CatalogCache, ConnectionConfig, ConnectionCredentials, DatabaseEngine, DatabaseSession,
    DbError, MutexExt, NamespaceModel, QueryEvent, QueryOptions, SessionInfo, TableDetails,
    TableKind, TransactionState,
};
use dbmng_result_engine::{build_table_browse_query, ExecutionStatus, ExportFormat, ResultBuffer};
use dbmng_sql_engine::{
    build_explain_sql, build_kill_query_sql, detect_destructive_statements, diagnose,
    extract_variables, format_sql, quote_qualified, resolve_table_aliases, session_monitor_spec,
    split_statements, statement_at_cursor, substitute_variables, DestructiveWarning, SqlDiagnostic,
};
use dbmng_storage::{
    AppPreferences, CredentialStore, LocalStore, PersistedTab, QueryHistoryEntry, SavedQuery,
    ThemePreference, WorkspaceState,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{
    default_context_menu, Editor, EditorState, Input, InputEvent, InputState, LineDecoration,
    LineDecorationProvider, Redo, Undo,
};
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::table::{DataTable, TableEvent, TableState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    h_resizable, resizable_panel, v_resizable, window_border, Icon, Sizable, TitleBar,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use uuid::Uuid;

use crate::completion::{CompletionState, SqlCompletionProvider};
use crate::connection_modal::{ConnectionModal, ConnectionModalEvent};
use crate::er_diagram::{ErDiagramEvent, ErDiagramView};
use crate::result_table::{try_pretty_json, ResultTableDelegate};
use crate::runtime::AppRuntime;
use crate::theme::{apply_graphite_theme, GraphitePalette};

gpui_kit::actions!(
    dbmng,
    [
        RunStatement,
        RunAll,
        ExplainStatement,
        SelectStatement,
        FormatSql,
        CancelQuery,
        NewTab,
        CloseTab,
        ReopenClosedTab,
        OpenSqlFile,
        SaveQueryAction,
        SaveSqlFileAs,
        ToggleTheme,
        NewConnection,
        ToggleSidebar,
        ToggleResults,
        OpenCommandPalette,
        CopyGridCell,
        CopyGridRow,
        QuitApp,
    ]
);

#[cfg(target_os = "macos")]
const MOD_PREFIX: &str = "⌘";
#[cfg(not(target_os = "macos"))]
const MOD_PREFIX: &str = "Ctrl+";

#[cfg(target_os = "macos")]
const MOD_SHIFT_PREFIX: &str = "⌘⇧";
#[cfg(not(target_os = "macos"))]
const MOD_SHIFT_PREFIX: &str = "Ctrl+Shift+";

#[cfg(target_os = "macos")]
const ENTER_LABEL: &str = "⏎";
#[cfg(not(target_os = "macos"))]
const ENTER_LABEL: &str = "Enter";

fn mod_key(key: &str) -> String {
    format!("{MOD_PREFIX}{key}")
}

fn mod_shift_key(key: &str) -> String {
    format!("{MOD_SHIFT_PREFIX}{key}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopMenu {
    File,
    View,
    Database,
    Query,
}

#[derive(Debug, Clone)]
struct ClosedTabSnapshot {
    title: String,
    sql: String,
}

#[derive(Debug, Clone)]
enum PaletteAction {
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
    SessionMonitor,
    ToggleTheme,
    ToggleSidebar,
    FormatSql,
    ExplainStatement { analyze: bool },
    ExportResult(ExportFormat),
}

#[derive(Debug, Clone)]
struct PaletteEntry {
    label: String,
    detail: String,
    badge: &'static str,
    engine: Option<DatabaseEngine>,
    conn_status: Option<(&'static str, bool, bool)>,
    action: PaletteAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivityView {
    Explorer,
    Saved,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultsViewTab {
    Result,
    Messages,
}

struct ScriptResultSet {
    statement_index: usize,
    sql: String,
    buffer: ResultBuffer,
}

/// Maximum SQL file size loaded in full into the interactive editor (256 KB).
/// Larger files or files with huge single lines open instantly in safe Preview + Stream-Execute mode
/// so the editor and GPU text shaper can never freeze or crash on dumps (1 MB – multi-GB).
const MAX_EDITOR_FILE_BYTES: u64 = 256 * 1024;
/// Maximum single line length for full interactive editing (16 KB) to prevent text-shaper OOM/freezes.
const MAX_EDITOR_LINE_BYTES: usize = 16 * 1024;
/// Preview window size for large SQL files/dumps (64 KB).
const LARGE_PREVIEW_BYTES: usize = 64 * 1024;
/// Threshold above which per-frame statement scanning, full-file `sqlparser` diagnostics,
/// `tree-sitter` highlighting, soft-wrap, and SQLite workspace-state SQL snapshots are skipped (128 KB).
const LARGE_SQL_THRESHOLD: usize = 128 * 1024;

enum LoadedSqlFile {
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
fn read_sql_preview(path: &std::path::Path, size: u64, mtime: Option<SystemTime>, reason: String) -> Result<LoadedSqlFile, String> {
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
fn read_sql_file_safe(path: &std::path::Path) -> Result<LoadedSqlFile, String> {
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
struct ActiveStatementDecorator {
    editor: WeakEntity<EditorState>,
    completion_state: CompletionState,
}

impl LineDecorationProvider for ActiveStatementDecorator {
    fn line_decorations(&self, rows: std::ops::Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let Ok(Some((sql, cursor))) = self.editor.read_with(cx, |e, _| {
            // Zero-allocation fast path: never materialize a multi-hundred-KB Rope on every frame.
            if e.text().len() > LARGE_SQL_THRESHOLD {
                return None;
            }
            Some((e.value().to_string(), e.cursor()))
        }) else {
            return Vec::new();
        };
        if sql.trim().is_empty() {
            return Vec::new();
        }
        let engine = self.completion_state.engine();
        let Some(stmt) = statement_at_cursor(&sql, cursor, engine) else {
            return Vec::new();
        };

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

        let bg = cx.theme().selection.opacity(0.32);
        let play_color = cx.theme().success;
        let vis_start = rows.start.max(start_row);
        let vis_end = rows.end.min(end_row + 1);
        if vis_start >= vis_end {
            return Vec::new();
        }

        (vis_start..vis_end)
            .map(|row| {
                let mut deco = LineDecoration::new(row).with_background(bg);
                if row == start_row {
                    deco = deco.with_gutter_icon(IconName::Play.path(), play_color);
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
struct InspectedCell {
    row_num: usize,
    column_name: String,
    native_type: String,
    raw_text: String,
    pretty_json: Option<String>,
    is_null: bool,
    full_column_text: Option<String>,
    full_column_rows: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InspectorSection {
    Columns,
    Keys,
    Indexes,
    Triggers,
    Ddl,
}

struct InspectedTable {
    conn_id: Uuid,
    database: String,
    namespace: String,
    table: String,
    section: InspectorSection,
    loading: bool,
    details: Option<TableDetails>,
    error: Option<String>,
    ddl_editor: Entity<EditorState>,
}

/// Independent database session dedicated to a single SQL tab (isolated transactions,
/// temp tables, and search_path/USE state).
struct TabSession {
    conn_id: Uuid,
    session_id: SessionId,
    session: Arc<dyn DatabaseSession>,
    session_info: Option<SessionInfo>,
}

struct QueryTab {
    id: Uuid,
    saved_query_id: Option<Uuid>,
    connection_id: Option<Uuid>,
    dedicated_session: Option<TabSession>,
    file_path: Option<PathBuf>,
    file_mtime: Option<SystemTime>,
    external_change_detected: bool,
    /// Present when a huge SQL file is opened in safe preview mode `(size_bytes, reason)`.
    large_file_preview: Option<(u64, String)>,
    /// Active managed execution ID in `DbmngCore` (query script or streaming disk file).
    active_execution: Option<ExecutionId>,
    title: String,
    editor: Entity<EditorState>,
    dirty: bool,
    table: Entity<TableState<ResultTableDelegate>>,
    result_sets: Vec<ScriptResultSet>,
    active_result_set_idx: usize,
    results_tab: ResultsViewTab,
    diagnostics: Vec<SqlDiagnostic>,
    filter_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

struct LiveConnection {
    config: ConnectionConfig,
    session_id: SessionId,
    session: Arc<dyn DatabaseSession>,
    session_info: Option<SessionInfo>,
    catalog: CatalogCache,
}

pub struct DbmngWorkspace {
    runtime: Arc<AppRuntime>,
    store: Arc<Mutex<LocalStore>>,
    credentials: Arc<CredentialStore>,
    preferences: AppPreferences,
    palette: GraphitePalette,

    connections: Vec<ConnectionConfig>,
    live_connections: HashMap<Uuid, LiveConnection>,
    active_connection_id: Option<Uuid>,
    connecting_id: Option<Uuid>,

    // Unified tree & sidebar state
    activity: ActivityView,
    sidebar_open: bool,
    results_open: bool,
    open_menu: Option<TopMenu>,
    tab_conn_menu_open: bool,
    namespace_menu_open: bool,
    export_menu_open: bool,
    closed_tabs: Vec<ClosedTabSnapshot>,
    sidebar_filter_input: Entity<InputState>,
    sidebar_filter: String,
    expanded_connections: HashSet<Uuid>,
    collapsed_groups: HashSet<String>,
    expanded_dbs: HashSet<(Uuid, String)>,
    expanded_namespaces: HashSet<(Uuid, String, String)>,
    expanded_tables: HashSet<(Uuid, String, String, String)>,
    selected_tree_key: Option<String>,
    saved_queries: Vec<SavedQuery>,
    query_history: Vec<QueryHistoryEntry>,

    // Command palette (Ctrl+K)
    palette_open: bool,
    palette_input: Entity<InputState>,
    palette_query: String,
    palette_selected_idx: usize,

    // Tabs & SQL intelligence
    tabs: Vec<QueryTab>,
    active_tab_idx: usize,
    completion_state: CompletionState,
    inspected_table: Option<InspectedTable>,
    value_viewer_open: bool,
    value_viewer_pretty: bool,
    value_viewer_trim: bool,
    value_viewer_full_column: bool,
    value_viewer_cell: Option<InspectedCell>,
    value_viewer_editor: Entity<EditorState>,

    // Modal & transient status
    connection_modal: Option<Entity<ConnectionModal>>,
    er_diagram: Option<Entity<ErDiagramView>>,
    /// `(tab_idx, close_after_save)` when the Save Query dialog is open.
    save_dialog_tab: Option<(usize, bool)>,
    save_name_input: Entity<InputState>,
    /// Tab index awaiting dirty-close confirmation.
    pending_close_tab: Option<usize>,
    pending_destructive_exec: Option<(Vec<String>, Vec<DestructiveWarning>)>,
    pending_var_prompt: Option<(Vec<String>, Vec<String>)>,
    var_prompt_inputs: Vec<(String, Entity<InputState>)>,
    last_variable_values: HashMap<String, String>,
    status_message: Option<String>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
    _modal_sub: Option<Subscription>,
    _er_sub: Option<Subscription>,
}

impl DbmngWorkspace {
    pub fn new(
        runtime: Arc<AppRuntime>,
        store: Arc<Mutex<LocalStore>>,
        credentials: Arc<CredentialStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (connections, preferences, ws_state, saved_queries, query_history) = {
            let guard = store.lock_ignore_poison();
            let conns = guard.list_connections().unwrap_or_default();
            let prefs = guard.load_preferences().unwrap_or_default();
            let ws = guard.load_workspace_state().unwrap_or_default();
            let saved = guard.list_saved_queries().unwrap_or_default();
            let hist = guard.list_history(100).unwrap_or_default();
            (conns, prefs, ws, saved, hist)
        };

        let palette = apply_graphite_theme(preferences.theme, Some(window), cx);

        let sidebar_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter objects..."));
        let sub_sidebar_filter = cx.subscribe(&sidebar_filter_input, |this, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.sidebar_filter = input.read(cx).value().to_string();
                cx.notify();
            }
        });

        let palette_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search tables, connections, commands...")
        });
        let sub_palette_input =
            cx.subscribe_in(&palette_input, window, |this, input, event, window, cx| {
                match event {
                    InputEvent::Change => {
                        this.palette_query = input.read(cx).value().to_string();
                        this.palette_selected_idx = 0;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        this.palette_open = false;
                        this.restore_workspace_focus(window, cx);
                        cx.notify();
                    }
                    _ => {}
                }
            });

        let save_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Query name..."));
        let value_viewer_editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .soft_wrap(true)
                .default_value("Select or double-click any cell in the result grid to inspect its full value.")
        });
        let sub_save_name = cx.subscribe(&save_name_input, |this, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                // Handled via Enter in Save button / modal; keep state synced
                this.status_message = None;
                cx.notify();
            }
        });

        let completion_state = CompletionState::new(DatabaseEngine::Postgres);
        let focus_handle = cx.focus_handle();

        let mut workspace = Self {
            runtime,
            store,
            credentials,
            preferences: preferences.clone(),
            palette,
            connections,
            live_connections: HashMap::new(),
            active_connection_id: ws_state.active_connection_id,
            connecting_id: None,
            activity: ActivityView::Explorer,
            sidebar_open: true,
            results_open: ws_state.results_open.unwrap_or(false),
            open_menu: None,
            tab_conn_menu_open: false,
            namespace_menu_open: false,
            export_menu_open: false,
            closed_tabs: Vec::new(),
            sidebar_filter_input,
            sidebar_filter: String::new(),
            expanded_connections: HashSet::new(),
            collapsed_groups: HashSet::new(),
            expanded_dbs: HashSet::new(),
            expanded_namespaces: HashSet::new(),
            expanded_tables: HashSet::new(),
            selected_tree_key: None,
            saved_queries,
            query_history,
            palette_open: false,
            palette_input,
            palette_query: String::new(),
            palette_selected_idx: 0,
            tabs: Vec::new(),
            active_tab_idx: 0,
            completion_state,
            inspected_table: None,
            value_viewer_open: false,
            value_viewer_pretty: true,
            value_viewer_trim: true,
            value_viewer_full_column: false,
            value_viewer_cell: None,
            value_viewer_editor,
            connection_modal: None,
            er_diagram: None,
            save_dialog_tab: None,
            save_name_input,
            pending_close_tab: None,
            pending_destructive_exec: None,
            pending_var_prompt: None,
            var_prompt_inputs: Vec::new(),
            last_variable_values: HashMap::new(),
            status_message: Some("Ready".into()),
            focus_handle,
            _subscriptions: vec![sub_sidebar_filter, sub_palette_input, sub_save_name],
            _modal_sub: None,
            _er_sub: None,
        };

        if ws_state.tabs.is_empty() {
            workspace.add_tab("Query 1".into(), "SELECT 1 AS hello;\n".into(), window, cx);
        } else {
            for t in ws_state.tabs {
                let conn_id = t.connection_id;
                let file_path = t.file_path.map(PathBuf::from);
                let restored_dirty = t.dirty;
                let file_mtime = file_path
                    .as_ref()
                    .and_then(|p| std::fs::metadata(p).ok())
                    .and_then(|m| m.modified().ok());
                // If tab is clean & backed by an existing file, read latest disk content safely
                // (huge files open in safe preview mode); if dirty, preserve recovered buffer!
                let (sql, ext_changed, preview_meta) = if let Some(ref p) = file_path {
                    match read_sql_file_safe(p) {
                        Ok(LoadedSqlFile::Full { content, .. }) => {
                            if restored_dirty {
                                let differs = content != t.sql;
                                (t.sql, differs, None)
                            } else {
                                (content, false, None)
                            }
                        }
                        Ok(LoadedSqlFile::LargePreview {
                            preview,
                            size,
                            reason,
                            ..
                        }) => (preview, false, Some((size, reason))),
                        Err(_) => (t.sql, false, None),
                    }
                } else {
                    (t.sql, false, None)
                };
                workspace.add_tab(t.title, sql, window, cx);
                if let Some(last) = workspace.tabs.last_mut() {
                    last.connection_id = conn_id;
                    last.file_path = file_path;
                    last.file_mtime = file_mtime;
                    last.dirty = restored_dirty && preview_meta.is_none();
                    last.external_change_detected = ext_changed;
                    last.large_file_preview = preview_meta;
                }
            }
            workspace.active_tab_idx = ws_state
                .active_tab_index
                .min(workspace.tabs.len().saturating_sub(1));
        }

        window.focus(&workspace.focus_handle, cx);
        workspace
    }

    /// Explicit connection assigned to the active SQL tab (independent of explorer selection).
    fn active_tab_connection_id(&self) -> Option<Uuid> {
        self.tabs
            .get(self.active_tab_idx)
            .and_then(|t| t.connection_id)
    }

    /// Returns `(conn_id, session, session_info, is_dedicated)` for the active SQL tab.
    /// If the tab has an independent dedicated session for its bound connection, uses that;
    /// otherwise falls back to the connection's shared live session.
    fn active_tab_session(
        &self,
    ) -> Option<(Uuid, Arc<dyn DatabaseSession>, Option<&SessionInfo>, bool)> {
        let tab = self.tabs.get(self.active_tab_idx)?;
        let conn_id = tab.connection_id?;
        if let Some(ded) = tab.dedicated_session.as_ref()
            && ded.conn_id == conn_id
        {
            return Some((
                conn_id,
                Arc::clone(&ded.session),
                ded.session_info.as_ref(),
                true,
            ));
        }
        let live = self.live_connections.get(&conn_id)?;
        Some((
            conn_id,
            Arc::clone(&live.session),
            live.session_info.as_ref(),
            false,
        ))
    }

    /// Return the managed `DbmngCore` `SessionId` for the active tab (dedicated or shared).
    fn active_tab_session_id(&self) -> Option<(Uuid, SessionId, bool)> {
        let tab = self.tabs.get(self.active_tab_idx)?;
        let conn_id = tab.connection_id?;
        if let Some(ded) = tab.dedicated_session.as_ref()
            && ded.conn_id == conn_id
        {
            return Some((conn_id, ded.session_id, true));
        }
        let live = self.live_connections.get(&conn_id)?;
        Some((conn_id, live.session_id, false))
    }

    fn open_dedicated_session_for_active_tab(&mut self, cx: &mut Context<Self>) {
        self.tab_conn_menu_open = false;
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let Some(conn_id) = tab.connection_id else {
            self.status_message = Some("Bind this tab to a connection first.".into());
            cx.notify();
            return;
        };
        let Some(cfg) = self.connections.iter().find(|c| c.id == conn_id).cloned() else {
            return;
        };
        let password = self
            .credentials
            .get_password(&cfg.credential_key())
            .ok()
            .flatten();
        let ssh_secret = self
            .credentials
            .get_password(&cfg.ssh_credential_key())
            .ok()
            .flatten();
        let creds = ConnectionCredentials {
            password,
            ssh_secret,
        };
        self.status_message = Some(format!(
            "Opening independent session on {}...",
            cfg.name
        ));
        cx.notify();

        let rx = self.runtime.spawn_connect(cfg.clone(), creds);
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| match rx.await {
            Ok(Ok((session_id, session))) => {
                let (info_tx, info_rx) = tokio::sync::oneshot::channel();
                let sess_clone = Arc::clone(&session);
                rt.rt.spawn(async move {
                    let _ = info_tx.send(sess_clone.session_info().await.ok());
                });
                let session_info = info_rx.await.ok().flatten();
                let _ = this.update(cx, |ws, cx| {
                    if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if let Some(old) = tab.dedicated_session.take() {
                            ws.runtime.spawn_close_session(old.session_id);
                        }
                        let pid_label = session_info
                            .as_ref()
                            .and_then(|i| i.backend_pid)
                            .map(|p| format!(" (PID {p})"))
                            .unwrap_or_default();
                        tab.dedicated_session = Some(TabSession {
                            conn_id,
                            session_id,
                            session,
                            session_info,
                        });
                        ws.status_message = Some(format!(
                            "Opened independent session for '{}'{}",
                            tab.title, pid_label
                        ));
                    }
                    cx.notify();
                });
            }
            Ok(Err(e)) => {
                let _ = this.update(cx, |ws, cx| {
                    ws.status_message = Some(format!("Failed to open independent session: {e}"));
                    cx.notify();
                });
            }
            Err(_) => {}
        })
        .detach();
    }

    fn release_dedicated_session_for_active_tab(&mut self, cx: &mut Context<Self>) {
        self.tab_conn_menu_open = false;
        let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
            return;
        };
        if let Some(ded) = tab.dedicated_session.as_ref() {
            let tx_state = ded
                .session_info
                .as_ref()
                .map(|i| i.transaction_state)
                .unwrap_or(TransactionState::Idle);
            if tx_state != TransactionState::Idle {
                self.status_message = Some(
                    "Commit or rollback the active transaction before closing this independent session."
                        .into(),
                );
                cx.notify();
                return;
            }
        }
        if let Some(old) = tab.dedicated_session.take() {
            self.runtime.spawn_close_session(old.session_id);
            self.status_message = Some("Switched tab back to shared connection session.".into());
            cx.notify();
        }
    }

    fn active_tab_live(&self) -> Option<&LiveConnection> {
        self.active_tab_connection_id()
            .and_then(|id| self.live_connections.get(&id))
    }

    fn active_tab_config(&self) -> Option<&ConnectionConfig> {
        self.active_tab_connection_id()
            .and_then(|id| self.connections.iter().find(|c| c.id == id))
    }

    fn active_engine(&self) -> DatabaseEngine {
        if let Some(id) = self.active_tab_connection_id().or(self.active_connection_id) {
            if let Some(live) = self.live_connections.get(&id) {
                return live.config.engine;
            }
            if let Some(cfg) = self.connections.iter().find(|c| c.id == id) {
                return cfg.engine;
            }
        }
        DatabaseEngine::Postgres
    }

    fn assign_tab_connection(&mut self, conn_id: Uuid, cx: &mut Context<Self>) {
        self.tab_conn_menu_open = false;
        // Never silently switch away from an open transaction on the active tab
        if let Some(live) = self.active_tab_live() {
            let tx_state = live
                .session_info
                .as_ref()
                .map(|i| i.transaction_state)
                .unwrap_or(TransactionState::Idle);
            if tx_state != TransactionState::Idle && live.config.id != conn_id {
                self.status_message = Some(
                    "Commit or rollback the active transaction before switching connections.".into(),
                );
                cx.notify();
                return;
            }
        }
        if let Some(tab) = self.tabs.get_mut(self.active_tab_idx) {
            tab.connection_id = Some(conn_id);
        }
        self.sync_completion_state();
        self.persist_workspace_state(cx);
        if let Some(cfg) = self.connections.iter().find(|c| c.id == conn_id) {
            let state_hint = if self.live_connections.contains_key(&conn_id) {
                "connected"
            } else {
                "disconnected — click Connect to open session"
            };
            self.status_message = Some(format!("Tab bound to {} ({state_hint})", cfg.name));
        }
        cx.notify();
    }

    fn sync_completion_state(&self) {
        let engine = self.active_engine();
        let catalog = self.active_tab_live().map(|live| live.catalog.clone());
        self.completion_state.update(engine, catalog);
    }

    fn persist_workspace_state(&self, cx: &App) {
        let tabs: Vec<PersistedTab> = self
            .tabs
            .iter()
            .map(|t| {
                let text_len = t.editor.read(cx).text().len();
                // Don't bloat SQLite workspace_state with multi-hundred-KB SQL dumps already on disk.
                let persisted_sql = if (t.file_path.is_some()
                    && (!t.dirty || text_len > LARGE_SQL_THRESHOLD))
                    || text_len > MAX_EDITOR_FILE_BYTES as usize
                {
                    String::new()
                } else {
                    t.editor.read(cx).value().to_string()
                };
                PersistedTab {
                    title: t.title.clone(),
                    sql: persisted_sql,
                    connection_id: t.connection_id,
                    file_path: t.file_path.as_ref().map(|p| p.to_string_lossy().into_owned()),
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

    fn open_sql_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn save_sql_file_as(&mut self, tab_idx: usize, close_after_save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(tab_idx) else {
            return;
        };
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
                ws.write_tab_to_path(tab_idx, path, close_after_save, window, cx);
            });
        })
        .detach();
    }

    fn write_tab_to_path(
        &mut self,
        tab_idx: usize,
        path: PathBuf,
        close_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(tab_idx) else {
            return;
        };
        let sql = tab.editor.read(cx).value().to_string();
        match std::fs::write(&path, &sql) {
            Ok(()) => {
                let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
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

    fn check_external_file_change(&mut self, tab_idx: usize, cx: &mut Context<Self>) {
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

    fn reload_tab_from_disk(&mut self, tab_idx: usize, window: &mut Window, cx: &mut Context<Self>) {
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
                tab.editor.update(cx, |e, cx| e.set_value(preview, window, cx));
                tab.file_mtime = mtime;
                tab.dirty = false;
                tab.external_change_detected = false;
                tab.large_file_preview = Some((size, reason));
                self.persist_workspace_state(cx);
                self.status_message = Some(format!("Reloaded {} preview from disk", path.display()));
                cx.notify();
            }
            Err(e) => {
                self.status_message = Some(format!("Reload failed: {e}"));
                cx.notify();
            }
        }
    }

    /// Stream-execute a large SQL dump file directly from disk with bounded O(1 statement) memory,
    /// live progress updates, stop-on-error, and cancellation support.
    fn stream_execute_sql_file(&mut self, tab_idx: usize, cx: &mut Context<Self>) {
        let Some((_, session_id, _)) = self.active_tab_session_id() else {
            self.status_message =
                Some("Connect this tab to a database before running the SQL file.".into());
            cx.notify();
            return;
        };
        let Some(tab) = self.tabs.get_mut(tab_idx) else {
            return;
        };
        let Some(path) = tab.file_path.clone() else {
            return;
        };
        let tab_id = tab.id;
        tab.results_tab = ResultsViewTab::Messages;
        self.results_open = true;
        self.status_message = Some(format!("Streaming {}...", path.display()));
        cx.notify();

        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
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

            let mut final_msg = None;
            match stream_res.await {
                Ok(Ok(mut stream)) => {
                    let exec_id = stream.execution_id;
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
                                break;
                            }
                            ExecutionEvent::Query(QueryEvent::Error(e)) => {
                                final_msg =
                                    Some(format!("Stopped at statement #{}: {e}", executed + 1));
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
                            ExecutionEvent::ScriptCompleted { .. } => {
                                if final_msg.is_none() {
                                    final_msg = Some(format!(
                                        "Streamed {} successfully ({executed} statements · {:.1} MB)",
                                        path.display(),
                                        total_bytes as f64 / (1024.0 * 1024.0)
                                    ));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Ok(Err(e)) => {
                    final_msg = Some(format!("Failed to stream file: {e}"));
                }
                Err(e) => {
                    final_msg = Some(format!("Stream task failed: {e}"));
                }
            }

            let _ = this.update(cx, |ws, cx| {
                if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.active_execution = None;
                }
                if let Some(msg) = final_msg {
                    ws.status_message = Some(msg);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn add_tab(
        &mut self,
        title: String,
        initial_sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab_id = Uuid::new_v4();
        let completion_provider = Rc::new(SqlCompletionProvider::new(self.completion_state.clone()));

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

        let sub_table = cx.subscribe_in(&table, window, |this, table, event, window, cx| match event {
            TableEvent::SelectCell(row_ix, col_ix) => {
                if *col_ix > 0 {
                    this.sync_value_viewer_from_table(&table, *row_ix, *col_ix, window, cx);
                }
            }
            TableEvent::DoubleClickedCell(row_ix, col_ix) => {
                if *col_ix > 0 {
                    this.value_viewer_open = true;
                    this.sync_value_viewer_from_table(&table, *row_ix, *col_ix, window, cx);
                }
            }
            _ => {}
        });

        let inherited_conn_id = self.active_tab_connection_id().or(self.active_connection_id);
        let diags = if initial_sql.len() > LARGE_SQL_THRESHOLD {
            Vec::new()
        } else {
            diagnose(&initial_sql, self.active_engine())
        };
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

    fn close_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(idx) {
            let sql = tab.editor.read(cx).value().to_string();
            if tab.dirty && !sql.trim().is_empty() {
                self.pending_close_tab = Some(idx);
                cx.notify();
                return;
            }
        }
        self.force_close_tab(idx, window, cx);
    }

    fn force_close_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_close_tab = None;
        if let Some(tab) = self.tabs.get(idx) {
            let sql = tab.editor.read(cx).value().to_string();
            if !sql.trim().is_empty() {
                self.closed_tabs.push(ClosedTabSnapshot {
                    title: tab.title.clone(),
                    sql,
                });
                if self.closed_tabs.len() > 20 {
                    self.closed_tabs.remove(0);
                }
            }
        }
        if let Some(tab) = self.tabs.get_mut(idx) {
            if let Some(exec_id) = tab.active_execution.take() {
                let core = Arc::clone(&self.runtime.core);
                self.runtime.rt.spawn(async move {
                    let _ = core.cancel(exec_id).await;
                });
            }
            if let Some(ded) = tab.dedicated_session.take() {
                self.runtime.spawn_close_session(ded.session_id);
            }
        }
        if self.tabs.len() <= 1 {
            if let Some(tab) = self.tabs.first_mut() {
                tab.editor.update(cx, |e, cx| e.set_value("", window, cx));
                tab.dirty = false;
                tab.saved_query_id = None;
                tab.file_path = None;
                tab.file_mtime = None;
                tab.external_change_detected = false;
                let fresh = ResultBuffer::new(
                    self.preferences.max_buffered_rows,
                    self.preferences.page_size,
                );
                tab.table.update(cx, |t, cx| {
                    t.delegate_mut().buffer = fresh;
                    t.delegate_mut().rebuild_columns();
                    t.refresh(cx);
                });
                tab.diagnostics.clear();
            }
            cx.notify();
            return;
        }
        if idx < self.tabs.len() {
            self.tabs.remove(idx);
            if self.active_tab_idx >= self.tabs.len() {
                self.active_tab_idx = self.tabs.len() - 1;
            }
            self.reset_value_viewer();
            self.persist_workspace_state(cx);
            cx.notify();
        }
    }

    fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(snap) = self.closed_tabs.pop() {
            self.add_tab(snap.title, snap.sql, window, cx);
            self.status_message = Some("Reopened closed tab.".into());
            cx.notify();
        }
    }

    fn close_all_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            let sql = tab.editor.read(cx).value().to_string();
            if !sql.trim().is_empty() {
                self.closed_tabs.push(ClosedTabSnapshot {
                    title: tab.title.clone(),
                    sql,
                });
            }
        }
        self.tabs.clear();
        self.active_tab_idx = 0;
        self.add_tab("Query 1".into(), String::new(), window, cx);
        self.persist_workspace_state(cx);
    }

    fn open_connection_modal(
        &mut self,
        existing: Option<ConnectionConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_menu = None;
        let existing_with_pwd = existing.map(|cfg| {
            let pwd = self
                .credentials
                .get_password(&cfg.credential_key())
                .ok()
                .flatten();
            let ssh_secret = self
                .credentials
                .get_password(&cfg.ssh_credential_key())
                .ok()
                .flatten();
            (cfg, pwd, ssh_secret)
        });

        let palette = self.palette;
        let modal = cx.new(|cx| {
            ConnectionModal::new(
                existing_with_pwd,
                palette,
                Arc::clone(&self.runtime),
                window,
                cx,
            )
        });

        let sub = cx.subscribe_in(&modal, window, |this, _, event, window, cx| match event {
            ConnectionModalEvent::Saved {
                config,
                password,
                ssh_secret,
                connect_immediately,
            } => {
                if let Ok(guard) = this.store.lock() {
                    let _ = guard.save_connection(config);
                }
                if let Some(pwd) = password {
                    let _ = this.credentials.set_password(&config.credential_key(), pwd);
                } else {
                    let _ = this.credentials.delete_password(&config.credential_key());
                }
                if let Some(secret) = ssh_secret {
                    let _ = this
                        .credentials
                        .set_password(&config.ssh_credential_key(), secret);
                } else {
                    let _ = this
                        .credentials
                        .delete_password(&config.ssh_credential_key());
                }
                if let Some(pos) = this.connections.iter().position(|c| c.id == config.id) {
                    this.connections[pos] = config.clone();
                } else {
                    this.connections.push(config.clone());
                }
                let conn_id = config.id;
                let connect_now = *connect_immediately;
                let was_live = this.live_connections.contains_key(&conn_id);
                let had_dedicated = this.tabs.iter().any(|t| {
                    t.dedicated_session
                        .as_ref()
                        .is_some_and(|ded| ded.conn_id == conn_id)
                });
                if was_live || had_dedicated {
                    this.close_sessions_for_connection(conn_id);
                }
                this.status_message = Some(format!("Saved connection '{}'", config.name));
                this.connection_modal = None;
                this._modal_sub = None;
                this.restore_workspace_focus(window, cx);
                if connect_now || was_live {
                    this.connect_or_activate(conn_id, cx);
                }
                cx.notify();
            }
            ConnectionModalEvent::Cancelled => {
                this.connection_modal = None;
                this._modal_sub = None;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }
        });

        self.connection_modal = Some(modal);
        self._modal_sub = Some(sub);
        cx.notify();
    }

    fn delete_connection(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(cfg) = self.connections.iter().find(|c| c.id == id).cloned() {
            let _ = self.credentials.delete_password(&cfg.credential_key());
        }
        if let Ok(guard) = self.store.lock() {
            let _ = guard.delete_connection(id);
        }
        self.live_connections.remove(&id);
        self.expanded_connections.remove(&id);
        self.connections.retain(|c| c.id != id);
        if self.active_connection_id == Some(id) {
            self.active_connection_id = None;
        }
        for tab in &mut self.tabs {
            if tab.connection_id == Some(id) {
                tab.connection_id = None;
            }
        }
        self.sync_completion_state();
        self.status_message = Some("Connection deleted.".into());
        cx.notify();
    }

    fn toggle_connection_node(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.selected_tree_key = Some(format!("conn:{id}"));
        if self.live_connections.contains_key(&id) {
            self.active_connection_id = Some(id);
            if !self.expanded_connections.insert(id) {
                self.expanded_connections.remove(&id);
            }
            self.sync_completion_state();
            self.persist_workspace_state(cx);
            cx.notify();
            return;
        }
        self.connect_or_activate(id, cx);
    }

    fn connect_or_activate(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.live_connections.contains_key(&id) {
            self.active_connection_id = Some(id);
            self.expanded_connections.insert(id);
            self.sync_completion_state();
            self.persist_workspace_state(cx);
            cx.notify();
            return;
        }

        let Some(cfg) = self.connections.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        let pwd = self
            .credentials
            .get_password(&cfg.credential_key())
            .ok()
            .flatten();
        let ssh_secret = self
            .credentials
            .get_password(&cfg.ssh_credential_key())
            .ok()
            .flatten();
        let creds = ConnectionCredentials {
            password: pwd,
            ssh_secret,
        };

        self.connecting_id = Some(id);
        self.status_message = Some(format!("Connecting to {}...", cfg.name));
        cx.notify();

        let rx = self.runtime.spawn_connect(cfg.clone(), creds);
        let rt = Arc::clone(&self.runtime);

        cx.spawn(async move |this, cx| {
            let connect_res = rx.await;
            match connect_res {
                Ok(Ok((session_id, session))) => {
                    let (info_tx, info_rx) = tokio::sync::oneshot::channel();
                    let sess_clone = Arc::clone(&session);
                    rt.rt.spawn(async move {
                        let info = sess_clone.session_info().await.ok();
                        let dbs = sess_clone.list_databases().await.unwrap_or_default();
                        let _ = info_tx.send((info, dbs));
                    });
                    let (session_info, dbs) = info_rx.await.unwrap_or((None, Vec::new()));

                    let current_db_name = dbs
                        .iter()
                        .find(|d| d.is_current)
                        .map(|d| d.name.clone())
                        .or_else(|| cfg.database.clone());

                    let _ = this.update(cx, |ws, cx| {
                        let model = session.capabilities().namespace_model;
                        let mut catalog = CatalogCache::new(model);
                        catalog.set_databases(dbs);

                        if let Some(prev) = ws.live_connections.insert(
                            id,
                            LiveConnection {
                                config: cfg.clone(),
                                session_id,
                                session: Arc::clone(&session),
                                session_info,
                                catalog,
                            },
                        ) {
                            ws.runtime.spawn_close_session(prev.session_id);
                        }
                        ws.active_connection_id = Some(id);
                        if let Some(tab) = ws.tabs.get_mut(ws.active_tab_idx)
                            && tab.connection_id.is_none()
                        {
                            tab.connection_id = Some(id);
                        }
                        ws.expanded_connections.insert(id);
                        ws.connecting_id = None;
                        ws.status_message = Some(format!("Connected to {}", cfg.name));
                        ws.sync_completion_state();
                        ws.persist_workspace_state(cx);

                        if let Some(db_name) = current_db_name {
                            ws.toggle_expand_database(id, db_name, cx);
                        }
                        cx.notify();
                    });
                }
                Ok(Err(e)) => {
                    let _ = this.update(cx, |ws, cx| {
                        ws.connecting_id = None;
                        ws.status_message = Some(format!("Connection failed: {e}"));
                        cx.notify();
                    });
                }
                Err(_) => {
                    let _ = this.update(cx, |ws, cx| {
                        ws.connecting_id = None;
                        ws.status_message = Some("Connection task interrupted.".into());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn close_sessions_for_connection(&mut self, id: Uuid) {
        if let Some(live) = self.live_connections.remove(&id) {
            self.runtime.spawn_close_session(live.session_id);
        }
        for tab in &mut self.tabs {
            if let Some(ded) = tab.dedicated_session.take_if(|d| d.conn_id == id) {
                self.runtime.spawn_close_session(ded.session_id);
            }
        }
        self.expanded_dbs.retain(|(cid, _)| *cid != id);
        self.expanded_namespaces.retain(|(cid, _, _)| *cid != id);
        self.expanded_tables.retain(|(cid, _, _, _)| *cid != id);
        self.sync_completion_state();
    }

    fn disconnect_connection(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(name) = self
            .live_connections
            .get(&id)
            .map(|l| l.config.name.clone())
        {
            self.status_message = Some(format!("Disconnected from {name}"));
        }
        self.close_sessions_for_connection(id);
        self.expanded_connections.remove(&id);
        cx.notify();
    }

    fn refresh_active_catalog(&mut self, cx: &mut Context<Self>) {
        let Some(conn_id) = self.active_connection_id else {
            return;
        };
        let Some(live) = self.live_connections.get_mut(&conn_id) else {
            return;
        };
        live.catalog.clear();
        let session = Arc::clone(&live.session);
        self.expanded_dbs.retain(|(cid, _)| *cid != conn_id);
        self.expanded_namespaces.retain(|(cid, _, _)| *cid != conn_id);
        self.expanded_tables.retain(|(cid, _, _, _)| *cid != conn_id);
        self.status_message = Some("Refreshing catalog...".into());
        cx.notify();

        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            rt.rt.spawn(async move {
                let dbs = session.list_databases().await.unwrap_or_default();
                let _ = tx.send(dbs);
            });
            if let Ok(dbs) = rx.await {
                let current_db = dbs.iter().find(|d| d.is_current).map(|d| d.name.clone());
                let _ = this.update(cx, |ws, cx| {
                    if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                        live.catalog.set_databases(dbs);
                    }
                    ws.sync_completion_state();
                    ws.status_message = Some("Catalog refreshed.".into());
                    if let Some(db) = current_db {
                        ws.toggle_expand_database(conn_id, db, cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Switch the active tab's database. On `DatabaseAsSchema` engines (MySQL/MariaDB/SQLite)
    /// this runs `USE <db>` via `set_active_namespace`; on `DatabaseAndSchema` engines
    /// (PostgreSQL) it opens an isolated session connected to `target_db` for this tab.
    fn switch_tab_database(&mut self, conn_id: Uuid, target_db: String, cx: &mut Context<Self>) {
        self.switch_tab_database_and_run(conn_id, target_db, None, cx);
    }

    fn switch_tab_database_and_run(
        &mut self,
        conn_id: Uuid,
        target_db: String,
        sql_after: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.namespace_menu_open = false;
        let Some(live) = self.live_connections.get(&conn_id) else {
            return;
        };
        if live.catalog.namespace_model == NamespaceModel::DatabaseAsSchema {
            self.set_active_namespace(conn_id, target_db, cx);
            if let Some(sql) = sql_after {
                self.execute_sql(sql, cx);
            }
            return;
        }
        // Guard against active transaction before switching PostgreSQL database
        if let Some((_, _, Some(info), _)) = self.active_tab_session()
            && info.transaction_state != TransactionState::Idle
        {
            self.status_message = Some(
                "Commit or rollback the active transaction before switching databases.".into(),
            );
            cx.notify();
            return;
        }
        let Some(tab_id) = self.tabs.get(self.active_tab_idx).map(|t| t.id) else {
            return;
        };
        let mut cfg = live.config.clone();
        cfg.database = Some(target_db.clone());
        let password = self
            .credentials
            .get_password(&cfg.credential_key())
            .ok()
            .flatten();
        let ssh_secret = self
            .credentials
            .get_password(&cfg.ssh_credential_key())
            .ok()
            .flatten();
        let creds = ConnectionCredentials {
            password,
            ssh_secret,
        };
        self.status_message = Some(format!("Switching tab to database '{target_db}'..."));
        cx.notify();

        let rx = self.runtime.spawn_connect(cfg, creds);
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| match rx.await {
            Ok(Ok((session_id, session))) => {
                let (info_tx, info_rx) = tokio::sync::oneshot::channel();
                let sess_clone = Arc::clone(&session);
                let db_for_ns = target_db.clone();
                rt.rt.spawn(async move {
                    let info = sess_clone.session_info().await.ok();
                    let namespaces = sess_clone.list_namespaces(&db_for_ns).await.unwrap_or_default();
                    let _ = info_tx.send((info, namespaces));
                });
                let (session_info, namespaces) = info_rx.await.unwrap_or((None, Vec::new()));
                let _ = this.update(cx, |ws, cx| {
                    if let Some(live) = ws.live_connections.get_mut(&conn_id)
                        && !namespaces.is_empty()
                    {
                        live.catalog.set_namespaces(target_db.clone(), namespaces);
                    }
                    let mut target_idx = None;
                    if let Some((idx, tab)) = ws
                        .tabs
                        .iter_mut()
                        .enumerate()
                        .find(|(_, t)| t.id == tab_id)
                    {
                        if let Some(old) = tab.dedicated_session.take() {
                            ws.runtime.spawn_close_session(old.session_id);
                        }
                        tab.dedicated_session = Some(TabSession {
                            conn_id,
                            session_id,
                            session,
                            session_info,
                        });
                        target_idx = Some(idx);
                    }
                    ws.status_message = Some(format!("Switched tab database to '{target_db}'"));
                    if let (Some(sql), Some(idx)) = (sql_after, target_idx) {
                        ws.active_tab_idx = idx;
                        ws.execute_sql(sql, cx);
                    }
                    cx.notify();
                });
            }
            Ok(Err(e)) => {
                let _ = this.update(cx, |ws, cx| {
                    ws.status_message = Some(format!("Failed to switch database: {e}"));
                    cx.notify();
                });
            }
            Err(_) => {}
        })
        .detach();
    }

    fn set_active_namespace(
        &mut self,
        conn_id: Uuid,
        namespace: String,
        cx: &mut Context<Self>,
    ) {
        self.namespace_menu_open = false;
        let active_tab_id = self.tabs.get(self.active_tab_idx).map(|t| t.id);
        let use_dedicated = self
            .tabs
            .get(self.active_tab_idx)
            .and_then(|t| t.dedicated_session.as_ref())
            .is_some_and(|d| d.conn_id == conn_id);

        let session = if use_dedicated {
            let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
                return;
            };
            let Some(ded) = tab.dedicated_session.as_mut() else {
                return;
            };
            let is_db_as_schema =
                ded.session.capabilities().namespace_model == NamespaceModel::DatabaseAsSchema;
            if let Some(info) = ded.session_info.as_mut() {
                info.current_namespace = Some(namespace.clone());
                if is_db_as_schema {
                    info.current_database = Some(namespace.clone());
                }
            }
            Arc::clone(&ded.session)
        } else {
            let Some(live) = self.live_connections.get_mut(&conn_id) else {
                return;
            };
            let is_db_as_schema =
                live.session.capabilities().namespace_model == NamespaceModel::DatabaseAsSchema;
            if let Some(info) = live.session_info.as_mut() {
                info.current_namespace = Some(namespace.clone());
                if is_db_as_schema {
                    info.current_database = Some(namespace.clone());
                }
            }
            Arc::clone(&live.session)
        };

        let rt = Arc::clone(&self.runtime);
        let ns_label = namespace.clone();
        self.status_message = Some(format!("Switched schema to {ns_label}"));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            rt.rt.spawn(async move {
                let res = session.switch_namespace(&namespace).await;
                let info = session.session_info().await.ok();
                let _ = tx.send((res, info));
            });

            if let Ok((res, info)) = rx.await {
                let _ = this.update(cx, |ws, cx| {
                    if let Some(i) = info {
                        if use_dedicated {
                            if let Some(tid) = active_tab_id
                                && let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tid)
                                && let Some(ded) = tab.dedicated_session.as_mut()
                            {
                                ded.session_info = Some(i);
                            }
                        } else if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                            live.session_info = Some(i);
                        }
                    }
                    if let Err(e) = res {
                        ws.status_message = Some(format!("Failed to switch schema: {e}"));
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn toggle_expand_database(&mut self, conn_id: Uuid, db_name: String, cx: &mut Context<Self>) {
        self.active_connection_id = Some(conn_id);
        self.selected_tree_key = Some(format!("db:{conn_id}:{db_name}"));
        if let Some(live) = self.live_connections.get(&conn_id) {
            if live.catalog.namespace_model == NamespaceModel::DatabaseAsSchema {
                self.set_active_namespace(conn_id, db_name.clone(), cx);
            }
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
                let namespaces = session.list_namespaces(&db_for_task).await.unwrap_or_default();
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
                            prefetch_names =
                                tbls.iter().take(40).map(|t| t.name.clone()).collect();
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

                    if model == NamespaceModel::DatabaseAndSchema {
                        if let Some(ns) = auto_expand_ns {
                            ws.toggle_expand_namespace(conn_id, db_name, ns, cx);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn toggle_expand_namespace(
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
                let routines = session.list_routines(&db_c, &ns_c).await.unwrap_or_default();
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

    fn prefetch_table_columns(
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

    fn toggle_expand_table(
        &mut self,
        conn_id: Uuid,
        db_name: String,
        ns_name: String,
        table_name: String,
        cx: &mut Context<Self>,
    ) {
        self.active_connection_id = Some(conn_id);
        self.selected_tree_key = Some(format!("tbl:{conn_id}:{db_name}:{ns_name}:{table_name}"));
        let key = (conn_id, db_name.clone(), ns_name.clone(), table_name.clone());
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

    fn inspect_table(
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
            self.status_message = Some("Connect to the database first to inspect table structure.".into());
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
                            live.catalog
                                .set_table_details(&database, &namespace, &table, details.clone());
                        }
                        if let Some(insp) = ws.inspected_table.as_mut()
                            && insp.conn_id == conn_id
                            && insp.database == database
                            && insp.namespace == namespace
                            && insp.table == table
                        {
                            let ddl_text = details
                                .render_ddl(engine, Some(&namespace), &table)
                                .unwrap_or_else(|| "-- DDL unavailable for this object.".to_string());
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

    fn open_inspected_ddl_in_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn needs_tab_db_switch(&self, conn_id: Uuid, database: &str) -> bool {
        if database.trim().is_empty() {
            return false;
        }
        let Some(live) = self.live_connections.get(&conn_id) else {
            return false;
        };
        if live.catalog.namespace_model != NamespaceModel::DatabaseAndSchema {
            return false;
        }
        let current = live
            .session_info
            .as_ref()
            .and_then(|i| i.current_database.as_deref())
            .or(live.config.database.as_deref());
        current != Some(database)
    }

    fn browse_redis_prefix(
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
        if let Some(tab) = self.tabs.last_mut() {
            tab.connection_id = Some(conn_id);
            tab.diagnostics = diagnose(&cmd, engine);
        }
        self.sync_completion_state();
        if self.needs_tab_db_switch(conn_id, &database) {
            self.switch_tab_database_and_run(conn_id, database, Some(cmd), cx);
        } else {
            self.execute_sql(cmd, cx);
        }
    }

    fn browse_table(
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
        if let Some(tab) = self.tabs.last_mut() {
            tab.connection_id = Some(conn_id);
            tab.diagnostics = diagnose(&sql, engine);
        }
        self.sync_completion_state();
        if self.needs_tab_db_switch(conn_id, &database) {
            self.switch_tab_database_and_run(conn_id, database, Some(sql), cx);
        } else {
            self.execute_sql(sql, cx);
        }
    }

    fn open_select_template(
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

    fn count_table_rows(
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

    fn select_current_statement(&mut self, cx: &mut Context<Self>) {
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

    fn format_active_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn select_result_set(&mut self, idx: usize, cx: &mut Context<Self>) {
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
        tab.active_result_set_idx = idx;
        tab.results_tab = ResultsViewTab::Result;
        tab.table.update(cx, |t, cx| {
            t.delegate_mut().buffer = buf;
            t.delegate_mut().rebuild_columns();
            t.refresh(cx);
        });
        cx.notify();
    }

    fn run_statement_at_cursor(&mut self, cx: &mut Context<Self>) {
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

    fn explain_statement_at_cursor(&mut self, analyze: bool, cx: &mut Context<Self>) {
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

    fn run_all_statements(&mut self, cx: &mut Context<Self>) {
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

    fn execute_sql(&mut self, sql: String, cx: &mut Context<Self>) {
        self.execute_script(vec![sql], cx);
    }

    /// Execute one or more SQL statements sequentially through the managed `DbmngCore`
    /// execution stream (unifying read-only policy, history recording, and cancellation).
    fn execute_script(&mut self, statements: Vec<String>, cx: &mut Context<Self>) {
        let engine = self.active_engine();
        let mut var_names = Vec::new();
        for stmt in &statements {
            for name in extract_variables(stmt, engine) {
                if !var_names.contains(&name) {
                    var_names.push(name);
                }
            }
        }
        if !var_names.is_empty() {
            self.pending_var_prompt = Some((statements, var_names));
            self.var_prompt_inputs.clear();
            cx.notify();
            return;
        }
        self.execute_script_after_vars(statements, cx);
    }

    fn execute_script_after_vars(&mut self, statements: Vec<String>, cx: &mut Context<Self>) {
        let engine = self.active_engine();
        let warnings = detect_destructive_statements(&statements, engine);
        if !warnings.is_empty() {
            self.pending_destructive_exec = Some((statements, warnings));
            cx.notify();
            return;
        }
        self.execute_script_confirmed(statements, cx);
    }

    fn execute_script_confirmed(&mut self, statements: Vec<String>, cx: &mut Context<Self>) {
        let Some((conn_id, session_id, is_dedicated)) = self.active_tab_session_id() else {
            if self.active_tab_connection_id().is_some() {
                self.status_message = Some(
                    "Selected connection is disconnected — connect it to execute SQL.".into(),
                );
            } else {
                self.status_message = Some(
                    "No connection selected for this tab — pick a connection in the toolbar.".into(),
                );
            }
            cx.notify();
            return;
        };

        // Switching to SQL execution closes any open Table Inspector and resets Value Viewer
        // so stale cell data from a previous query is never shown.
        self.inspected_table = None;
        self.reset_value_viewer();
        let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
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
                                t.delegate_mut()
                                    .buffer
                                    .consume_event(QueryEvent::Error(DbError::Internal(
                                        err_msg.clone(),
                                    )));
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
                Err(_) => return,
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
                if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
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
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_active_query(&mut self, cx: &mut Context<Self>) {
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

    fn run_tx_command(&mut self, action: &'static str, cx: &mut Context<Self>) {
        let Some((conn_id, session, _, is_dedicated)) = self.active_tab_session() else {
            return;
        };
        let tab_id = self.tabs.get(self.active_tab_idx).map(|t| t.id);
        let rt = Arc::clone(&self.runtime);

        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            rt.rt.spawn(async move {
                let res = match action {
                    "BEGIN" => session.begin_transaction().await,
                    "COMMIT" => session.commit_transaction().await,
                    "ROLLBACK" => session.rollback_transaction().await,
                    _ => Ok(()),
                };
                let info = session.session_info().await.ok();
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

    fn save_current_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_save_dialog(self.active_tab_idx, false, window, cx);
    }

    fn open_save_dialog(
        &mut self,
        tab_idx: usize,
        close_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(tab_idx) else {
            return;
        };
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
            self.write_tab_to_path(tab_idx, path, close_after_save, window, cx);
            return;
        }

        // If already linked to a SavedQuery, update it in place without prompting.
        if let Some(existing_id) = tab.saved_query_id {
            let title = tab.title.clone();
            self.commit_save_query(tab_idx, Some(existing_id), title, close_after_save, window, cx);
            return;
        }

        let default_name = tab.title.clone();
        self.save_dialog_tab = Some((tab_idx, close_after_save));
        self.save_name_input
            .update(cx, |s, cx| s.set_value(default_name, window, cx));
        self.save_name_input
            .update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn commit_save_query(
        &mut self,
        tab_idx: usize,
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
        let Some(tab) = self.tabs.get_mut(tab_idx) else {
            self.save_dialog_tab = None;
            return;
        };
        let sql = tab.editor.read(cx).value().to_string();
        let id = existing_id.unwrap_or_else(Uuid::new_v4);
        tab.saved_query_id = Some(id);
        tab.title = clean_name.clone();
        tab.dirty = false;

        let saved = SavedQuery {
            id,
            name: clean_name,
            connection_id: self.active_connection_id,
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

    fn open_er_diagram(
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
                        (view.session_id, view.database.clone(), view.namespace.clone())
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

    fn load_er_diagram_data(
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
            let _ = er.update(cx, |view, cx| match res {
                Ok(Ok(data)) => view.set_data(data, cx),
                Ok(Err(e)) => view.set_error(e.to_string(), cx),
                Err(e) => view.set_error(format!("ER diagram task failed: {e}"), cx),
            });
        })
        .detach();
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn copy_text(&mut self, text: String, label: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status_message = Some(format!("Copied {label} to clipboard."));
        cx.notify();
    }

    fn copy_selected_cell(&mut self, cx: &mut Context<Self>) {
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

    fn copy_selected_row(&mut self, cx: &mut Context<Self>) {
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

    fn copy_selected_row_json(&mut self, cx: &mut Context<Self>) {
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

    fn duplicate_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(idx) {
            let title = format!("{} (copy)", tab.title);
            let sql = tab.editor.read(cx).value().to_string();
            self.add_tab(title, sql, window, cx);
        }
    }

    fn close_other_tabs(&mut self, keep_idx: usize, cx: &mut Context<Self>) {
        if keep_idx >= self.tabs.len() || self.tabs.len() <= 1 {
            return;
        }
        let kept = self.tabs.remove(keep_idx);
        self.tabs.clear();
        self.tabs.push(kept);
        self.active_tab_idx = 0;
        self.persist_workspace_state(cx);
        cx.notify();
    }

    fn delete_saved_query(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Ok(guard) = self.store.lock() {
            let _ = guard.delete_saved_query(id);
            self.saved_queries = guard.list_saved_queries().unwrap_or_default();
        }
        self.status_message = Some("Deleted saved query.".into());
        cx.notify();
    }

    fn open_session_monitor(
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
        if !self.live_connections.contains_key(&conn_id) {
            self.connect_or_activate(conn_id, cx);
        }
        let sql = spec.list_sql.to_string();
        self.add_tab(format!("Sessions · {}", cfg.name), sql.clone(), window, cx);
        if let Some(tab) = self.tabs.get_mut(self.active_tab_idx) {
            tab.connection_id = Some(conn_id);
        }
        self.execute_sql(sql, cx);
    }

    fn kill_selected_session(&mut self, cx: &mut Context<Self>) {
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

    fn jump_to_foreign_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            for fk in live.catalog.find_foreign_keys(tr.namespace.as_deref(), &tr.table) {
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

    fn export_result(&mut self, format: ExportFormat, cx: &mut Context<Self>) {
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
        let table_name = tab
            .title
            .trim()
            .trim_end_matches(".sql")
            .replace(' ', "_");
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

    /// Restore keyboard focus to the active SQL editor (or workspace root) after
    /// closing a modal or overlay so shortcuts like Cmd/Ctrl+K keep working.
    fn restore_workspace_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            let editor_focus = tab.editor.read(cx).focus_handle(cx);
            window.focus(&editor_focus, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
    }

    fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = !self.palette_open;
        if self.palette_open {
            self.palette_query.clear();
            self.palette_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            let focus = self.palette_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.restore_workspace_focus(window, cx);
        }
        cx.notify();
    }

    fn palette_entries(&self) -> Vec<PaletteEntry> {
        let q = self.palette_query.trim().to_ascii_lowercase();
        let mut entries = Vec::new();

        for cfg in &self.connections {
            let is_live = self.live_connections.contains_key(&cfg.id);
            let is_connecting = self.connecting_id == Some(cfg.id);
            let status_label = if is_live {
                "Connected"
            } else if is_connecting {
                "Connecting..."
            } else {
                "Disconnected"
            };
            entries.push(PaletteEntry {
                label: cfg.name.clone(),
                detail: cfg.summary(),
                badge: "CONN",
                engine: Some(cfg.engine),
                conn_status: Some((status_label, is_live, is_connecting)),
                action: PaletteAction::Connect(cfg.id),
            });
        }

        for (&conn_id, live) in &self.live_connections {
            if live.config.engine.query_language() == dbmng_database::QueryLanguage::Sql {
                for db in &live.catalog.databases {
                    entries.push(PaletteEntry {
                        label: format!("ER Diagram · {}", db.name),
                        detail: format!("{} · Schema relationship diagram", live.config.name),
                        badge: "ER",
                        engine: None,
                        conn_status: None,
                        action: PaletteAction::ViewErDiagram {
                            conn_id,
                            database: db.name.clone(),
                            namespace: None,
                        },
                    });
                }
            }
            for tbl in live.catalog.all_tables() {
                entries.push(PaletteEntry {
                    label: format!("{}.{}", tbl.namespace, tbl.name),
                    detail: format!("{} · {}", live.config.name, tbl.kind.label()),
                    badge: "TABLE",
                    engine: None,
                    conn_status: None,
                    action: PaletteAction::BrowseTable {
                        conn_id,
                        database: tbl.database.clone(),
                        namespace: tbl.namespace.clone(),
                        table: tbl.name.clone(),
                    },
                });
                entries.push(PaletteEntry {
                    label: format!("Inspect {}.{}", tbl.namespace, tbl.name),
                    detail: format!("{} · Structure & DDL", live.config.name),
                    badge: "DDL",
                    engine: None,
                    conn_status: None,
                    action: PaletteAction::InspectTable {
                        conn_id,
                        database: tbl.database.clone(),
                        namespace: tbl.namespace.clone(),
                        table: tbl.name.clone(),
                    },
                });
            }
        }

        for sq in &self.saved_queries {
            entries.push(PaletteEntry {
                label: sq.name.clone(),
                detail: sq.sql.replace('\n', " "),
                badge: "SAVED",
                engine: None,
                conn_status: None,
                action: PaletteAction::OpenSavedQuery {
                    name: sq.name.clone(),
                    sql: sq.sql.clone(),
                },
            });
        }

        entries.extend([
            PaletteEntry {
                label: "New Query Tab".into(),
                detail: mod_key("T"),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::NewTab,
            },
            PaletteEntry {
                label: "New Database Connection".into(),
                detail: mod_key("N"),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::NewConnection,
            },
            PaletteEntry {
                label: "Refresh Database Catalog".into(),
                detail: "Reload databases, schemas, and tables".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::RefreshCatalog,
            },
            PaletteEntry {
                label: "Session Monitor".into(),
                detail: "Inspect active queries / sessions".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::SessionMonitor,
            },
            PaletteEntry {
                label: "Toggle Dark / Light Theme".into(),
                detail: mod_shift_key("T"),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ToggleTheme,
            },
            PaletteEntry {
                label: "Toggle Sidebar".into(),
                detail: mod_key("B"),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ToggleSidebar,
            },
            PaletteEntry {
                label: "Format SQL".into(),
                detail: mod_shift_key("F"),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::FormatSql,
            },
            PaletteEntry {
                label: "Explain Statement".into(),
                detail: mod_shift_key("E"),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExplainStatement { analyze: false },
            },
            PaletteEntry {
                label: "Explain Analyze Statement".into(),
                detail: "Run read-only EXPLAIN ANALYZE".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExplainStatement { analyze: true },
            },
            PaletteEntry {
                label: "Export Result to CSV".into(),
                detail: "Save fetched rows as CSV".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExportResult(ExportFormat::Csv),
            },
            PaletteEntry {
                label: "Export Result to JSON".into(),
                detail: "Save fetched rows as JSON array".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExportResult(ExportFormat::Json),
            },
            PaletteEntry {
                label: "Export Result to JSONL".into(),
                detail: "Save fetched rows as newline-delimited JSON".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExportResult(ExportFormat::Jsonl),
            },
            PaletteEntry {
                label: "Export Result as SQL INSERT".into(),
                detail: "Save fetched rows as INSERT statements".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExportResult(ExportFormat::SqlInsert),
            },
        ]);

        if !q.is_empty() {
            entries.retain(|e| {
                e.label.to_ascii_lowercase().contains(&q)
                    || e.detail.to_ascii_lowercase().contains(&q)
                    || e.badge.to_ascii_lowercase().contains(&q)
            });
        }
        entries.truncate(14);
        entries
    }

    fn run_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette_open = false;
        let opens_modal = matches!(action, PaletteAction::NewConnection);
        match action {
            PaletteAction::Connect(id) => self.connect_or_activate(id, cx),
            PaletteAction::BrowseTable {
                conn_id,
                database,
                namespace,
                table,
            } => self.browse_table(conn_id, database, namespace, table, window, cx),
            PaletteAction::InspectTable {
                conn_id,
                database,
                namespace,
                table,
            } => self.inspect_table(
                conn_id,
                database,
                namespace,
                table,
                InspectorSection::Columns,
                false,
                window,
                cx,
            ),
            PaletteAction::ViewErDiagram {
                conn_id,
                database,
                namespace,
            } => self.open_er_diagram(conn_id, database, namespace, window, cx),
            PaletteAction::OpenSavedQuery { name, sql } => self.add_tab(name, sql, window, cx),
            PaletteAction::NewTab => {
                let n = self.tabs.len() + 1;
                self.add_tab(format!("Query {n}"), String::new(), window, cx);
            }
            PaletteAction::NewConnection => self.open_connection_modal(None, window, cx),
            PaletteAction::RefreshCatalog => self.refresh_active_catalog(cx),
            PaletteAction::SessionMonitor => {
                if let Some(cid) = self
                    .active_tab_connection_id()
                    .or(self.active_connection_id)
                {
                    self.open_session_monitor(cid, window, cx);
                }
            }
            PaletteAction::ToggleTheme => self.toggle_theme(window, cx),
            PaletteAction::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                cx.notify();
            }
            PaletteAction::FormatSql => self.format_active_sql(window, cx),
            PaletteAction::ExplainStatement { analyze } => {
                self.explain_statement_at_cursor(analyze, cx);
            }
            PaletteAction::ExportResult(fmt) => self.export_result(fmt, cx),
        }
        if !opens_modal {
            self.restore_workspace_focus(window, cx);
        }
    }

    fn render_command_palette(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let entries = self.palette_entries();
        let total_count = entries.len();
        let selected_idx = if total_count == 0 {
            0
        } else {
            self.palette_selected_idx.min(total_count - 1)
        };

        // Group entries in stable section order so the palette is immediately scannable
        let groups: &[(&str, &str)] = &[
            ("CONN", "CONNECTIONS"),
            ("TABLE", "TABLES"),
            ("SAVED", "SAVED QUERIES"),
            ("CMD", "COMMANDS"),
        ];

        let mut list_items: Vec<AnyElement> = Vec::new();
        let mut flat_idx = 0usize;
        for &(badge_key, group_title) in groups {
            let group_entries: Vec<&PaletteEntry> =
                entries.iter().filter(|e| e.badge == badge_key).collect();
            if group_entries.is_empty() {
                continue;
            }
            list_items.push(
                div()
                    .px(px(10.0))
                    .pt(if list_items.is_empty() {
                        px(4.0)
                    } else {
                        px(10.0)
                    })
                    .pb(px(4.0))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_muted)
                    .child(group_title)
                    .into_any_element(),
            );
            for entry in group_entries {
                let idx = flat_idx;
                flat_idx += 1;
                let is_sel = idx == selected_idx;
                let act = entry.action.clone();
                let label = entry.label.clone();
                let detail = entry.detail.clone();
                let entry_engine = entry.engine;
                let entry_status = entry.conn_status;
                list_items.push(
                    div()
                        .id(ElementId::Name(format!("pal-{idx}").into()))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(4.0))
                        .border_l_2()
                        .border_color(if is_sel {
                            p.accent
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .bg(if is_sel {
                            p.selected
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .hover(|s| s.bg(if is_sel { p.selected } else { p.hover }))
                        .active(|s| s.bg(p.pressed))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.run_palette_action(act.clone(), window, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .min_w_0()
                                .when_some(entry_engine, |el, eng| {
                                    el.child(self.render_engine_mark(eng))
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.0))
                                        .font_weight(if is_sel {
                                            FontWeight::MEDIUM
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(p.fg_primary)
                                        .child(label),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .flex_shrink_0()
                                .when_some(
                                    entry_status,
                                    |el, (status_lbl, is_live, is_connecting)| {
                                        let color = if is_live {
                                            p.success
                                        } else if is_connecting {
                                            p.warning
                                        } else {
                                            p.fg_muted
                                        };
                                        el.child(
                                            div()
                                                .px(px(5.0))
                                                .py(px(1.0))
                                                .rounded(px(3.0))
                                                .bg(color.opacity(0.14))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(color)
                                                .child(status_lbl),
                                        )
                                    },
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.fg_muted)
                                        .child(detail),
                                )
                                .when(is_sel, |el| {
                                    el.child(
                                        div()
                                            .px(px(4.0))
                                            .py(px(1.0))
                                            .rounded(px(3.0))
                                            .bg(p.elevated)
                                            .text_size(px(10.0))
                                            .text_color(p.accent)
                                            .child("↵"),
                                    )
                                }),
                        )
                        .into_any_element(),
                );
            }
        }

        div()
            .id("command-palette-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.45))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(64.0))
            .on_click(cx.listener(|this, _, window, cx| {
                this.palette_open = false;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("command-palette-box")
                    .w(px(560.0))
                    .max_w(relative(0.92))
                    .bg(p.overlay)
                    .border_1()
                    .border_color(p.border_strong)
                    .rounded(px(3.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .p_2()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .child(Input::new(&self.palette_input)),
                    )
                    .child(
                        div()
                            .max_h(px(340.0))
                            .overflow_y_scrollbar()
                            .px(px(6.0))
                            .py(px(6.0))
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .when(list_items.is_empty(), |el| {
                                el.child(
                                    div()
                                        .p_4()
                                        .text_size(px(12.5))
                                        .text_color(p.fg_muted)
                                        .child("No matching connections, tables, or commands."),
                                )
                            })
                            .children(list_items),
                    )
                    // Clear bottom boundary & navigation hint bar
                    .child(
                        div()
                            .h(px(28.0))
                            .px_3()
                            .bg(p.toolbar)
                            .border_t_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(11.0))
                            .text_color(p.fg_muted)
                            .child("Click to open · Scroll for more · Esc to close")
                            .child(format!(
                                "{} {}",
                                total_count,
                                if total_count == 1 { "item" } else { "items" }
                            )),
                    ),
            )
    }

    // --- Graphite v0.2.0 UI Rendering ---

    fn render_engine_mark(&self, engine: DatabaseEngine) -> impl IntoElement {
        let desc = self.runtime.registry.descriptor(engine);
        let (path, brand_color): (&str, Hsla) = match desc {
            Some(d) => (d.icon_asset, rgb(d.brand_color_hex).into()),
            None => ("engines/postgresql.svg", self.palette.fg_muted),
        };
        div()
            .w(px(16.0))
            .h(px(16.0))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(svg().path(path).size(px(16.0)).text_color(brand_color))
    }

    fn render_titlebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let mut menu_btn = |id: &'static str, label: &'static str, menu: TopMenu| {
            let is_open = self.open_menu == Some(menu);
            div()
                .relative()
                .child(
                    div()
                        .id(id)
                        .focusable()
                        .px(px(7.0))
                        .py(px(3.0))
                        .rounded(px(2.0))
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .bg(if is_open {
                            p.selected
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .text_color(if is_open { p.fg_primary } else { p.fg_secondary })
                        .hover(|s| s.bg(p.hover).text_color(p.fg_primary))
                        .focus(|s| s.border_1().border_color(p.border_focus))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_menu = if this.open_menu == Some(menu) {
                                None
                            } else {
                                Some(menu)
                            };
                            cx.notify();
                        }))
                        .child(label),
                )
                .when(is_open, |el| {
                    el.child(
                        deferred(
                            anchored()
                                .snap_to_window_with_margin(px(8.0))
                                .child(
                                    div()
                                        .occlude()
                                        .pt(px(2.0))
                                        .child(self.render_top_menu_dropdown(menu, cx)),
                                ),
                        )
                        .with_priority(1),
                    )
                })
        };

        TitleBar::new().child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                // Left: App name (+ in-window menu bar on Linux/Windows; macOS uses the native system menu bar)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .flex_shrink_0()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.fg_primary)
                                .pr_2()
                                .child("dbmng"),
                        )
                        .when(!cfg!(target_os = "macos"), |el| {
                            el.child(menu_btn("menu-file", "File", TopMenu::File))
                                .child(menu_btn("menu-view", "View", TopMenu::View))
                                .child(menu_btn("menu-db", "Database", TopMenu::Database))
                                .child(menu_btn("menu-query", "Query", TopMenu::Query))
                        }),
                )
                // Center: Responsive command palette search bar that shrinks gracefully
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("tb-command-trigger")
                                .focusable()
                                .flex_1()
                                .min_w(px(120.0))
                                .max_w(px(340.0))
                                .h(px(24.0))
                                .px(px(10.0))
                                .rounded(px(2.0))
                                .bg(hsla(0.0, 0.0, 0.0, 0.0))
                                .border_1()
                                .border_color(p.border_default)
                                .hover(|s| s.border_color(p.border_strong).bg(p.hover))
                                .focus(|s| s.border_color(p.border_focus))
                                .cursor_pointer()
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .text_size(px(11.5))
                                .text_color(p.fg_muted)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_menu = None;
                                    this.open_command_palette(window, cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .min_w_0()
                                        .child(
                                            Icon::new(IconName::Search)
                                                .size(px(12.0))
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .child("Search anything..."),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.0))
                                        .text_color(p.fg_muted)
                                        .child(mod_key("K")),
                                ),
                        ),
                ),
        )
    }

    fn render_top_menu_dropdown(&self, menu: TopMenu, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;

        let item = |id: &'static str,
                    label: &'static str,
                    shortcut: String,
                    action: Box<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>| {
            div()
                .id(id)
                .px_2()
                .py(px(6.0))
                .rounded(px(2.0))
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_menu = None;
                    action(this, window, cx);
                }))
                .child(div().text_size(px(12.0)).text_color(p.fg_primary).child(label))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.fg_muted)
                        .child(shortcut),
                )
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        match menu {
            TopMenu::File => {
                rows.push(
                    item(
                        "m-new-tab",
                        "New SQL Console",
                        mod_key("T"),
                        Box::new(|ws, window, cx| {
                            let n = ws.tabs.len() + 1;
                            ws.add_tab(format!("Query {n}"), String::new(), window, cx);
                        }),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-open-file",
                        "Open SQL File...",
                        mod_key("O"),
                        Box::new(|ws, window, cx| ws.open_sql_file(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-save",
                        "Save",
                        mod_key("S"),
                        Box::new(|ws, window, cx| ws.save_current_query(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-save-as",
                        "Save As SQL File...",
                        mod_shift_key("S"),
                        Box::new(|ws, window, cx| {
                            let idx = ws.active_tab_idx;
                            ws.save_sql_file_as(idx, false, window, cx);
                        }),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-close-tab",
                        "Close Tab",
                        mod_key("W"),
                        Box::new(|ws, window, cx| {
                            let idx = ws.active_tab_idx;
                            ws.close_tab(idx, window, cx);
                        }),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-reopen",
                        "Reopen Closed Tab",
                        mod_shift_key("T"),
                        Box::new(|ws, window, cx| ws.reopen_closed_tab(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-close-all",
                        "Close All Tabs",
                        String::new(),
                        Box::new(|ws, window, cx| ws.close_all_tabs(window, cx)),
                    )
                    .into_any_element(),
                );
            }
            TopMenu::View => {
                rows.push(
                    item(
                        "m-toggle-sb",
                        "Toggle Database Explorer",
                        mod_key("B"),
                        Box::new(|ws, _, cx| {
                            ws.sidebar_open = !ws.sidebar_open;
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-toggle-res",
                        "Toggle Results Panel",
                        mod_key("J"),
                        Box::new(|ws, _, cx| {
                            ws.results_open = !ws.results_open;
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-cmd-pal",
                        "Command Palette",
                        mod_key("K"),
                        Box::new(|ws, window, cx| ws.open_command_palette(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-theme",
                        "Toggle Dark / Light Theme",
                        String::new(),
                        Box::new(|ws, window, cx| ws.toggle_theme(window, cx)),
                    )
                    .into_any_element(),
                );
            }
            TopMenu::Database => {
                rows.push(
                    item(
                        "m-new-conn",
                        "New Connection...",
                        mod_key("N"),
                        Box::new(|ws, window, cx| ws.open_connection_modal(None, window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-refresh-cat",
                        "Refresh Metadata",
                        String::new(),
                        Box::new(|ws, _, cx| ws.refresh_active_catalog(cx)),
                    )
                    .into_any_element(),
                );
            }
            TopMenu::Query => {
                rows.push(
                    item(
                        "m-run-stmt",
                        "Run Statement at Cursor",
                        mod_key(ENTER_LABEL),
                        Box::new(|ws, _, cx| ws.run_statement_at_cursor(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-run-all",
                        "Run All Statements",
                        mod_shift_key(ENTER_LABEL),
                        Box::new(|ws, _, cx| ws.run_all_statements(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-select-stmt",
                        "Select Current Statement",
                        mod_shift_key("L"),
                        Box::new(|ws, _, cx| ws.select_current_statement(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-format-sql",
                        "Format SQL",
                        mod_shift_key("F"),
                        Box::new(|ws, window, cx| ws.format_active_sql(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-explain",
                        "Explain Statement",
                        mod_shift_key("E"),
                        Box::new(|ws, _, cx| ws.explain_statement_at_cursor(false, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-explain-analyze",
                        "Explain Analyze Statement",
                        String::new(),
                        Box::new(|ws, _, cx| ws.explain_statement_at_cursor(true, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-cancel",
                        "Cancel Running Query",
                        "Esc".into(),
                        Box::new(|ws, _, cx| ws.cancel_active_query(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-export-csv",
                        "Export Result to CSV...",
                        String::new(),
                        Box::new(|ws, _, cx| ws.export_result(ExportFormat::Csv, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-export-json",
                        "Export Result to JSON...",
                        String::new(),
                        Box::new(|ws, _, cx| ws.export_result(ExportFormat::Json, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-export-jsonl",
                        "Export Result to JSONL...",
                        String::new(),
                        Box::new(|ws, _, cx| ws.export_result(ExportFormat::Jsonl, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-export-sql",
                        "Export Result as SQL INSERT...",
                        String::new(),
                        Box::new(|ws, _, cx| ws.export_result(ExportFormat::SqlInsert, cx)),
                    )
                    .into_any_element(),
                );
            }
        }

        div()
            .id("top-menu-popup")
            .min_w(px(230.0))
            .bg(p.overlay)
            .border_1()
            .border_color(p.border_strong)
            .rounded(px(3.0))
            .p_1()
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.open_menu = None;
                cx.notify();
            }))
            .on_click(|_, _, cx| cx.stop_propagation())
            .children(rows)
    }

    fn render_activity_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;

        let rail_btn = |id: &'static str,
                        icon: IconName,
                        label: SharedString,
                        active: bool,
                        on_click: Box<dyn Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>)>| {
            div()
                .id(id)
                .focusable()
                .w_full()
                .h(px(38.0))
                .cursor_pointer()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                .focus(|s| s.border_1().border_color(p.accent))
                .when(active, |el| {
                    el.border_l_2()
                        .border_color(p.accent)
                        .text_color(p.accent)
                        .hover(|s| s.bg(p.hover))
                        .active(|s| s.bg(p.pressed))
                })
                .when(!active, |el| {
                    el.text_color(p.fg_muted)
                        .hover(|s| s.text_color(p.fg_primary).bg(p.hover))
                        .active(|s| s.bg(p.pressed))
                })
                .on_click(cx.listener(move |this, ev, window, cx| {
                    on_click(this, ev, window, cx);
                }))
                .child(Icon::new(icon).size(px(17.0)))
        };

        div()
            .w(px(36.0))
            .h_full()
            .flex_shrink_0()
            .bg(p.panel)
            .border_r_1()
            .border_color(p.border_default)
            .overflow_hidden()
            .py_2()
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(rail_btn(
                        "act-explorer",
                        IconName::Database,
                        format!("Database Explorer ({})", mod_key("B")).into(),
                        self.sidebar_open && self.activity == ActivityView::Explorer,
                        Box::new(|this, _, window, cx| {
                            if this.activity == ActivityView::Explorer {
                                this.sidebar_open = !this.sidebar_open;
                            } else {
                                this.activity = ActivityView::Explorer;
                                this.sidebar_open = true;
                                this.sidebar_filter_input.update(cx, |s, cx| {
                                    s.set_placeholder("Filter objects...", window, cx);
                                });
                            }
                            cx.notify();
                        }),
                    ))
                    .child(rail_btn(
                        "act-saved",
                        IconName::Bookmark,
                        "Saved Queries".into(),
                        self.sidebar_open && self.activity == ActivityView::Saved,
                        Box::new(|this, _, window, cx| {
                            if this.activity == ActivityView::Saved {
                                this.sidebar_open = !this.sidebar_open;
                            } else {
                                this.activity = ActivityView::Saved;
                                this.sidebar_open = true;
                                this.sidebar_filter_input.update(cx, |s, cx| {
                                    s.set_placeholder("Search saved queries...", window, cx);
                                });
                            }
                            cx.notify();
                        }),
                    ))
                    .child(rail_btn(
                        "act-history",
                        IconName::Clock,
                        "Query History".into(),
                        self.sidebar_open && self.activity == ActivityView::History,
                        Box::new(|this, _, window, cx| {
                            if this.activity == ActivityView::History {
                                this.sidebar_open = !this.sidebar_open;
                            } else {
                                this.activity = ActivityView::History;
                                this.sidebar_open = true;
                                this.sidebar_filter_input.update(cx, |s, cx| {
                                    s.set_placeholder("Search query history...", window, cx);
                                });
                            }
                            cx.notify();
                        }),
                    ))
                    .child(rail_btn(
                        "act-search",
                        IconName::Search,
                        format!("Command Palette ({})", mod_key("K")).into(),
                        self.palette_open,
                        Box::new(|this, _, window, cx| {
                            this.open_command_palette(window, cx);
                        }),
                    )),
            )
            .child(
                div().w_full().flex().flex_col().gap_1().child(rail_btn(
                    "act-theme",
                    if p.is_dark {
                        IconName::Sun
                    } else {
                        IconName::Moon
                    },
                    if p.is_dark {
                        "Switch to Light Theme".into()
                    } else {
                        "Switch to Dark Theme".into()
                    },
                    false,
                    Box::new(|this, _, window, cx| {
                        this.toggle_theme(window, cx);
                    }),
                )),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let heading = match self.activity {
            ActivityView::Explorer => "Database Explorer",
            ActivityView::Saved => "Saved Queries",
            ActivityView::History => "History",
        };

        div()
            .size_full()
            .bg(p.panel)
            .border_r_1()
            .border_color(p.border_default)
            .overflow_hidden()
            .flex()
            .flex_col()
            // Sidebar header (32px, Graphite Flat sentence case)
            .child(
                div()
                    .h(px(32.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_primary)
                            .child(heading),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .when(self.activity == ActivityView::Explorer, |el| {
                                el.child(
                                    Button::new("sb-refresh")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::RefreshCw)
                                        .tooltip("Refresh Catalog")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.refresh_active_catalog(cx);
                                        })),
                                )
                                .child(
                                    Button::new("sb-add-conn")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Plus)
                                        .tooltip(format!("New Connection ({})", mod_key("N")))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_connection_modal(None, window, cx);
                                        })),
                                )
                            }),
                    ),
            )
            // Flat bottom-bordered filter field
            .child(
                div()
                    .px(px(8.0))
                    .pb(px(4.0))
                    .mb(px(4.0))
                    .border_b_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(12.0))
                            .text_color(p.fg_muted)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.sidebar_filter_input).appearance(false).xsmall()),
                    ),
            )
            // Scrollable sidebar body
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .pb_2()
                    .child(match self.activity {
                        ActivityView::Explorer => self.render_unified_tree(cx).into_any_element(),
                        ActivityView::Saved => self.render_saved_queries(cx).into_any_element(),
                        ActivityView::History => self.render_history(cx).into_any_element(),
                    }),
            )
    }

    /// Unified connection + database + schema + table + column tree per Graphite spec.
    /// No always-visible edit/delete buttons per row; actions live in right-click context menus.
    fn render_unified_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let filter = self.sidebar_filter.trim().to_ascii_lowercase();
        let mut nodes: Vec<AnyElement> = Vec::new();

        if self.connections.is_empty() {
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.fg_primary)
                        .child("No database connections"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.fg_muted)
                        .child("Connect to a PostgreSQL or MySQL server to explore schemas and run queries."),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .id("empty-new-conn")
                                .focusable()
                                .h(px(28.0))
                                .px(px(10.0))
                                .rounded(px(2.0))
                                .bg(p.accent)
                                .hover(|s| s.bg(p.accent.opacity(0.9)))
                                .active(|s| s.bg(p.accent.opacity(0.8)))
                                .focus(|s| s.border_1().border_color(p.fg_primary))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(5.0))
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.fg_inverse)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_connection_modal(None, window, cx);
                                }))
                                .child(Icon::new(IconName::Plus).size(px(13.0)))
                                .child("New Connection"),
                        ),
                )
                .into_any_element();
        }

        let mut ordered_conns: Vec<&ConnectionConfig> = self.connections.iter().collect();
        let has_groups = ordered_conns.iter().any(|c| c.group_name().is_some());
        if has_groups {
            ordered_conns.sort_by(|a, b| match (a.group_name(), b.group_name()) {
                (Some(ga), Some(gb)) => ga
                    .to_ascii_lowercase()
                    .cmp(&gb.to_ascii_lowercase())
                    .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()),
            });
        }

        let mut last_group: Option<String> = None;
        let mut emitted_ungrouped_header = false;

        for cfg in ordered_conns {
            if has_groups {
                if let Some(grp) = cfg.group_name() {
                    if last_group.as_deref() != Some(grp) {
                        last_group = Some(grp.to_string());
                        let is_collapsed = self.collapsed_groups.contains(grp);
                        let grp_toggle = grp.to_string();
                        nodes.push(
                            div()
                                .id(ElementId::Name(format!("tree-grp-{grp}").into()))
                                .h(px(22.0))
                                .px_2()
                                .cursor_pointer()
                                .hover(|s| s.bg(p.hover))
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.collapsed_groups.remove(&grp_toggle) {
                                        this.collapsed_groups.insert(grp_toggle.clone());
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    Icon::new(if is_collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .size(px(11.0))
                                    .text_color(p.fg_muted),
                                )
                                .child(
                                    Icon::new(IconName::Folder)
                                        .size(px(12.0))
                                        .text_color(p.fg_muted),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.fg_secondary)
                                        .truncate()
                                        .child(grp.to_string()),
                                )
                                .into_any_element(),
                        );
                    }
                    if self.collapsed_groups.contains(grp) {
                        continue;
                    }
                } else if !emitted_ungrouped_header && last_group.is_some() {
                    emitted_ungrouped_header = true;
                    nodes.push(div().h(px(1.0)).bg(p.border_subtle).my_1().into_any_element());
                }
            }

            let conn_id = cfg.id;
            let is_live = self.live_connections.contains_key(&conn_id);
            let is_connecting = self.connecting_id == Some(conn_id);
            let is_expanded = is_live && self.expanded_connections.contains(&conn_id);
            let tree_key = format!("conn:{conn_id}");
            let is_selected = self.selected_tree_key.as_deref() == Some(tree_key.as_str());

            let cfg_menu_edit = cfg.clone();
            let view_conn = cx.entity().downgrade();

            // Connection row (depth 0, 24px flat square row + visible SVG logo)
            nodes.push(
                div()
                    .id(ElementId::Name(format!("tree-conn-{conn_id}").into()))
                    .h(px(24.0))
                    .px_2()
                    .cursor_pointer()
                    .bg(if is_selected {
                        p.selected
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .hover(|s| {
                        s.bg(if is_selected {
                            p.selected
                        } else {
                            p.hover
                        })
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_connection_node(conn_id, cx);
                    }))
                    .child(
                        Icon::new(if is_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px(12.0))
                        .text_color(p.fg_muted),
                    )
                    .child(self.render_engine_mark(cfg.engine))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .font_weight(if self.active_connection_id == Some(conn_id) {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(p.fg_primary)
                            .truncate()
                            .child(cfg.name.clone()),
                    )
                    .when_some(cfg.environment_tag().map(str::to_string), |el, env| {
                        let env_lower = env.to_ascii_lowercase();
                        let env_color = match env_lower.as_str() {
                            "prod" | "production" => p.error,
                            "staging" | "stage" => p.warning,
                            "dev" | "development" | "local" => p.success,
                            _ => p.fg_muted,
                        };
                        el.child(
                            div()
                                .px(px(4.0))
                                .py(px(1.0))
                                .border_1()
                                .border_color(env_color.opacity(0.4))
                                .text_size(px(9.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(env_color)
                                .flex_shrink_0()
                                .child(env),
                        )
                    })
                    .child(
                        div()
                            .w(px(7.0))
                            .h(px(7.0))
                            .rounded_full()
                            .flex_shrink_0()
                            .bg(if is_live {
                                p.success
                            } else if is_connecting {
                                p.warning
                            } else {
                                p.disconnected.opacity(0.45)
                            }),
                    )
                    .context_menu(move |menu, _, _| {
                        let v1 = view_conn.clone();
                        let v2 = view_conn.clone();
                        let v3 = view_conn.clone();
                        let v4 = view_conn.clone();
                        let v5 = view_conn.clone();
                        let cfg_for_edit = cfg_menu_edit.clone();
                        let mut m = if is_live {
                            menu.item(PopupMenuItem::new("Disconnect").on_click(move |_, _, cx| {
                                let _ = v1.update(cx, |ws, cx| {
                                    ws.disconnect_connection(conn_id, cx);
                                });
                            }))
                        } else {
                            menu.item(PopupMenuItem::new("Connect").on_click(move |_, _, cx| {
                                let _ = v1.update(cx, |ws, cx| {
                                    ws.connect_or_activate(conn_id, cx);
                                });
                            }))
                        };
                        if is_live && session_monitor_spec(cfg_for_edit.engine).is_some() {
                            m = m.item(PopupMenuItem::new("Session Monitor").on_click(
                                move |_, window, cx| {
                                    let _ = v5.update(cx, |ws, cx| {
                                        ws.open_session_monitor(conn_id, window, cx);
                                    });
                                },
                            ));
                        }
                        m = m
                            .item(PopupMenuItem::new("New Query Tab").on_click(
                                move |_, window, cx| {
                                    let _ = v2.update(cx, |ws, cx| {
                                        ws.connect_or_activate(conn_id, cx);
                                        let n = ws.tabs.len() + 1;
                                        ws.add_tab(
                                            format!("Query {n}"),
                                            String::new(),
                                            window,
                                            cx,
                                        );
                                    });
                                },
                            ))
                            .separator()
                            .item(PopupMenuItem::new("Edit Connection...").on_click(
                                move |_, window, cx| {
                                    let _ = v3.update(cx, |ws, cx| {
                                        ws.open_connection_modal(
                                            Some(cfg_for_edit.clone()),
                                            window,
                                            cx,
                                        );
                                    });
                                },
                            ))
                            .item(PopupMenuItem::new("Delete Connection").danger().on_click(
                                move |_, _, cx| {
                                    let _ = v4.update(cx, |ws, cx| {
                                        ws.delete_connection(conn_id, cx);
                                    });
                                },
                            ));
                        m
                    })
                    .into_any_element(),
            );

            if !is_expanded {
                continue;
            }
            let Some(live) = self.live_connections.get(&conn_id) else {
                continue;
            };
            let model = live.catalog.namespace_model;

            // Depth 1: Databases
            for db in &live.catalog.databases {
                let db_name = db.name.clone();
                let db_expanded = self.expanded_dbs.contains(&(conn_id, db_name.clone()));
                let db_key = format!("db:{conn_id}:{db_name}");
                let db_selected = self.selected_tree_key.as_deref() == Some(db_key.as_str());
                let db_click = db_name.clone();
                let db_t = db_name.clone();
                let db_copy = db_name.clone();
                let view_db = cx.entity().downgrade();

                nodes.push(
                    div()
                        .id(ElementId::Name(format!("db-{conn_id}-{db_name}").into()))
                        .h(px(24.0))
                        .pl(px(22.0))
                        .pr_2()
                        .cursor_pointer()
                        .bg(if db_selected {
                            p.selected
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .hover(|s| s.bg(if db_selected { p.selected } else { p.hover }))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_expand_database(conn_id, db_click.clone(), cx);
                        }))
                        .child(
                            Icon::new(if db_expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(13.0))
                            .text_color(p.fg_muted),
                        )
                        .child(
                            Icon::new(IconName::Database)
                                .size(px(14.0))
                                .text_color(p.accent),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(if db.is_current {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(p.fg_primary)
                                .truncate()
                                .child(db_name.clone()),
                        )
                        .context_menu({
                            let is_sql = live.config.engine.query_language()
                                == dbmng_database::QueryLanguage::Sql;
                            move |menu, _, _| {
                            let v1 = view_db.clone();
                            let v2 = view_db.clone();
                            let v3 = view_db.clone();
                            let v4 = view_db.clone();
                            let v5 = view_db.clone();
                            let dbt = db_t.clone();
                            let dbc = db_copy.clone();
                            let db_console = db_copy.clone();
                            let db_er = db_copy.clone();
                            let m = menu.item(
                                PopupMenuItem::new(if db_expanded { "Collapse" } else { "Expand" })
                                    .on_click(move |_, _, cx| {
                                        let _ = v1.update(cx, |ws, cx| {
                                            ws.toggle_expand_database(conn_id, dbt.clone(), cx);
                                        });
                                    }),
                            )
                            .item(PopupMenuItem::new("New Query Console").on_click(
                                move |_, window, cx| {
                                    let _ = v4.update(cx, |ws, cx| {
                                        ws.add_tab(
                                            format!("{db_console} console"),
                                            String::new(),
                                            window,
                                            cx,
                                        );
                                        if let Some(tab) = ws.tabs.last_mut() {
                                            tab.connection_id = Some(conn_id);
                                        }
                                        ws.sync_completion_state();
                                        if ws.needs_tab_db_switch(conn_id, &db_console) {
                                            ws.switch_tab_database_and_run(
                                                conn_id,
                                                db_console.clone(),
                                                None,
                                                cx,
                                            );
                                        }
                                    });
                                },
                            ));
                            let m = if is_sql {
                                m.item(PopupMenuItem::new("View ER Diagram").on_click(
                                    move |_, window, cx| {
                                        let _ = v5.update(cx, |ws, cx| {
                                            ws.open_er_diagram(
                                                conn_id,
                                                db_er.clone(),
                                                None,
                                                window,
                                                cx,
                                            );
                                        });
                                    },
                                ))
                            } else {
                                m
                            };
                            m.item(PopupMenuItem::new("Refresh Catalog").on_click(
                                move |_, _, cx| {
                                    let _ = v2.update(cx, |ws, cx| {
                                        ws.refresh_active_catalog(cx);
                                    });
                                },
                            ))
                            .separator()
                            .item(PopupMenuItem::new("Copy Database Name").on_click(
                                move |_, _, cx| {
                                    let _ = v3.update(cx, |ws, cx| {
                                        ws.copy_text(dbc.clone(), "database name", cx);
                                    });
                                },
                            ))
                            }
                        })
                        .into_any_element(),
                );

                if !db_expanded {
                    continue;
                }

                match model {
                    NamespaceModel::DatabaseAsSchema => {
                        if let Some(tables) = live.catalog.get_tables(&db_name, &db_name) {
                            for tbl in tables {
                                if !filter.is_empty()
                                    && !tbl.name.to_ascii_lowercase().contains(&filter)
                                {
                                    continue;
                                }
                                self.push_table_tree_nodes(
                                    &mut nodes,
                                    conn_id,
                                    live,
                                    &db_name,
                                    &db_name,
                                    tbl,
                                    38.0,
                                    cx,
                                );
                            }
                        }
                    }
                    NamespaceModel::DatabaseAndSchema => {
                        if let Some(schemas) = live.catalog.namespaces.get(&db_name) {
                            for ns in schemas.iter().filter(|n| !n.is_system) {
                                let ns_name = ns.name.clone();
                                let ns_expanded = self.expanded_namespaces.contains(&(
                                    conn_id,
                                    db_name.clone(),
                                    ns_name.clone(),
                                ));
                                let ns_key = format!("ns:{conn_id}:{db_name}:{ns_name}");
                                let ns_selected =
                                    self.selected_tree_key.as_deref() == Some(ns_key.as_str());
                                let db_c = db_name.clone();
                                let ns_c = ns_name.clone();
                                let is_redis = live.config.engine.query_language()
                                    == dbmng_database::QueryLanguage::RedisCommand;

                                nodes.push(
                                    div()
                                        .id(ElementId::Name(
                                            format!("ns-{conn_id}-{db_name}-{ns_name}").into(),
                                        ))
                                        .h(px(24.0))
                                        .pl(px(38.0))
                                        .pr_2()
                                        .cursor_pointer()
                                        .bg(if ns_selected {
                                            p.selected
                                        } else {
                                            hsla(0.0, 0.0, 0.0, 0.0)
                                        })
                                        .hover(|s| {
                                            s.bg(if ns_selected { p.selected } else { p.hover })
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .on_click(cx.listener(
                                            move |this, ev: &ClickEvent, window, cx| {
                                                if is_redis && ev.click_count() >= 2 {
                                                    this.browse_redis_prefix(
                                                        conn_id,
                                                        db_c.clone(),
                                                        Some(ns_c.clone()),
                                                        window,
                                                        cx,
                                                    );
                                                } else {
                                                    this.toggle_expand_namespace(
                                                        conn_id,
                                                        db_c.clone(),
                                                        ns_c.clone(),
                                                        cx,
                                                    );
                                                }
                                            },
                                        ))
                                        .child(
                                            Icon::new(if ns_expanded {
                                                IconName::ChevronDown
                                            } else {
                                                IconName::ChevronRight
                                            })
                                            .size(px(13.0))
                                            .text_color(p.fg_muted),
                                        )
                                        .child(
                                            Icon::new(IconName::Folder)
                                                .size(px(14.0))
                                                .text_color(p.warning),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .text_color(p.fg_primary)
                                                .truncate()
                                                .child(ns_name.clone()),
                                        )
                                        .context_menu({
                                            let view_ns = cx.entity().downgrade();
                                            let db_ns = db_name.clone();
                                            let ns_er = ns_name.clone();
                                            let ns_tog = ns_name.clone();
                                            let is_sql = live.config.engine.query_language()
                                                == dbmng_database::QueryLanguage::Sql;
                                            move |menu, _, _| {
                                                let v1 = view_ns.clone();
                                                let v2 = view_ns.clone();
                                                let db1 = db_ns.clone();
                                                let db2 = db_ns.clone();
                                                let ns1 = ns_tog.clone();
                                                let ns2 = ns_er.clone();
                                                let m = menu.item(
                                                    PopupMenuItem::new(if ns_expanded {
                                                        "Collapse"
                                                    } else {
                                                        "Expand"
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        let _ = v1.update(cx, |ws, cx| {
                                                            ws.toggle_expand_namespace(
                                                                conn_id,
                                                                db1.clone(),
                                                                ns1.clone(),
                                                                cx,
                                                            );
                                                        });
                                                    }),
                                                );
                                                if is_sql {
                                                    m.item(
                                                        PopupMenuItem::new("View ER Diagram")
                                                            .on_click(move |_, window, cx| {
                                                                let _ = v2.update(cx, |ws, cx| {
                                                                    ws.open_er_diagram(
                                                                        conn_id,
                                                                        db2.clone(),
                                                                        Some(ns2.clone()),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                });
                                                            }),
                                                    )
                                                } else {
                                                    m
                                                }
                                            }
                                        })
                                        .into_any_element(),
                                );

                                if ns_expanded {
                                    if let Some(tables) = live.catalog.get_tables(&db_name, &ns_name)
                                    {
                                        for tbl in tables {
                                            if !filter.is_empty()
                                                && !tbl.name.to_ascii_lowercase().contains(&filter)
                                            {
                                                continue;
                                            }
                                            self.push_table_tree_nodes(
                                                &mut nodes,
                                                conn_id,
                                                live,
                                                &db_name,
                                                &ns_name,
                                                tbl,
                                                54.0,
                                                cx,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(1.0))
            .children(nodes)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn push_table_tree_nodes(
        &self,
        nodes: &mut Vec<AnyElement>,
        conn_id: Uuid,
        live: &LiveConnection,
        db_name: &str,
        ns_name: &str,
        tbl: &dbmng_database::TableInfo,
        indent: f32,
        cx: &mut Context<Self>,
    ) {
        let p = self.palette;
        let t_name = tbl.name.clone();
        let expanded = self.expanded_tables.contains(&(
            conn_id,
            db_name.to_string(),
            ns_name.to_string(),
            t_name.clone(),
        ));
        let tbl_key = format!("tbl:{conn_id}:{db_name}:{ns_name}:{t_name}");
        let is_selected = self.selected_tree_key.as_deref() == Some(tbl_key.as_str());

        let db_c = db_name.to_string();
        let ns_c = ns_name.to_string();
        let t_c = t_name.clone();
        let db_menu = db_name.to_string();
        let ns_menu = ns_name.to_string();
        let t_menu = t_name.clone();
        let engine = live.config.engine;
        let view_tbl = cx.entity().downgrade();

        let (icon, icon_color) = match tbl.kind {
            TableKind::Table => (IconName::Table2, p.accent),
            TableKind::View | TableKind::MaterializedView => (IconName::Eye, p.info),
            TableKind::Key => (IconName::KeyRound, p.accent),
            TableKind::Collection => (IconName::Folder, p.accent),
        };

        let group_name: SharedString = format!("tbl-row-{conn_id}-{db_name}-{ns_name}-{t_name}").into();
        let db_hover_inspect = db_name.to_string();
        let ns_hover_inspect = ns_name.to_string();
        let t_hover_inspect = t_name.clone();
        let db_hover_browse = db_name.to_string();
        let ns_hover_browse = ns_name.to_string();
        let t_hover_browse = t_name.clone();

        nodes.push(
            div()
                .id(ElementId::Name(
                    format!("tbl-{conn_id}-{db_name}-{ns_name}-{t_name}").into(),
                ))
                .group(group_name.clone())
                .h(px(24.0))
                .pl(px(indent))
                .pr_2()
                .cursor_pointer()
                .bg(if is_selected {
                    p.selected
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                })
                .hover(|s| s.bg(if is_selected { p.selected } else { p.hover }))
                .active(|s| s.bg(p.pressed))
                .flex()
                .items_center()
                .gap(px(6.0))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    if ev.click_count() >= 2 {
                        this.browse_table(
                            conn_id,
                            db_c.clone(),
                            ns_c.clone(),
                            t_c.clone(),
                            window,
                            cx,
                        );
                    } else {
                        this.toggle_expand_table(
                            conn_id,
                            db_c.clone(),
                            ns_c.clone(),
                            t_c.clone(),
                            cx,
                        );
                    }
                }))
                .child(
                    Icon::new(if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(px(13.0))
                    .text_color(p.fg_muted),
                )
                .child(Icon::new(icon).size(px(14.0)).text_color(icon_color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .text_color(p.fg_primary)
                        .truncate()
                        .child(if tbl.kind == TableKind::Key {
                            t_name
                                .strip_prefix(&format!("{ns_name}:"))
                                .unwrap_or(&t_name)
                                .to_string()
                        } else {
                            t_name.clone()
                        }),
                )
                .when(tbl.kind == TableKind::Key, |el| {
                    el.when_some(tbl.comment.clone(), |el, key_type| {
                        el.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(p.fg_muted)
                                .flex_shrink_0()
                                .child(key_type),
                        )
                    })
                })
                // Hover-revealed quick inspect (Structure & DDL) & browse icons (zero layout shift)
                .child(
                    div()
                        .id(ElementId::Name(
                            format!("tbl-ddl-{conn_id}-{db_name}-{ns_name}-{t_name}").into(),
                        ))
                        .opacity(0.0)
                        .group_hover(group_name.clone(), |s| s.opacity(1.0))
                        .p(px(2.0))
                        .rounded(px(3.0))
                        .text_color(p.fg_muted)
                        .hover(|s| s.text_color(p.accent).bg(p.elevated))
                        .tooltip(|window, cx| {
                            Tooltip::new("Inspect Structure & DDL").build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.inspect_table(
                                conn_id,
                                db_hover_inspect.clone(),
                                ns_hover_inspect.clone(),
                                t_hover_inspect.clone(),
                                InspectorSection::Ddl,
                                false,
                                window,
                                cx,
                            );
                        }))
                        .child(Icon::new(IconName::FileCode).size(px(11.0))),
                )
                .child(
                    div()
                        .id(ElementId::Name(
                            format!("tbl-quick-{conn_id}-{db_name}-{ns_name}-{t_name}").into(),
                        ))
                        .opacity(0.0)
                        .group_hover(group_name, |s| s.opacity(1.0))
                        .p(px(2.0))
                        .rounded(px(3.0))
                        .text_color(p.fg_muted)
                        .hover(|s| s.text_color(p.success).bg(p.elevated))
                        .tooltip(|window, cx| Tooltip::new("Browse Data").build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.browse_table(
                                conn_id,
                                db_hover_browse.clone(),
                                ns_hover_browse.clone(),
                                t_hover_browse.clone(),
                                window,
                                cx,
                            );
                        }))
                        .child(Icon::new(IconName::Play).size(px(11.0))),
                )
                .context_menu(move |menu, _, _| {
                    let v1 = view_tbl.clone();
                    let v2 = view_tbl.clone();
                    let v3 = view_tbl.clone();
                    let v4 = view_tbl.clone();
                    let v5 = view_tbl.clone();
                    let v6 = view_tbl.clone();
                    let v7 = view_tbl.clone();
                    let (db1, ns1, t1) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let (db2, ns2, t2) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let (db3, ns3, t3) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let (db4, ns4, t4) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let (db6, ns6, t6) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let (db7, ns7, t7) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let qualified = quote_qualified(engine, Some(&ns_menu), &t_menu);

                    menu.item(PopupMenuItem::new("Browse Data").on_click(
                        move |_, window, cx| {
                            let _ = v1.update(cx, |ws, cx| {
                                ws.browse_table(
                                    conn_id,
                                    db1.clone(),
                                    ns1.clone(),
                                    t1.clone(),
                                    window,
                                    cx,
                                );
                            });
                        },
                    ))
                    .item(PopupMenuItem::new("Inspect Structure").on_click(
                        move |_, window, cx| {
                            let _ = v6.update(cx, |ws, cx| {
                                ws.inspect_table(
                                    conn_id,
                                    db6.clone(),
                                    ns6.clone(),
                                    t6.clone(),
                                    InspectorSection::Columns,
                                    false,
                                    window,
                                    cx,
                                );
                            });
                        },
                    ))
                    .item(PopupMenuItem::new("View DDL").on_click(
                        move |_, window, cx| {
                            let _ = v7.update(cx, |ws, cx| {
                                ws.inspect_table(
                                    conn_id,
                                    db7.clone(),
                                    ns7.clone(),
                                    t7.clone(),
                                    InspectorSection::Ddl,
                                    false,
                                    window,
                                    cx,
                                );
                            });
                        },
                    ))
                    .separator()
                    .item(PopupMenuItem::new("New SELECT Query").on_click(
                        move |_, window, cx| {
                            let _ = v2.update(cx, |ws, cx| {
                                ws.open_select_template(
                                    conn_id,
                                    db2.clone(),
                                    ns2.clone(),
                                    t2.clone(),
                                    window,
                                    cx,
                                );
                            });
                        },
                    ))
                    .item(PopupMenuItem::new("Count Rows").on_click(
                        move |_, window, cx| {
                            let _ = v3.update(cx, |ws, cx| {
                                ws.count_table_rows(
                                    conn_id,
                                    db3.clone(),
                                    ns3.clone(),
                                    t3.clone(),
                                    window,
                                    cx,
                                );
                            });
                        },
                    ))
                    .separator()
                    .item(
                        PopupMenuItem::new(if expanded {
                            "Collapse Columns"
                        } else {
                            "Inspect Columns"
                        })
                        .on_click(move |_, _, cx| {
                            let _ = v4.update(cx, |ws, cx| {
                                ws.toggle_expand_table(
                                    conn_id,
                                    db4.clone(),
                                    ns4.clone(),
                                    t4.clone(),
                                    cx,
                                );
                            });
                        }),
                    )
                    .item(PopupMenuItem::new("Copy Qualified Name").on_click(
                        move |_, _, cx| {
                            let _ = v5.update(cx, |ws, cx| {
                                ws.copy_text(qualified.clone(), "table name", cx);
                            });
                        },
                    ))
                })
                .into_any_element(),
        );

        if expanded {
            if let Some(details) = live.catalog.get_table_details(db_name, ns_name, &t_name) {
                for col in &details.columns {
                    nodes.push(
                        div()
                            .h(px(24.0))
                            .pl(px(indent + 20.0))
                            .pr_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .min_w_0()
                                    .child(
                                        Icon::new(if col.is_primary_key {
                                            IconName::KeyRound
                                        } else {
                                            IconName::Columns3
                                        })
                                        .size(px(12.0))
                                        .text_color(if col.is_primary_key {
                                            p.warning
                                        } else {
                                            p.fg_muted
                                        }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(p.fg_primary)
                                            .truncate()
                                            .child(col.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p.fg_muted)
                                    .flex_shrink_0()
                                    .child(col.data_type.clone()),
                            )
                            .into_any_element(),
                    );
                }
            }
        }
    }

    fn render_saved_queries(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let filter = self.sidebar_filter.trim().to_ascii_lowercase();
        let filtered: Vec<&SavedQuery> = self
            .saved_queries
            .iter()
            .filter(|q| {
                filter.is_empty()
                    || q.name.to_ascii_lowercase().contains(&filter)
                    || q.sql.to_ascii_lowercase().contains(&filter)
            })
            .collect();

        if filtered.is_empty() {
            return div()
                .p_4()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.fg_primary)
                        .child("No saved queries"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.fg_muted)
                        .child(format!(
                            "Press {} in any SQL tab to save a query here.",
                            mod_key("S")
                        )),
                )
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .children(filtered.into_iter().map(|q| {
                let name = q.name.clone();
                let sql = q.sql.clone();
                let q_id = q.id;
                let name_m = q.name.clone();
                let sql_m = q.sql.clone();
                let sql_copy = q.sql.clone();
                let updated_label = q.updated_at.format("%b %d · %H:%M").to_string();
                let preview = q
                    .sql
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && !l.starts_with("--"))
                    .unwrap_or_else(|| q.sql.trim())
                    .to_string();
                let view_sq = cx.entity().downgrade();
                div()
                    .id(ElementId::Name(format!("sq-{}", q.id).into()))
                    .px_2()
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_tab(name.clone(), sql.clone(), window, cx);
                        if let Some(tab) = this.tabs.last_mut() {
                            tab.saved_query_id = Some(q_id);
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.fg_primary)
                                    .child(q.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(10.5))
                                    .text_color(p.fg_muted)
                                    .child(updated_label),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.fg_muted)
                            .truncate()
                            .child(preview),
                    )
                    .context_menu(move |menu, _, _| {
                        let v1 = view_sq.clone();
                        let v2 = view_sq.clone();
                        let v3 = view_sq.clone();
                        let n1 = name_m.clone();
                        let s1 = sql_m.clone();
                        let s2 = sql_copy.clone();
                        menu.item(PopupMenuItem::new("Open in New Tab").on_click(
                            move |_, window, cx| {
                                let _ = v1.update(cx, |ws, cx| {
                                    ws.add_tab(n1.clone(), s1.clone(), window, cx);
                                });
                            },
                        ))
                        .item(PopupMenuItem::new("Copy SQL").on_click(move |_, _, cx| {
                            let _ = v2.update(cx, |ws, cx| {
                                ws.copy_text(s2.clone(), "SQL", cx);
                            });
                        }))
                        .separator()
                        .item(PopupMenuItem::new("Delete Saved Query").danger().on_click(
                            move |_, _, cx| {
                                let _ = v3.update(cx, |ws, cx| {
                                    ws.delete_saved_query(q_id, cx);
                                });
                            },
                        ))
                    })
            }))
            .into_any_element()
    }

    fn render_history(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let filter = self.sidebar_filter.trim().to_ascii_lowercase();
        let filtered: Vec<&QueryHistoryEntry> = self
            .query_history
            .iter()
            .filter(|h| filter.is_empty() || h.sql.to_ascii_lowercase().contains(&filter))
            .collect();

        if filtered.is_empty() {
            return div()
                .p_4()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.fg_primary)
                        .child("No query history"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.fg_muted)
                        .child("Executed queries will appear here with timing and status."),
                )
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .children(filtered.into_iter().map(|h| {
                let sql = h.sql.clone();
                let tip_end = h
                    .sql
                    .char_indices()
                    .nth(600)
                    .map(|(idx, _)| idx)
                    .unwrap_or(h.sql.len());
                let full_sql_tip: SharedString = if tip_end < h.sql.len() {
                    format!("{}…", &h.sql[..tip_end]).into()
                } else {
                    h.sql.clone().into()
                };
                let time_label = h.executed_at.format("%H:%M:%S").to_string();
                let preview_end = h
                    .sql
                    .char_indices()
                    .nth(200)
                    .map(|(idx, _)| idx)
                    .unwrap_or(h.sql.len());
                let mut preview = String::with_capacity(preview_end.min(200));
                for line in h.sql[..preview_end].lines() {
                    let t = line.trim();
                    if t.is_empty() {
                        continue;
                    }
                    if !preview.is_empty() {
                        preview.push(' ');
                    }
                    preview.push_str(t);
                    if preview.len() >= 180 {
                        break;
                    }
                }
                let conn_meta = h
                    .connection_id
                    .and_then(|cid| self.connections.iter().find(|c| c.id == cid))
                    .map(|cfg| {
                        let label = match cfg.database.as_deref().filter(|s| !s.is_empty()) {
                            Some(db) => format!("{} · {db}", cfg.name),
                            None => cfg.name.clone(),
                        };
                        (cfg.engine, label)
                    });
                div()
                    .id(ElementId::Name(format!("hist-{}", h.id).into()))
                    .px_2()
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .tooltip(move |window, cx| {
                        Tooltip::new(full_sql_tip.clone()).build(window, cx)
                    })
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_tab("History".into(), sql.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_size(px(11.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .px(px(5.0))
                                            .py(px(1.0))
                                            .rounded(px(3.0))
                                            .bg(if h.success {
                                                p.success.opacity(0.14)
                                            } else {
                                                p.error.opacity(0.16)
                                            })
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(10.0))
                                            .text_color(if h.success { p.success } else { p.error })
                                            .child(if h.success { "OK" } else { "ERR" }),
                                    )
                                    .child(div().text_color(p.fg_muted).child(time_label)),
                            )
                            .child(
                                div()
                                    .text_color(p.fg_muted)
                                    .child(format!("{} ms", h.duration_ms)),
                            ),
                    )
                    .when_some(conn_meta, |el, (eng, label)| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .min_w_0()
                                .child(self.render_engine_mark(eng))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .text_color(p.fg_secondary)
                                        .child(label),
                                ),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.fg_primary)
                            .truncate()
                            .child(preview),
                    )
            }))
            .into_any_element()
    }

    fn render_editor_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let active_tab = self.tabs.get(self.active_tab_idx);
        let tab_conn_id = self.active_tab_connection_id();
        let active_live = self.active_tab_live();
        let active_cfg = self.active_tab_config();
        let is_running = active_tab
            .map(|t| t.table.read(cx).delegate().buffer.status == ExecutionStatus::Running)
            .unwrap_or(false);
        let has_selection = active_tab
            .map(|t| !t.editor.read(cx).selected_value().trim().is_empty())
            .unwrap_or(false);
        let can_execute = active_live.is_some() && !is_running;
        let disabled_reason: &'static str = if is_running {
            "A query is already running in this tab"
        } else if active_cfg.is_some() {
            "This tab's connection is disconnected — click Connect to execute SQL"
        } else {
            "Select and connect a database for this tab to run SQL"
        };
        let run_tooltip: String = if !can_execute {
            disabled_reason.to_string()
        } else if has_selection {
            format!("Run selected SQL ({})", mod_key(ENTER_LABEL))
        } else {
            format!("Run statement at cursor ({})", mod_key(ENTER_LABEL))
        };
        let run_all_tooltip: String = if !can_execute {
            disabled_reason.to_string()
        } else {
            format!("Run entire SQL script ({})", mod_shift_key(ENTER_LABEL))
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.editor)
            // 1. Document Tab Bar (32px, flush square tabs with 2px bottom accent on active tab)
            .child(
                div()
                    .h(px(32.0))
                    .bg(p.panel)
                    .border_b_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id("doc-tabs-scroll")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_x_scroll()
                            .flex()
                            .items_center()
                            .children(self.tabs.iter().enumerate().map(|(idx, tab)| {
                        let is_active = idx == self.active_tab_idx;
                        let is_dirty = tab.dirty;
                        let tab_group: SharedString = format!("doc-tab-{}", tab.id).into();
                        let view_tab = cx.entity().downgrade();
                        let (tab_engine, tab_context_label): (Option<DatabaseEngine>, Option<String>) =
                            match tab.connection_id {
                                Some(cid) => {
                                    let sess_info = tab
                                        .dedicated_session
                                        .as_ref()
                                        .filter(|d| d.conn_id == cid)
                                        .and_then(|d| d.session_info.as_ref())
                                        .or_else(|| {
                                            self.live_connections
                                                .get(&cid)
                                                .and_then(|l| l.session_info.as_ref())
                                        });
                                    let cfg = self.connections.iter().find(|c| c.id == cid);
                                    let eng = cfg.map(|c| c.engine);
                                    let conn_name = cfg.map(|c| c.name.as_str()).unwrap_or("");
                                    let db = sess_info
                                        .and_then(|i| i.current_database.as_deref())
                                        .or_else(|| cfg.and_then(|c| c.database.as_deref()))
                                        .filter(|s| !s.is_empty());
                                    let ns = sess_info
                                        .and_then(|i| i.current_namespace.as_deref())
                                        .filter(|s| !s.is_empty());
                                    let ctx_str = match (db, ns) {
                                        (Some(d), Some(n)) if d != n && !conn_name.is_empty() => {
                                            Some(format!("[{d}.{n}@{conn_name}]"))
                                        }
                                        (Some(d), _) if !conn_name.is_empty() => {
                                            Some(format!("[{d}@{conn_name}]"))
                                        }
                                        (Some(d), _) => Some(format!("[{d}]")),
                                        (None, Some(n)) if !conn_name.is_empty() => {
                                            Some(format!("[{n}@{conn_name}]"))
                                        }
                                        (None, None) if !conn_name.is_empty() => {
                                            Some(format!("[{conn_name}]"))
                                        }
                                        _ => None,
                                    };
                                    (eng, ctx_str)
                                }
                                None => (None, None),
                            };
                        div()
                            .id(ElementId::Name(format!("tab-{}", tab.id).into()))
                            .group(tab_group.clone())
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .h_full()
                            .px(px(12.0))
                            .border_r_1()
                            .border_color(p.border_default)
                            .relative()
                            .when(is_active, |el| {
                                el.bg(p.editor)
                                    .child(
                                        div()
                                            .absolute()
                                            .left_0()
                                            .right_0()
                                            .bottom_0()
                                            .h(px(2.0))
                                            .bg(p.accent),
                                    )
                            })
                            .when(!is_active, |el| {
                                el.bg(hsla(0.0, 0.0, 0.0, 0.0))
                                    .hover(|s| s.bg(p.hover))
                            })
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.active_tab_idx != idx {
                                    this.reset_value_viewer();
                                }
                                this.active_tab_idx = idx;
                                this.tab_conn_menu_open = false;
                                this.namespace_menu_open = false;
                                this.sync_completion_state();
                                this.check_external_file_change(idx, cx);
                                cx.notify();
                            }))
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |this, _, window, cx| {
                                    this.close_tab(idx, window, cx);
                                }),
                            )
                            .child(match tab_engine {
                                Some(eng) => self.render_engine_mark(eng).into_any_element(),
                                None => Icon::new(IconName::FileCode)
                                    .size(px(13.0))
                                    .text_color(if is_active { p.accent } else { p.fg_muted })
                                    .into_any_element(),
                            })
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(if is_active {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if is_active {
                                        p.fg_primary
                                    } else {
                                        p.fg_secondary
                                    })
                                    .child(tab.title.clone()),
                            )
                            .when_some(tab_context_label, |el, ctx_lbl| {
                                el.child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(if is_active {
                                            p.fg_primary.opacity(0.85)
                                        } else {
                                            p.fg_muted
                                        })
                                        .child(ctx_lbl),
                                )
                            })
                            // Fixed close/dirty slot: shows amber dot when dirty, switches to × on hover
                            .child(
                                div()
                                    .id(ElementId::Name(format!("tab-close-{}", tab.id).into()))
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(p.pressed))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.close_tab(idx, window, cx);
                                    }))
                                    .when(is_dirty, |el| {
                                        el.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(p.warning)
                                                .group_hover(tab_group.clone(), |s| s.invisible())
                                                .child("●"),
                                        )
                                        .child(
                                            div()
                                                .absolute()
                                                .opacity(0.0)
                                                .group_hover(tab_group, |s| s.opacity(1.0))
                                                .text_color(p.fg_muted)
                                                .child(Icon::new(IconName::X).size(px(12.0))),
                                        )
                                    })
                                    .when(!is_dirty, |el| {
                                        el.text_color(p.fg_muted)
                                            .child(Icon::new(IconName::X).size(px(12.0)))
                                    }),
                            )
                            .context_menu(move |menu, _, _| {
                                let v1 = view_tab.clone();
                                let v2 = view_tab.clone();
                                let v3 = view_tab.clone();
                                let v4 = view_tab.clone();
                                let v5 = view_tab.clone();
                                menu.item(PopupMenuItem::new("New Query Tab").on_click(
                                    move |_, window, cx| {
                                        let _ = v1.update(cx, |ws, cx| {
                                            let n = ws.tabs.len() + 1;
                                            ws.add_tab(
                                                format!("Query {n}"),
                                                String::new(),
                                                window,
                                                cx,
                                            );
                                        });
                                    },
                                ))
                                .item(PopupMenuItem::new("Duplicate Tab").on_click(
                                    move |_, window, cx| {
                                        let _ = v2.update(cx, |ws, cx| {
                                            ws.duplicate_tab(idx, window, cx);
                                        });
                                    },
                                ))
                                .separator()
                                .item(PopupMenuItem::new("Close Tab").on_click(
                                    move |_, window, cx| {
                                        let _ = v3.update(cx, |ws, cx| {
                                            ws.close_tab(idx, window, cx);
                                        });
                                    },
                                ))
                                .item(PopupMenuItem::new("Close Other Tabs").on_click(
                                    move |_, _, cx| {
                                        let _ = v4.update(cx, |ws, cx| {
                                            ws.close_other_tabs(idx, cx);
                                        });
                                    },
                                ))
                                .item(PopupMenuItem::new("Close All Tabs").on_click(
                                    move |_, window, cx| {
                                        let _ = v5.update(cx, |ws, cx| {
                                            ws.close_all_tabs(window, cx);
                                        });
                                    },
                                ))
                            })
                    })),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(4.0))
                            .child(
                                Button::new("btn-new-tab")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .tooltip(format!("New Query Tab ({})", mod_key("T")))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let n = this.tabs.len() + 1;
                                        this.add_tab(
                                            format!("Query {n}"),
                                            String::new(),
                                            window,
                                            cx,
                                        );
                                    })),
                            ),
                    ),
            )
    // 2. Contextual Editor Toolbar (32px, continuous flat panel surface, transparent controls)
            .child(
                div()
                    .h(px(32.0))
                    .px_3()
                    .bg(p.toolbar)
                    .border_b_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .flex_shrink_0()
                            // Primary Run action (transparent flat control with functional green)
                            .child(
                                div()
                                    .id("ed-run")
                                    .focusable()
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .rounded(px(2.0))
                                    .bg(hsla(0.0, 0.0, 0.0, 0.0))
                                    .when(can_execute, |el| {
                                        el.cursor_pointer()
                                            .hover(|s| s.bg(p.hover))
                                            .active(|s| s.bg(p.pressed))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.run_statement_at_cursor(cx);
                                            }))
                                    })
                                    .focus(|s| s.border_1().border_color(p.border_focus))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(run_tooltip.clone()).build(window, cx)
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if can_execute {
                                        p.success
                                    } else {
                                        p.fg_disabled
                                    })
                                    .child(Icon::new(IconName::Play).size(px(12.5)))
                                    .child(if has_selection && can_execute {
                                        "Run Selection"
                                    } else {
                                        "Run"
                                    }),
                            )
                            .child(
                                div()
                                    .id("ed-run-all")
                                    .focusable()
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .rounded(px(2.0))
                                    .when(can_execute, |el| {
                                        el.cursor_pointer()
                                            .hover(|s| s.bg(p.hover).text_color(p.fg_primary))
                                            .active(|s| s.bg(p.pressed))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.run_all_statements(cx);
                                            }))
                                    })
                                    .focus(|s| s.border_1().border_color(p.border_focus))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(run_all_tooltip.clone()).build(window, cx)
                                    })
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .text_color(if can_execute {
                                        p.fg_secondary
                                    } else {
                                        p.fg_disabled
                                    })
                                    .child("Run All"),
                            )
                            .when(is_running, |el| {
                                el.child(
                                    div()
                                        .id("ed-stop")
                                        .focusable()
                                        .h(px(24.0))
                                        .px(px(8.0))
                                        .rounded(px(2.0))
                                        .bg(hsla(0.0, 0.0, 0.0, 0.0))
                                        .hover(|s| s.bg(p.hover))
                                        .focus(|s| s.border_1().border_color(p.border_focus))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(px(12.0))
                                        .text_color(p.error)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_active_query(cx);
                                        }))
                                        .child(Icon::new(IconName::Square).size(px(11.5)))
                                        .child("Stop"),
                                )
                            })
                            .child(div().w(px(1.0)).h(px(14.0)).bg(p.border_subtle))
                            .child(
                                Button::new("ed-save")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Save)
                                    .label("Save")
                                    .tooltip(format!(
                                        "Save query to Saved Queries ({})",
                                        mod_key("S")
                                    ))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_current_query(window, cx);
                                    })),
                            )
                            // Grouped, state-aware transaction controls (hidden for engines without SQL transactions)
                            .when_some(
                                active_live
                                    .filter(|l| l.session.capabilities().supports_transactions),
                                |el, live| {
                                let tx_state = live
                                    .session_info
                                    .as_ref()
                                    .map(|i| i.transaction_state)
                                    .unwrap_or(TransactionState::Idle);
                                let in_tx = tx_state != TransactionState::Idle;
                                el.child(div().w(px(1.0)).h(px(14.0)).bg(p.border_subtle))
                                    .child(if !in_tx {
                                        Button::new("ed-tx-begin")
                                            .ghost()
                                            .xsmall()
                                            .label("Begin Tx")
                                            .tooltip("Begin explicit transaction")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.run_tx_command("BEGIN", cx);
                                            }))
                                            .into_any_element()
                                    } else {
                                        div()
                                            .h(px(24.0))
                                            .px(px(4.0))
                                            .rounded(px(4.0))
                                            .bg(p.warning.opacity(0.10))
                                            .border_1()
                                            .border_color(p.warning.opacity(0.30))
                                            .flex()
                                            .items_center()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .px(px(4.0))
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(p.warning)
                                                    .child("TX"),
                                            )
                                            .child(
                                                Button::new("ed-tx-commit")
                                                    .ghost()
                                                    .xsmall()
                                                    .label("Commit")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.run_tx_command("COMMIT", cx);
                                                    })),
                                            )
                                            .child(
                                                Button::new("ed-tx-rollback")
                                                    .ghost()
                                                    .xsmall()
                                                    .label("Rollback")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.run_tx_command("ROLLBACK", cx);
                                                    })),
                                            )
                                            .into_any_element()
                                    })
                            }),
                    )
                    // Right side: explicit per-tab connection + state selector, and separate namespace selector
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            // 1. Per-tab connection & state trigger
                            .child(
                                div()
                                    .relative()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .id("tab-conn-pill")
                                            .focusable()
                                            .h(px(24.0))
                                            .px(px(6.0))
                                            .min_w_0()
                                            .rounded(px(2.0))
                                            .hover(|s| s.bg(p.hover))
                                            .focus(|s| s.border_1().border_color(p.border_focus))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .text_size(px(11.5))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.namespace_menu_open = false;
                                                    this.tab_conn_menu_open =
                                                        !this.tab_conn_menu_open;
                                                    cx.notify();
                                                }),
                                            )
                                            .when_some(active_cfg, |el, cfg| {
                                                let is_live = active_live.is_some();
                                                let is_connecting =
                                                    self.connecting_id == Some(cfg.id);
                                                let (dot_color, state_label) = if is_live {
                                                    (p.success, "Connected")
                                                } else if is_connecting {
                                                    (p.warning, "Connecting...")
                                                } else {
                                                    (p.fg_muted, "Disconnected")
                                                };
                                                el.child(self.render_engine_mark(cfg.engine))
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .truncate()
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(p.fg_primary)
                                                            .child(cfg.name.clone()),
                                                    )
                                                    .when(state_label != "Connected", |row| {
                                                        row.child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .text_size(px(10.5))
                                                                .text_color(dot_color)
                                                                .child(format!("· {state_label}")),
                                                        )
                                                    })
                                            })
                                            .when(active_cfg.is_none(), |el| {
                                                el.child(
                                                    Icon::new(IconName::Database)
                                                        .size(px(13.0))
                                                        .text_color(p.fg_muted),
                                                )
                                                .child(
                                                    div()
                                                        .text_color(p.fg_muted)
                                                        .child("No Connection"),
                                                )
                                            })
                                            .child(
                                                Icon::new(IconName::ChevronDown)
                                                    .size(px(11.0))
                                                    .text_color(p.fg_muted),
                                            ),
                                    )
                                    .when(self.tab_conn_menu_open, |el| {
                                        el.child(
                                            deferred(
                                                anchored()
                                                    .snap_to_window_with_margin(px(8.0))
                                                    .child(
                                                        div()
                                                            .occlude()
                                                            .pt(px(2.0))
                                                            .child(self.render_tab_connection_menu(cx)),
                                                    ),
                                            )
                                            .with_priority(1),
                                        )
                                    }),
                            )
                            // Quick Connect button when tab is bound to a disconnected saved connection
                            .when_some(
                                tab_conn_id.filter(|id| {
                                    active_live.is_none() && self.connecting_id != Some(*id)
                                }),
                                |el, cid| {
                                    el.child(
                                        Button::new("ed-connect-bound")
                                            .ghost()
                                            .xsmall()
                                            .label("Connect")
                                            .tooltip("Connect this tab's database")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.connect_or_activate(cid, cx);
                                            })),
                                    )
                                },
                            )
                            // Session isolation badge: only shown for non-default isolated sessions
                            .when_some(self.active_tab_session(), |el, (_, _, s_info, is_ded)| {
                                if is_ded {
                                    let pid_txt = s_info
                                        .and_then(|i| i.backend_pid)
                                        .map(|p| format!(" (PID {p})"))
                                        .unwrap_or_default();
                                    let tip: SharedString = format!(
                                        "Independent session{pid_txt} — transactions, temp tables, and schema changes only affect this tab."
                                    )
                                    .into();
                                    el.child(
                                        div()
                                            .id("ed-session-isolated")
                                            .px(px(6.0))
                                            .py(px(2.0))
                                            .rounded(px(3.0))
                                            .bg(p.accent.opacity(0.16))
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.accent)
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(tip.clone()).build(window, cx)
                                            })
                                            .child("Isolated"),
                                    )
                                } else {
                                    el
                                }
                            })
                            // 2. Separate database / schema switcher when connected
                            .when_some(self.active_tab_session(), |el, (cid, sess, s_info, _)| {
                                let cfg_db = self
                                    .connections
                                    .iter()
                                    .find(|c| c.id == cid)
                                    .and_then(|c| c.database.as_deref());
                                let cur_db = s_info
                                    .and_then(|i| i.current_database.as_deref())
                                    .or(cfg_db)
                                    .unwrap_or("default");
                                let cur_ns = s_info.and_then(|i| i.current_namespace.as_deref());
                                let ns_label = match (
                                    sess.capabilities().namespace_model,
                                    cur_ns,
                                ) {
                                    (NamespaceModel::DatabaseAndSchema, Some(ns))
                                        if !ns.is_empty() =>
                                    {
                                        format!("{cur_db} / {ns}")
                                    }
                                    _ => cur_db.to_string(),
                                };
                                el.child(div().w(px(1.0)).h(px(14.0)).bg(p.border_subtle))
                                    .child(
                                        div()
                                            .relative()
                                            .flex_shrink_0()
                                            .child(
                                                div()
                                                    .id("ed-context-pill")
                                                    .focusable()
                                                    .h(px(24.0))
                                                    .px(px(6.0))
                                                    .rounded(px(4.0))
                                                    .hover(|s| s.bg(p.hover))
                                                    .focus(|s| s.border_1().border_color(p.accent))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .text_size(px(11.5))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.tab_conn_menu_open = false;
                                                            this.namespace_menu_open =
                                                                !this.namespace_menu_open;
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(p.accent)
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .child(ns_label),
                                                    )
                                                    .child(
                                                        Icon::new(IconName::ChevronDown)
                                                            .size(px(11.0))
                                                            .text_color(p.fg_muted),
                                                    ),
                                            )
                                            .when(self.namespace_menu_open, |el| {
                                                el.child(
                                                    deferred(
                                                        anchored()
                                                            .snap_to_window_with_margin(px(8.0))
                                                            .child(
                                                                div()
                                                                    .occlude()
                                                                    .pt(px(2.0))
                                                                    .child(self.render_namespace_menu(cx)),
                                                            ),
                                                    )
                                                    .with_priority(1),
                                                )
                                            }),
                                    )
                            }),
                    ),
            )
            // Large-file safe preview banner with direct disk streaming execution
            .when_some(
                active_tab.and_then(|t| t.large_file_preview.clone()),
                |el, (size_bytes, reason)| {
                    let tab_idx = self.active_tab_idx;
                    let is_streaming = active_tab.is_some_and(|t| t.active_execution.is_some());
                    el.child(
                        div()
                            .h(px(32.0))
                            .px_3()
                            .bg(p.accent.opacity(0.10))
                            .border_b_1()
                            .border_color(p.accent.opacity(0.30))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(p.fg_primary)
                                    .child(format!(
                                        "Preview ({reason}, {:.1} MB) — first {} KB",
                                        size_bytes as f64 / (1024.0 * 1024.0),
                                        LARGE_PREVIEW_BYTES / 1024
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_shrink_0()
                                    .child(if is_streaming {
                                        Button::new("stream-stop")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Square)
                                            .label("Stop Stream")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.cancel_active_query(cx);
                                            }))
                                            .into_any_element()
                                    } else {
                                        Button::new("stream-run-file")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Play)
                                            .label("Run Full File from Disk")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.stream_execute_sql_file(tab_idx, cx);
                                            }))
                                            .into_any_element()
                                    }),
                            ),
                    )
                },
            )
            // External file change banner (non-intrusive, only when disk file changed outside dbmng)
            .when(
                active_tab.is_some_and(|t| t.external_change_detected),
                |el| {
                    let tab_idx = self.active_tab_idx;
                    el.child(
                        div()
                            .h(px(30.0))
                            .px_3()
                            .bg(p.warning.opacity(0.12))
                            .border_b_1()
                            .border_color(p.warning.opacity(0.35))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(px(11.5))
                                    .text_color(p.fg_primary)
                                    .child(
                                        Icon::new(IconName::CircleAlert)
                                            .size(px(13.0))
                                            .text_color(p.warning),
                                    )
                                    .child("This SQL file was modified on disk outside dbmng."),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("ext-keep-mine")
                                            .ghost()
                                            .xsmall()
                                            .label("Keep Mine")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(tab) = this.tabs.get_mut(tab_idx) {
                                                    tab.external_change_detected = false;
                                                    if let Some(path) = tab.file_path.as_ref() {
                                                        tab.file_mtime = std::fs::metadata(path)
                                                            .ok()
                                                            .and_then(|m| m.modified().ok());
                                                    }
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("ext-reload")
                                            .ghost()
                                            .xsmall()
                                            .label("Reload from Disk")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.reload_tab_from_disk(tab_idx, window, cx);
                                            })),
                                    ),
                            ),
                    )
                },
            )
            // 3. SQL Code Editor (fills 100% of remaining pane height)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(p.editor)
                    .flex()
                    .flex_col()
                    .when_some(active_tab, |el, tab| {
                        let editor_entity = tab.editor.clone();
                        el.child(
                            Editor::new(&tab.editor)
                                .h(relative(1.0))
                                .bordered(false)
                                .context_menu(move |menu, _, cx| {
                                    let caps = editor_entity.read(cx).context_menu_capabilities();
                                    let menu = default_context_menu(menu, caps);
                                    menu.separator()
                                        .menu("Undo", Box::new(Undo))
                                        .menu("Redo", Box::new(Redo))
                                        .separator()
                                        .menu("Run Statement at Cursor", Box::new(RunStatement))
                                        .menu("Run All Statements", Box::new(RunAll))
                                        .menu("Explain Statement", Box::new(ExplainStatement))
                                        .menu("Select Current Statement", Box::new(SelectStatement))
                                        .menu("Format SQL", Box::new(FormatSql))
                                        .menu("Save Query", Box::new(SaveQueryAction))
                                }),
                        )
                    }),
            )
    }

    fn render_table_inspector(
        &self,
        insp: &InspectedTable,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        let engine = self
            .connections
            .iter()
            .find(|c| c.id == insp.conn_id)
            .map(|c| c.engine);
        let conn_name = self
            .connections
            .iter()
            .find(|c| c.id == insp.conn_id)
            .map(|c| c.name.clone())
            .unwrap_or_default();

        let (col_count, key_count, idx_count, trig_count) = insp
            .details
            .as_ref()
            .map(|d| {
                (
                    d.columns.len(),
                    d.foreign_keys.len() + d.constraints.len(),
                    d.indexes.len(),
                    d.triggers.len(),
                )
            })
            .unwrap_or((0, 0, 0, 0));

        let section_tab = |id: &'static str, label: String, target: InspectorSection| {
            let active = insp.section == target;
            div()
                .id(id)
                .h_full()
                .px(px(10.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .border_b_2()
                .border_color(if active {
                    p.accent
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                })
                .text_size(px(12.0))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active { p.fg_primary } else { p.fg_secondary })
                .hover(|s| s.text_color(p.fg_primary))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(cur) = this.inspected_table.as_mut() {
                        cur.section = target;
                        cx.notify();
                    }
                }))
                .child(label)
        };

        let ddl_for_copy = insp
            .details
            .as_ref()
            .and_then(|d| {
                d.render_ddl(
                    engine.unwrap_or(DatabaseEngine::Postgres),
                    Some(&insp.namespace),
                    &insp.table,
                )
            })
            .unwrap_or_default();
        let has_ddl = !ddl_for_copy.trim().is_empty();
        let refresh_conn = insp.conn_id;
        let refresh_db = insp.database.clone();
        let refresh_ns = insp.namespace.clone();
        let refresh_tbl = insp.table.clone();
        let refresh_sec = insp.section;

        let body: AnyElement = if insp.loading {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_size(px(12.5))
                .text_color(p.fg_muted)
                .child(Icon::new(IconName::Clock).size(px(14.0)).text_color(p.accent))
                .child(format!("Loading structure & DDL for {}.{}...", insp.namespace, insp.table))
                .into_any_element()
        } else if let Some(ref err) = insp.error {
            div()
                .flex_1()
                .p_4()
                .flex()
                .items_start()
                .gap_2()
                .text_size(px(12.5))
                .text_color(p.error)
                .child(Icon::new(IconName::CircleAlert).size(px(14.0)).mt(px(2.0)))
                .child(err.clone())
                .into_any_element()
        } else {
            match insp.section {
                InspectorSection::Ddl => div()
                    .flex_1()
                    .min_h_0()
                    .bg(p.editor)
                    .child(
                        Editor::new(&insp.ddl_editor)
                            .readonly(true)
                            .appearance(false)
                            .bordered(false)
                            .h_full(),
                    )
                    .into_any_element(),
                InspectorSection::Columns => {
                    let cols = insp
                        .details
                        .as_ref()
                        .map(|d| d.columns.clone())
                        .unwrap_or_default();
                    div()
                        .id("insp-cols-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(px(26.0))
                                .px_3()
                                .bg(p.toolbar)
                                .border_b_1()
                                .border_color(p.border_subtle)
                                .flex()
                                .items_center()
                                .gap_3()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.fg_muted)
                                .child(div().w(px(28.0)).child("#"))
                                .child(div().w(px(190.0)).child("Column"))
                                .child(div().w(px(170.0)).child("Type"))
                                .child(div().w(px(120.0)).child("Attributes"))
                                .child(div().flex_1().min_w_0().child("Default / Comment")),
                        )
                        .children(cols.into_iter().enumerate().map(|(ix, col)| {
                            let bg = if ix % 2 == 1 {
                                p.panel.opacity(0.45)
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            };
                            let default_and_comment = match (col.default_value, col.comment) {
                                (Some(d), Some(c)) => format!("{d}  -- {c}"),
                                (Some(d), None) => d,
                                (None, Some(c)) => format!("-- {c}"),
                                (None, None) => "—".to_string(),
                            };
                            div()
                                .h(px(26.0))
                                .px_3()
                                .bg(bg)
                                .border_b_1()
                                .border_color(p.border_subtle.opacity(0.5))
                                .flex()
                                .items_center()
                                .gap_3()
                                .text_size(px(12.0))
                                .child(
                                    div()
                                        .w(px(28.0))
                                        .text_size(px(11.0))
                                        .text_color(p.fg_muted)
                                        .child((ix + 1).to_string()),
                                )
                                .child(
                                    div()
                                        .w(px(190.0))
                                        .truncate()
                                        .font_weight(if col.is_primary_key {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(p.fg_primary)
                                        .child(col.name),
                                )
                                .child(
                                    div()
                                        .w(px(170.0))
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(p.info)
                                        .child(col.data_type),
                                )
                                .child(
                                    div()
                                        .w(px(120.0))
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .when(col.is_primary_key, |el| {
                                            el.child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(3.0))
                                                    .bg(p.accent.opacity(0.16))
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(p.accent)
                                                    .child("PK"),
                                            )
                                        })
                                        .child(
                                            div()
                                                .px(px(5.0))
                                                .py(px(1.0))
                                                .rounded(px(3.0))
                                                .bg(if col.nullable {
                                                    p.elevated
                                                } else {
                                                    p.warning.opacity(0.14)
                                                })
                                                .text_size(px(10.0))
                                                .text_color(if col.nullable {
                                                    p.fg_muted
                                                } else {
                                                    p.warning
                                                })
                                                .child(if col.nullable {
                                                    "NULL"
                                                } else {
                                                    "NOT NULL"
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(p.fg_secondary)
                                        .child(default_and_comment),
                                )
                        }))
                        .into_any_element()
                }
                InspectorSection::Keys => {
                    let fks = insp
                        .details
                        .as_ref()
                        .map(|d| d.foreign_keys.clone())
                        .unwrap_or_default();
                    let cons = insp
                        .details
                        .as_ref()
                        .map(|d| d.constraints.clone())
                        .unwrap_or_default();
                    if fks.is_empty() && cons.is_empty() {
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(p.fg_muted)
                            .child("No foreign keys or constraints defined on this object.")
                            .into_any_element()
                    } else {
                        div()
                            .id("insp-keys-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .when(!fks.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.fg_muted)
                                                .child("FOREIGN KEYS"),
                                        )
                                        .children(fks.into_iter().map(|fk| {
                                            let mut actions = Vec::new();
                                            if let Some(d) = fk.on_delete {
                                                actions.push(format!("ON DELETE {d}"));
                                            }
                                            if let Some(u) = fk.on_update {
                                                actions.push(format!("ON UPDATE {u}"));
                                            }
                                            let target = format!(
                                                "({}) → {}.{}({})",
                                                fk.columns.join(", "),
                                                fk.referenced_namespace,
                                                fk.referenced_table,
                                                fk.referenced_columns.join(", ")
                                            );
                                            div()
                                                .px_3()
                                                .py(px(6.0))
                                                .rounded(px(4.0))
                                                .bg(p.panel)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_3()
                                                .text_size(px(12.0))
                                                .child(
                                                    div()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.fg_primary)
                                                        .child(fk.name),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_color(p.info)
                                                        .child(target),
                                                )
                                                .when(!actions.is_empty(), |r| {
                                                    r.child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(p.fg_muted)
                                                            .child(actions.join(" · ")),
                                                    )
                                                })
                                        })),
                                )
                            })
                            .when(!cons.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.fg_muted)
                                                .child("CONSTRAINTS"),
                                        )
                                        .children(cons.into_iter().map(|c| {
                                            div()
                                                .px_3()
                                                .py(px(6.0))
                                                .rounded(px(4.0))
                                                .bg(p.panel)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .flex()
                                                .items_center()
                                                .gap_3()
                                                .text_size(px(12.0))
                                                .child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(px(3.0))
                                                        .bg(p.accent.opacity(0.14))
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.accent)
                                                        .child(c.kind),
                                                )
                                                .child(
                                                    div()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.fg_primary)
                                                        .child(c.name),
                                                )
                                                .when_some(c.definition, |r, def| {
                                                    r.child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_size(px(11.5))
                                                            .text_color(p.fg_secondary)
                                                            .child(def),
                                                    )
                                                })
                                        })),
                                )
                            })
                            .into_any_element()
                    }
                }
                InspectorSection::Indexes => {
                    let idxs = insp
                        .details
                        .as_ref()
                        .map(|d| d.indexes.clone())
                        .unwrap_or_default();
                    if idxs.is_empty() {
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(p.fg_muted)
                            .child("No indexes defined on this object.")
                            .into_any_element()
                    } else {
                        div()
                            .id("insp-idx-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .h(px(26.0))
                                    .px_3()
                                    .bg(p.toolbar)
                                    .border_b_1()
                                    .border_color(p.border_subtle)
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_muted)
                                    .child(div().w(px(220.0)).child("Index Name"))
                                    .child(div().w(px(110.0)).child("Flags"))
                                    .child(div().flex_1().min_w_0().child("Columns"))
                                    .child(div().w(px(90.0)).child("Method")),
                            )
                            .children(idxs.into_iter().enumerate().map(|(ix, idx)| {
                                let bg = if ix % 2 == 1 {
                                    p.panel.opacity(0.45)
                                } else {
                                    hsla(0.0, 0.0, 0.0, 0.0)
                                };
                                div()
                                    .h(px(26.0))
                                    .px_3()
                                    .bg(bg)
                                    .border_b_1()
                                    .border_color(p.border_subtle.opacity(0.5))
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .text_size(px(12.0))
                                    .child(
                                        div()
                                            .w(px(220.0))
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.fg_primary)
                                            .child(idx.name),
                                    )
                                    .child(
                                        div()
                                            .w(px(110.0))
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .when(idx.is_primary, |el| {
                                                el.child(
                                                    div()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded(px(3.0))
                                                        .bg(p.accent.opacity(0.16))
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.accent)
                                                        .child("PRIMARY"),
                                                )
                                            })
                                            .when(idx.is_unique && !idx.is_primary, |el| {
                                                el.child(
                                                    div()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded(px(3.0))
                                                        .bg(p.success.opacity(0.16))
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.success)
                                                        .child("UNIQUE"),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(p.fg_secondary)
                                            .child(idx.columns.join(", ")),
                                    )
                                    .child(
                                        div()
                                            .w(px(90.0))
                                            .text_size(px(11.0))
                                            .text_color(p.fg_muted)
                                            .child(idx.index_type.unwrap_or_else(|| "—".into())),
                                    )
                            }))
                            .into_any_element()
                    }
                }
                InspectorSection::Triggers => {
                    let triggers = insp
                        .details
                        .as_ref()
                        .map(|d| d.triggers.clone())
                        .unwrap_or_default();
                    if triggers.is_empty() {
                        div()
                            .p_6()
                            .text_size(px(12.0))
                            .text_color(p.fg_muted)
                            .child("No triggers defined on this table.")
                            .into_any_element()
                    } else {
                        div()
                            .id("insp-triggers-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(triggers.into_iter().enumerate().map(|(i, trig)| {
                                let timing_events = match (&trig.timing, trig.events.is_empty()) {
                                    (Some(t), false) => format!("{t} {}", trig.events.join(" OR ")),
                                    (Some(t), true) => t.clone(),
                                    (None, false) => trig.events.join(" OR "),
                                    (None, true) => "Trigger".to_string(),
                                };
                                let status_label = if trig.enabled { "ENABLED" } else { "DISABLED" };
                                let status_color = if trig.enabled { p.success } else { p.warning };
                                div()
                                    .id(("insp-trig-row", i))
                                    .p_3()
                                    .bg(p.panel)
                                    .border_1()
                                    .border_color(p.border_default)
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .text_size(px(12.0))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(p.fg_primary)
                                                            .child(trig.name),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(p.fg_muted)
                                                            .child(timing_events),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(status_color)
                                                    .child(status_label),
                                            ),
                                    )
                                    .when_some(trig.definition, |el, def| {
                                        el.child(
                                            div()
                                                .p_2()
                                                .bg(p.editor)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .text_size(px(11.0))
                                                .text_color(p.fg_secondary)
                                                .child(def),
                                        )
                                    })
                            }))
                            .into_any_element()
                    }
                }
            }
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.grid_bg)
            .border_t_1()
            .border_color(p.border_strong)
            // Unified 32px Inspector Header
            .child(
                div()
                    .h(px(32.0))
                    .px_3()
                    .bg(p.toolbar)
                    .border_b_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .when_some(engine, |el, eng| el.child(self.render_engine_mark(eng)))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_primary)
                                    .child(format!("{}.{}", insp.namespace, insp.table)),
                            )
                            .when(!conn_name.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(p.fg_muted)
                                        .child(format!("@{conn_name}")),
                                )
                            })
                            .child(div().w(px(1.0)).h(px(16.0)).bg(p.border_subtle).mx_1())
                            .child(section_tab(
                                "insp-tab-cols",
                                format!("Columns ({col_count})"),
                                InspectorSection::Columns,
                            ))
                            .child(section_tab(
                                "insp-tab-keys",
                                format!("Keys & Constraints ({key_count})"),
                                InspectorSection::Keys,
                            ))
                            .child(section_tab(
                                "insp-tab-idx",
                                format!("Indexes ({idx_count})"),
                                InspectorSection::Indexes,
                            ))
                            .child(section_tab(
                                "insp-tab-triggers",
                                format!("Triggers ({trig_count})"),
                                InspectorSection::Triggers,
                            ))
                            .child(section_tab(
                                "insp-tab-ddl",
                                "DDL".to_string(),
                                InspectorSection::Ddl,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .when(has_ddl, |el| {
                                let copy_val = ddl_for_copy.clone();
                                el.child(
                                    Button::new("insp-copy-ddl")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Copy)
                                        .label("Copy DDL")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy_text(copy_val.clone(), "DDL", cx);
                                        })),
                                )
                                .child(
                                    Button::new("insp-open-ddl")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::FileCode)
                                        .label("Open in Tab")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_inspected_ddl_in_tab(window, cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("insp-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .tooltip("Refresh Structure & DDL")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.inspect_table(
                                            refresh_conn,
                                            refresh_db.clone(),
                                            refresh_ns.clone(),
                                            refresh_tbl.clone(),
                                            refresh_sec,
                                            true,
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("insp-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .tooltip("Close Inspector (Return to Results)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inspected_table = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(body)
            .into_any_element()
    }

    fn reset_value_viewer(&mut self) {
        self.value_viewer_open = false;
        self.value_viewer_cell = None;
        self.value_viewer_full_column = false;
    }

    fn sync_value_viewer_from_table(
        &mut self,
        table: &Entity<TableState<ResultTableDelegate>>,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if col_ix == 0 {
            return;
        }
        let data_col = col_ix - 1;
        let (cell_info, default_full_col) = {
            let delegate = table.read(cx).delegate();
            let visible_idx = delegate.buffer.current_page_range().start + row_ix;
            let col_meta = delegate.buffer.columns.get(data_col);
            let val = delegate
                .buffer
                .visible_row(visible_idx)
                .and_then(|r| r.get(data_col));
            let total_rows = delegate.buffer.visible_row_count();
            let is_plan_col = delegate.buffer.columns.len() == 1
                && total_rows > 1
                && col_meta.is_some_and(|c| {
                    let upper = c.name.to_ascii_uppercase();
                    upper.contains("QUERY PLAN") || upper == "PLAN" || upper == "EXPLAIN"
                });
            let (full_column_text, full_column_rows) = if total_rows > 1 {
                const MAX_JOIN_ROWS: usize = 2_000;
                const MAX_JOIN_BYTES: usize = 512 * 1024;
                let mut joined = String::new();
                let mut count = 0usize;
                for idx in 0..total_rows.min(MAX_JOIN_ROWS) {
                    if let Some(cell_val) = delegate
                        .buffer
                        .visible_row(idx)
                        .and_then(|r| r.get(data_col))
                    {
                        if count > 0 {
                            joined.push('\n');
                        }
                        let piece = cell_val.to_display_string();
                        if joined.len() + piece.len() > MAX_JOIN_BYTES {
                            joined.push_str(&format!(
                                "\n-- [Truncated after {count} of {total_rows} rows]"
                            ));
                            break;
                        }
                        joined.push_str(&piece);
                        count += 1;
                    }
                }
                if total_rows > MAX_JOIN_ROWS {
                    joined.push_str(&format!(
                        "\n-- [Showing first {MAX_JOIN_ROWS} of {total_rows} rows]"
                    ));
                }
                (Some(joined), count)
            } else {
                (None, total_rows)
            };
            let info = match (col_meta, val) {
                (Some(col), Some(v)) => Some(InspectedCell {
                    row_num: visible_idx + 1,
                    column_name: col.name.clone(),
                    native_type: col.native_type.to_ascii_uppercase(),
                    raw_text: v.to_display_string(),
                    pretty_json: try_pretty_json(v),
                    is_null: v.is_null(),
                    full_column_text,
                    full_column_rows,
                }),
                _ => None,
            };
            (info, is_plan_col)
        };
        self.value_viewer_full_column = default_full_col;
        self.value_viewer_cell = cell_info;
        self.refresh_value_viewer_editor(window, cx);
        cx.notify();
    }

    fn value_viewer_display_text<'a>(&self, cell: &'a InspectedCell) -> &'a str {
        if self.value_viewer_full_column
            && let Some(ref full) = cell.full_column_text
        {
            return full.as_str();
        }
        if cell.is_null {
            return "NULL";
        }
        if self.value_viewer_pretty
            && let Some(ref pj) = cell.pretty_json
        {
            return pj.as_str();
        }
        if self.value_viewer_trim && !cell.raw_text.contains('\n') {
            return cell.raw_text.trim();
        }
        cell.raw_text.as_str()
    }

    fn refresh_value_viewer_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = match self.value_viewer_cell.as_ref() {
            None => "Select or double-click any cell in the result grid to inspect its full value."
                .to_string(),
            Some(cell) => {
                let text = self.value_viewer_display_text(cell);
                // Keep Value Viewer crash-proof even on multi-MB database blobs.
                const MAX_VIEWER_CHARS: usize = 128 * 1024;
                if text.len() > MAX_VIEWER_CHARS {
                    let clipped: String = text.chars().take(MAX_VIEWER_CHARS).collect();
                    format!(
                        "{clipped}\n\n-- [Preview truncated at 128 KB of {} bytes — use Copy to copy the full value]",
                        text.len()
                    )
                } else {
                    text.to_string()
                }
            }
        };
        self.value_viewer_editor
            .update(cx, |e, cx| e.set_value(content, window, cx));
    }

    fn render_value_viewer_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let cell = self.value_viewer_cell.as_ref();
        let has_full_col = cell.is_some_and(|c| c.full_column_text.is_some());
        let in_full_col = self.value_viewer_full_column && has_full_col;
        let has_pretty = !in_full_col && cell.is_some_and(|c| c.pretty_json.is_some());
        let has_trimmable_ws = !in_full_col
            && !has_pretty
            && cell.is_some_and(|c| {
                !c.is_null && !c.raw_text.contains('\n') && c.raw_text.trim() != c.raw_text
            });
        let copy_displayed = cell.map(|c| self.value_viewer_display_text(c).to_string());
        let copy_raw = cell.map(|c| c.raw_text.clone());

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.editor)
            .border_l_1()
            .border_color(p.border_subtle)
            // Drawer Header
            .child(
                div()
                    .h(px(32.0))
                    .px(px(10.0))
                    .bg(p.toolbar)
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_primary)
                                    .truncate()
                                    .child(
                                        cell.map(|c| c.column_name.clone())
                                            .unwrap_or_else(|| "Value Viewer".into()),
                                    ),
                            )
                            .when_some(cell.map(|c| c.native_type.clone()), |el, ty| {
                                el.child(
                                    div()
                                        .px(px(5.0))
                                        .py(px(1.0))
                                        .rounded(px(3.0))
                                        .bg(p.elevated)
                                        .text_size(px(10.0))
                                        .text_color(p.fg_muted)
                                        .flex_shrink_0()
                                        .child(ty),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .when(has_full_col, |el| {
                                el.child(
                                    Button::new("vv-toggle-full-col")
                                        .ghost()
                                        .xsmall()
                                        .label(if in_full_col { "All Rows" } else { "Cell" })
                                        .tooltip("Toggle between single cell and full column text")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.value_viewer_full_column =
                                                !this.value_viewer_full_column;
                                            this.refresh_value_viewer_editor(window, cx);
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(has_pretty, |el| {
                                el.child(
                                    Button::new("vv-toggle-pretty")
                                        .ghost()
                                        .xsmall()
                                        .label(if self.value_viewer_pretty {
                                            "Pretty"
                                        } else {
                                            "Raw"
                                        })
                                        .tooltip("Toggle Pretty JSON / Raw text")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.value_viewer_pretty = !this.value_viewer_pretty;
                                            this.refresh_value_viewer_editor(window, cx);
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(has_trimmable_ws, |el| {
                                el.child(
                                    Button::new("vv-toggle-trim")
                                        .ghost()
                                        .xsmall()
                                        .label(if self.value_viewer_trim {
                                            "Trimmed"
                                        } else {
                                            "Raw"
                                        })
                                        .tooltip("Toggle trimming leading/trailing whitespace")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.value_viewer_trim = !this.value_viewer_trim;
                                            this.refresh_value_viewer_editor(window, cx);
                                            cx.notify();
                                        })),
                                )
                            })
                            .when_some(copy_displayed, |el, val| {
                                el.child(
                                    Button::new("vv-copy")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Copy)
                                        .label("Copy")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy_text(val.clone(), "cell value", cx);
                                        })),
                                )
                            })
                            .when(has_pretty && self.value_viewer_pretty, |el| {
                                if let Some(raw) = copy_raw {
                                    el.child(
                                        Button::new("vv-copy-raw")
                                            .ghost()
                                            .xsmall()
                                            .label("Raw")
                                            .tooltip("Copy compact raw value")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.copy_text(raw.clone(), "raw value", cx);
                                            })),
                                    )
                                } else {
                                    el
                                }
                            })
                            .child(
                                Button::new("vv-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .tooltip("Close Value Viewer")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.value_viewer_open = false;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // Metadata strip
            .when_some(cell, |el, c| {
                let active_text = self.value_viewer_display_text(c);
                let len_label = if !in_full_col && c.is_null {
                    "NULL".to_string()
                } else {
                    format!(
                        "{} chars · {} bytes",
                        active_text.chars().count(),
                        active_text.len()
                    )
                };
                let scope_label = if in_full_col {
                    format!("All {} rows", c.full_column_rows)
                } else {
                    format!("Row {}", c.row_num)
                };
                el.child(
                    div()
                        .h(px(22.0))
                        .px(px(10.0))
                        .bg(p.panel)
                        .border_b_1()
                        .border_color(p.border_subtle.opacity(0.6))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(10.5))
                        .text_color(p.fg_muted)
                        .child(scope_label)
                        .child(len_label),
                )
            })
            // Word-wrapped, selectable, read-only viewer
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        Editor::new(&self.value_viewer_editor)
                            .readonly(true)
                            .appearance(false)
                            .bordered(false)
                            .h_full(),
                    ),
            )
            .into_any_element()
    }

    fn render_results_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(ref insp) = self.inspected_table {
            return self.render_table_inspector(insp, cx);
        }
        let p = self.palette;
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return div().size_full().bg(p.grid_bg).into_any_element();
        };

        let (
            page_row_count,
            page_start,
            page_end,
            col_count,
            has_error,
            status,
            visible_rows,
            total_rows_seen,
            duration_ms,
            truncated,
        ) = {
            let buf = &tab.table.read(cx).delegate().buffer;
            let pr = buf.current_page_range();
            (
                pr.len(),
                pr.start,
                pr.end,
                buf.columns.len(),
                buf.error.is_some(),
                buf.status,
                buf.visible_row_count(),
                buf.total_rows_seen,
                buf.duration_ms,
                buf.truncated,
            )
        };
        let msg_count = tab.diagnostics.len() + usize::from(has_error);

        let stats_text = if status == ExecutionStatus::Running {
            "Running...".to_string()
        } else if total_rows_seen > 0 || duration_ms > 0 {
            format!(
                "{} rows{} · {} ms",
                visible_rows,
                if truncated { " (capped)" } else { "" },
                duration_ms
            )
        } else {
            String::new()
        };

        let has_rows = col_count > 0;

        div()
            .size_full()
            .bg(p.grid_bg)
            .border_t_1()
            .border_color(p.border_strong)
            .flex()
            .flex_col()
            // Single unified 32px Results header (tabs + stats on left; contextual actions on right only when rows exist)
            .child(
                div()
                    .h(px(32.0))
                    .px_3()
                    .bg(p.panel)
                    .border_b_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_4()
                            .flex_shrink_0()
                            .when(tab.result_sets.len() <= 1, |el| {
                                el.child(
                                    div()
                                        .id("res-tab-result")
                                        .h(px(32.0))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .border_b_2()
                                        .border_color(if tab.results_tab == ResultsViewTab::Result {
                                            p.accent
                                        } else {
                                            hsla(0.0, 0.0, 0.0, 0.0)
                                        })
                                        .text_size(px(12.5))
                                        .font_weight(if tab.results_tab == ResultsViewTab::Result {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if tab.results_tab == ResultsViewTab::Result {
                                            p.fg_primary
                                        } else {
                                            p.fg_muted
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(t) = this.tabs.get_mut(this.active_tab_idx)
                                            {
                                                t.results_tab = ResultsViewTab::Result;
                                                cx.notify();
                                            }
                                        }))
                                        .child("Result"),
                                )
                            })
                            .when(tab.result_sets.len() > 1, |el| {
                                el.children(tab.result_sets.iter().enumerate().map(|(rs_idx, rs)| {
                                    let is_active = tab.results_tab == ResultsViewTab::Result
                                        && tab.active_result_set_idx == rs_idx;
                                    let dot_color = match rs.buffer.status {
                                        ExecutionStatus::Failed => Some(p.error),
                                        ExecutionStatus::Completed if !rs.buffer.columns.is_empty() => {
                                            Some(p.success)
                                        }
                                        ExecutionStatus::Running => Some(p.accent),
                                        _ => None,
                                    };
                                    let tip: SharedString = format!(
                                        "Statement #{}: {} ({} ms)",
                                        rs.statement_index + 1,
                                        rs.sql.lines().next().unwrap_or("").trim(),
                                        rs.buffer.duration_ms
                                    )
                                    .into();
                                    div()
                                        .id(ElementId::Name(format!("res-set-{rs_idx}").into()))
                                        .h(px(32.0))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .border_b_2()
                                        .border_color(if is_active {
                                            p.accent
                                        } else {
                                            hsla(0.0, 0.0, 0.0, 0.0)
                                        })
                                        .text_size(px(12.0))
                                        .font_weight(if is_active {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if is_active {
                                            p.fg_primary
                                        } else {
                                            p.fg_muted
                                        })
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(tip.clone()).build(window, cx)
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.select_result_set(rs_idx, cx);
                                        }))
                                        .when_some(dot_color, |el, c| {
                                            el.child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(c))
                                        })
                                        .child(format!("Result {}", rs_idx + 1))
                                }))
                            })
                            .child(
                                div()
                                    .id("res-tab-messages")
                                    .h(px(32.0))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .border_b_2()
                                    .border_color(if tab.results_tab == ResultsViewTab::Messages {
                                        p.accent
                                    } else {
                                        hsla(0.0, 0.0, 0.0, 0.0)
                                    })
                                    .text_size(px(12.5))
                                    .font_weight(if tab.results_tab == ResultsViewTab::Messages {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if tab.results_tab == ResultsViewTab::Messages {
                                        p.fg_primary
                                    } else {
                                        p.fg_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(t) = this.tabs.get_mut(this.active_tab_idx) {
                                            t.results_tab = ResultsViewTab::Messages;
                                            cx.notify();
                                        }
                                    }))
                                    .child("Messages")
                                    .when(msg_count > 0, |el| {
                                        el.child(
                                            div()
                                                .px(px(5.0))
                                                .rounded(px(3.0))
                                                .bg(if has_error {
                                                    p.error.opacity(0.2)
                                                } else {
                                                    p.warning.opacity(0.2)
                                                })
                                                .text_size(px(10.5))
                                                .text_color(if has_error {
                                                    p.error
                                                } else {
                                                    p.warning
                                                })
                                                .child(msg_count.to_string()),
                                        )
                                    }),
                            )
                            .when(!stats_text.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.fg_muted)
                                        .child(stats_text),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .min_w_0()
                            .when(
                                tab.results_tab == ResultsViewTab::Result && has_rows,
                                |el| {
                                    el.child(
                                        div()
                                            .w(px(180.0))
                                            .mr_1()
                                            .px(px(4.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                Icon::new(IconName::Search)
                                                    .size(px(12.0))
                                                    .text_color(p.fg_muted)
                                                    .flex_shrink_0(),
                                            )
                                            .child(
                                                div().flex_1().min_w_0().child(
                                                    Input::new(&tab.filter_input)
                                                        .appearance(false)
                                                        .xsmall(),
                                                ),
                                            ),
                                    )
                                    .child(
                                        Button::new("res-copy-cell")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Copy)
                                            .tooltip(format!(
                                                "Copy Selected Cell ({})",
                                                mod_key("C")
                                            ))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.copy_selected_cell(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("res-copy-row")
                                            .ghost()
                                            .xsmall()
                                            .label("Row")
                                            .tooltip(format!(
                                                "Copy Selected Row as TSV ({})",
                                                mod_shift_key("C")
                                            ))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.copy_selected_row(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("res-copy-row-json")
                                            .ghost()
                                            .xsmall()
                                            .label("JSON")
                                            .tooltip("Copy Selected Row as JSON")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.copy_selected_row_json(cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .relative()
                                            .child(
                                                Button::new("res-export-menu")
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::Download)
                                                    .label("Export")
                                                    .tooltip("Export Result (CSV, JSON, JSONL, SQL INSERT)")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.export_menu_open = !this.export_menu_open;
                                                        cx.notify();
                                                    })),
                                            )
                                            .when(self.export_menu_open, |el| {
                                                el.child(
                                                    deferred(
                                                        anchored()
                                                            .snap_to_window_with_margin(px(8.0))
                                                            .child(
                                                                div()
                                                                    .pt(px(2.0))
                                                                    .child(
                                                                        div()
                                                                            .w(px(160.0))
                                                                            .bg(p.elevated)
                                                                            .border_1()
                                                                            .border_color(p.border_strong)
                                                                            .py_1()
                                                                            .flex()
                                                                            .flex_col()
                                                                            .children(
                                                                                [
                                                                                    ExportFormat::Csv,
                                                                                    ExportFormat::Json,
                                                                                    ExportFormat::Jsonl,
                                                                                    ExportFormat::SqlInsert,
                                                                                ]
                                                                                .into_iter()
                                                                                .enumerate()
                                                                                .map(|(ix, fmt)| {
                                                                                    div()
                                                                                        .id(("res-export-opt", ix))
                                                                                        .px_3()
                                                                                        .py_1()
                                                                                        .text_xs()
                                                                                        .text_color(p.fg_primary)
                                                                                        .cursor_pointer()
                                                                                        .hover(|s| s.bg(p.hover))
                                                                                        .on_click(cx.listener(
                                                                                            move |this, _, _, cx| {
                                                                                                this.export_result(fmt, cx);
                                                                                            },
                                                                                        ))
                                                                                        .child(format!(
                                                                                            "Export {}...",
                                                                                            fmt.label()
                                                                                        ))
                                                                                }),
                                                                            ),
                                                                    ),
                                                            ),
                                                    )
                                                    .with_priority(3),
                                                )
                                            }),
                                    )
                                    .child(
                                        Button::new("res-kill-query")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Close)
                                            .label("Kill")
                                            .tooltip("Kill Selected Session / Query (Session Monitor)")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.kill_selected_session(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("res-fk-jump")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::ArrowRight)
                                            .label("FK")
                                            .tooltip("Jump to Referenced Foreign-Key Row")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.jump_to_foreign_key(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("res-toggle-vv")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::PanelRight)
                                            .label("Value")
                                            .tooltip("Toggle Cell Value Viewer (or double-click any cell)")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.value_viewer_open = !this.value_viewer_open;
                                                if this.value_viewer_open {
                                                    if let Some(tab) = this.tabs.get(this.active_tab_idx)
                                                        && let Some((r, c)) = tab.table.read(cx).selected_cell()
                                                        && c > 0
                                                    {
                                                        let tbl = tab.table.clone();
                                                        this.sync_value_viewer_from_table(&tbl, r, c, window, cx);
                                                    } else {
                                                        this.value_viewer_cell = None;
                                                        this.value_viewer_full_column = false;
                                                        this.refresh_value_viewer_editor(window, cx);
                                                    }
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(div().w(px(1.0)).h(px(14.0)).bg(p.border_subtle).mx_1())
                                    .child(
                                        Button::new("res-prev")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::ChevronLeft)
                                            .tooltip("Previous Page")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(tab) =
                                                    this.tabs.get(this.active_tab_idx)
                                                {
                                                    tab.table.update(cx, |t, cx| {
                                                        let prev = t
                                                            .delegate()
                                                            .buffer
                                                            .current_page
                                                            .saturating_sub(1);
                                                        t.delegate_mut().buffer.set_page(prev);
                                                        t.refresh(cx);
                                                    });
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(p.fg_secondary)
                                            .px_1()
                                            .child(if page_row_count == 0 {
                                                "0–0".to_string()
                                            } else {
                                                format!("{}–{}", page_start + 1, page_end)
                                            }),
                                    )
                                    .child(
                                        Button::new("res-next")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::ChevronRight)
                                            .tooltip("Next Page")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(tab) =
                                                    this.tabs.get(this.active_tab_idx)
                                                {
                                                    tab.table.update(cx, |t, cx| {
                                                        let next =
                                                            t.delegate().buffer.current_page + 1;
                                                        t.delegate_mut().buffer.set_page(next);
                                                        t.refresh(cx);
                                                    });
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                    .child(div().w(px(1.0)).h(px(14.0)).bg(p.border_subtle).mx_1())
                                },
                            )
                            .child(
                                Button::new("res-hide-panel")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .tooltip(format!("Hide Results Panel ({})", mod_key("J")))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.results_open = false;
                                        this.persist_workspace_state(cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // Body: Messages view OR centered empty state OR gpui-kit native DataTable
            .child(div().flex_1().min_h_0().flex().flex_col().child(
                if tab.results_tab == ResultsViewTab::Messages {
                    self.render_messages_view(tab, cx).into_any_element()
                } else if !has_rows {
                    let (icon, icon_color, title, subtitle) = match status {
                        ExecutionStatus::Idle => (
                            IconName::Play,
                            p.fg_muted,
                            "No results yet",
                            format!(
                                "Press {} to run the statement at cursor, or double-click a table in the sidebar.",
                                mod_key(ENTER_LABEL)
                            ),
                        ),
                        ExecutionStatus::Running => (
                            IconName::Clock,
                            p.accent,
                            "Executing query...",
                            "Streaming rows from database server. Press Esc to cancel.".to_string(),
                        ),
                        ExecutionStatus::Cancelled => (
                            IconName::Square,
                            p.warning,
                            "Query cancelled",
                            "Execution was stopped before returning rows.".to_string(),
                        ),
                        ExecutionStatus::Completed => (
                            IconName::Check,
                            p.success,
                            "Statement completed",
                            "The command succeeded with no result rows to display.".to_string(),
                        ),
                        ExecutionStatus::Failed => (
                            IconName::CircleAlert,
                            p.error,
                            "Query failed",
                            "Open the Messages tab to inspect the database error.".to_string(),
                        ),
                    };
                    div()
                        .flex_1()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .px_6()
                        .child(Icon::new(icon).size(px(20.0)).text_color(icon_color))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.fg_primary)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p.fg_muted)
                                .child(subtitle),
                        )
                        .into_any_element()
                } else if self.value_viewer_open {
                    h_resizable("results-value-split")
                        .child(
                            resizable_panel().child(
                                DataTable::new(&tab.table)
                                    .xsmall()
                                    .stripe(false)
                                    .bordered(false)
                                    .header_row_height(px(36.0)),
                            ),
                        )
                        .child(
                            resizable_panel()
                                .size(px(340.0))
                                .size_range(px(220.0)..px(720.0))
                                .child(self.render_value_viewer_drawer(cx)),
                        )
                        .into_any_element()
                } else {
                    DataTable::new(&tab.table)
                        .xsmall()
                        .stripe(false)
                        .bordered(false)
                        .header_row_height(px(36.0))
                        .into_any_element()
                },
            ))
            .into_any_element()
    }

    fn render_messages_view(&self, tab: &QueryTab, cx: &App) -> impl IntoElement {
        let p = self.palette;
        let mut items: Vec<AnyElement> = Vec::new();
        let (err_opt, affected_opt, dur_ms) = {
            let buf = &tab.table.read(cx).delegate().buffer;
            (buf.error.clone(), buf.rows_affected, buf.duration_ms)
        };

        // Per-statement script execution log when multiple statements were executed
        if tab.result_sets.len() > 1 {
            for rs in &tab.result_sets {
                let (badge, color, summary) = match rs.buffer.status {
                    ExecutionStatus::Completed => {
                        let detail = if !rs.buffer.columns.is_empty() {
                            format!(
                                "{} rows · {} ms",
                                rs.buffer.total_rows_seen, rs.buffer.duration_ms
                            )
                        } else if let Some(aff) = rs.buffer.rows_affected {
                            format!("{aff} rows affected · {} ms", rs.buffer.duration_ms)
                        } else {
                            format!("Completed · {} ms", rs.buffer.duration_ms)
                        };
                        ("OK", p.success, detail)
                    }
                    ExecutionStatus::Failed => (
                        "ERR",
                        p.error,
                        rs.buffer
                            .error
                            .as_ref()
                            .map(|e| e.to_string())
                            .unwrap_or_else(|| "Execution failed".into()),
                    ),
                    ExecutionStatus::Running => ("RUN", p.accent, "Running...".into()),
                    ExecutionStatus::Cancelled => ("STOP", p.warning, "Cancelled".into()),
                    ExecutionStatus::Idle => (
                        "SKIP",
                        p.fg_muted,
                        "Skipped (stopped on prior error)".into(),
                    ),
                };
                let preview = rs
                    .sql
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                items.push(
                    div()
                        .px_3()
                        .py_2()
                        .rounded(px(4.0))
                        .bg(p.panel)
                        .border_1()
                        .border_color(if rs.buffer.status == ExecutionStatus::Failed {
                            p.error.opacity(0.45)
                        } else {
                            p.border_subtle
                        })
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .px(px(5.0))
                                                .py(px(1.0))
                                                .rounded(px(3.0))
                                                .bg(color.opacity(0.16))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(color)
                                                .child(badge),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.fg_primary)
                                                .child(format!(
                                                    "Statement #{}",
                                                    rs.statement_index + 1
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(if rs.buffer.status == ExecutionStatus::Failed {
                                            p.error
                                        } else {
                                            p.fg_muted
                                        })
                                        .child(summary),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.fg_muted)
                                .truncate()
                                .child(preview),
                        )
                        .into_any_element(),
                );
            }
        }

        if let Some(err) = &err_opt {
            items.push(
                div()
                    .p_3()
                    .rounded(px(4.0))
                    .bg(p.error.opacity(0.12))
                    .border_1()
                    .border_color(p.error.opacity(0.4))
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .size(px(15.0))
                            .text_color(p.error),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.fg_primary)
                            .child(err.to_string()),
                    )
                    .into_any_element(),
            );
        }

        if let Some(affected) = affected_opt {
            items.push(
                div()
                    .p_3()
                    .rounded(px(4.0))
                    .bg(p.success.opacity(0.1))
                    .border_1()
                    .border_color(p.success.opacity(0.35))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Icon::new(IconName::Check).size(px(14.0)).text_color(p.success))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.fg_primary)
                            .child(format!(
                                "Statement completed in {dur_ms} ms · {affected} rows affected."
                            )),
                    )
                    .into_any_element(),
            );
        }

        for diag in &tab.diagnostics {
            items.push(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(4.0))
                    .bg(p.warning.opacity(0.1))
                    .border_1()
                    .border_color(p.warning.opacity(0.35))
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .size(px(14.0))
                            .text_color(p.warning),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.fg_secondary)
                            .child(format!(
                                "Advisory SQL diagnostic (Ln {}, Col {}): {}",
                                diag.line, diag.column, diag.message
                            )),
                    )
                    .into_any_element(),
            );
        }

        if items.is_empty() {
            items.push(
                div()
                    .text_size(px(12.5))
                    .text_color(p.fg_muted)
                    .child("No errors or diagnostics.")
                    .into_any_element(),
            );
        }

        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .children(items)
    }

    fn render_tab_connection_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let bound_id = self.active_tab_connection_id();

        div()
            .id("tab-conn-menu-popup")
            .min_w(px(260.0))
            .max_h(px(300.0))
            .bg(p.overlay)
            .border_1()
            .border_color(p.border_strong)
            .rounded(px(3.0))
            .p_1()
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tab_conn_menu_open = false;
                cx.notify();
            }))
            .on_click(|_, _, cx| cx.stop_propagation())
            .overflow_y_scroll()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_muted)
                    .child("TAB CONNECTION"),
            )
            .when(self.connections.is_empty(), |el| {
                el.child(
                    div()
                        .px_2()
                        .py_2()
                        .text_size(px(12.0))
                        .text_color(p.fg_muted)
                        .child("No saved connections yet."),
                )
            })
            .children(self.connections.iter().map(|cfg| {
                let cid = cfg.id;
                let is_bound = bound_id == Some(cid);
                let is_live = self.live_connections.contains_key(&cid);
                let is_connecting = self.connecting_id == Some(cid);
                let (state_text, state_color) = if is_live {
                    ("Connected", p.success)
                } else if is_connecting {
                    ("Connecting...", p.warning)
                } else {
                    ("Disconnected", p.fg_muted)
                };
                div()
                    .id(ElementId::Name(format!("tab-conn-opt-{cid}").into()))
                    .px_2()
                    .py(px(6.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .bg(if is_bound {
                        p.selected
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .hover(|s| s.bg(if is_bound { p.selected } else { p.hover }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.assign_tab_connection(cid, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .child(self.render_engine_mark(cfg.engine))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .font_weight(if is_bound {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(p.fg_primary)
                                    .child(cfg.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(state_color)
                                    .child(state_text),
                            )
                            .when(is_bound, |el| {
                                el.child(
                                    Icon::new(IconName::Check)
                                        .size(px(12.0))
                                        .text_color(p.accent),
                                )
                            }),
                    )
            }))
            .when_some(self.active_tab_session(), |el, (_, _, _, is_ded)| {
                el.child(div().h(px(1.0)).my_1().bg(p.border_subtle))
                    .child(if !is_ded {
                        div()
                            .id("tab-conn-open-dedicated")
                            .px_2()
                            .py(px(5.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .text_color(p.fg_primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_dedicated_session_for_active_tab(cx);
                            }))
                            .child(Icon::new(IconName::Database).size(px(12.0)).text_color(p.accent))
                            .child("Open Independent Session for Tab")
                            .into_any_element()
                    } else {
                        div()
                            .id("tab-conn-release-dedicated")
                            .px_2()
                            .py(px(5.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .text_color(p.fg_secondary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.release_dedicated_session_for_active_tab(cx);
                            }))
                            .child(Icon::new(IconName::RefreshCw).size(px(12.0)))
                            .child("Switch Back to Shared Session")
                            .into_any_element()
                    })
            })
            .child(div().h(px(1.0)).my_1().bg(p.border_subtle))
            .child(
                div()
                    .id("tab-conn-new")
                    .px_2()
                    .py(px(5.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(p.accent)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.tab_conn_menu_open = false;
                        this.open_connection_modal(None, window, cx);
                    }))
                    .child(Icon::new(IconName::Plus).size(px(12.0)))
                    .child("New Connection..."),
            )
            .into_any_element()
    }

    fn render_namespace_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let Some((conn_id, _, s_info, _)) = self.active_tab_session() else {
            return div().into_any_element();
        };
        let Some(live) = self.live_connections.get(&conn_id) else {
            return div().into_any_element();
        };

        let current_db = s_info
            .and_then(|i| i.current_database.clone())
            .or_else(|| live.config.database.clone())
            .unwrap_or_default();
        let current_ns = s_info
            .and_then(|i| i.current_namespace.clone())
            .unwrap_or_else(|| current_db.clone());

        let db_options: Vec<String> = live
            .catalog
            .databases
            .iter()
            .map(|d| d.name.clone())
            .collect();

        let mut schema_options: Vec<String> = Vec::new();
        if live.catalog.namespace_model == NamespaceModel::DatabaseAndSchema {
            if let Some(ns_list) = live.catalog.namespaces.get(&current_db) {
                for ns in ns_list {
                    if !ns.is_system && !schema_options.contains(&ns.name) {
                        schema_options.push(ns.name.clone());
                    }
                }
            }
            if schema_options.is_empty() {
                for ns_list in live.catalog.namespaces.values() {
                    for ns in ns_list {
                        if !ns.is_system && !schema_options.contains(&ns.name) {
                            schema_options.push(ns.name.clone());
                        }
                    }
                }
            }
            if schema_options.is_empty() && !current_ns.is_empty() {
                schema_options.push(current_ns.clone());
            }
        }

        div()
            .id("ns-menu-popup")
            .min_w(px(220.0))
            .max_h(px(320.0))
            .bg(p.overlay)
            .border_1()
            .border_color(p.border_strong)
            .rounded(px(3.0))
            .p_1()
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.namespace_menu_open = false;
                cx.notify();
            }))
            .on_click(|_, _, cx| cx.stop_propagation())
            .overflow_y_scroll()
            .when(!db_options.is_empty(), |el| {
                el.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.fg_muted)
                        .child("DATABASE"),
                )
                .children(db_options.into_iter().map(|db| {
                    let is_curr = db == current_db;
                    let db_click = db.clone();
                    div()
                        .id(ElementId::Name(format!("db-opt-{db}").into()))
                        .px_2()
                        .py(px(5.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(if is_curr {
                            p.selected
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .hover(|s| s.bg(p.selected))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(12.0))
                        .text_color(p.fg_primary)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.switch_tab_database(conn_id, db_click.clone(), cx);
                        }))
                        .child(db)
                        .when(is_curr, |el| {
                            el.child(
                                Icon::new(IconName::Check)
                                    .size(px(12.0))
                                    .text_color(p.accent),
                            )
                        })
                }))
            })
            .when(!schema_options.is_empty(), |el| {
                el.child(div().h(px(1.0)).my_1().bg(p.border_subtle))
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_muted)
                            .child("SCHEMA"),
                    )
                    .children(schema_options.into_iter().map(|ns| {
                        let is_curr = ns == current_ns;
                        let ns_click = ns.clone();
                        div()
                            .id(ElementId::Name(format!("ns-opt-{ns}").into()))
                            .px_2()
                            .py(px(5.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(if is_curr {
                                p.selected
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            })
                            .hover(|s| s.bg(p.selected))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(12.0))
                            .text_color(p.fg_primary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_active_namespace(conn_id, ns_click.clone(), cx);
                            }))
                            .child(ns)
                            .when(is_curr, |el| {
                                el.child(
                                    Icon::new(IconName::Check)
                                        .size(px(12.0))
                                        .text_color(p.accent),
                                )
                            })
                    }))
            })
            .into_any_element()
    }

    fn render_save_query_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let Some((tab_idx, close_after_save)) = self.save_dialog_tab else {
            return div().into_any_element();
        };

        div()
            .id("save-query-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.5))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, window, cx| {
                this.save_dialog_tab = None;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("save-query-dialog")
                    .w(px(400.0))
                    .max_w(relative(0.92))
                    .bg(p.overlay)
                    .border_1()
                    .border_color(p.border_strong)
                    .rounded(px(3.0))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_primary)
                                    .child("Save Query"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(p.fg_muted)
                                    .child("Saved to local Saved Queries library."),
                            ),
                    )
                    .child(Input::new(&self.save_name_input).small())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                Button::new("save-dlg-to-file")
                                    .ghost()
                                    .small()
                                    .label("Save to .sql File...")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.save_dialog_tab = None;
                                        this.save_sql_file_as(tab_idx, close_after_save, window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("save-dlg-cancel")
                                            .ghost()
                                            .small()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.save_dialog_tab = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("save-dlg-confirm")
                                            .focusable()
                                            .h(px(28.0))
                                            .px(px(12.0))
                                            .rounded(px(4.0))
                                            .bg(p.accent)
                                            .hover(|s| s.bg(p.accent.opacity(0.9)))
                                            .active(|s| s.bg(p.accent.opacity(0.8)))
                                            .focus(|s| s.border_1().border_color(p.fg_primary))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.fg_inverse)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let name =
                                                    this.save_name_input.read(cx).value().to_string();
                                                this.commit_save_query(
                                                    tab_idx,
                                                    None,
                                                    name,
                                                    close_after_save,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(if close_after_save {
                                                "Save & Close"
                                            } else {
                                                "Save"
                                            }),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_close_confirm_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let Some(tab_idx) = self.pending_close_tab else {
            return div().into_any_element();
        };
        let title = self
            .tabs
            .get(tab_idx)
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Query".into());

        div()
            .id("close-confirm-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.5))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, window, cx| {
                this.pending_close_tab = None;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("close-confirm-dialog")
                    .w(px(400.0))
                    .max_w(relative(0.92))
                    .bg(p.overlay)
                    .border_1()
                    .border_color(p.border_strong)
                    .rounded(px(3.0))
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
                                    .text_color(p.fg_primary)
                                    .child(format!("Unsaved changes in '{title}'")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.fg_secondary)
                                    .child("Save this query to Saved Queries before closing the tab?"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                Button::new("close-dlg-discard")
                                    .ghost()
                                    .small()
                                    .label("Discard")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.force_close_tab(tab_idx, window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("close-dlg-cancel")
                                            .ghost()
                                            .small()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.pending_close_tab = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("close-dlg-save")
                                            .focusable()
                                            .h(px(28.0))
                                            .px(px(12.0))
                                            .rounded(px(4.0))
                                            .bg(p.accent)
                                            .hover(|s| s.bg(p.accent.opacity(0.9)))
                                            .active(|s| s.bg(p.accent.opacity(0.8)))
                                            .focus(|s| s.border_1().border_color(p.fg_primary))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.fg_inverse)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.pending_close_tab = None;
                                                this.open_save_dialog(tab_idx, true, window, cx);
                                            }))
                                            .child("Save & Close"),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_destructive_confirm_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some((_, warnings)) = self.pending_destructive_exec.as_ref() else {
            return div().into_any_element();
        };
        let p = self.palette;
        let conn_name = self
            .active_tab_config()
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "current connection".to_string());
        let warnings = warnings.clone();

        div()
            .id("destructive-confirm-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, window, cx| {
                this.pending_destructive_exec = None;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("destructive-confirm-dialog")
                    .w(px(460.0))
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
                                    .text_color(p.warning)
                                    .child("Confirm destructive statement"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.fg_secondary)
                                    .child(format!("Target connection: {conn_name}")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .max_h(px(180.0))
                            .overflow_y_scrollbar()
                            .children(warnings.into_iter().enumerate().map(|(i, w)| {
                                div()
                                    .id(("destructive-warn", i))
                                    .p_2()
                                    .bg(p.panel)
                                    .border_1()
                                    .border_color(p.border_subtle)
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.fg_primary)
                                            .child(w.summary),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(p.fg_muted)
                                            .truncate()
                                            .child(w.preview),
                                    )
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("destructive-dlg-cancel")
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pending_destructive_exec = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("destructive-dlg-confirm")
                                    .focusable()
                                    .h(px(28.0))
                                    .px(px(12.0))
                                    .bg(p.error)
                                    .hover(|s| s.bg(p.error.opacity(0.9)))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(gpui::white())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some((stmts, _)) =
                                            this.pending_destructive_exec.take()
                                        {
                                            this.restore_workspace_focus(window, cx);
                                            this.execute_script_confirmed(stmts, cx);
                                        }
                                    }))
                                    .child("Execute Anyway"),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_var_prompt_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.pending_var_prompt.is_none() || self.var_prompt_inputs.is_empty() {
            return div().into_any_element();
        }
        let p = self.palette;
        let inputs = self.var_prompt_inputs.clone();

        div()
            .id("var-prompt-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, window, cx| {
                this.pending_var_prompt = None;
                this.var_prompt_inputs.clear();
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("var-prompt-dialog")
                    .w(px(420.0))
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
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_primary)
                            .child("Query Parameters"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .max_h(px(240.0))
                            .overflow_y_scrollbar()
                            .children(inputs.into_iter().enumerate().map(|(i, (name, input))| {
                                div()
                                    .id(("var-prompt-row", i))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.fg_secondary)
                                            .child(name),
                                    )
                                    .child(Input::new(&input).small())
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("var-prompt-cancel")
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pending_var_prompt = None;
                                        this.var_prompt_inputs.clear();
                                        this.restore_workspace_focus(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("var-prompt-run")
                                    .focusable()
                                    .h(px(28.0))
                                    .px(px(12.0))
                                    .bg(p.accent)
                                    .hover(|s| s.bg(p.accent.opacity(0.9)))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(gpui::white())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let Some((stmts, _)) = this.pending_var_prompt.take() else {
                                            return;
                                        };
                                        let mut values = HashMap::new();
                                        for (name, input) in this.var_prompt_inputs.drain(..) {
                                            let val = input.read(cx).value().to_string();
                                            this.last_variable_values
                                                .insert(name.clone(), val.clone());
                                            values.insert(name, val);
                                        }
                                        let engine = this.active_engine();
                                        let substituted: Vec<String> = stmts
                                            .into_iter()
                                            .map(|s| {
                                                substitute_variables(&s, &values, engine)
                                                    .unwrap_or(s)
                                            })
                                            .collect();
                                        this.restore_workspace_focus(window, cx);
                                        this.execute_script_after_vars(substituted, cx);
                                    }))
                                    .child("Run"),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let active_live = self
            .active_connection_id
            .and_then(|id| self.live_connections.get(&id));
        let tx_state = active_live
            .and_then(|l| l.session_info.as_ref())
            .map(|i| i.transaction_state)
            .unwrap_or(TransactionState::Idle);
        let status = self
            .status_message
            .clone()
            .unwrap_or_else(|| "Ready".to_string());
        let cursor_pos = self
            .tabs
            .get(self.active_tab_idx)
            .map(|t| t.editor.read(cx).cursor_position());
        let cursor_text = cursor_pos
            .map(|pos| format!("Ln {}, Col {}", pos.line + 1, pos.character + 1))
            .unwrap_or_default();

        div()
            .h(px(24.0))
            .px_3()
            .bg(p.toolbar)
            .border_t_1()
            .border_color(p.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .text_size(px(11.0))
            // Primary left: connection state + active connection name
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(px(280.0))
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if active_live.is_some() {
                                p.success
                            } else {
                                p.fg_muted
                            })
                            .child(if active_live.is_some() { "●" } else { "○" }),
                    )
                    .when_some(active_live, |el, live| {
                        el.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.fg_primary)
                                .child(live.config.name.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(p.fg_muted)
                                .child(live.config.engine.display_name()),
                        )
                    })
                    .when(active_live.is_none(), |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_color(p.fg_muted)
                                .child("Not connected"),
                        )
                    }),
            )
            // Primary right: execution status (truncates cleanly) + active TX badge + cursor
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .truncate()
                            .text_right()
                            .text_color(p.fg_secondary)
                            .child(status),
                    )
                    .when(
                        active_live.is_some() && tx_state != TransactionState::Idle,
                        |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(3.0))
                                    .bg(if tx_state == TransactionState::FailedTransaction {
                                        p.error.opacity(0.16)
                                    } else {
                                        p.warning.opacity(0.16)
                                    })
                                    .text_color(
                                        if tx_state == TransactionState::FailedTransaction {
                                            p.error
                                        } else {
                                            p.warning
                                        },
                                    )
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(tx_state.label()),
                            )
                        },
                    )
                    .when(!cursor_text.is_empty(), |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_color(p.fg_muted)
                                .child(cursor_text),
                        )
                    }),
            )
    }
}

impl Render for DbmngWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((_, ref names)) = self.pending_var_prompt
            && self.var_prompt_inputs.is_empty()
        {
            for name in names {
                let default_val = self
                    .last_variable_values
                    .get(name)
                    .cloned()
                    .unwrap_or_default();
                let placeholder = format!("Value for {name}...");
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(default_val)
                });
                self.var_prompt_inputs.push((name.clone(), input));
            }
            if let Some((_, first)) = self.var_prompt_inputs.first() {
                let fh = first.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            }
        }
        let p = self.palette;

        window_border()
            .shadow_size(px(0.0))
            .resize_hit_size(px(4.0))
            .child(
            div()
                .key_context("DbmngWorkspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &RunStatement, _, cx| {
                this.run_statement_at_cursor(cx);
            }))
            .on_action(cx.listener(|this, _: &RunAll, _, cx| {
                this.run_all_statements(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectStatement, _, cx| {
                this.select_current_statement(cx);
            }))
            .on_action(cx.listener(|this, _: &FormatSql, window, cx| {
                this.format_active_sql(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ExplainStatement, _, cx| {
                this.explain_statement_at_cursor(false, cx);
            }))
            .on_action(cx.listener(|this, _: &CancelQuery, window, cx| {
                if this.save_dialog_tab.is_some() {
                    this.save_dialog_tab = None;
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else if this.pending_var_prompt.is_some() {
                    this.pending_var_prompt = None;
                    this.var_prompt_inputs.clear();
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else if this.pending_destructive_exec.is_some() {
                    this.pending_destructive_exec = None;
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else if this.pending_close_tab.is_some() {
                    this.pending_close_tab = None;
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else if this.tab_conn_menu_open {
                    this.tab_conn_menu_open = false;
                    cx.notify();
                } else if this.namespace_menu_open {
                    this.namespace_menu_open = false;
                    cx.notify();
                } else if this.export_menu_open {
                    this.export_menu_open = false;
                    cx.notify();
                } else if this.open_menu.is_some() {
                    this.open_menu = None;
                    cx.notify();
                } else if this.palette_open {
                    this.palette_open = false;
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else if this.connection_modal.is_some() {
                    this.connection_modal = None;
                    this._modal_sub = None;
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else {
                    this.cancel_active_query(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                let n = this.tabs.len() + 1;
                this.add_tab(format!("Query {n}"), String::new(), window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                // Close any open modal/overlay first; then close active query tab;
                // if only a single empty clean tab remains, close the app window.
                if this.save_dialog_tab.is_some() {
                    this.save_dialog_tab = None;
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else if this.pending_var_prompt.is_some() {
                    this.pending_var_prompt = None;
                    this.var_prompt_inputs.clear();
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else if this.pending_destructive_exec.is_some() {
                    this.pending_destructive_exec = None;
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else if this.pending_close_tab.is_some() {
                    this.pending_close_tab = None;
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else if this.connection_modal.is_some() {
                    this.connection_modal = None;
                    this._modal_sub = None;
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else if this.palette_open {
                    this.palette_open = false;
                    this.restore_workspace_focus(window, cx);
                    cx.notify();
                } else if this.tabs.len() <= 1
                    && this
                        .tabs
                        .first()
                        .map(|t| {
                            !t.dirty
                                && (t.editor.read(cx).text().len() == 0
                                    || (t.editor.read(cx).text().len() <= LARGE_SQL_THRESHOLD
                                        && t.editor.read(cx).value().trim().is_empty()))
                        })
                        .unwrap_or(true)
                {
                    window.remove_window();
                } else {
                    let idx = this.active_tab_idx;
                    this.close_tab(idx, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
                this.reopen_closed_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSqlFile, window, cx| {
                this.open_sql_file(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveQueryAction, window, cx| {
                this.save_current_query(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveSqlFileAs, window, cx| {
                let idx = this.active_tab_idx;
                this.save_sql_file_as(idx, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleTheme, window, cx| {
                this.toggle_theme(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewConnection, window, cx| {
                this.open_connection_modal(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_open = !this.sidebar_open;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleResults, _, cx| {
                this.results_open = !this.results_open;
                this.persist_workspace_state(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                this.open_command_palette(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyGridCell, _, cx| {
                this.copy_selected_cell(cx);
            }))
            .on_action(cx.listener(|this, _: &CopyGridRow, _, cx| {
                this.copy_selected_row(cx);
            }))
            .on_action(cx.listener(|_, _: &QuitApp, _, cx| {
                cx.quit();
            }))
            .relative()
            .size_full()
            .bg(p.canvas)
            .text_color(p.fg_primary)
            .flex()
            .flex_col()
            .child(self.render_titlebar(cx))
            // Graphite Flat v0.4.0: continuous edge-to-edge square panels with 1px separators
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_activity_bar(cx))
                    .child(div().flex_1().min_w_0().h_full().child({
                        let render_work = |this: &Self, cx: &mut Context<Self>| {
                            if let Some(er) = &this.er_diagram {
                                div()
                                    .size_full()
                                    .overflow_hidden()
                                    .bg(p.editor)
                                    .child(er.clone())
                                    .into_any_element()
                            } else if this.results_open {
                                v_resizable("editor-result-v-split")
                                    .child(
                                        resizable_panel()
                                            .size(px(340.0))
                                            .size_range(px(140.0)..px(900.0))
                                            .child(
                                                div()
                                                    .size_full()
                                                    .overflow_hidden()
                                                    .bg(p.editor)
                                                    .child(this.render_editor_panel(cx)),
                                            ),
                                    )
                                    .child(
                                        resizable_panel()
                                            .size_range(px(140.0)..px(900.0))
                                            .child(
                                                div()
                                                    .size_full()
                                                    .overflow_hidden()
                                                    .bg(p.grid_bg)
                                                    .child(this.render_results_panel(cx)),
                                            ),
                                    )
                                    .into_any_element()
                            } else {
                                div()
                                    .size_full()
                                    .overflow_hidden()
                                    .bg(p.editor)
                                    .child(this.render_editor_panel(cx))
                                    .into_any_element()
                            }
                        };

                        if self.sidebar_open {
                            h_resizable("main-h-split")
                                .child(
                                    resizable_panel()
                                        .size(px(260.0))
                                        .size_range(px(180.0)..px(460.0))
                                        .child(
                                            div()
                                                .size_full()
                                                .child(self.render_sidebar(cx)),
                                        ),
                                )
                                .child(
                                    resizable_panel().child(
                                        div()
                                            .size_full()
                                            .child(render_work(self, cx)),
                                    ),
                                )
                                .into_any_element()
                        } else {
                            render_work(self, cx).into_any_element()
                        }
                    })),
            )
            .child(self.render_status_bar(cx))
            .when(self.palette_open, |el| el.child(self.render_command_palette(cx)))
            .when(self.save_dialog_tab.is_some(), |el| {
                el.child(self.render_save_query_modal(cx))
            })
            .when(self.pending_close_tab.is_some(), |el| {
                el.child(self.render_close_confirm_modal(cx))
            })
            .when(self.pending_destructive_exec.is_some(), |el| {
                el.child(self.render_destructive_confirm_modal(cx))
            })
            .when(self.pending_var_prompt.is_some(), |el| {
                el.child(self.render_var_prompt_modal(cx))
            })
            .when_some(self.connection_modal.clone(), |el, modal| el.child(modal)),
        )
    }
}

pub fn bind_workspace_keys(cx: &mut App) {
    // Bind globally (`None`) AND inside `Input` / `Editor` / `DataTable` so workspace
    // shortcuts (e.g. `ctrl-k`, `cmd-k`, `ctrl-enter`, `cmd-enter`) win even when focus
    // is inside the SQL editor (where `Editor` otherwise intercepts `ctrl-k` / `ctrl-enter`).
    for context in [None, Some("Input"), Some("Editor"), Some("DataTable")] {
        cx.bind_keys([
            KeyBinding::new("ctrl-enter", RunStatement, context),
            KeyBinding::new("cmd-enter", RunStatement, context),
            KeyBinding::new("ctrl-shift-enter", RunAll, context),
            KeyBinding::new("cmd-shift-enter", RunAll, context),
            KeyBinding::new("ctrl-shift-l", SelectStatement, context),
            KeyBinding::new("cmd-shift-l", SelectStatement, context),
            KeyBinding::new("ctrl-shift-f", FormatSql, context),
            KeyBinding::new("cmd-shift-f", FormatSql, context),
            KeyBinding::new("ctrl-shift-e", ExplainStatement, context),
            KeyBinding::new("cmd-shift-e", ExplainStatement, context),
            KeyBinding::new("ctrl-t", NewTab, context),
            KeyBinding::new("cmd-t", NewTab, context),
            KeyBinding::new("ctrl-w", CloseTab, context),
            KeyBinding::new("cmd-w", CloseTab, context),
            KeyBinding::new("ctrl-shift-t", ReopenClosedTab, context),
            KeyBinding::new("cmd-shift-t", ReopenClosedTab, context),
            KeyBinding::new("ctrl-o", OpenSqlFile, context),
            KeyBinding::new("cmd-o", OpenSqlFile, context),
            KeyBinding::new("ctrl-s", SaveQueryAction, context),
            KeyBinding::new("cmd-s", SaveQueryAction, context),
            KeyBinding::new("ctrl-shift-s", SaveSqlFileAs, context),
            KeyBinding::new("cmd-shift-s", SaveSqlFileAs, context),
            KeyBinding::new("ctrl-n", NewConnection, context),
            KeyBinding::new("cmd-n", NewConnection, context),
            KeyBinding::new("ctrl-b", ToggleSidebar, context),
            KeyBinding::new("cmd-b", ToggleSidebar, context),
            KeyBinding::new("ctrl-j", ToggleResults, context),
            KeyBinding::new("cmd-j", ToggleResults, context),
            KeyBinding::new("ctrl-k", OpenCommandPalette, context),
            KeyBinding::new("cmd-k", OpenCommandPalette, context),
            KeyBinding::new("ctrl-shift-p", OpenCommandPalette, context),
            KeyBinding::new("cmd-shift-p", OpenCommandPalette, context),
            KeyBinding::new("cmd-q", QuitApp, context),
        ]);
    }
    cx.bind_keys([
        KeyBinding::new("escape", CancelQuery, None),
        KeyBinding::new("ctrl-c", CopyGridCell, Some("DataTable")),
        KeyBinding::new("cmd-c", CopyGridCell, Some("DataTable")),
        KeyBinding::new("ctrl-shift-c", CopyGridRow, Some("DataTable")),
        KeyBinding::new("cmd-shift-c", CopyGridRow, Some("DataTable")),
    ]);
}

/// Register the native OS application menu bar (populates the macOS system menu bar).
pub fn register_app_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("dbmng").items([
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Quit dbmng", QuitApp),
        ]),
        Menu::new("File").items([
            MenuItem::action("New SQL Console", NewTab),
            MenuItem::action("Open SQL File...", OpenSqlFile),
            MenuItem::action("Save", SaveQueryAction),
            MenuItem::action("Save As SQL File...", SaveSqlFileAs),
            MenuItem::separator(),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::action("Reopen Closed Tab", ReopenClosedTab),
        ]),
        Menu::new("View").items([
            MenuItem::action("Toggle Database Explorer", ToggleSidebar),
            MenuItem::action("Toggle Results Panel", ToggleResults),
            MenuItem::action("Command Palette", OpenCommandPalette),
            MenuItem::separator(),
            MenuItem::action("Toggle Dark / Light Theme", ToggleTheme),
        ]),
        Menu::new("Database").items([MenuItem::action("New Connection...", NewConnection)]),
        Menu::new("Query").items([
            MenuItem::action("Run Statement at Cursor", RunStatement),
            MenuItem::action("Run All Statements", RunAll),
            MenuItem::action("Explain Statement", ExplainStatement),
            MenuItem::action("Select Current Statement", SelectStatement),
            MenuItem::action("Format SQL", FormatSql),
            MenuItem::separator(),
            MenuItem::action("Cancel Running Query", CancelQuery),
        ]),
    ]);
}
