use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use dbmng_database::{
    CatalogCache, ConnectionConfig, ConnectionCredentials, DatabaseEngine, DatabaseSession,
    NamespaceModel, QueryCanceller, QueryEvent, QueryOptions, SessionInfo, TableKind,
    TransactionState,
};
use dbmng_result_engine::{
    build_table_browse_query, format_cell, ExecutionStatus, ResultBuffer, SortDirection,
};
use dbmng_sql_engine::{
    diagnose, quote_qualified, split_statements, statement_at_cursor, SqlDiagnostic,
};
use dbmng_storage::{
    AppPreferences, CredentialStore, LocalStore, PersistedTab, QueryHistoryEntry, SavedQuery,
    ThemePreference, WorkspaceState,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{
    default_context_menu, Editor, EditorState, Input, InputEvent, InputState, Redo, Undo,
};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{
    h_resizable, resizable_panel, v_resizable, window_border, Icon, Sizable, TitleBar,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use uuid::Uuid;

use crate::completion::{CompletionState, SqlCompletionProvider};
use crate::connection_modal::{ConnectionModal, ConnectionModalEvent};
use crate::runtime::AppRuntime;
use crate::theme::{apply_graphite_theme, GraphitePalette};

gpui_kit::actions!(
    dbmng,
    [
        RunStatement,
        RunAll,
        CancelQuery,
        NewTab,
        CloseTab,
        ReopenClosedTab,
        SaveQueryAction,
        ToggleTheme,
        NewConnection,
        ToggleSidebar,
        ToggleResults,
        OpenCommandPalette,
    ]
);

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
        namespace: String,
        table: String,
    },
    OpenSavedQuery {
        name: String,
        sql: String,
    },
    NewTab,
    NewConnection,
    RefreshCatalog,
    ToggleTheme,
    ToggleSidebar,
    ExportCsv,
}

#[derive(Debug, Clone)]
struct PaletteEntry {
    label: String,
    detail: String,
    badge: &'static str,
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

struct QueryTab {
    id: Uuid,
    title: String,
    editor: Entity<EditorState>,
    dirty: bool,
    result: ResultBuffer,
    results_tab: ResultsViewTab,
    diagnostics: Vec<SqlDiagnostic>,
    canceller: Option<Arc<dyn QueryCanceller>>,
    selected_row: Option<usize>,
    selected_col: Option<usize>,
    filter_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

struct LiveConnection {
    config: ConnectionConfig,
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
    closed_tabs: Vec<ClosedTabSnapshot>,
    sidebar_filter_input: Entity<InputState>,
    sidebar_filter: String,
    expanded_connections: HashSet<Uuid>,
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

    // Tabs & SQL intelligence
    tabs: Vec<QueryTab>,
    active_tab_idx: usize,
    completion_state: CompletionState,

    // Modal & transient status
    connection_modal: Option<Entity<ConnectionModal>>,
    status_message: Option<String>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
    _modal_sub: Option<Subscription>,
}

impl DbmngWorkspace {
    pub fn new(
        runtime: Arc<AppRuntime>,
        store: Arc<Mutex<LocalStore>>,
        credentials: Arc<CredentialStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (mut connections, preferences, ws_state, saved_queries, query_history) = {
            let guard = store.lock().unwrap();
            let conns = guard.list_connections().unwrap_or_default();
            let prefs = guard.load_preferences().unwrap_or_default();
            let ws = guard.load_workspace_state().unwrap_or_default();
            let saved = guard.list_saved_queries().unwrap_or_default();
            let hist = guard.list_history(100).unwrap_or_default();
            (conns, prefs, ws, saved, hist)
        };

        // Seed default Docker dev connections on first launch
        if connections.is_empty() {
            let pg = ConnectionConfig::new(
                "Local PostgreSQL",
                DatabaseEngine::Postgres,
                "127.0.0.1",
                15432,
                "dbmng",
                Some("dbmng_dev".into()),
            );
            let my = ConnectionConfig::new(
                "Local MySQL",
                DatabaseEngine::MySql,
                "127.0.0.1",
                13306,
                "dbmng",
                Some("dbmng_dev".into()),
            );
            if let Ok(guard) = store.lock() {
                let _ = guard.save_connection(&pg);
                let _ = guard.save_connection(&my);
            }
            let _ = credentials.set_password(&pg.credential_key(), "dbmng_dev_password");
            let _ = credentials.set_password(&my.credential_key(), "dbmng_dev_password");
            connections.push(pg);
            connections.push(my);
        }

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
        let sub_palette_input = cx.subscribe(&palette_input, |this, input, event, cx| match event {
            InputEvent::Change => {
                this.palette_query = input.read(cx).value().to_string();
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                this.palette_open = false;
                cx.notify();
            }
            _ => {}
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
            results_open: true,
            open_menu: None,
            closed_tabs: Vec::new(),
            sidebar_filter_input,
            sidebar_filter: String::new(),
            expanded_connections: HashSet::new(),
            expanded_dbs: HashSet::new(),
            expanded_namespaces: HashSet::new(),
            expanded_tables: HashSet::new(),
            selected_tree_key: None,
            saved_queries,
            query_history,
            palette_open: false,
            palette_input,
            palette_query: String::new(),
            tabs: Vec::new(),
            active_tab_idx: 0,
            completion_state,
            connection_modal: None,
            status_message: Some("Ready".into()),
            focus_handle,
            _subscriptions: vec![sub_sidebar_filter, sub_palette_input],
            _modal_sub: None,
        };

        if ws_state.tabs.is_empty() {
            workspace.add_tab(
                "Query 1".into(),
                "-- Press Ctrl+Enter to execute the statement at cursor\nSELECT * FROM users LIMIT 50;\n"
                    .into(),
                window,
                cx,
            );
        } else {
            for t in ws_state.tabs {
                workspace.add_tab(t.title, t.sql, window, cx);
            }
            workspace.active_tab_idx = ws_state
                .active_tab_index
                .min(workspace.tabs.len().saturating_sub(1));
        }

        workspace
    }

    fn active_engine(&self) -> DatabaseEngine {
        if let Some(id) = self.active_connection_id {
            if let Some(live) = self.live_connections.get(&id) {
                return live.config.engine;
            }
            if let Some(cfg) = self.connections.iter().find(|c| c.id == id) {
                return cfg.engine;
            }
        }
        DatabaseEngine::Postgres
    }

    fn sync_completion_state(&self) {
        let engine = self.active_engine();
        let catalog = self
            .active_connection_id
            .and_then(|id| self.live_connections.get(&id))
            .map(|live| live.catalog.clone());
        self.completion_state.update(engine, catalog);
    }

    fn persist_workspace_state(&self, cx: &App) {
        let tabs: Vec<PersistedTab> = self
            .tabs
            .iter()
            .map(|t| PersistedTab {
                title: t.title.clone(),
                sql: t.editor.read(cx).value().to_string(),
                connection_id: self.active_connection_id,
            })
            .collect();
        let state = WorkspaceState {
            active_connection_id: self.active_connection_id,
            active_tab_index: self.active_tab_idx,
            tabs,
            sidebar_width: None,
            editor_height_ratio: None,
        };
        if let Ok(guard) = self.store.lock() {
            let _ = guard.save_workspace_state(&state);
        }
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

        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("sql")
                .default_value(initial_sql.clone());
            state.lsp_mut().completion_provider = Some(completion_provider);
            state
        });

        let filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter fetched results..."));

        let sub_editor = cx.subscribe(&editor, move |this, editor, event, cx| {
            if matches!(event, InputEvent::Change) {
                let sql = editor.read(cx).value().to_string();
                let engine = this.active_engine();
                let diags = diagnose(&sql, engine);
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
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.result.set_filter(text);
                    tab.selected_row = None;
                }
                cx.notify();
            }
        });

