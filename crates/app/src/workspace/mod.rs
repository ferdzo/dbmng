mod catalog;
mod catalog_actions;
mod catalog_inspect;
mod connection_actions;
mod connection_switch;
mod connections;
mod execution;
mod execution_script;
mod grid_edit;
mod keys;
mod palette;
mod palette_render;
mod render_chrome;
mod render_editor;
mod render_editor_bars;
mod render_editor_toolbar;
mod render_inspector;
mod render_inspector_keys;
mod render_inspector_tabs;
mod render_menus;
mod render_messages;
mod render_modals;
mod render_modals_exec;
mod render_results;
mod render_results_header;
mod render_root;
mod render_sidebar;
mod render_titlebar;
mod render_tree;
mod render_tree_dbs;
mod render_tree_tables;
mod results;
mod schema_diff;
mod state;
mod tabs;
mod tabs_files;
mod value_viewer;

pub use keys::{bind_workspace_keys, register_app_menus};
use state::*;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use dbmng_database::{ConnectionConfig, DatabaseEngine, MutexExt};
use dbmng_sql_engine::DestructiveWarning;
use dbmng_storage::{AppPreferences, CredentialStore, LocalStore, QueryHistoryEntry, SavedQuery};
use gpui_kit::component::input::{EditorState, InputEvent, InputState};
use gpui_kit::*;
use uuid::Uuid;

use crate::completion::CompletionState;
use crate::connection_modal::ConnectionModal;
use crate::er_diagram::ErDiagramView;
use crate::runtime::AppRuntime;
use crate::theme::{GraphitePalette, apply_graphite_theme};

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
    schema_diff_modal: Option<schema_diff::SchemaDiffModalState>,
    er_diagram: Option<Entity<ErDiagramView>>,
    /// `(tab_id, close_after_save)` when the Save Query dialog is open.
    save_dialog_tab: Option<(Uuid, bool)>,
    save_name_input: Entity<InputState>,
    /// Tab ID awaiting dirty-close confirmation.
    pending_close_tab: Option<Uuid>,
    pending_destructive_exec: Option<(Uuid, Vec<String>, Vec<DestructiveWarning>)>,
    pending_staged_review: Option<grid_edit::StagedReviewState>,
    pending_var_prompt: Option<(Uuid, Vec<String>, Vec<String>)>,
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
        let mut load_warnings: Vec<&'static str> = Vec::new();
        let (connections, preferences, ws_state, saved_queries, query_history) = {
            let guard = store.lock_ignore_poison();
            let conns = guard.list_connections().unwrap_or_else(|e| {
                tracing::warn!("failed to load connections: {e}");
                load_warnings.push("connections");
                Vec::new()
            });
            let prefs = guard.load_preferences().unwrap_or_else(|e| {
                tracing::warn!("failed to load preferences: {e}");
                load_warnings.push("preferences");
                Default::default()
            });
            let ws = guard.load_workspace_state().unwrap_or_else(|e| {
                tracing::warn!("failed to load workspace state: {e}");
                load_warnings.push("workspace state");
                Default::default()
            });
            let saved = guard.list_saved_queries().unwrap_or_else(|e| {
                tracing::warn!("failed to load saved queries: {e}");
                load_warnings.push("saved queries");
                Vec::new()
            });
            let hist = guard.list_history(100).unwrap_or_else(|e| {
                tracing::warn!("failed to load query history: {e}");
                load_warnings.push("query history");
                Vec::new()
            });
            (conns, prefs, ws, saved, hist)
        };
        let initial_status = if load_warnings.is_empty() {
            "Ready".to_string()
        } else {
            format!("Failed to load: {}", load_warnings.join(", "))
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
        let sub_palette_input = cx.subscribe_in(
            &palette_input,
            window,
            |this, input, event, window, cx| match event {
                InputEvent::Change => {
                    this.palette_query = input.read(cx).value().to_string();
                    this.palette_selected_idx = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    let entries = this.palette_entries();
                    let selected = if entries.is_empty() {
                        None
                    } else {
                        entries.get(this.palette_selected_idx.min(entries.len() - 1))
                    };
                    if let Some(entry) = selected {
                        let action = entry.action.clone();
                        this.run_palette_action(action, window, cx);
                    } else {
                        this.palette_open = false;
                        this.restore_workspace_focus(window, cx);
                        cx.notify();
                    }
                }
                _ => {}
            },
        );

        let save_name_input = cx.new(|cx| InputState::new(window, cx).placeholder("Query name..."));
        let value_viewer_editor = cx.new(|cx| {
            EditorState::new(window, cx).soft_wrap(true).default_value(
                "Select or double-click any cell in the result grid to inspect its full value.",
            )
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
            schema_diff_modal: None,
            er_diagram: None,
            save_dialog_tab: None,
            save_name_input,
            pending_close_tab: None,
            pending_destructive_exec: None,
            pending_staged_review: None,
            pending_var_prompt: None,
            var_prompt_inputs: Vec::new(),
            last_variable_values: HashMap::new(),
            status_message: Some(initial_status),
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
}
