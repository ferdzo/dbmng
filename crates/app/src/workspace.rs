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
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{
    default_context_menu, Editor, EditorState, Input, InputEvent, InputState, Redo, Undo,
};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{
    h_resizable, resizable_panel, v_resizable, ActiveTheme, Sizable, Theme, ThemeMode,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use uuid::Uuid;

use crate::completion::{CompletionState, SqlCompletionProvider};
use crate::connection_modal::{ConnectionModal, ConnectionModalEvent};
use crate::runtime::AppRuntime;

gpui_kit::actions!(
    dbmng,
    [
        RunStatement,
        RunAll,
        CancelQuery,
        NewTab,
        CloseTab,
        SaveQueryAction,
        ToggleTheme,
        NewConnection,
    ]
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarTab {
    Explorer,
    Saved,
    History,
}

struct QueryTab {
    id: Uuid,
    title: String,
    editor: Entity<EditorState>,
    result: ResultBuffer,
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

    connections: Vec<ConnectionConfig>,
    live_connections: HashMap<Uuid, LiveConnection>,
    active_connection_id: Option<Uuid>,
    connecting_id: Option<Uuid>,

    // Explorer expand state
    expanded_dbs: HashSet<String>,
    expanded_namespaces: HashSet<(String, String)>,
    expanded_tables: HashSet<(String, String, String)>,
    sidebar_tab: SidebarTab,
    saved_queries: Vec<SavedQuery>,
    query_history: Vec<QueryHistoryEntry>,

    // Tabs & SQL intelligence
    tabs: Vec<QueryTab>,
    active_tab_idx: usize,
    completion_state: CompletionState,

    // Modal & transient status
    connection_modal: Option<Entity<ConnectionModal>>,
    status_message: Option<String>,
    focus_handle: FocusHandle,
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

        // Seed default Docker dev connections on first launch if none exist yet
        if connections.is_empty() {
            let pg = ConnectionConfig::new(
                "Docker PostgreSQL",
                DatabaseEngine::Postgres,
                "127.0.0.1",
                15432,
                "dbmng",
                Some("dbmng_dev".into()),
            );
            let my = ConnectionConfig::new(
                "Docker MySQL",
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

        // Apply saved theme preference
        let mode = match preferences.theme {
            ThemePreference::Dark => ThemeMode::Dark,
            ThemePreference::Light => ThemeMode::Light,
        };
        Theme::change(mode, Some(window), cx);

        let completion_state = CompletionState::new(DatabaseEngine::Postgres);
        let focus_handle = cx.focus_handle();

        let mut workspace = Self {
            runtime,
            store,
            credentials,
            preferences: preferences.clone(),
            connections,
            live_connections: HashMap::new(),
            active_connection_id: ws_state.active_connection_id,
            connecting_id: None,
            expanded_dbs: HashSet::new(),
            expanded_namespaces: HashSet::new(),
            expanded_tables: HashSet::new(),
            sidebar_tab: SidebarTab::Explorer,
            saved_queries,
            query_history,
            tabs: Vec::new(),
            active_tab_idx: 0,
            completion_state,
            connection_modal: None,
            status_message: Some("Ready — select a connection in the sidebar to begin.".into()),
            focus_handle,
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

        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter rows..."));

        let sub_editor = cx.subscribe(&editor, move |this, editor, event, cx| {
            if matches!(event, InputEvent::Change) {
                let sql = editor.read(cx).value().to_string();
                let engine = this.active_engine();
                let diags = diagnose(&sql, engine);
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.diagnostics = diags;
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
            result: ResultBuffer::new(
                self.preferences.max_buffered_rows,
                self.preferences.page_size,
            ),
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
        if self.tabs.len() <= 1 {
            if let Some(tab) = self.tabs.first_mut() {
                tab.editor.update(cx, |e, cx| e.set_value("", window, cx));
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

    fn open_connection_modal(
        &mut self,
        existing: Option<ConnectionConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing_with_pwd = existing.map(|cfg| {
            let pwd = self
                .credentials
                .get_password(&cfg.credential_key())
                .ok()
                .flatten();
            (cfg, pwd)
        });

        let modal = cx.new(|cx| {
            ConnectionModal::new(existing_with_pwd, Arc::clone(&self.runtime), window, cx)
        });

        let sub = cx.subscribe(&modal, |this, _, event, cx| match event {
            ConnectionModalEvent::Saved { config, password } => {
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
                this.status_message = Some(format!("Saved connection '{}'", config.name));
                this.connection_modal = None;
                this._modal_sub = None;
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
        self.connections.retain(|c| c.id != id);
        if self.active_connection_id == Some(id) {
            self.active_connection_id = None;
        }
        self.sync_completion_state();
        self.status_message = Some("Connection deleted.".into());
        cx.notify();
    }

    fn connect_or_activate(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.live_connections.contains_key(&id) {
            self.active_connection_id = Some(id);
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
                    // Load session info + initial databases lazily on Tokio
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
                        ws.connecting_id = None;
                        ws.status_message = Some(format!("Connected to {}", cfg.name));
                        ws.sync_completion_state();
                        ws.persist_workspace_state(cx);

                        // Auto-expand current database for immediate schema browsing
                        if let Some(db_name) = current_db_name {
                            ws.toggle_expand_database(db_name, cx);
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

    fn disconnect_active(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active_connection_id {
            self.disconnect_connection(id, cx);
        }
    }

    fn disconnect_connection(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(live) = self.live_connections.remove(&id) {
            let session = live.session;
            self.runtime.rt.spawn(async move {
                let _ = session.close().await;
            });
            self.status_message = Some(format!("Disconnected from {}", live.config.name));
        }
        if self.active_connection_id == Some(id) {
            self.expanded_dbs.clear();
            self.expanded_namespaces.clear();
            self.expanded_tables.clear();
        }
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
        self.expanded_dbs.clear();
        self.expanded_namespaces.clear();
        self.expanded_tables.clear();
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
                        ws.toggle_expand_database(db, cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn toggle_expand_database(&mut self, db_name: String, cx: &mut Context<Self>) {
        if !self.expanded_dbs.insert(db_name.clone()) {
            self.expanded_dbs.remove(&db_name);
            cx.notify();
            return;
        }

        let Some(conn_id) = self.active_connection_id else {
            return;
        };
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

                    if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                        live.catalog.set_namespaces(db_name.clone(), namespaces);
                        if let Some(tbls) = tables_init {
                            live.catalog
                                .set_tables(db_name.clone(), db_name.clone(), tbls);
                        }
                        if let Some(rtns) = routines_init {
                            live.catalog
                                .set_routines(db_name.clone(), db_name.clone(), rtns);
                        }
                    }
                    ws.sync_completion_state();

                    if model == NamespaceModel::DatabaseAndSchema {
                        if let Some(ns) = auto_expand_ns {
                            ws.toggle_expand_namespace(db_name, ns, cx);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn toggle_expand_namespace(&mut self, db_name: String, ns_name: String, cx: &mut Context<Self>) {
        let key = (db_name.clone(), ns_name.clone());
        if !self.expanded_namespaces.insert(key.clone()) {
            self.expanded_namespaces.remove(&key);
            cx.notify();
            return;
        }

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
            let db_c = db_name.clone();
            let ns_c = ns_name.clone();
            rt.rt.spawn(async move {
                let tables = session.list_tables(&db_c, &ns_c).await.unwrap_or_default();
                let routines = session.list_routines(&db_c, &ns_c).await.unwrap_or_default();
                let _ = tx.send((tables, routines));
            });

            if let Ok((tables, routines)) = rx.await {
                let _ = this.update(cx, |ws, cx| {
                    if let Some(live) = ws.live_connections.get_mut(&conn_id) {
                        live.catalog.set_tables(db_name.clone(), ns_name.clone(), tables);
                        live.catalog.set_routines(db_name, ns_name, routines);
                    }
                    ws.sync_completion_state();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn toggle_expand_table(
        &mut self,
        db_name: String,
        ns_name: String,
        table_name: String,
        cx: &mut Context<Self>,
    ) {
        let key = (db_name.clone(), ns_name.clone(), table_name.clone());
        if !self.expanded_tables.insert(key.clone()) {
            self.expanded_tables.remove(&key);
            cx.notify();
            return;
        }

        let Some(conn_id) = self.active_connection_id else {
            return;
        };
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
        namespace: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        self.add_tab(format!("{table}"), sql.clone(), window, cx);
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
            self.status_message = Some("Not connected — select a connection first.".into());
            cx.notify();
            return;
        };
        let Some(live) = self.live_connections.get(&conn_id) else {
            self.status_message = Some("Connection is not active — click Connect first.".into());
            cx.notify();
            return;
        };

        let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        tab.result.begin_execution();
        tab.selected_row = None;
        tab.selected_col = None;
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

            // Stream events incrementally without blocking the UI thread
            while let Some(ev) = events.recv().await {
                let mut finished_meta: Option<(bool, u64, Option<usize>, Option<String>)> = None;
                match &ev {
                    QueryEvent::Complete {
                        total_rows_streamed,
                        duration_ms,
                        ..
                    } => {
                        finished_meta = Some((true, *duration_ms, Some(*total_rows_streamed), None));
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
                                ws.status_message = match tab.result.status {
                                    ExecutionStatus::Completed => Some(format!(
                                        "Completed in {} ms ({} rows)",
                                        tab.result.duration_ms,
                                        tab.result.total_rows_seen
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
                    // Refresh session info (e.g. transaction state) and history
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
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let sql = tab.editor.read(cx).value().to_string();
        if sql.trim().is_empty() {
            return;
        }
        let saved = SavedQuery {
            id: Uuid::new_v4(),
            name: format!("{} ({})", tab.title, Utc::now().format("%H:%M:%S")),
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
        let mode = match self.preferences.theme {
            ThemePreference::Dark => ThemeMode::Dark,
            ThemePreference::Light => ThemeMode::Light,
        };
        Theme::change(mode, Some(window), cx);
        if let Ok(guard) = self.store.lock() {
            let _ = guard.save_preferences(&self.preferences);
        }
        cx.notify();
    }

    fn copy_selected_cell(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            if let (Some(r), Some(c)) = (tab.selected_row, tab.selected_col) {
                if let Some(val) = tab.result.visible_row(r).and_then(|row| row.get(c)) {
                    let text = val.to_display_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.status_message = Some("Copied cell to clipboard.".into());
                    cx.notify();
                }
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

    fn copy_text(&mut self, text: String, label: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status_message = Some(format!("Copied {label} to clipboard."));
        cx.notify();
    }

    fn copy_cell_at(&mut self, visible_idx: usize, col_idx: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            if let Some(val) = tab.result.visible_row(visible_idx).and_then(|r| r.get(col_idx)) {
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

    fn open_select_template(
        &mut self,
        namespace: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self.active_engine();
        let qualified = quote_qualified(engine, Some(&namespace), &table);
        let sql = format!("SELECT *\nFROM {qualified}\nLIMIT 100;\n");
        self.add_tab(format!("SELECT {table}"), sql, window, cx);
    }

    fn count_table_rows(
        &mut self,
        namespace: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self.active_engine();
        let qualified = quote_qualified(engine, Some(&namespace), &table);
        let sql = format!("SELECT COUNT(*) AS row_count FROM {qualified};");
        self.add_tab(format!("COUNT {table}"), sql.clone(), window, cx);
        self.execute_sql(sql, cx);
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

    // --- UI Rendering Sections ---

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let active_live = self
            .active_connection_id
            .and_then(|id| self.live_connections.get(&id));
        let is_running = self
            .tabs
            .get(self.active_tab_idx)
            .map(|t| t.result.status == ExecutionStatus::Running)
            .unwrap_or(false);
        let tx_state = active_live
            .and_then(|l| l.session_info.as_ref())
            .map(|i| i.transaction_state)
            .unwrap_or(TransactionState::Idle);

        div()
            .h(px(40.0))
            .px_3()
            .bg(theme.secondary)
            .border_b_1()
            .border_color(theme.border)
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
                            .font_weight(FontWeight::BOLD)
                            .text_sm()
                            .text_color(theme.foreground)
                            .pr_2()
                            .child("dbmng"),
                    )
                    .child(
                        Button::new("tb-run")
                            .primary()
                            .xsmall()
                            .label("▶ Run (Ctrl+Enter)")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.run_statement_at_cursor(cx);
                            })),
                    )
                    .child(
                        Button::new("tb-run-all")
                            .xsmall()
                            .label("▶▶ Run All")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.run_all_statements(cx);
                            })),
                    )
                    .when(is_running, |el| {
                        el.child(
                            Button::new("tb-cancel")
                                .danger()
                                .xsmall()
                                .label("■ Cancel (Esc)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_active_query(cx);
                                })),
                        )
                    })
                    .when(active_live.is_some(), |el| {
                        el.child(div().w(px(1.0)).h(px(18.0)).bg(theme.border))
                            .child(
                                Button::new("tb-tx-begin")
                                    .ghost()
                                    .xsmall()
                                    .label("BEGIN")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_tx_command("BEGIN", cx);
                                    })),
                            )
                            .child(
                                Button::new("tb-tx-commit")
                                    .ghost()
                                    .xsmall()
                                    .label("COMMIT")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_tx_command("COMMIT", cx);
                                    })),
                            )
                            .child(
                                Button::new("tb-tx-rollback")
                                    .ghost()
                                    .xsmall()
                                    .label("ROLLBACK")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_tx_command("ROLLBACK", cx);
                                    })),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .text_xs()
                                    .bg(if tx_state == TransactionState::InTransaction {
                                        hsla(38.0 / 360.0, 0.8, 0.45, 0.25)
                                    } else {
                                        theme.muted
                                    })
                                    .text_color(theme.foreground)
                                    .child(tx_state.label()),
                            )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("tb-save-query")
                            .ghost()
                            .xsmall()
                            .label("Save Query")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_current_query(cx);
                            })),
                    )
                    .when(active_live.is_some(), |el| {
                        el.child(
                            Button::new("tb-disconnect")
                                .ghost()
                                .xsmall()
                                .label("Disconnect")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.disconnect_active(cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("tb-theme")
                            .ghost()
                            .xsmall()
                            .label(match self.preferences.theme {
                                ThemePreference::Dark => "☀ Light",
                                ThemePreference::Light => "☾ Dark",
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_theme(window, cx);
                            })),
                    )
                    .child(
                        Button::new("tb-new-conn")
                            .xsmall()
                            .label("+ Connection")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_connection_modal(None, window, cx);
                            })),
                    ),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();

        div()
            .size_full()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            // Connections header + list
            .child(
                div()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child("CONNECTIONS"),
                    )
                    .child(
                        Button::new("sb-add-conn")
                            .ghost()
                            .xsmall()
                            .label("+")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_connection_modal(None, window, cx);
                            })),
                    ),
            )
            .child({
                let conn_h = ((self.connections.len().max(1) as f32) * 30.0 + 10.0).min(180.0);
                div()
                    .h(px(conn_h))
                    .overflow_y_scrollbar()
                    .p_1()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .children(self.connections.iter().map(|cfg| {
                        let id = cfg.id;
                        let is_active = self.active_connection_id == Some(id);
                        let is_live = self.live_connections.contains_key(&id);
                        let is_connecting = self.connecting_id == Some(id);
                        let badge = match cfg.engine {
                            DatabaseEngine::Postgres => "PG",
                            DatabaseEngine::MySql => "MY",
                        };
                        let cfg_edit = cfg.clone();
                        let cfg_menu_edit = cfg.clone();
                        let view = cx.entity().downgrade();

                        div()
                            .id(ElementId::Name(format!("conn-{id}").into()))
                            .px_2()
                            .py_1()
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(if is_active {
                                theme.accent
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            })
                            .hover(|s| s.bg(theme.accent))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.connect_or_activate(id, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .w(px(7.0))
                                            .h(px(7.0))
                                            .rounded_full()
                                            .bg(if is_live {
                                                hsla(142.0 / 360.0, 0.7, 0.45, 1.0)
                                            } else if is_connecting {
                                                hsla(42.0 / 360.0, 0.9, 0.5, 1.0)
                                            } else {
                                                theme.muted_foreground
                                            }),
                                    )
                                    .child(
                                        div()
                                            .px_1()
                                            .rounded(px(3.0))
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .bg(theme.muted)
                                            .text_color(theme.foreground)
                                            .child(badge),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(cfg.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .child(
                                        Button::new(ElementId::Name(format!("edit-{id}").into()))
                                            .ghost()
                                            .xsmall()
                                            .label("✎")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_connection_modal(
                                                    Some(cfg_edit.clone()),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new(ElementId::Name(format!("del-{id}").into()))
                                            .ghost()
                                            .xsmall()
                                            .label("✕")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.delete_connection(id, cx);
                                            })),
                                    ),
                            )
                            .context_menu(move |menu, _, _| {
                                let v1 = view.clone();
                                let v2 = view.clone();
                                let v3 = view.clone();
                                let v4 = view.clone();
                                let cfg_for_edit = cfg_menu_edit.clone();
                                let mut m = if is_live {
                                    menu.item(PopupMenuItem::new("Disconnect").on_click(
                                        move |_, _, cx| {
                                            let _ = v1.update(cx, |ws, cx| {
                                                ws.disconnect_connection(id, cx);
                                            });
                                        },
                                    ))
                                } else {
                                    menu.item(PopupMenuItem::new("Connect").on_click(
                                        move |_, _, cx| {
                                            let _ = v1.update(cx, |ws, cx| {
                                                ws.connect_or_activate(id, cx);
                                            });
                                        },
                                    ))
                                };
                                m = m
                                    .item(PopupMenuItem::new("New Query Tab").on_click(
                                        move |_, window, cx| {
                                            let _ = v2.update(cx, |ws, cx| {
                                                ws.connect_or_activate(id, cx);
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
                                    .item(
                                        PopupMenuItem::new("Delete Connection").danger().on_click(
                                            move |_, _, cx| {
                                                let _ = v4.update(cx, |ws, cx| {
                                                    ws.delete_connection(id, cx);
                                                });
                                            },
                                        ),
                                    );
                                m
                            })
                    }))
            })
            // Sidebar sub-tabs: Explorer | Saved | History
            .child(
                div()
                    .px_2()
                    .py_1()
                    .border_y_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new("sb-tab-explorer")
                            .xsmall()
                            .when(self.sidebar_tab == SidebarTab::Explorer, |b| b.primary())
                            .when(self.sidebar_tab != SidebarTab::Explorer, |b| b.ghost())
                            .label("Explorer")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_tab = SidebarTab::Explorer;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sb-tab-saved")
                            .xsmall()
                            .when(self.sidebar_tab == SidebarTab::Saved, |b| b.primary())
                            .when(self.sidebar_tab != SidebarTab::Saved, |b| b.ghost())
                            .label("Saved")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_tab = SidebarTab::Saved;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sb-tab-history")
                            .xsmall()
                            .when(self.sidebar_tab == SidebarTab::History, |b| b.primary())
                            .when(self.sidebar_tab != SidebarTab::History, |b| b.ghost())
                            .label("History")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_tab = SidebarTab::History;
                                cx.notify();
                            })),
                    ),
            )
            // Lower sidebar content
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p_2()
                    .child(match self.sidebar_tab {
                        SidebarTab::Explorer => self.render_explorer(cx).into_any_element(),
                        SidebarTab::Saved => self.render_saved_queries(cx).into_any_element(),
                        SidebarTab::History => self.render_history(cx).into_any_element(),
                    }),
            )
    }

    fn render_explorer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(live) = self
            .active_connection_id
            .and_then(|id| self.live_connections.get(&id))
        else {
            return div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Click a connection above to browse databases, schemas, tables, and columns.")
                .into_any_element();
        };

        let model = live.catalog.namespace_model;
        let mut nodes: Vec<AnyElement> = Vec::new();

        for db in &live.catalog.databases {
            let db_name = db.name.clone();
            let expanded = self.expanded_dbs.contains(&db_name);
            let db_click = db_name.clone();
            let db_menu_toggle = db_name.clone();
            let db_menu_copy = db_name.clone();
            let view_db = cx.entity().downgrade();

            nodes.push(
                div()
                    .id(ElementId::Name(format!("db-{db_name}").into()))
                    .px_1()
                    .py(px(3.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent))
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .font_weight(if db.is_current {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(theme.foreground)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_expand_database(db_click.clone(), cx);
                    }))
                    .child(if expanded { "▾" } else { "▸" })
                    .child(format!("🗄 {}", db_name))
                    .context_menu(move |menu, _, _| {
                        let v1 = view_db.clone();
                        let v2 = view_db.clone();
                        let v3 = view_db.clone();
                        let db_t = db_menu_toggle.clone();
                        let db_c = db_menu_copy.clone();
                        menu.item(
                            PopupMenuItem::new(if expanded { "Collapse" } else { "Expand" })
                                .on_click(move |_, _, cx| {
                                    let _ = v1.update(cx, |ws, cx| {
                                        ws.toggle_expand_database(db_t.clone(), cx);
                                    });
                                }),
                        )
                        .item(PopupMenuItem::new("Refresh Catalog").on_click(move |_, _, cx| {
                            let _ = v2.update(cx, |ws, cx| {
                                ws.refresh_active_catalog(cx);
                            });
                        }))
                        .separator()
                        .item(PopupMenuItem::new("Copy Database Name").on_click(
                            move |_, _, cx| {
                                let _ = v3.update(cx, |ws, cx| {
                                    ws.copy_text(db_c.clone(), "database name", cx);
                                });
                            },
                        ))
                    })
                    .into_any_element(),
            );

            if !expanded {
                continue;
            }

            match model {
                NamespaceModel::DatabaseAsSchema => {
                    // MySQL: show tables directly under the database node
                    if let Some(tables) = live.catalog.get_tables(&db_name, &db_name) {
                        for tbl in tables {
                            self.push_table_tree_nodes(
                                &mut nodes,
                                live,
                                &db_name,
                                &db_name,
                                tbl,
                                14.0,
                                cx,
                            );
                        }
                    }
                }
                NamespaceModel::DatabaseAndSchema => {
                    // PostgreSQL: show schemas under the database node
                    if let Some(schemas) = live.catalog.namespaces.get(&db_name) {
                        for ns in schemas.iter().filter(|n| !n.is_system) {
                            let ns_name = ns.name.clone();
                            let ns_expanded = self
                                .expanded_namespaces
                                .contains(&(db_name.clone(), ns_name.clone()));
                            let db_c = db_name.clone();
                            let ns_c = ns_name.clone();

                            nodes.push(
                                div()
                                    .id(ElementId::Name(format!("ns-{db_name}-{ns_name}").into()))
                                    .pl(px(14.0))
                                    .pr_1()
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.accent))
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_expand_namespace(
                                            db_c.clone(),
                                            ns_c.clone(),
                                            cx,
                                        );
                                    }))
                                    .child(if ns_expanded { "▾" } else { "▸" })
                                    .child(format!("📁 {ns_name}"))
                                    .into_any_element(),
                            );

                            if ns_expanded {
                                if let Some(tables) = live.catalog.get_tables(&db_name, &ns_name) {
                                    for tbl in tables {
                                        self.push_table_tree_nodes(
                                            &mut nodes,
                                            live,
                                            &db_name,
                                            &ns_name,
                                            tbl,
                                            28.0,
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

        div().flex().flex_col().gap(px(1.0)).children(nodes).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn push_table_tree_nodes(
        &self,
        nodes: &mut Vec<AnyElement>,
        live: &LiveConnection,
        db_name: &str,
        ns_name: &str,
        tbl: &dbmng_database::TableInfo,
        indent: f32,
        cx: &mut Context<Self>,
    ) {
        let theme = cx.theme().clone();
        let t_name = tbl.name.clone();
        let expanded = self
            .expanded_tables
            .contains(&(db_name.to_string(), ns_name.to_string(), t_name.clone()));

        let db_c = db_name.to_string();
        let ns_c = ns_name.to_string();
        let t_c = t_name.clone();
        let ns_browse = ns_name.to_string();
        let t_browse = t_name.clone();
        let db_menu = db_name.to_string();
        let ns_menu = ns_name.to_string();
        let t_menu = t_name.clone();
        let engine = live.config.engine;
        let view_tbl = cx.entity().downgrade();
        let icon = match tbl.kind {
            TableKind::Table => "⊞",
            TableKind::View | TableKind::MaterializedView => "◈",
        };

        nodes.push(
            div()
                .id(ElementId::Name(
                    format!("tbl-{db_name}-{ns_name}-{t_name}").into(),
                ))
                .pl(px(indent))
                .pr_1()
                .py(px(2.0))
                .rounded(px(4.0))
                .hover(|s| s.bg(theme.accent))
                .flex()
                .items_center()
                .justify_between()
                .gap_1()
                .child(
                    div()
                        .id(ElementId::Name(
                            format!("tblexp-{db_name}-{ns_name}-{t_name}").into(),
                        ))
                        .flex()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .text_xs()
                        .text_color(theme.foreground)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_expand_table(db_c.clone(), ns_c.clone(), t_c.clone(), cx);
                        }))
                        .child(if expanded { "▾" } else { "▸" })
                        .child(format!("{icon} {t_name}")),
                )
                .child(
                    Button::new(ElementId::Name(
                        format!("browse-{db_name}-{ns_name}-{t_name}").into(),
                    ))
                    .ghost()
                    .xsmall()
                    .label("Browse")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.browse_table(ns_browse.clone(), t_browse.clone(), window, cx);
                    })),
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
                                ws.browse_table(ns1.clone(), t1.clone(), window, cx);
                            });
                        },
                    ))
                    .item(PopupMenuItem::new("New SELECT Query").on_click(
                        move |_, window, cx| {
                            let _ = v2.update(cx, |ws, cx| {
                                ws.open_select_template(ns2.clone(), t2.clone(), window, cx);
                            });
                        },
                    ))
                    .item(PopupMenuItem::new("Count Rows").on_click(
                        move |_, window, cx| {
                            let _ = v3.update(cx, |ws, cx| {
                                ws.count_table_rows(ns3.clone(), t3.clone(), window, cx);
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
                                ws.toggle_expand_table(db4.clone(), ns4.clone(), t4.clone(), cx);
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
                    let pk = if col.is_primary_key { "🔑 " } else { "" };
                    nodes.push(
                        div()
                            .pl(px(indent + 16.0))
                            .py(px(1.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .text_color(theme.foreground)
                                    .child(format!("{pk}{}", col.name)),
                            )
                            .child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(col.data_type.clone()),
                            )
                            .into_any_element(),
                    );
                }
            }
        }
    }

    fn render_saved_queries(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        if self.saved_queries.is_empty() {
            return div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("No saved queries yet. Press Ctrl+S or click Save Query.")
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(self.saved_queries.iter().map(|q| {
                let name = q.name.clone();
                let sql = q.sql.clone();
                let q_id = q.id;
                let name_m = q.name.clone();
                let sql_m = q.sql.clone();
                let sql_copy = q.sql.clone();
                let view_sq = cx.entity().downgrade();
                div()
                    .id(ElementId::Name(format!("sq-{}", q.id).into()))
                    .p_2()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_tab(name.clone(), sql.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(q.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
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
        let theme = cx.theme().clone();
        if self.query_history.is_empty() {
            return div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("No query history yet.")
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(self.query_history.iter().map(|h| {
                let sql = h.sql.clone();
                div()
                    .id(ElementId::Name(format!("hist-{}", h.id).into()))
                    .p_2()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_tab("History".into(), sql.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .text_color(if h.success {
                                        hsla(142.0 / 360.0, 0.7, 0.45, 1.0)
                                    } else {
                                        theme.danger
                                    })
                                    .child(if h.success { "OK" } else { "ERR" }),
                            )
                            .child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{} ms", h.duration_ms)),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground)
                            .truncate()
                            .child(h.sql.replace('\n', " ")),
                    )
            }))
            .into_any_element()
    }

    fn render_editor_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let active_tab = self.tabs.get(self.active_tab_idx);

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            // Tab bar
            .child(
                div()
                    .h(px(32.0))
                    .px_2()
                    .bg(theme.secondary)
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(self.tabs.iter().enumerate().map(|(idx, tab)| {
                        let is_active = idx == self.active_tab_idx;
                        let view_tab = cx.entity().downgrade();
                        div()
                            .id(ElementId::Name(format!("tab-{}", tab.id).into()))
                            .px_2()
                            .h(px(26.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .bg(if is_active {
                                theme.background
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            })
                            .border_1()
                            .border_color(if is_active {
                                theme.border
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            })
                            .flex()
                            .items_center()
                            .gap_2()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.active_tab_idx = idx;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .child(tab.title.clone()),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(format!("tab-close-{}", tab.id).into()))
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .hover(|s| s.text_color(theme.foreground))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.close_tab(idx, window, cx);
                                    }))
                                    .child("✕"),
                            )
                            .context_menu(move |menu, _, _| {
                                let v1 = view_tab.clone();
                                let v2 = view_tab.clone();
                                let v3 = view_tab.clone();
                                let v4 = view_tab.clone();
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
                            })
                    }))
                    .child(
                        Button::new("btn-new-tab")
                            .ghost()
                            .xsmall()
                            .label("+")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let n = this.tabs.len() + 1;
                                this.add_tab(format!("Query {n}"), String::new(), window, cx);
                            })),
                    ),
            )
            // SQL Code Editor
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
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
            // Non-blocking advisory diagnostics strip
            .when_some(active_tab.filter(|t| !t.diagnostics.is_empty()), |el, tab| {
                let first = &tab.diagnostics[0];
                el.child(
                    div()
                        .px_3()
                        .py_1()
                        .bg(hsla(38.0 / 360.0, 0.7, 0.4, 0.15))
                        .border_t_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "SQL Diagnostic ({}): Ln {}, Col {} — {}",
                            tab.diagnostics.len(),
                            first.line,
                            first.column,
                            first.message
                        )),
                )
            })
    }

    fn render_results_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return div().size_full().into_any_element();
        };

        let result = &tab.result;
        let page_range = result.current_page_range();
        let page_row_count = page_range.len();
        let page_start = page_range.start;
        let current_page = result.current_page;
        let total_pages = result.total_pages();
        let col_count = result.columns.len();

        div()
            .size_full()
            .bg(theme.background)
            .flex()
            .flex_col()
            // Result toolbar
            .child(
                div()
                    .h(px(36.0))
                    .px_3()
                    .bg(theme.secondary)
                    .border_y_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(210.0)).child(Input::new(&tab.filter_input).xsmall()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!(
                                        "{} rows{}",
                                        result.visible_row_count(),
                                        if result.truncated { " (buffer cap)" } else { "" }
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("res-prev")
                                    .ghost()
                                    .xsmall()
                                    .label("‹")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(tab) = this.tabs.get_mut(this.active_tab_idx) {
                                            let prev = tab.result.current_page.saturating_sub(1);
                                            tab.result.set_page(prev);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .px_1()
                                    .child(format!("Page {} / {}", current_page + 1, total_pages)),
                            )
                            .child(
                                Button::new("res-next")
                                    .ghost()
                                    .xsmall()
                                    .label("›")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(tab) = this.tabs.get_mut(this.active_tab_idx) {
                                            let next = tab.result.current_page + 1;
                                            tab.result.set_page(next);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(div().w(px(1.0)).h(px(16.0)).bg(theme.border))
                            .child(
                                Button::new("res-copy-cell")
                                    .ghost()
                                    .xsmall()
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
                                    .label("Export CSV")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_csv(cx);
                                    })),
                            ),
                    ),
            )
            // Body: Error | Empty/DML | Virtualized Table
            .child(div().flex_1().min_h_0().flex().flex_col().child(
                if let Some(err) = &result.error {
                    div()
                        .p_4()
                        .m_3()
                        .rounded(px(6.0))
                        .bg(hsla(0.0, 0.65, 0.4, 0.15))
                        .border_1()
                        .border_color(theme.danger)
                        .text_sm()
                        .text_color(theme.danger)
                        .child(err.to_string())
                        .into_any_element()
                } else if col_count == 0 {
                    let msg = match result.status {
                        ExecutionStatus::Idle => "Execute a query (Ctrl+Enter) to view results.",
                        ExecutionStatus::Running => "Executing query...",
                        ExecutionStatus::Cancelled => "Query cancelled.",
                        ExecutionStatus::Completed => {
                            if let Some(affected) = result.rows_affected {
                                return div()
                                    .p_4()
                                    .text_sm()
                                    .text_color(theme.foreground)
                                    .child(format!(
                                        "Statement completed in {} ms. Rows affected: {affected}.",
                                        result.duration_ms
                                    ))
                                    .into_any_element();
                            }
                            "Statement completed with no result rows."
                        }
                        ExecutionStatus::Failed => "Query failed.",
                    };
                    div()
                        .p_4()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(msg)
                        .into_any_element()
                } else {
                    let col_width = 160.0_f32;
                    let total_width = (col_count as f32 * col_width) + 52.0;
                    let sort_col = result.sort_column;
                    let sort_dir = result.sort_direction;

                    // Header row
                    let header = div()
                        .w(px(total_width))
                        .h(px(28.0))
                        .bg(theme.secondary)
                        .border_b_1()
                        .border_color(theme.border)
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .w(px(52.0))
                                .px_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("#"),
                        )
                        .children(result.columns.iter().enumerate().map(|(c_idx, col)| {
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
                                .w(px(col_width))
                                .h_full()
                                .px_2()
                                .border_l_1()
                                .border_color(theme.border)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(tab) = this.tabs.get_mut(this.active_tab_idx) {
                                        tab.result.toggle_sort(c_idx);
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .child(format!("{}{indicator}", col.name)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(col.native_type.clone()),
                                )
                        }));

                    // Virtualized rows using GPUI uniform_list (O(visible_rows))
                    let list = uniform_list(
                        "result-grid-rows",
                        page_row_count,
                        cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                            let theme = cx.theme().clone();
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
                                    theme.accent
                                } else if rel_idx % 2 == 1 {
                                    theme.secondary.opacity(0.4)
                                } else {
                                    theme.background
                                };

                                rendered.push(
                                    div()
                                        .w(px(total_width))
                                        .h(px(26.0))
                                        .bg(row_bg)
                                        .border_b_1()
                                        .border_color(theme.border.opacity(0.5))
                                        .flex()
                                        .items_center()
                                        .child(
                                            div()
                                                .w(px(52.0))
                                                .px_2()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("{}", visible_idx + 1)),
                                        )
                                        .children(row.iter().enumerate().map(|(c_idx, val)| {
                                            let cell = format_cell(val);
                                            let cell_filter_val = if cell.is_null {
                                                None
                                            } else {
                                                Some(cell.text.clone())
                                            };
                                            let is_cell_selected = is_row_selected
                                                && tab.selected_col == Some(c_idx);
                                            let view_cell = cx.entity().downgrade();
                                            div()
                                                .id(ElementId::Name(
                                                    format!("cell-{visible_idx}-{c_idx}").into(),
                                                ))
                                                .w(px(col_width))
                                                .h_full()
                                                .px_2()
                                                .border_l_1()
                                                .border_color(theme.border.opacity(0.4))
                                                .when(is_cell_selected, |el| {
                                                    el.border_1().border_color(theme.primary)
                                                })
                                                .flex()
                                                .items_center()
                                                .when(cell.align_right, |el| el.justify_end())
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(tab) =
                                                        this.tabs.get_mut(this.active_tab_idx)
                                                    {
                                                        tab.selected_row = Some(visible_idx);
                                                        tab.selected_col = Some(c_idx);
                                                        cx.notify();
                                                    }
                                                }))
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .truncate()
                                                        .text_color(if cell.is_null {
                                                            theme.muted_foreground
                                                        } else {
                                                            theme.foreground
                                                        })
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

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let conn_text = if let Some(live) = self
            .active_connection_id
            .and_then(|id| self.live_connections.get(&id))
        {
            format!(
                "● {} ({}) — {}",
                live.config.name,
                live.config.engine.display_name(),
                live.config.summary()
            )
        } else {
            "○ Disconnected".to_string()
        };

        let status = self
            .status_message
            .clone()
            .unwrap_or_else(|| "Ready".to_string());

        div()
            .h(px(26.0))
            .px_3()
            .bg(theme.secondary)
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .justify_between()
            .text_xs()
            .child(div().text_color(theme.foreground).child(conn_text))
            .child(div().text_color(theme.muted_foreground).child(status))
    }
}

impl Render for DbmngWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();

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
                if this.connection_modal.is_some() {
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
            .on_action(cx.listener(|this, _: &SaveQueryAction, _, cx| {
                this.save_current_query(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleTheme, window, cx| {
                this.toggle_theme(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewConnection, window, cx| {
                this.open_connection_modal(None, window, cx);
            }))
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .flex()
            .flex_col()
            .child(self.render_toolbar(cx))
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("main-h-split")
                        .child(
                            resizable_panel()
                                .size(px(270.0))
                                .size_range(px(200.0)..px(460.0))
                                .child(self.render_sidebar(cx)),
                        )
                        .child(
                            resizable_panel().child(
                                v_resizable("editor-result-v-split")
                                    .child(
                                        resizable_panel()
                                            .size(px(280.0))
                                            .size_range(px(140.0)..px(900.0))
                                            .child(self.render_editor_panel(cx)),
                                    )
                                    .child(
                                        resizable_panel()
                                            .size_range(px(140.0)..px(900.0))
                                            .child(self.render_results_panel(cx)),
                                    ),
                            ),
                        ),
                ),
            )
            .child(self.render_status_bar(cx))
            .when_some(self.connection_modal.clone(), |el, modal| el.child(modal))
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
        KeyBinding::new("ctrl-s", SaveQueryAction, None),
        KeyBinding::new("ctrl-shift-t", ToggleTheme, None),
        KeyBinding::new("ctrl-n", NewConnection, None),
    ]);
}