        let diags = diagnose(&initial_sql, self.active_engine());
        self.tabs.push(QueryTab {
            id: tab_id,
            title,
            editor,
            dirty: false,
            result: ResultBuffer::new(
                self.preferences.max_buffered_rows,
                self.preferences.page_size,
            ),
            results_tab: ResultsViewTab::Result,
            diagnostics: diags,
            canceller: None,
            selected_row: None,
            selected_col: None,
            filter_input,
            _subscriptions: vec![sub_editor, sub_filter],
        });
        self.active_tab_idx = self.tabs.len() - 1;
        cx.notify();
    }

    fn close_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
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
        if self.tabs.len() <= 1 {
            if let Some(tab) = self.tabs.first_mut() {
                tab.editor.update(cx, |e, cx| e.set_value("", window, cx));
                tab.dirty = false;
                tab.result = ResultBuffer::new(
                    self.preferences.max_buffered_rows,
                    self.preferences.page_size,
                );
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
            (cfg, pwd)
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

        let sub = cx.subscribe(&modal, |this, _, event, cx| match event {
            ConnectionModalEvent::Saved {
                config,
                password,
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
                if let Some(pos) = this.connections.iter().position(|c| c.id == config.id) {
                    this.connections[pos] = config.clone();
                } else {
                    this.connections.push(config.clone());
                }
                let conn_id = config.id;
                let connect_now = *connect_immediately;
                this.status_message = Some(format!("Saved connection '{}'", config.name));
                this.connection_modal = None;
                this._modal_sub = None;
                if connect_now {
                    this.connect_or_activate(conn_id, cx);
                }
                cx.notify();
            }
            ConnectionModalEvent::Cancelled => {
                this.connection_modal = None;
                this._modal_sub = None;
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
        let creds = ConnectionCredentials { password: pwd };

        self.connecting_id = Some(id);
        self.status_message = Some(format!("Connecting to {}...", cfg.name));
        cx.notify();

        let rx = self.runtime.spawn_connect(cfg.clone(), creds);
        let rt = Arc::clone(&self.runtime);

        cx.spawn(async move |this, cx| {
            let connect_res = rx.await;
            match connect_res {
                Ok(Ok(session)) => {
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

                        ws.live_connections.insert(
                            id,
                            LiveConnection {
                                config: cfg.clone(),
                                session: Arc::clone(&session),
                                session_info,
                                catalog,
                            },
                        );
                        ws.active_connection_id = Some(id);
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

    fn disconnect_connection(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(live) = self.live_connections.remove(&id) {
            let session = live.session;
            self.runtime.rt.spawn(async move {
                let _ = session.close().await;
            });
            self.status_message = Some(format!("Disconnected from {}", live.config.name));
        }
        self.expanded_connections.remove(&id);
        self.expanded_dbs.retain(|(cid, _)| *cid != id);
        self.expanded_namespaces.retain(|(cid, _, _)| *cid != id);
        self.expanded_tables.retain(|(cid, _, _, _)| *cid != id);
        self.sync_completion_state();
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

    fn toggle_expand_database(&mut self, conn_id: Uuid, db_name: String, cx: &mut Context<Self>) {
        self.active_connection_id = Some(conn_id);
        self.selected_tree_key = Some(format!("db:{conn_id}:{db_name}"));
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

    fn browse_table(
        &mut self,
        conn_id: Uuid,
        namespace: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_connection_id = Some(conn_id);
        let engine = self.active_engine();
        let sql = build_table_browse_query(
            engine,
            Some(&namespace),
            &table,
            self.preferences.page_size,
            0,
            None,
            None,
        );
        self.add_tab(table, sql.clone(), window, cx);
        self.execute_sql(sql, cx);
    }

    fn open_select_template(
        &mut self,
        conn_id: Uuid,
        namespace: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_connection_id = Some(conn_id);
        let engine = self.active_engine();
        let qualified = quote_qualified(engine, Some(&namespace), &table);
        let sql = format!("SELECT *\nFROM {qualified}\nLIMIT 100;\n");
        self.add_tab(format!("{table}.sql"), sql, window, cx);
    }

    fn count_table_rows(
        &mut self,
        conn_id: Uuid,
        namespace: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_connection_id = Some(conn_id);
        let engine = self.active_engine();
        let qualified = quote_qualified(engine, Some(&namespace), &table);
        let sql = format!("SELECT COUNT(*) AS row_count FROM {qualified};");
        self.add_tab(format!("count_{table}"), sql.clone(), window, cx);
        self.execute_sql(sql, cx);
    }

    fn run_statement_at_cursor(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let full_sql = tab.editor.read(cx).value().to_string();
        let cursor = tab.editor.read(cx).cursor();
        let engine = self.active_engine();

        let sql = statement_at_cursor(&full_sql, cursor, engine)
            .map(|s| s.sql)
            .unwrap_or_else(|| full_sql.trim().to_string());

        if sql.is_empty() {
            self.status_message = Some("Nothing to execute.".into());
            cx.notify();
            return;
        }
        self.execute_sql(sql, cx);
    }

    fn run_all_statements(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let full_sql = tab.editor.read(cx).value().to_string();
        let engine = self.active_engine();
        let stmts = split_statements(&full_sql, engine);
        let sql = if stmts.len() == 1 {
            stmts[0].sql.clone()
        } else {
            full_sql.trim().to_string()
        };
        if sql.is_empty() {
            return;
        }
        self.execute_sql(sql, cx);
    }

    fn execute_sql(&mut self, sql: String, cx: &mut Context<Self>) {
        let Some(conn_id) = self.active_connection_id else {
            self.status_message = Some("Not connected — click a connection in the sidebar.".into());
            cx.notify();
            return;
        };
        let Some(live) = self.live_connections.get(&conn_id) else {
            self.status_message = Some("Connection is not active — click to connect.".into());
            cx.notify();
            return;
        };

        let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        tab.result.begin_execution();
        tab.results_tab = ResultsViewTab::Result;
        tab.selected_row = None;
        tab.selected_col = None;
        self.results_open = true;
        self.status_message = Some("Executing query...".into());
        cx.notify();

        let session = Arc::clone(&live.session);
        let rt = Arc::clone(&self.runtime);
        let store = Arc::clone(&self.store);
        let max_rows = Some(self.preferences.max_buffered_rows);

        cx.spawn(async move |this, cx| {
            let (handle_tx, handle_rx) = tokio::sync::oneshot::channel();
            let sql_exec = sql.clone();
            let sess_exec = Arc::clone(&session);
            rt.rt.spawn(async move {
                let opts = QueryOptions {
                    channel_capacity: 32,
                    batch_size: 256,
                    max_rows,
                };
                let res = sess_exec.execute_query(&sql_exec, opts).await;
                let _ = handle_tx.send(res);
            });

            let handle = match handle_rx.await {
                Ok(Ok(h)) => h,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |ws, cx| {
                        if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.result.consume_event(QueryEvent::Error(e.clone()));
                            tab.results_tab = ResultsViewTab::Messages;
                        }
                        ws.status_message = Some(format!("Query error: {e}"));
                        cx.notify();
                    });
                    return;
                }
                Err(_) => return,
            };

            let mut events = handle.events;
            let canceller = handle.canceller;
            let _ = this.update(cx, |ws, cx| {
                if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.canceller = canceller.clone();
                }
                cx.notify();
            });

            while let Some(ev) = events.recv().await {
                let mut finished_meta: Option<(bool, u64, Option<usize>, Option<String>)> = None;
                match &ev {
                    QueryEvent::Complete {
                        total_rows_streamed,
                        duration_ms,
                        ..
                    } => {
                        finished_meta =
                            Some((true, *duration_ms, Some(*total_rows_streamed), None));
                    }
                    QueryEvent::Error(e) => {
                        finished_meta = Some((false, 0, None, Some(e.to_string())));
                    }
                    _ => {}
                }

                let keep_going = this
                    .update(cx, |ws, cx| {
                        if let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == tab_id) {
                            let more = tab.result.consume_event(ev);
                            if !more {
                                tab.canceller = None;
                                if tab.result.status == ExecutionStatus::Failed
                                    || (tab.result.columns.is_empty()
                                        && tab.result.rows_affected.is_some())
                                {
                                    tab.results_tab = ResultsViewTab::Messages;
                                }
                                ws.status_message = match tab.result.status {
                                    ExecutionStatus::Completed => Some(format!(
                                        "{} rows · {} ms",
                                        tab.result.total_rows_seen, tab.result.duration_ms
                                    )),
                                    ExecutionStatus::Cancelled => Some("Query cancelled.".into()),
                                    ExecutionStatus::Failed => tab
                                        .result
                                        .error
                                        .as_ref()
                                        .map(|e| format!("Error: {e}")),
                                    _ => None,
                                };
                            }
                            cx.notify();
                            more
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);

                if let Some((ok, dur, rows, err_msg)) = finished_meta {
                    if let Ok(guard) = store.lock() {
                        let _ = guard.record_history(
                            Some(conn_id),
                            &sql,
                            dur,
                            rows,
                            ok,
                            err_msg.as_deref(),
                        );
                    }
                    let (info_tx, info_rx) = tokio::sync::oneshot::channel();
                    let sess_info = Arc::clone(&session);
                    rt.rt.spawn(async move {
                        let _ = info_tx.send(sess_info.session_info().await.ok());
                    });
                    let updated_info = info_rx.await.ok().flatten();
                    let _ = this.update(cx, |ws, cx| {
                        if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                            if let Some(info) = updated_info {
                                live.session_info = Some(info);
                            }
                        }
                        if let Ok(guard) = ws.store.lock() {
                            ws.query_history = guard.list_history(100).unwrap_or_default();
                        }
                        cx.notify();
                    });
                }

                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn cancel_active_query(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            if let Some(canceller) = tab.canceller.clone() {
                self.status_message = Some("Cancelling query...".into());
                cx.notify();
                self.runtime.rt.spawn(async move {
                    let _ = canceller.cancel().await;
                });
            }
        }
    }

    fn run_tx_command(&mut self, action: &'static str, cx: &mut Context<Self>) {
        let Some(conn_id) = self.active_connection_id else {
            return;
        };
        let Some(live) = self.live_connections.get(&conn_id) else {
            return;
        };
        let session = Arc::clone(&live.session);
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
                    if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                        if let Some(i) = info {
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

    fn save_current_query(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
            return;
        };
        let sql = tab.editor.read(cx).value().to_string();
        if sql.trim().is_empty() {
            return;
        }
        let title = tab.title.clone();
        tab.dirty = false;
        let saved = SavedQuery {
            id: Uuid::new_v4(),
            name: format!("{} ({})", title, Utc::now().format("%H:%M:%S")),
            connection_id: self.active_connection_id,
            sql,
            updated_at: Utc::now(),
        };
        if let Ok(guard) = self.store.lock() {
            let _ = guard.save_query(&saved);
            self.saved_queries = guard.list_saved_queries().unwrap_or_default();
        }
        self.status_message = Some(format!("Saved query '{}'", saved.name));
        cx.notify();
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preferences.theme = match self.preferences.theme {
            ThemePreference::Dark => ThemePreference::Light,
            ThemePreference::Light => ThemePreference::Dark,
        };
        self.palette = apply_graphite_theme(self.preferences.theme, Some(window), cx);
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
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            if let (Some(r), Some(c)) = (tab.selected_row, tab.selected_col) {
                self.copy_cell_at(r, c, cx);
            }
        }
    }

    fn copy_selected_row(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            if let Some(r) = tab.selected_row {
                self.copy_row_tsv_at(r, cx);
            }
        }
    }

    fn copy_cell_at(&mut self, visible_idx: usize, col_idx: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            if let Some(val) = tab
                .result
                .visible_row(visible_idx)
                .and_then(|r| r.get(col_idx))
            {
                self.copy_text(val.to_display_string(), "cell", cx);
            }
        }
    }

    fn copy_row_tsv_at(&mut self, visible_idx: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            if let Some(tsv) = tab.result.format_row_tsv(visible_idx) {
                self.copy_text(tsv, "row (TSV)", cx);
            }
        }
    }

    fn copy_row_json_at(&mut self, visible_idx: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            if let Some(json) = tab.result.format_row_json(visible_idx) {
                self.copy_text(json, "row (JSON)", cx);
            }
        }
    }

    fn filter_by_value(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab_idx) {
            tab.filter_input
                .update(cx, |input, cx| input.set_value(text.clone(), window, cx));
            tab.result.set_filter(text);
            tab.selected_row = None;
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

    fn export_csv(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        if tab.result.columns.is_empty() {
            self.status_message = Some("No result rows to export.".into());
            cx.notify();
            return;
        }
        let dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let filename = format!("dbmng_export_{}.csv", Utc::now().format("%Y%m%d_%H%M%S"));
        let path = dir.join(filename);
        match tab.result.export_csv_to_file(&path) {
            Ok(()) => {
                self.status_message = Some(format!("Exported CSV to {}", path.display()));
            }
            Err(e) => {
                self.status_message = Some(format!("CSV export failed: {e}"));
            }
        }
        cx.notify();
    }

    fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = !self.palette_open;
        if self.palette_open {
            self.palette_query.clear();
            self.palette_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            let focus = self.palette_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn palette_entries(&self) -> Vec<PaletteEntry> {
        let q = self.palette_query.trim().to_ascii_lowercase();
        let mut entries = Vec::new();

        for cfg in &self.connections {
            entries.push(PaletteEntry {
                label: cfg.name.clone(),
                detail: cfg.summary(),
                badge: "CONN",
                action: PaletteAction::Connect(cfg.id),
            });
        }

        for (&conn_id, live) in &self.live_connections {
            for tbl in live.catalog.all_tables() {
                entries.push(PaletteEntry {
                    label: format!("{}.{}", tbl.namespace, tbl.name),
                    detail: format!("{} · {}", live.config.name, tbl.kind.label()),
                    badge: "TABLE",
                    action: PaletteAction::BrowseTable {
                        conn_id,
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
                badge: "QUERY",
                action: PaletteAction::OpenSavedQuery {
                    name: sq.name.clone(),
                    sql: sq.sql.clone(),
                },
            });
        }

        entries.extend([
            PaletteEntry {
                label: "New Query Tab".into(),
                detail: "Ctrl+T".into(),
                badge: "CMD",
                action: PaletteAction::NewTab,
            },
            PaletteEntry {
                label: "New Database Connection".into(),
                detail: "Ctrl+N".into(),
                badge: "CMD",
                action: PaletteAction::NewConnection,
            },
            PaletteEntry {
                label: "Refresh Database Catalog".into(),
                detail: "Reload databases, schemas, and tables".into(),
                badge: "CMD",
                action: PaletteAction::RefreshCatalog,
            },
            PaletteEntry {
                label: "Toggle Dark / Light Theme".into(),
                detail: "Ctrl+Shift+T".into(),
                badge: "CMD",
                action: PaletteAction::ToggleTheme,
            },
            PaletteEntry {
                label: "Toggle Sidebar".into(),
                detail: "Ctrl+B".into(),
                badge: "CMD",
                action: PaletteAction::ToggleSidebar,
            },
            PaletteEntry {
                label: "Export Current Result to CSV".into(),
                detail: "Save fetched rows as CSV".into(),
                badge: "CMD",
                action: PaletteAction::ExportCsv,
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
        match action {
            PaletteAction::Connect(id) => self.connect_or_activate(id, cx),
            PaletteAction::BrowseTable {
                conn_id,
                namespace,
                table,
            } => self.browse_table(conn_id, namespace, table, window, cx),
            PaletteAction::OpenSavedQuery { name, sql } => self.add_tab(name, sql, window, cx),
            PaletteAction::NewTab => {
                let n = self.tabs.len() + 1;
                self.add_tab(format!("Query {n}"), String::new(), window, cx);
            }
            PaletteAction::NewConnection => self.open_connection_modal(None, window, cx),
            PaletteAction::RefreshCatalog => self.refresh_active_catalog(cx),
            PaletteAction::ToggleTheme => self.toggle_theme(window, cx),
            PaletteAction::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                cx.notify();
            }
            PaletteAction::ExportCsv => self.export_csv(cx),
        }
    }

    fn render_command_palette(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let entries = self.palette_entries();

        div()
            .id("command-palette-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.42))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(64.0))
            .on_click(cx.listener(|this, _, _, cx| {
                this.palette_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("command-palette-box")
                    .w(px(540.0))
                    .bg(p.overlay)
                    .border_1()
                    .border_color(p.border_strong)
                    .rounded(px(6.0))
                    .shadow_lg()
                    .overflow_hidden()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .p_2()
                            .border_b_1()
                            .border_color(p.border_default)
                            .child(Input::new(&self.palette_input)),
                    )
                    .child(
                        div()
                            .max_h(px(360.0))
                            .overflow_y_scrollbar()
                            .p_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .when(entries.is_empty(), |el| {
                                el.child(
                                    div()
                                        .p_3()
                                        .text_size(px(12.0))
                                        .text_color(p.fg_muted)
                                        .child("No matching connections, tables, or commands."),
                                )
                            })
                            .children(entries.into_iter().enumerate().map(|(idx, entry)| {
                                let act = entry.action.clone();
                                div()
                                    .id(ElementId::Name(format!("pal-{idx}").into()))
                                    .px_2()
                                    .py(px(6.0))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.selected))
                                    .active(|s| s.bg(p.pressed))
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
                                            .gap_2()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(3.0))
                                                    .bg(p.elevated)
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(p.accent)
                                                    .child(entry.badge),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .text_color(p.fg_primary)
                                                    .truncate()
                                                    .child(entry.label),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(p.fg_muted)
                                            .truncate()
                                            .child(entry.detail),
                                    )
                            })),
                    ),
            )
    }

    // --- Graphite v0.2.0 UI Rendering ---

    fn render_engine_mark(&self, engine: DatabaseEngine) -> impl IntoElement {
        let p = self.palette;
        let label = match engine {
            DatabaseEngine::Postgres => "PG",
            DatabaseEngine::MySql => "MY",
        };
        div()
            .w(px(16.0))
            .h(px(16.0))
            .rounded(px(3.0))
            .bg(p.elevated)
            .border_1()
            .border_color(p.border_strong)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .text_size(px(8.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.accent)
            .child(label)
    }

    fn render_titlebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let menu_btn = |id: &'static str, label: &'static str, menu: TopMenu| {
            let is_open = self.open_menu == Some(menu);
            div()
                .id(id)
                .px(px(7.0))
                .py(px(3.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .text_size(px(12.0))
                .bg(if is_open {
                    p.selected
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                })
                .text_color(if is_open { p.fg_primary } else { p.fg_secondary })
                .hover(|s| s.bg(p.hover).text_color(p.fg_primary))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_menu = if this.open_menu == Some(menu) {
                        None
                    } else {
                        Some(menu)
                    };
                    cx.notify();
                }))
                .child(label)
        };

        TitleBar::new().child(
            div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                // Left: App name + Menu bar
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.fg_primary)
                                .pr_2()
                                .child("dbmng"),
                        )
                        .child(menu_btn("menu-file", "File", TopMenu::File))
                        .child(menu_btn("menu-view", "View", TopMenu::View))
                        .child(menu_btn("menu-db", "Database", TopMenu::Database))
                        .child(menu_btn("menu-query", "Query", TopMenu::Query)),
                )
                // Center: Command palette trigger (per Graphite v0.2.0 reference)
                .child(
                    div()
                        .id("tb-command-trigger")
                        .w(px(280.0))
                        .h(px(24.0))
                        .px_3()
                        .rounded(px(4.0))
                        .bg(p.editor)
                        .border_1()
                        .border_color(p.border_default)
                        .hover(|s| s.border_color(p.border_strong).bg(p.hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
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
                                .child(Icon::new(IconName::Search).size(px(12.0)))
                                .child("Search anything..."),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(p.fg_muted)
                                .child("Ctrl K"),
                        ),
                )
                // Right: quick theme toggle (followed automatically by TitleBar's Min/Max/Close buttons)
                .child(
                    div().pr_2().child(
                        Button::new("tb-theme-toggle")
                            .ghost()
                            .xsmall()
                            .icon(if p.is_dark {
                                IconName::Sun
                            } else {
                                IconName::Moon
                            })
                            .tooltip("Toggle Dark / Light Theme")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_theme(window, cx);
                            })),
                    ),
                ),
        )
    }

    fn render_top_menu_dropdown(&self, menu: TopMenu, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let left_offset = match menu {
            TopMenu::File => 68.0,
            TopMenu::View => 104.0,
            TopMenu::Database => 148.0,
            TopMenu::Query => 216.0,
        };

        let item = |id: &'static str,
                    label: &'static str,
                    shortcut: &'static str,
                    action: Box<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>| {
            div()
                .id(id)
                .px_2()
                .py(px(6.0))
                .rounded(px(3.0))
                .cursor_pointer()
                .hover(|s| s.bg(p.selected))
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
                        "Ctrl+T",
                        Box::new(|ws, window, cx| {
                            let n = ws.tabs.len() + 1;
                            ws.add_tab(format!("Query {n}"), String::new(), window, cx);
                        }),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-save",
                        "Save Query",
                        "Ctrl+S",
                        Box::new(|ws, _, cx| ws.save_current_query(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-close-tab",
                        "Close Tab",
                        "Ctrl+W",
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
                        "Ctrl+Shift+T",
                        Box::new(|ws, window, cx| ws.reopen_closed_tab(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-close-all",
                        "Close All Tabs",
                        "",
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
                        "Ctrl+B",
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
                        "Ctrl+J",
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
                        "Ctrl+K",
                        Box::new(|ws, window, cx| ws.open_command_palette(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-theme",
                        "Toggle Dark / Light Theme",
                        "",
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
                        "Ctrl+N",
                        Box::new(|ws, window, cx| ws.open_connection_modal(None, window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-refresh-cat",
                        "Refresh Metadata",
                        "",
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
                        "Ctrl+Enter",
                        Box::new(|ws, _, cx| ws.run_statement_at_cursor(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-run-all",
                        "Run All Statements",
                        "Ctrl+Shift+Enter",
                        Box::new(|ws, _, cx| ws.run_all_statements(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-cancel",
                        "Cancel Running Query",
                        "Esc",
                        Box::new(|ws, _, cx| ws.cancel_active_query(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-export",
                        "Export Result to CSV",
                        "",
                        Box::new(|ws, _, cx| ws.export_csv(cx)),
                    )
                    .into_any_element(),
                );
            }
        }

        div()
            .id("top-menu-scrim")
            .absolute()
            .inset_0()
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_menu = None;
                cx.notify();
            }))
            .child(
                div()
                    .id("top-menu-popup")
                    .absolute()
                    .top(px(38.0))
                    .left(px(left_offset))
                    .min_w(px(230.0))
                    .bg(p.toolbar)
                    .border_1()
                    .border_color(p.border_default)
                    .rounded(px(6.0))
                    .p_1()
                    .shadow_md()
                    .flex()
                    .flex_col()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .children(rows),
            )
    }

    fn render_activity_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;

        let rail_btn = |id: &'static str,
                        icon: IconName,
                        active: bool,
                        on_click: Box<dyn Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>)>| {
            div()
                .id(id)
                .w_full()
                .h(px(38.0))
                .cursor_pointer()
                .relative()
                .flex()
                .items_center()
                .justify_center()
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
            .rounded(px(6.0))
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
                        self.sidebar_open && self.activity == ActivityView::Explorer,
                        Box::new(|this, _, _, cx| {
                            if this.activity == ActivityView::Explorer {
                                this.sidebar_open = !this.sidebar_open;
                            } else {
                                this.activity = ActivityView::Explorer;
                                this.sidebar_open = true;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(rail_btn(
                        "act-saved",
                        IconName::Bookmark,
                        self.sidebar_open && self.activity == ActivityView::Saved,
                        Box::new(|this, _, _, cx| {
                            if this.activity == ActivityView::Saved {
                                this.sidebar_open = !this.sidebar_open;
                            } else {
                                this.activity = ActivityView::Saved;
                                this.sidebar_open = true;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(rail_btn(
                        "act-history",
                        IconName::Clock,
                        self.sidebar_open && self.activity == ActivityView::History,
                        Box::new(|this, _, _, cx| {
                            if this.activity == ActivityView::History {
                                this.sidebar_open = !this.sidebar_open;
                            } else {
                                this.activity = ActivityView::History;
                                this.sidebar_open = true;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(rail_btn(
                        "act-search",
                        IconName::Search,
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
            ActivityView::Explorer => "DATABASES",
            ActivityView::Saved => "SAVED QUERIES",
            ActivityView::History => "HISTORY",
        };

        div()
            .size_full()
            .bg(p.panel)
            .rounded(px(6.0))
            .overflow_hidden()
            .flex()
            .flex_col()
            // Sidebar header (32px)
            .child(
                div()
                    .h(px(32.0))
                    .px_3()
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_muted)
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
                                        .tooltip("New Connection (Ctrl+N)")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_connection_modal(None, window, cx);
                                        })),
                                )
                            }),
                    ),
            )
            // Filter field
            .child(
                div()
                    .px_2()
                    .py_2()
                    .child(Input::new(&self.sidebar_filter_input).xsmall()),
            )
            // Scrollable sidebar body
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .px_1()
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
                .text_xs()
                .text_color(p.fg_muted)
                .child("No connections configured. Click + to add a PostgreSQL or MySQL server.")
                .into_any_element();
        }

        for cfg in &self.connections {
            let conn_id = cfg.id;
            let is_live = self.live_connections.contains_key(&conn_id);
            let is_connecting = self.connecting_id == Some(conn_id);
            let is_expanded = is_live && self.expanded_connections.contains(&conn_id);
            let tree_key = format!("conn:{conn_id}");
            let is_selected = self.selected_tree_key.as_deref() == Some(tree_key.as_str());

            let cfg_menu_edit = cfg.clone();
            let view_conn = cx.entity().downgrade();

            // Connection row (depth 0, 22px height, 16x16 engine mark per Graphite v0.2.0)
            nodes.push(
                div()
                    .id(ElementId::Name(format!("tree-conn-{conn_id}").into()))
                    .h(px(22.0))
                    .px_2()
                    .rounded(px(4.0))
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
                        .h(px(26.0))
                        .pl(px(22.0))
                        .pr_2()
                        .rounded(px(4.0))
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
                        .context_menu(move |menu, _, _| {
                            let v1 = view_db.clone();
                            let v2 = view_db.clone();
                            let v3 = view_db.clone();
                            let dbt = db_t.clone();
                            let dbc = db_copy.clone();
                            menu.item(
                                PopupMenuItem::new(if db_expanded { "Collapse" } else { "Expand" })
                                    .on_click(move |_, _, cx| {
                                        let _ = v1.update(cx, |ws, cx| {
                                            ws.toggle_expand_database(conn_id, dbt.clone(), cx);
                                        });
                                    }),
                            )
                            .item(PopupMenuItem::new("Refresh Catalog").on_click(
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

                                nodes.push(
                                    div()
                                        .id(ElementId::Name(
                                            format!("ns-{conn_id}-{db_name}-{ns_name}").into(),
                                        ))
                                        .h(px(26.0))
                                        .pl(px(38.0))
                                        .pr_2()
                                        .rounded(px(4.0))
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
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle_expand_namespace(
                                                conn_id,
                                                db_c.clone(),
                                                ns_c.clone(),
                                                cx,
                                            );
                                        }))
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
        };

        let group_name: SharedString = format!("tbl-row-{conn_id}-{db_name}-{ns_name}-{t_name}").into();
        let ns_hover_browse = ns_name.to_string();
        let t_hover_browse = t_name.clone();

        nodes.push(
            div()
                .id(ElementId::Name(
                    format!("tbl-{conn_id}-{db_name}-{ns_name}-{t_name}").into(),
                ))
                .group(group_name.clone())
                .h(px(26.0))
                .pl(px(indent))
                .pr_2()
                .rounded(px(4.0))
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
                        this.browse_table(conn_id, ns_c.clone(), t_c.clone(), window, cx);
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
                        .child(t_name.clone()),
                )
                // Hover-revealed quick browse icon (zero layout shift per Graphite spec)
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
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.browse_table(
                                conn_id,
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
                    let (ns1, t1) = (ns_menu.clone(), t_menu.clone());
                    let (ns2, t2) = (ns_menu.clone(), t_menu.clone());
                    let (ns3, t3) = (ns_menu.clone(), t_menu.clone());
                    let (db4, ns4, t4) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let qualified = quote_qualified(engine, Some(&ns_menu), &t_menu);

                    menu.item(PopupMenuItem::new("Browse Data").on_click(
                        move |_, window, cx| {
                            let _ = v1.update(cx, |ws, cx| {
                                ws.browse_table(conn_id, ns1.clone(), t1.clone(), window, cx);
                            });
                        },
                    ))
                    .item(PopupMenuItem::new("New SELECT Query").on_click(
                        move |_, window, cx| {
                            let _ = v2.update(cx, |ws, cx| {
                                ws.open_select_template(
                                    conn_id,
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
                                ws.count_table_rows(conn_id, ns3.clone(), t3.clone(), window, cx);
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
                .p_3()
                .text_xs()
                .text_color(p.fg_muted)
                .child("No saved queries. Press Ctrl+S to save the current SQL tab.")
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(filtered.into_iter().map(|q| {
                let name = q.name.clone();
                let sql = q.sql.clone();
                let q_id = q.id;
                let name_m = q.name.clone();
                let sql_m = q.sql.clone();
                let sql_copy = q.sql.clone();
                let view_sq = cx.entity().downgrade();
                div()
                    .id(ElementId::Name(format!("sq-{}", q.id).into()))
                    .px_2()
                    .py(px(6.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_tab(name.clone(), sql.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.fg_primary)
                            .truncate()
                            .child(q.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.fg_muted)
                            .truncate()
                            .child(q.sql.replace('\n', " ")),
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
                .p_3()
                .text_xs()
                .text_color(p.fg_muted)
                .child("No query history yet.")
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(filtered.into_iter().map(|h| {
                let sql = h.sql.clone();
                div()
                    .id(ElementId::Name(format!("hist-{}", h.id).into()))
                    .px_2()
                    .py(px(6.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_tab("History".into(), sql.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(11.0))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if h.success { p.success } else { p.error })
                                    .child(if h.success { "OK" } else { "ERR" }),
                            )
                            .child(
                                div()
                                    .text_color(p.fg_muted)
                                    .child(format!("{} ms", h.duration_ms)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.fg_primary)
                            .truncate()
                            .child(h.sql.replace('\n', " ")),
                    )
            }))
            .into_any_element()
    }

    fn render_editor_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let active_tab = self.tabs.get(self.active_tab_idx);
        let active_live = self
            .active_connection_id
            .and_then(|id| self.live_connections.get(&id));
        let is_running = active_tab
            .map(|t| t.result.status == ExecutionStatus::Running)
            .unwrap_or(false);

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.editor)
            // 1. Document Tab Bar (32px, Graphite v0.2.0: top 2px accent bar + dirty dot -> close on hover)
            .child(
                div()
                    .h(px(32.0))
                    .bg(p.panel)
                    .border_b_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .children(self.tabs.iter().enumerate().map(|(idx, tab)| {
                        let is_active = idx == self.active_tab_idx;
                        let is_dirty = tab.dirty;
                        let tab_group: SharedString = format!("doc-tab-{}", tab.id).into();
                        let view_tab = cx.entity().downgrade();
                        div()
                            .id(ElementId::Name(format!("tab-{}", tab.id).into()))
                            .group(tab_group.clone())
                            .h_full()
                            .px(px(10.0))
                            .border_r_1()
                            .border_color(p.border_default)
                            .when(is_active, |el| {
                                el.bg(p.editor).border_t_2().border_color(p.accent)
                            })
                            .when(!is_active, |el| {
                                el.bg(p.panel).hover(|s| s.bg(p.hover))
                            })
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.active_tab_idx = idx;
                                cx.notify();
                            }))
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |this, _, window, cx| {
                                    this.close_tab(idx, window, cx);
                                }),
                            )
                            .child(
                                Icon::new(IconName::FileCode)
                                    .size(px(13.0))
                                    .text_color(if is_active { p.accent } else { p.fg_muted }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(if is_active {
                                        p.fg_primary
                                    } else {
                                        p.fg_secondary
                                    })
                                    .child(tab.title.clone()),
                            )
                            // Fixed close/dirty slot: shows amber dot when dirty, switches to × on hover
                            .child(
                                div()
                                    .id(ElementId::Name(format!("tab-close-{}", tab.id).into()))
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .rounded(px(3.0))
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
                    }))
                    .child(
                        div().px_1().child(
                            Button::new("btn-new-tab")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Plus)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let n = this.tabs.len() + 1;
                                    this.add_tab(format!("Query {n}"), String::new(), window, cx);
                                })),
                        ),
                    ),
            )
            // 2. Contextual Editor Toolbar (32px, Graphite v0.2.0)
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
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            // Tinted green Run action per Graphite reference.html
                            .child(
                                div()
                                    .id("ed-run")
                                    .h(px(26.0))
                                    .px(px(10.0))
                                    .rounded(px(4.0))
                                    .bg(p.success.opacity(0.14))
                                    .hover(|s| s.bg(p.success.opacity(0.24)))
                                    .active(|s| s.bg(p.success.opacity(0.32)))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.success)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_statement_at_cursor(cx);
                                    }))
                                    .child(Icon::new(IconName::Play).size(px(13.0)))
                                    .child("Run"),
                            )
                            .child(
                                Button::new("ed-run-all")
                                    .ghost()
                                    .xsmall()
                                    .label("Run All")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_all_statements(cx);
                                    })),
                            )
                            .when(is_running, |el| {
                                el.child(
                                    div()
                                        .id("ed-stop")
                                        .h(px(26.0))
                                        .px(px(8.0))
                                        .rounded(px(4.0))
                                        .bg(p.error.opacity(0.16))
                                        .hover(|s| s.bg(p.error.opacity(0.24)))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(px(12.0))
                                        .text_color(p.error)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_active_query(cx);
                                        }))
                                        .child(Icon::new(IconName::Square).size(px(12.0)))
                                        .child("Stop"),
                                )
                            })
                            .child(div().w(px(1.0)).h(px(16.0)).bg(p.border_default))
                            .child(
                                Button::new("ed-save")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Save)
                                    .label("Save")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_current_query(cx);
                                    })),
                            )
                            .when(active_live.is_some(), |el| {
                                el.child(div().w(px(1.0)).h(px(16.0)).bg(p.border_default))
                                    .child(
                                        Button::new("ed-tx-begin")
                                            .ghost()
                                            .xsmall()
                                            .label("BEGIN")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.run_tx_command("BEGIN", cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("ed-tx-commit")
                                            .ghost()
                                            .xsmall()
                                            .label("COMMIT")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.run_tx_command("COMMIT", cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("ed-tx-rollback")
                                            .ghost()
                                            .xsmall()
                                            .label("ROLLBACK")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.run_tx_command("ROLLBACK", cx);
                                            })),
                                    )
                            }),
                    )
                    // Right side: explicit connection + namespace context chips
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when_some(active_live, |el, live| {
                                let ns_label = live
                                    .session_info
                                    .as_ref()
                                    .and_then(|i| i.current_namespace.clone())
                                    .or_else(|| live.config.database.clone())
                                    .unwrap_or_else(|| "default".into());
                                el.child(
                                    div()
                                        .h(px(24.0))
                                        .px_2()
                                        .rounded(px(4.0))
                                        .border_1()
                                        .border_color(p.border_default)
                                        .bg(p.editor)
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(px(12.0))
                                        .text_color(p.fg_secondary)
                                        .child(self.render_engine_mark(live.config.engine))
                                        .child(live.config.name.clone()),
                                )
                                .child(
                                    div()
                                        .h(px(24.0))
                                        .px_2()
                                        .rounded(px(4.0))
                                        .border_1()
                                        .border_color(p.border_default)
                                        .bg(p.editor)
                                        .flex()
                                        .items_center()
                                        .text_size(px(12.0))
                                        .text_color(p.fg_muted)
                                        .child(ns_label),
                                )
                            })
                            .when(active_live.is_none(), |el| {
                                el.child(
                                    Button::new("ed-add-conn")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Plus)
                                        .label("New Connection")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_connection_modal(None, window, cx);
                                        })),
                                )
                            }),
                    ),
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
                                        .menu("Save Query", Box::new(SaveQueryAction))
                                }),
                        )
                    }),
            )
    }

    fn render_results_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return div().size_full().bg(p.grid_bg).into_any_element();
        };

        let result = &tab.result;
        let page_range = result.current_page_range();
        let page_row_count = page_range.len();
        let page_start = page_range.start;
        let page_end = page_range.end;
        let col_count = result.columns.len();
        let msg_count = tab.diagnostics.len() + usize::from(result.error.is_some());

        let stats_text = if result.status == ExecutionStatus::Running {
            "Running...".to_string()
        } else if result.total_rows_seen > 0 || result.duration_ms > 0 {
            format!(
                "{} rows{} · {} ms",
                result.visible_row_count(),
                if result.truncated { " (capped)" } else { "" },
                result.duration_ms
            )
        } else {
            String::new()
        };

        div()
            .size_full()
            .bg(p.grid_bg)
            .flex()
            .flex_col()
            // 1. Result / Messages Tab Bar (34px)
            .child(
                div()
                    .h(px(34.0))
                    .px_3()
                    .bg(p.panel)
                    .border_y_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_4()
                            .child(
                                div()
                                    .id("res-tab-result")
                                    .cursor_pointer()
                                    .text_size(px(12.5))
                                    .font_weight(if tab.results_tab == ResultsViewTab::Result {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if tab.results_tab == ResultsViewTab::Result {
                                        p.accent
                                    } else {
                                        p.fg_secondary
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(t) = this.tabs.get_mut(this.active_tab_idx) {
                                            t.results_tab = ResultsViewTab::Result;
                                            cx.notify();
                                        }
                                    }))
                                    .child("Result"),
                            )
                            .child(
                                div()
                                    .id("res-tab-messages")
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(px(12.5))
                                    .font_weight(if tab.results_tab == ResultsViewTab::Messages {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if tab.results_tab == ResultsViewTab::Messages {
                                        p.accent
                                    } else {
                                        p.fg_secondary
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
                                                .bg(if result.error.is_some() {
                                                    p.error.opacity(0.2)
                                                } else {
                                                    p.warning.opacity(0.2)
                                                })
                                                .text_size(px(10.5))
                                                .text_color(if result.error.is_some() {
                                                    p.error
                                                } else {
                                                    p.warning
                                                })
                                                .child(msg_count.to_string()),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(p.fg_muted)
                                    .child(stats_text),
                            )
                            .child(
                                Button::new("res-hide-panel")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .tooltip("Hide Results Panel (Ctrl+J)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.results_open = false;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // 2. Results Toolbar (32px, shown on Result tab)
            .when(tab.results_tab == ResultsViewTab::Result, |el| {
                el.child(
                    div()
                        .h(px(32.0))
                        .px_3()
                        .bg(p.panel)
                        .border_b_1()
                        .border_color(p.border_default)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .w(px(220.0))
                                .child(Input::new(&tab.filter_input).xsmall()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    Button::new("res-copy-cell")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Copy)
                                        .label("Copy Cell")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.copy_selected_cell(cx);
                                        })),
                                )
                                .child(
                                    Button::new("res-copy-row")
                                        .ghost()
                                        .xsmall()
                                        .label("Copy Row")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.copy_selected_row(cx);
                                        })),
                                )
                                .child(
                                    Button::new("res-export-csv")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Download)
                                        .label("Export CSV")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.export_csv(cx);
                                        })),
                                )
                                .child(div().w(px(1.0)).h(px(16.0)).bg(p.border_default).mx_1())
                                .child(
                                    Button::new("res-prev")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ChevronLeft)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(tab) =
                                                this.tabs.get_mut(this.active_tab_idx)
                                            {
                                                let prev =
                                                    tab.result.current_page.saturating_sub(1);
                                                tab.result.set_page(prev);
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
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(tab) =
                                                this.tabs.get_mut(this.active_tab_idx)
                                            {
                                                let next = tab.result.current_page + 1;
                                                tab.result.set_page(next);
                                                cx.notify();
                                            }
                                        })),
                                ),
                        ),
                )
            })
            // 3. Body: Messages view OR Virtualized Grid
            .child(div().flex_1().min_h_0().flex().flex_col().child(
                if tab.results_tab == ResultsViewTab::Messages {
                    self.render_messages_view(tab).into_any_element()
                } else if col_count == 0 {
                    let msg = match result.status {
                        ExecutionStatus::Idle => {
                            "Execute a query (Ctrl+Enter) or double-click a table in the sidebar."
                        }
                        ExecutionStatus::Running => "Executing query...",
                        ExecutionStatus::Cancelled => "Query cancelled.",
                        ExecutionStatus::Completed => "Statement completed with no result rows.",
                        ExecutionStatus::Failed => {
                            "Query failed — check the Messages tab for details."
                        }
                    };
                    div()
                        .p_4()
                        .text_size(px(12.5))
                        .text_color(p.fg_muted)
                        .child(msg)
                        .into_any_element()
                } else {
                    // Auto-size columns from header names + first 50 rows (88px..320px)
                    let col_widths: Vec<f32> = result
                        .columns
                        .iter()
                        .enumerate()
                        .map(|(c_idx, col)| {
                            let mut max_chars = col.name.len().max(col.native_type.len());
                            let sample_count = page_row_count.min(50);
                            for r in 0..sample_count {
                                if let Some(val) =
                                    result.visible_row(page_start + r).and_then(|row| row.get(c_idx))
                                {
                                    let len = val.to_display_string().len();
                                    if len > max_chars {
                                        max_chars = len;
                                    }
                                }
                            }
                            ((max_chars as f32) * 7.8 + 26.0).clamp(88.0, 320.0)
                        })
                        .collect();
                    let total_width = col_widths.iter().sum::<f32>() + 52.0;
                    let sort_col = result.sort_column;
                    let sort_dir = result.sort_direction;

                    // 36px typed column header per Graphite spec
                    let header = div()
                        .w(px(total_width))
                        .h(px(36.0))
                        .bg(p.grid_header)
                        .border_b_1()
                        .border_color(p.grid_line)
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .w(px(52.0))
                                .h_full()
                                .px_2()
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .text_color(p.fg_muted)
                                .child("#"),
                        )
                        .children(result.columns.iter().enumerate().map(|(c_idx, col)| {
                            let w = col_widths[c_idx];
                            let indicator = if sort_col == Some(c_idx) {
                                match sort_dir {
                                    SortDirection::Asc => " ▲",
                                    SortDirection::Desc => " ▼",
                                }
                            } else {
                                ""
                            };
                            div()
                                .id(ElementId::Name(format!("col-hdr-{c_idx}").into()))
                                .w(px(w))
                                .h_full()
                                .px_2()
                                .border_l_1()
                                .border_color(p.grid_line)
                                .cursor_pointer()
                                .hover(|s| s.bg(p.hover))
                                .active(|s| s.bg(p.pressed))
                                .flex()
                                .flex_col()
                                .justify_center()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(tab) = this.tabs.get_mut(this.active_tab_idx) {
                                        tab.result.toggle_sort(c_idx);
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.fg_primary)
                                        .truncate()
                                        .child(format!("{}{indicator}", col.name)),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(p.fg_muted)
                                        .truncate()
                                        .child(col.native_type.to_ascii_uppercase()),
                                )
                        }));

                    // 26px virtualized rows via GPUI uniform_list
                    let list = uniform_list(
                        "result-grid-rows",
                        page_row_count,
                        cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                            let p = this.palette;
                            let Some(tab) = this.tabs.get(this.active_tab_idx) else {
                                return Vec::new();
                            };
                            let mut rendered = Vec::with_capacity(range.len());

                            for rel_idx in range {
                                let visible_idx = page_start + rel_idx;
                                let Some(row) = tab.result.visible_row(visible_idx) else {
                                    continue;
                                };
                                let is_row_selected = tab.selected_row == Some(visible_idx);
                                let row_bg = if is_row_selected {
                                    p.grid_selected
                                } else if rel_idx % 2 == 1 {
                                    p.grid_alt
                                } else {
                                    p.grid_bg
                                };

                                rendered.push(
                                    div()
                                        .w(px(total_width))
                                        .h(px(24.0))
                                        .bg(row_bg)
                                        .hover(|s| {
                                            s.bg(if is_row_selected {
                                                p.grid_selected
                                            } else {
                                                p.hover
                                            })
                                        })
                                        .border_b_1()
                                        .border_color(p.grid_line)
                                        .flex()
                                        .items_center()
                                        .child(
                                            div()
                                                .w(px(52.0))
                                                .h_full()
                                                .px_2()
                                                .flex()
                                                .items_center()
                                                .text_size(px(11.0))
                                                .text_color(p.fg_muted)
                                                .child(format!("{}", visible_idx + 1)),
                                        )
                                        .children(row.iter().enumerate().map(|(c_idx, val)| {
                                            let w = col_widths.get(c_idx).copied().unwrap_or(160.0);
                                            let cell = format_cell(val);
                                            let cell_filter_val = if cell.is_null {
                                                None
                                            } else {
                                                Some(cell.text.clone())
                                            };
                                            let is_cell_selected = is_row_selected
                                                && tab.selected_col == Some(c_idx);
                                            let view_cell = cx.entity().downgrade();
                                            let text_color = if cell.is_null {
                                                p.grid_null
                                            } else if cell.align_right {
                                                p.grid_number
                                            } else {
                                                p.fg_primary
                                            };

                                            div()
                                                .id(ElementId::Name(
                                                    format!("cell-{visible_idx}-{c_idx}").into(),
                                                ))
                                                .w(px(w))
                                                .h_full()
                                                .px_2()
                                                .border_l_1()
                                                .border_color(p.grid_line)
                                                .when(is_cell_selected, |el| {
                                                    el.border_1().border_color(p.border_focus)
                                                })
                                                .flex()
                                                .items_center()
                                                .when(cell.align_right, |el| el.justify_end())
                                                .cursor_pointer()
                                                .on_click(cx.listener(
                                                    move |this, ev: &ClickEvent, _, cx| {
                                                        if let Some(tab) =
                                                            this.tabs.get_mut(this.active_tab_idx)
                                                        {
                                                            tab.selected_row = Some(visible_idx);
                                                            tab.selected_col = Some(c_idx);
                                                        }
                                                        if ev.click_count() >= 2 {
                                                            this.copy_cell_at(
                                                                visible_idx,
                                                                c_idx,
                                                                cx,
                                                            );
                                                        } else {
                                                            cx.notify();
                                                        }
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .text_size(px(12.0))
                                                        .truncate()
                                                        .text_color(text_color)
                                                        .when(cell.is_null, |el| el.italic())
                                                        .child(cell.text),
                                                )
                                                .context_menu(move |menu, _, _| {
                                                    let v1 = view_cell.clone();
                                                    let v2 = view_cell.clone();
                                                    let v3 = view_cell.clone();
                                                    let v4 = view_cell.clone();
                                                    let v5 = view_cell.clone();
                                                    let v6 = view_cell.clone();
                                                    let mut m = menu
                                                        .item(PopupMenuItem::new("Copy Cell").on_click(
                                                            move |_, _, cx| {
                                                                let _ = v1.update(cx, |ws, cx| {
                                                                    ws.copy_cell_at(
                                                                        visible_idx,
                                                                        c_idx,
                                                                        cx,
                                                                    );
                                                                });
                                                            },
                                                        ))
                                                        .item(
                                                            PopupMenuItem::new("Copy Row (TSV)")
                                                                .on_click(move |_, _, cx| {
                                                                    let _ = v2.update(cx, |ws, cx| {
                                                                        ws.copy_row_tsv_at(
                                                                            visible_idx,
                                                                            cx,
                                                                        );
                                                                    });
                                                                }),
                                                        )
                                                        .item(
                                                            PopupMenuItem::new("Copy Row (JSON)")
                                                                .on_click(move |_, _, cx| {
                                                                    let _ = v3.update(cx, |ws, cx| {
                                                                        ws.copy_row_json_at(
                                                                            visible_idx,
                                                                            cx,
                                                                        );
                                                                    });
                                                                }),
                                                        )
                                                        .separator();

                                                    if let Some(fv) = cell_filter_val.clone() {
                                                        m = m.item(
                                                            PopupMenuItem::new("Filter by Value")
                                                                .on_click(move |_, window, cx| {
                                                                    let _ = v4.update(cx, |ws, cx| {
                                                                        ws.filter_by_value(
                                                                            fv.clone(),
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    });
                                                                }),
                                                        );
                                                    }
                                                    m.item(
                                                        PopupMenuItem::new("Clear Filter").on_click(
                                                            move |_, window, cx| {
                                                                let _ = v5.update(cx, |ws, cx| {
                                                                    ws.filter_by_value(
                                                                        String::new(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                });
                                                            },
                                                        ),
                                                    )
                                                    .separator()
                                                    .item(
                                                        PopupMenuItem::new("Export Result to CSV")
                                                            .on_click(move |_, _, cx| {
                                                                let _ = v6.update(cx, |ws, cx| {
                                                                    ws.export_csv(cx);
                                                                });
                                                            }),
                                                    )
                                                })
                                        }))
                                        .into_any_element(),
                                );
                            }
                            rendered
                        }),
                    )
                    .flex_1()
                    .w(px(total_width));

                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_x_scrollbar()
                        .flex()
                        .flex_col()
                        .child(header)
                        .child(list)
                        .into_any_element()
                },
            ))
            .into_any_element()
    }

    fn render_messages_view(&self, tab: &QueryTab) -> impl IntoElement {
        let p = self.palette;
        let mut items: Vec<AnyElement> = Vec::new();

        if let Some(err) = &tab.result.error {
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

        if let Some(affected) = tab.result.rows_affected {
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
                                "Statement completed in {} ms · {} rows affected.",
                                tab.result.duration_ms, affected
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
            .border_color(p.border_default)
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(11.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_color(if active_live.is_some() {
                                p.success
                            } else {
                                p.fg_muted
                            })
                            .child(if active_live.is_some() {
                                "● Connected"
                            } else {
                                "○ Disconnected"
                            }),
                    )
                    .when_some(active_live, |el, live| {
                        el.child(
                            div()
                                .text_color(p.fg_secondary)
                                .child(live.config.engine.display_name()),
                        )
                        .child(
                            div()
                                .text_color(p.fg_muted)
                                .child(live.config.summary()),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .text_color(p.fg_muted)
                    .child(status)
                    .when(active_live.is_some(), |el| {
                        el.child(
                            div()
                                .text_color(if tx_state == TransactionState::InTransaction {
                                    p.warning
                                } else {
                                    p.fg_secondary
                                })
                                .child(tx_state.label()),
                        )
                    })
                    .when(!cursor_text.is_empty(), |el| el.child(cursor_text))
                    .child("UTF-8"),
            )
    }
}

impl Render for DbmngWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;

        window_border().child(
            div()
                .key_context("DbmngWorkspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &RunStatement, _, cx| {
                this.run_statement_at_cursor(cx);
            }))
            .on_action(cx.listener(|this, _: &RunAll, _, cx| {
                this.run_all_statements(cx);
            }))
            .on_action(cx.listener(|this, _: &CancelQuery, _, cx| {
                if this.open_menu.is_some() {
                    this.open_menu = None;
                    cx.notify();
                } else if this.palette_open {
                    this.palette_open = false;
                    cx.notify();
                } else if this.connection_modal.is_some() {
                    this.connection_modal = None;
                    this._modal_sub = None;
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
                let idx = this.active_tab_idx;
                this.close_tab(idx, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
                this.reopen_closed_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveQueryAction, _, cx| {
                this.save_current_query(cx);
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
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                this.open_command_palette(window, cx);
            }))
            .relative()
            .size_full()
            .bg(p.canvas)
            .text_color(p.fg_primary)
            .flex()
            .flex_col()
            .child(self.render_titlebar(cx))
            // 4px canvas gap + 6px rounded floating panels per Graphite v0.2.0
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p(px(4.0))
                    .gap(px(4.0))
                    .flex()
                    .child(self.render_activity_bar(cx))
                    .child(div().flex_1().min_w_0().h_full().child({
                        let render_work = |this: &Self, cx: &mut Context<Self>| {
                            div()
                                .size_full()
                                .rounded(px(6.0))
                                .overflow_hidden()
                                .bg(p.editor)
                                .child(if this.results_open {
                                    v_resizable("editor-result-v-split")
                                        .child(
                                            resizable_panel()
                                                .size(px(340.0))
                                                .size_range(px(140.0)..px(900.0))
                                                .child(this.render_editor_panel(cx)),
                                        )
                                        .child(
                                            resizable_panel()
                                                .size_range(px(140.0)..px(900.0))
                                                .child(this.render_results_panel(cx)),
                                        )
                                        .into_any_element()
                                } else {
                                    this.render_editor_panel(cx).into_any_element()
                                })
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
                                                .pr(px(3.0))
                                                .child(self.render_sidebar(cx)),
                                        ),
                                )
                                .child(resizable_panel().child(render_work(self, cx)))
                                .into_any_element()
                        } else {
                            render_work(self, cx).into_any_element()
                        }
                    })),
            )
            .child(self.render_status_bar(cx))
            .when_some(self.open_menu, |el, menu| {
                el.child(self.render_top_menu_dropdown(menu, cx))
            })
            .when(self.palette_open, |el| el.child(self.render_command_palette(cx)))
            .when_some(self.connection_modal.clone(), |el, modal| el.child(modal)),
        )
    }
}

pub fn bind_workspace_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-enter", RunStatement, None),
        KeyBinding::new("cmd-enter", RunStatement, None),
        KeyBinding::new("ctrl-shift-enter", RunAll, None),
        KeyBinding::new("escape", CancelQuery, None),
        KeyBinding::new("ctrl-t", NewTab, None),
        KeyBinding::new("ctrl-w", CloseTab, None),
        KeyBinding::new("ctrl-shift-t", ReopenClosedTab, None),
        KeyBinding::new("ctrl-s", SaveQueryAction, None),
        KeyBinding::new("ctrl-n", NewConnection, None),
        KeyBinding::new("ctrl-b", ToggleSidebar, None),
        KeyBinding::new("ctrl-j", ToggleResults, None),
        KeyBinding::new("ctrl-k", OpenCommandPalette, None),
        KeyBinding::new("cmd-k", OpenCommandPalette, None),
    ]);
}
