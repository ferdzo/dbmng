use std::collections::HashMap;
use std::sync::Arc;

use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseEngine, ProviderDescriptor, SshAuthMethod,
    SshTunnelConfig, TlsConfig, TlsMode,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Selectable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use uuid::Uuid;

use crate::runtime::AppRuntime;
use crate::theme::GraphitePalette;

/// Event emitted when the connection dialog saves or closes.
#[derive(Debug, Clone)]
pub enum ConnectionModalEvent {
    Saved {
        config: ConnectionConfig,
        password: Option<String>,
        ssh_secret: Option<String>,
        connect_immediately: bool,
    },
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormTab {
    General,
    Tls,
    Ssh,
}

#[derive(Debug, Clone)]
struct ProviderDraft {
    name: String,
    host: String,
    port: String,
    database: String,
    username: String,
    tls_mode: TlsMode,
    read_only: bool,
    ca_cert: String,
}

pub struct ConnectionModal {
    editing_id: Option<Uuid>,
    engine: DatabaseEngine,
    form_tab: FormTab,
    tls_mode: TlsMode,
    read_only: bool,
    environment: Option<String>,
    ssh_enabled: bool,
    ssh_auth_method: SshAuthMethod,
    palette: GraphitePalette,
    drafts: HashMap<DatabaseEngine, ProviderDraft>,

    search_input: Entity<InputState>,
    search_query: String,
    name_input: Entity<InputState>,
    group_input: Entity<InputState>,
    host_input: Entity<InputState>,
    port_input: Entity<InputState>,
    database_input: Entity<InputState>,
    username_input: Entity<InputState>,
    password_input: Entity<InputState>,
    ca_cert_input: Entity<InputState>,
    ssh_host_input: Entity<InputState>,
    ssh_port_input: Entity<InputState>,
    ssh_user_input: Entity<InputState>,
    ssh_key_path_input: Entity<InputState>,
    ssh_secret_input: Entity<InputState>,

    test_status: Option<Result<String, String>>,
    detected_databases: Vec<String>,
    testing: bool,
    runtime: Arc<AppRuntime>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ConnectionModalEvent> for ConnectionModal {}

impl ConnectionModal {
    pub fn new(
        existing: Option<(ConnectionConfig, Option<String>, Option<String>)>,
        palette: GraphitePalette,
        runtime: Arc<AppRuntime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let existing_ssh = existing
            .as_ref()
            .and_then(|(cfg, _, _)| cfg.ssh_tunnel.clone());
        let existing_ssh_secret = existing
            .as_ref()
            .and_then(|(_, _, s)| s.clone())
            .unwrap_or_default();

        let (
            editing_id,
            engine,
            tls_mode,
            read_only,
            environment,
            group,
            name,
            host,
            port,
            database,
            user,
            pwd,
            ca,
        ) = if let Some((cfg, pwd, _)) = existing {
            (
                Some(cfg.id),
                cfg.engine,
                cfg.tls.mode,
                cfg.read_only,
                cfg.environment,
                cfg.group.unwrap_or_default(),
                cfg.name,
                cfg.host,
                cfg.port.to_string(),
                cfg.database.unwrap_or_default(),
                cfg.username,
                pwd.unwrap_or_default(),
                cfg.tls.ca_cert_path.unwrap_or_default(),
            )
        } else if let Some(default_desc) = runtime.registry.descriptors().into_iter().next() {
            (
                None,
                default_desc.engine,
                TlsMode::Prefer,
                false,
                None,
                String::new(),
                format!("Local {}", default_desc.display_name),
                "127.0.0.1".to_string(),
                default_desc.default_port.to_string(),
                String::new(),
                default_desc.default_username.to_string(),
                String::new(),
                String::new(),
            )
        } else {
            (
                None,
                DatabaseEngine::Postgres,
                TlsMode::Prefer,
                false,
                None,
                String::new(),
                "Local PostgreSQL".to_string(),
                "127.0.0.1".to_string(),
                "5432".to_string(),
                String::new(),
                "postgres".to_string(),
                String::new(),
                String::new(),
            )
        };

        let make_input = |val: String,
                          placeholder: &'static str,
                          masked: bool,
                          window: &mut Window,
                          cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(val);
                if masked {
                    state = state.masked(true);
                }
                state
            })
        };

        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search database engines..."));
        let sub_search = cx.subscribe(&search_input, |this, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = input.read(cx).value().to_string();
                cx.notify();
            }
        });

        let ssh_enabled = existing_ssh.as_ref().is_some_and(|s| s.enabled);
        let ssh_auth_method = existing_ssh
            .as_ref()
            .map(|s| s.auth_method)
            .unwrap_or(SshAuthMethod::Agent);
        let ssh_host = existing_ssh
            .as_ref()
            .map(|s| s.host.clone())
            .unwrap_or_default();
        let ssh_port = existing_ssh
            .as_ref()
            .map(|s| s.port.to_string())
            .unwrap_or_else(|| "22".to_string());
        let ssh_user = existing_ssh
            .as_ref()
            .map(|s| s.username.clone())
            .unwrap_or_default();
        let ssh_key_path = existing_ssh
            .as_ref()
            .and_then(|s| s.key_path.clone())
            .unwrap_or_default();

        Self {
            editing_id,
            engine,
            form_tab: FormTab::General,
            tls_mode,
            read_only,
            environment,
            ssh_enabled,
            ssh_auth_method,
            palette,
            drafts: HashMap::new(),
            search_input,
            search_query: String::new(),
            name_input: make_input(name, "Connection name", false, window, cx),
            group_input: make_input(group, "Optional folder / group", false, window, cx),
            host_input: make_input(host, "127.0.0.1", false, window, cx),
            port_input: make_input(port, "5432", false, window, cx),
            database_input: make_input(database, "Optional", false, window, cx),
            username_input: make_input(user, "Username", false, window, cx),
            password_input: make_input(pwd, "Password", true, window, cx),
            ca_cert_input: make_input(ca, "Optional CA certificate PEM path", false, window, cx),
            ssh_host_input: make_input(ssh_host, "bastion.example.com", false, window, cx),
            ssh_port_input: make_input(ssh_port, "22", false, window, cx),
            ssh_user_input: make_input(ssh_user, "ubuntu", false, window, cx),
            ssh_key_path_input: make_input(
                ssh_key_path,
                "~/.ssh/id_ed25519",
                false,
                window,
                cx,
            ),
            ssh_secret_input: make_input(
                existing_ssh_secret,
                "Passphrase or SSH password",
                true,
                window,
                cx,
            ),
            test_status: None,
            detected_databases: Vec::new(),
            testing: false,
            runtime,
            _subscriptions: vec![sub_search],
        }
    }

    fn descriptor(&self) -> Option<ProviderDescriptor> {
        self.runtime.registry.descriptor(self.engine)
    }

    fn select_engine(&mut self, next: DatabaseEngine, window: &mut Window, cx: &mut Context<Self>) {
        if self.engine == next || self.testing {
            return;
        }
        // Save current non-secret draft for the previous provider
        let current_draft = ProviderDraft {
            name: self.name_input.read(cx).value().to_string(),
            host: self.host_input.read(cx).value().to_string(),
            port: self.port_input.read(cx).value().to_string(),
            database: self.database_input.read(cx).value().to_string(),
            username: self.username_input.read(cx).value().to_string(),
            tls_mode: self.tls_mode,
            read_only: self.read_only,
            ca_cert: self.ca_cert_input.read(cx).value().to_string(),
        };
        self.drafts.insert(self.engine, current_draft);

        self.engine = next;
        let desc = self.descriptor();
        let is_file = desc.as_ref().map(|d| d.is_file_based).unwrap_or(false);
        let next_draft = self
            .drafts
            .get(&next)
            .cloned()
            .unwrap_or_else(|| ProviderDraft {
                name: format!(
                    "Local {}",
                    desc.as_ref()
                        .map(|d| d.display_name)
                        .unwrap_or(next.display_name())
                ),
                host: if is_file {
                    String::new()
                } else {
                    "127.0.0.1".into()
                },
                port: desc
                    .as_ref()
                    .map(|d| d.default_port)
                    .unwrap_or_else(|| next.default_port())
                    .to_string(),
                database: if is_file {
                    ":memory:".into()
                } else {
                    String::new()
                },
                username: desc
                    .as_ref()
                    .map(|d| d.default_username)
                    .unwrap_or("")
                    .into(),
                tls_mode: if is_file {
                    TlsMode::Disable
                } else {
                    TlsMode::Prefer
                },
                read_only: false,
                ca_cert: String::new(),
            });

        if is_file {
            self.form_tab = FormTab::General;
        }

        self.name_input
            .update(cx, |s, cx| s.set_value(next_draft.name, window, cx));
        self.host_input
            .update(cx, |s, cx| s.set_value(next_draft.host, window, cx));
        self.port_input
            .update(cx, |s, cx| s.set_value(next_draft.port, window, cx));
        self.database_input
            .update(cx, |s, cx| s.set_value(next_draft.database, window, cx));
        self.username_input
            .update(cx, |s, cx| s.set_value(next_draft.username, window, cx));
        // Never copy passwords across providers (Graphite v0.2.0 security rule)
        self.password_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.ca_cert_input
            .update(cx, |s, cx| s.set_value(next_draft.ca_cert, window, cx));
        self.tls_mode = next_draft.tls_mode;
        self.read_only = next_draft.read_only;
        self.test_status = None;
        self.detected_databases.clear();
        cx.notify();
    }

    fn build_config(&self, cx: &App) -> (ConnectionConfig, ConnectionCredentials) {
        let name = self.name_input.read(cx).value().to_string();
        let host = self.host_input.read(cx).value().to_string();
        let port = self
            .port_input
            .read(cx)
            .value()
            .parse::<u16>()
            .unwrap_or_else(|_| self.engine.default_port());
        let db = self.database_input.read(cx).value().to_string();
        let username = self.username_input.read(cx).value().to_string();
        let password = self.password_input.read(cx).value().to_string();
        let ca_cert = self.ca_cert_input.read(cx).value().to_string();

        let is_file = self.engine.is_file_based();
        let mut cfg = ConnectionConfig::new(
            if name.trim().is_empty() {
                if is_file {
                    format!("Local {}", self.engine.display_name())
                } else {
                    format!("{}@{host}", self.engine.display_name())
                }
            } else {
                name.trim().to_string()
            },
            self.engine,
            if is_file {
                String::new()
            } else if host.trim().is_empty() {
                "127.0.0.1".to_string()
            } else {
                host.trim().to_string()
            },
            if is_file { 0 } else { port },
            if is_file {
                String::new()
            } else {
                username.trim().to_string()
            },
            if db.trim().is_empty() {
                if is_file {
                    Some(":memory:".to_string())
                } else {
                    None
                }
            } else {
                Some(db.trim().to_string())
            },
        );
        if let Some(id) = self.editing_id {
            cfg.id = id;
        }
        let group_val = self.group_input.read(cx).value().trim().to_string();
        cfg.group = (!group_val.is_empty()).then_some(group_val);
        cfg.environment = self.environment.clone();
        cfg.read_only = self.read_only;
        cfg.tls = TlsConfig {
            mode: self.tls_mode,
            ca_cert_path: if ca_cert.trim().is_empty() {
                None
            } else {
                Some(ca_cert.trim().to_string())
            },
            client_cert_path: None,
            client_key_path: None,
        };

        let ssh_host = self.ssh_host_input.read(cx).value().trim().to_string();
        let ssh_port = self
            .ssh_port_input
            .read(cx)
            .value()
            .parse::<u16>()
            .unwrap_or(22);
        let ssh_user = self.ssh_user_input.read(cx).value().trim().to_string();
        let ssh_key = self.ssh_key_path_input.read(cx).value().trim().to_string();
        let ssh_secret = self.ssh_secret_input.read(cx).value().to_string();

        if !is_file && (self.ssh_enabled || !ssh_host.is_empty()) {
            cfg.ssh_tunnel = Some(SshTunnelConfig {
                enabled: self.ssh_enabled,
                host: ssh_host,
                port: ssh_port,
                username: ssh_user,
                auth_method: self.ssh_auth_method,
                key_path: (!ssh_key.is_empty()).then_some(ssh_key),
            });
        } else {
            cfg.ssh_tunnel = None;
        }

        let creds = ConnectionCredentials {
            password: if password.is_empty() {
                None
            } else {
                Some(password)
            },
            ssh_secret: if ssh_secret.is_empty() {
                None
            } else {
                Some(ssh_secret)
            },
        };
        (cfg, creds)
    }

    fn cycle_ssh_auth(&mut self, cx: &mut Context<Self>) {
        self.ssh_auth_method = match self.ssh_auth_method {
            SshAuthMethod::Agent => SshAuthMethod::KeyFile,
            SshAuthMethod::KeyFile => SshAuthMethod::Password,
            SshAuthMethod::Password => SshAuthMethod::Agent,
        };
        cx.notify();
    }

    fn cycle_tls(&mut self, cx: &mut Context<Self>) {
        self.tls_mode = match self.tls_mode {
            TlsMode::Disable => TlsMode::Prefer,
            TlsMode::Prefer => TlsMode::Require,
            TlsMode::Require => TlsMode::VerifyCa,
            TlsMode::VerifyCa => TlsMode::VerifyFull,
            TlsMode::VerifyFull => TlsMode::Disable,
        };
        cx.notify();
    }

    fn apply_sqlite_path(&mut self, path: std::path::PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let path_str = path.to_string_lossy().into_owned();
        self.database_input
            .update(cx, |s, cx| s.set_value(path_str, window, cx));

        // Auto-fill the connection name from the file stem if still empty or default.
        let current_name = self.name_input.read(cx).value().trim().to_string();
        if current_name.is_empty()
            || current_name.eq_ignore_ascii_case("New SQLite")
            || current_name.eq_ignore_ascii_case("SQLite")
            || current_name.eq_ignore_ascii_case("New DuckDB")
            || current_name.eq_ignore_ascii_case("DuckDB")
        {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && !stem.is_empty()
            {
                self.name_input
                    .update(cx, |s, cx| s.set_value(stem.to_string(), window, cx));
            }
        }
        self.test_status = None;
        cx.notify();
    }

    fn browse_sqlite_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = format!("Select {} Database", self.engine.display_name());
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |modal, window, cx| {
                modal.apply_sqlite_path(path, window, cx);
            });
        })
        .detach();
    }

    fn create_sqlite_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.database_input.read(cx).value().trim().to_string();
        let initial_dir = std::path::Path::new(&current)
            .parent()
            .filter(|p| p.is_dir())
            .map(|p| p.to_path_buf())
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let default_name = match self.engine {
            DatabaseEngine::DuckDb => "database.duckdb",
            _ => "database.sqlite",
        };
        let rx = cx.prompt_for_new_path(&initial_dir, Some(default_name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |modal, window, cx| {
                modal.apply_sqlite_path(path, window, cx);
            });
        })
        .detach();
    }

    fn test_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (cfg, creds) = self.build_config(cx);
        self.testing = true;
        self.test_status = None;
        self.detected_databases.clear();
        cx.notify();

        let rx = self.runtime.spawn_test_connection(cfg, creds);
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update_in(cx, |modal, window, cx| {
                modal.testing = false;
                match result {
                    Ok(Ok((version, databases))) => {
                        let current_db = modal.database_input.read(cx).value().trim().to_string();
                        if current_db.is_empty() && !databases.is_empty() {
                            // Prefer the first user database over maintenance/system databases.
                            let picked = databases
                                .iter()
                                .find(|d| {
                                    !matches!(
                                        d.as_str(),
                                        "postgres"
                                            | "template0"
                                            | "template1"
                                            | "information_schema"
                                            | "mysql"
                                            | "performance_schema"
                                            | "sys"
                                    )
                                })
                                .or_else(|| databases.first())
                                .cloned();
                            if let Some(db) = picked {
                                modal
                                    .database_input
                                    .update(cx, |s, cx| s.set_value(db, window, cx));
                            }
                        }
                        modal.detected_databases = databases;
                        modal.test_status = Some(Ok(format!("Connected: {version}")));
                    }
                    Ok(Err(e)) => {
                        modal.test_status = Some(Err(e.to_string()));
                    }
                    Err(_) => {
                        modal.test_status = Some(Err("Connection test task cancelled".into()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, connect_immediately: bool, cx: &mut Context<Self>) {
        if self.testing {
            return;
        }
        let (config, creds) = self.build_config(cx);
        cx.emit(ConnectionModalEvent::Saved {
            config,
            password: creds.password,
            ssh_secret: creds.ssh_secret,
            connect_immediately,
        });
    }
}

impl Render for ConnectionModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let desc = self.descriptor();
        let is_editing = self.editing_id.is_some();
        let is_file_based = desc
            .as_ref()
            .map(|d| d.is_file_based)
            .unwrap_or_else(|| self.engine.is_file_based());
        let engine_label = desc
            .as_ref()
            .map(|d| d.display_name)
            .unwrap_or(self.engine.display_name());
        let title = if is_editing {
            format!("Edit {engine_label} Connection")
        } else {
            "New Connection".to_string()
        };

        let query = self.search_query.trim().to_ascii_lowercase();
        let visible_providers: Vec<ProviderDescriptor> = self
            .runtime
            .registry
            .descriptors()
            .into_iter()
            .filter(|prov| {
                query.is_empty()
                    || prov.display_name.to_ascii_lowercase().contains(&query)
                    || prov.description.to_ascii_lowercase().contains(&query)
                    || prov.aliases.iter().any(|a| a.contains(&query))
            })
            .collect();

        let field = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.fg_secondary)
                        .child(label),
                )
                .child(Input::new(input).small())
        };

        let engine_badge = |icon_asset: &'static str, brand_color_hex: u32, size_px: f32| {
            let brand_color: Hsla = rgb(brand_color_hex).into();
            div()
                .w(px(size_px))
                .h(px(size_px))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(svg().path(icon_asset).size(px(size_px)).text_color(brand_color))
        };

        div()
            .id("connection-modal-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.5))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|_, _, _, cx| {
                cx.emit(ConnectionModalEvent::Cancelled);
            }))
            .child(
                div()
                    .id("connection-modal-dialog")
                    .w(if is_editing { px(480.0) } else { px(700.0) })
                    .max_w(relative(0.94))
                    .bg(p.overlay)
                    .border_1()
                    .border_color(p.border_strong)
                    .rounded(px(3.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    // Header
                    .child(
                        div()
                            .h(px(42.0))
                            .px(px(16.0))
                            .bg(p.toolbar)
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when(is_editing, |el| {
                                        el.when_some(desc.as_ref(), |el, d| {
                                            el.child(engine_badge(
                                                d.icon_asset,
                                                d.brand_color_hex,
                                                18.0,
                                            ))
                                        })
                                    })
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.fg_primary)
                                            .child(title),
                                    ),
                            )
                            .child(
                                Button::new("modal-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .tooltip("Close (Esc)")
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(ConnectionModalEvent::Cancelled);
                                    })),
                            ),
                    )
                    // Body: two-pane picker when creating, focused single-pane form when editing
                    .child(
                        div()
                            .min_h(px(340.0))
                            .flex()
                            // Left: searchable provider picker (only shown when creating a connection)
                            .when(!is_editing, |el| {
                                el.child(
                                    div()
                                        .w(px(236.0))
                                        .flex_shrink_0()
                                        .p_3()
                                        .bg(p.panel)
                                        .border_r_1()
                                        .border_color(p.border_default)
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .child(Input::new(&self.search_input).small())
                                        .child(
                                            div()
                                                .pt_1()
                                                .px_1()
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.fg_muted)
                                                .child("DATABASE ENGINES"),
                                        )
                                        .child(
                                            div()
                                                .id("conn-engines-scroll")
                                                .max_h(px(360.0))
                                                .overflow_y_scroll()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.0))
                                                .when(visible_providers.is_empty(), |el| {
                                                    el.child(
                                                        div()
                                                            .p_2()
                                                            .text_size(px(12.0))
                                                            .text_color(p.fg_muted)
                                                            .child("No matching database engines."),
                                                    )
                                                })
                                                .children(visible_providers.into_iter().map(
                                                    |prov| {
                                                        let eng = prov.engine;
                                                        let is_sel = self.engine == eng;
                                                        div()
                                                            .id(ElementId::Name(
                                                                format!(
                                                                    "prov-{}",
                                                                    prov.display_name
                                                                )
                                                                .into(),
                                                            ))
                                                            .flex_shrink_0()
                                                            .px_2()
                                                            .py(px(7.0))
                                                            .rounded(px(2.0))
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
                                                            .hover(|s| {
                                                                s.bg(if is_sel {
                                                                    p.selected
                                                                } else {
                                                                    p.hover
                                                                })
                                                            })
                                                            .cursor_pointer()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(10.0))
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.select_engine(
                                                                        eng, window, cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(engine_badge(
                                                                prov.icon_asset,
                                                                prov.brand_color_hex,
                                                                22.0,
                                                            ))
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .flex()
                                                                    .flex_col()
                                                                    .gap(px(2.0))
                                                                    .child(
                                                                        div()
                                                                            .text_size(px(13.0))
                                                                            .font_weight(
                                                                                FontWeight::MEDIUM,
                                                                            )
                                                                            .text_color(
                                                                                p.fg_primary,
                                                                            )
                                                                            .truncate()
                                                                            .child(
                                                                                prov.display_name,
                                                                            ),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .text_size(px(11.0))
                                                                            .text_color(p.fg_muted)
                                                                            .truncate()
                                                                            .child(
                                                                                prov.description,
                                                                            ),
                                                                    ),
                                                            )
                                                    },
                                                )),
                                        ),
                                )
                            })
                            // Right: provider configuration form
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .p_4()
                                    .flex()
                                    .flex_col()
                                    .gap_3()
                                    // Form title with engine mark (only needed in two-pane create mode)
                                    .when(!is_editing, |el| {
                                        el.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .when_some(desc.as_ref(), |el, d| {
                                                    el.child(engine_badge(
                                                        d.icon_asset,
                                                        d.brand_color_hex,
                                                        20.0,
                                                    ))
                                                })
                                                .child(
                                                    div()
                                                        .text_size(px(15.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.fg_primary)
                                                        .child(engine_label),
                                                ),
                                        )
                                    })
                                    // General | TLS tabs (hidden for local file-based engines like SQLite)
                                    .when(!is_file_based, |el| {
                                        el.child(
                                            div()
                                                .pb_2()
                                                .border_b_1()
                                                .border_color(p.border_default)
                                                .flex()
                                                .items_center()
                                                .gap_4()
                                                .child(
                                                    div()
                                                        .id("conn-tab-general")
                                                        .cursor_pointer()
                                                        .text_size(px(12.0))
                                                        .font_weight(
                                                            if self.form_tab == FormTab::General {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::NORMAL
                                                            },
                                                        )
                                                        .text_color(
                                                            if self.form_tab == FormTab::General {
                                                                p.accent
                                                            } else {
                                                                p.fg_muted
                                                            },
                                                        )
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.form_tab = FormTab::General;
                                                            cx.notify();
                                                        }))
                                                        .child("General"),
                                                )
                                                .child(
                                                    div()
                                                        .id("conn-tab-tls")
                                                        .cursor_pointer()
                                                        .text_size(px(12.0))
                                                        .font_weight(
                                                            if self.form_tab == FormTab::Tls {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::NORMAL
                                                            },
                                                        )
                                                        .text_color(
                                                            if self.form_tab == FormTab::Tls {
                                                                p.accent
                                                            } else {
                                                                p.fg_muted
                                                            },
                                                        )
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.form_tab = FormTab::Tls;
                                                            cx.notify();
                                                        }))
                                                        .child("TLS & Options"),
                                                )
                                                .child(
                                                    div()
                                                        .id("conn-tab-ssh")
                                                        .cursor_pointer()
                                                        .text_size(px(12.0))
                                                        .font_weight(
                                                            if self.form_tab == FormTab::Ssh {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::NORMAL
                                                            },
                                                        )
                                                        .text_color(
                                                            if self.form_tab == FormTab::Ssh {
                                                                p.accent
                                                            } else {
                                                                p.fg_muted
                                                            },
                                                        )
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.form_tab = FormTab::Ssh;
                                                            cx.notify();
                                                        }))
                                                        .child(if self.ssh_enabled {
                                                            "SSH Tunnel (ON)"
                                                        } else {
                                                            "SSH Tunnel"
                                                        }),
                                                ),
                                        )
                                    })
                                    // Form fields: file-based mode (SQLite)
                                    .when(is_file_based, |el| {
                                        el.child(field("Connection name", &self.name_input))
                                            .child(field("Database file path", &self.database_input))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(
                                                        Button::new("btn-sqlite-browse")
                                                            .ghost()
                                                            .xsmall()
                                                            .icon(IconName::FolderOpen)
                                                            .label("Browse...")
                                                            .on_click(cx.listener(
                                                                |this, _, window, cx| {
                                                                    this.browse_sqlite_file(
                                                                        window, cx,
                                                                    );
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        Button::new("btn-sqlite-new-file")
                                                            .ghost()
                                                            .xsmall()
                                                            .icon(IconName::FilePlus)
                                                            .label("New File...")
                                                            .on_click(cx.listener(
                                                                |this, _, window, cx| {
                                                                    this.create_sqlite_file(
                                                                        window, cx,
                                                                    );
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        Button::new("btn-sqlite-memory")
                                                            .ghost()
                                                            .xsmall()
                                                            .label(":memory:")
                                                            .on_click(cx.listener(
                                                                |this, _, window, cx| {
                                                                    this.database_input.update(
                                                                        cx,
                                                                        |s, cx| {
                                                                            s.set_value(
                                                                                ":memory:"
                                                                                    .to_string(),
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                    this.test_status = None;
                                                                    cx.notify();
                                                                },
                                                            )),
                                                    ),
                                            )
                                            .child(field("Group (optional)", &self.group_input))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(p.fg_secondary)
                                                            .mr_2()
                                                            .child("Environment"),
                                                    )
                                                    .children(
                                                        [None, Some("dev"), Some("staging"), Some("prod")]
                                                            .into_iter()
                                                            .enumerate()
                                                            .map(|(ix, env_opt)| {
                                                                let active = self.environment.as_deref() == env_opt;
                                                                let label = env_opt.unwrap_or("none");
                                                                let next_env = env_opt.map(str::to_string);
                                                                Button::new(("file-env-pill", ix))
                                                                    .xsmall()
                                                                    .label(label)
                                                                    .selected(active)
                                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                                        this.environment = next_env.clone();
                                                                        cx.notify();
                                                                    }))
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div().pt_1().child(
                                                    Button::new("file-ro-toggle")
                                                        .small()
                                                        .label(if self.read_only {
                                                            "Read-Only: ON"
                                                        } else {
                                                            "Read-Only: OFF"
                                                        })
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.read_only = !this.read_only;
                                                            cx.notify();
                                                        })),
                                                ),
                                            )
                                    })
                                    // Form fields: network server mode
                                    .when(!is_file_based && self.form_tab == FormTab::General, |el| {
                                        el.child(field("Connection name", &self.name_input))
                                            .child(
                                                div()
                                                    .flex()
                                                    .gap_3()
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .child(field("Host", &self.host_input)),
                                                    )
                                                    .child(
                                                        div()
                                                            .w(px(100.0))
                                                            .child(field("Port", &self.port_input)),
                                                    ),
                                            )
                                            .child(field("Database", &self.database_input))
                                            .when(!self.detected_databases.is_empty(), |el| {
                                                let current_db = self
                                                    .database_input
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .to_string();
                                                el.child(
                                                    div()
                                                        .flex()
                                                        .flex_wrap()
                                                        .items_center()
                                                        .gap_1()
                                                        .child(
                                                            div()
                                                                .text_size(px(11.0))
                                                                .text_color(p.fg_muted)
                                                                .mr_1()
                                                                .child("Detected:"),
                                                        )
                                                        .children(
                                                            self.detected_databases
                                                                .iter()
                                                                .take(12)
                                                                .enumerate()
                                                                .map(|(ix, db_name)| {
                                                                    let is_sel =
                                                                        current_db == *db_name;
                                                                    let db_clone = db_name.clone();
                                                                    div()
                                                                        .id(("detected-db", ix))
                                                                        .px_2()
                                                                        .py(px(2.0))
                                                                        .rounded(px(4.0))
                                                                        .border_1()
                                                                        .border_color(if is_sel {
                                                                            p.accent
                                                                        } else {
                                                                            p.border_subtle
                                                                        })
                                                                        .bg(if is_sel {
                                                                            p.accent.opacity(0.14)
                                                                        } else {
                                                                            p.elevated
                                                                        })
                                                                        .hover(|s| {
                                                                            s.bg(p.hover)
                                                                        })
                                                                        .cursor_pointer()
                                                                        .text_size(px(11.0))
                                                                        .text_color(if is_sel {
                                                                            p.accent
                                                                        } else {
                                                                            p.fg_secondary
                                                                        })
                                                                        .on_mouse_down(
                                                                            MouseButton::Left,
                                                                            cx.listener(
                                                                                move |this,
                                                                                      _,
                                                                                      window,
                                                                                      cx| {
                                                                                    this.database_input
                                                                                        .update(
                                                                                            cx,
                                                                                            |s, cx| {
                                                                                                s.set_value(
                                                                                                    db_clone.clone(),
                                                                                                    window,
                                                                                                    cx,
                                                                                                );
                                                                                            },
                                                                                        );
                                                                                    cx.notify();
                                                                                },
                                                                            ),
                                                                        )
                                                                        .child(db_name.clone())
                                                                }),
                                                        ),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .flex()
                                                    .gap_3()
                                                    .child(div().flex_1().child(field(
                                                        "Username",
                                                        &self.username_input,
                                                    )))
                                                    .child(div().flex_1().child(field(
                                                        "Password",
                                                        &self.password_input,
                                                    ))),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_end()
                                                    .gap_3()
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .child(field("Group (optional)", &self.group_input)),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap_1()
                                                            .pb(px(2.0))
                                                            .children(
                                                                [None, Some("dev"), Some("staging"), Some("prod")]
                                                                    .into_iter()
                                                                    .enumerate()
                                                                    .map(|(ix, env_opt)| {
                                                                        let active = self.environment.as_deref() == env_opt;
                                                                        let label = env_opt.unwrap_or("none");
                                                                        let next_env = env_opt.map(str::to_string);
                                                                        Button::new(("net-env-pill", ix))
                                                                            .xsmall()
                                                                            .label(label)
                                                                            .selected(active)
                                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                                this.environment = next_env.clone();
                                                                                cx.notify();
                                                                            }))
                                                                    }),
                                                            ),
                                                    ),
                                            )
                                    })
                                    .when(!is_file_based && self.form_tab == FormTab::Tls, |el| {
                                        el.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    Button::new("tls-cycle")
                                                        .small()
                                                        .label(format!(
                                                            "TLS Mode: {}",
                                                            self.tls_mode.display_name()
                                                        ))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.cycle_tls(cx);
                                                        })),
                                                )
                                                .child(
                                                    Button::new("ro-toggle")
                                                        .small()
                                                        .label(if self.read_only {
                                                            "Read-Only: ON"
                                                        } else {
                                                            "Read-Only: OFF"
                                                        })
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.read_only = !this.read_only;
                                                            cx.notify();
                                                        })),
                                                ),
                                        )
                                        .when(
                                            matches!(
                                                self.tls_mode,
                                                TlsMode::VerifyCa | TlsMode::VerifyFull
                                            ),
                                            |el| {
                                                el.child(field(
                                                    "CA Certificate (PEM path)",
                                                    &self.ca_cert_input,
                                                ))
                                            },
                                        )
                                    })
                                    .when(!is_file_based && self.form_tab == FormTab::Ssh, |el| {
                                        el.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    Button::new("ssh-toggle-btn")
                                                        .small()
                                                        .label(if self.ssh_enabled {
                                                            "SSH Tunnel: ON"
                                                        } else {
                                                            "SSH Tunnel: OFF"
                                                        })
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.ssh_enabled = !this.ssh_enabled;
                                                            cx.notify();
                                                        })),
                                                )
                                                .child(
                                                    Button::new("ssh-auth-cycle")
                                                        .small()
                                                        .label(format!(
                                                            "Auth: {}",
                                                            self.ssh_auth_method.display_name()
                                                        ))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.cycle_ssh_auth(cx);
                                                        })),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .gap_3()
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .child(field("SSH Host", &self.ssh_host_input)),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(110.0))
                                                        .child(field("SSH Port", &self.ssh_port_input)),
                                                ),
                                        )
                                        .child(field("SSH Username", &self.ssh_user_input))
                                        .when(
                                            self.ssh_auth_method == SshAuthMethod::KeyFile,
                                            |el| {
                                                el.child(field(
                                                    "Private Key Path",
                                                    &self.ssh_key_path_input,
                                                ))
                                            },
                                        )
                                        .when(
                                            self.ssh_auth_method != SshAuthMethod::Agent,
                                            |el| {
                                                el.child(field(
                                                    if self.ssh_auth_method == SshAuthMethod::KeyFile
                                                    {
                                                        "Key Passphrase (optional)"
                                                    } else {
                                                        "SSH Password"
                                                    },
                                                    &self.ssh_secret_input,
                                                ))
                                            },
                                        )
                                    })
                                    // Test connection status banner
                                    .when_some(self.test_status.clone(), |el, status| match status {
                                        Ok(msg) => el.child(
                                            div()
                                                .w_full()
                                                .p_2()
                                                .rounded(px(2.0))
                                                .bg(p.success.opacity(0.14))
                                                .border_1()
                                                .border_color(p.success.opacity(0.4))
                                                .flex()
                                                .items_start()
                                                .gap_2()
                                                .text_size(px(11.5))
                                                .text_color(p.fg_primary)
                                                .child(
                                                    Icon::new(IconName::Check)
                                                        .size(px(13.0))
                                                        .mt(px(2.0))
                                                        .flex_shrink_0()
                                                        .text_color(p.success),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .flex_1()
                                                        .overflow_hidden()
                                                        .child(msg),
                                                ),
                                        ),
                                        Err(err) => el.child(
                                            div()
                                                .w_full()
                                                .p_2()
                                                .rounded(px(2.0))
                                                .bg(p.error.opacity(0.14))
                                                .border_1()
                                                .border_color(p.error.opacity(0.4))
                                                .flex()
                                                .items_start()
                                                .gap_2()
                                                .text_size(px(11.5))
                                                .text_color(p.error)
                                                .child(
                                                    Icon::new(IconName::CircleAlert)
                                                        .size(px(13.0))
                                                        .mt(px(2.0))
                                                        .flex_shrink_0()
                                                        .text_color(p.error),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .flex_1()
                                                        .overflow_hidden()
                                                        .child(err),
                                                ),
                                        ),
                                    }),
                            ),
                    )
                    // Footer: clear visual hierarchy (Test ghost | Cancel + Save Only ghosts | Primary Save & Connect)
                    .child(
                        div()
                            .h(px(48.0))
                            .px(px(16.0))
                            .bg(p.toolbar)
                            .border_t_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                Button::new("btn-test-conn")
                                    .ghost()
                                    .small()
                                    .label(if self.testing {
                                        "Testing..."
                                    } else {
                                        "Test Connection"
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if !this.testing {
                                            this.test_connection(window, cx);
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("btn-cancel-conn")
                                            .ghost()
                                            .small()
                                            .label("Cancel")
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.emit(ConnectionModalEvent::Cancelled);
                                            })),
                                    )
                                    .child(
                                        Button::new("btn-save-only")
                                            .ghost()
                                            .small()
                                            .label("Save Only")
                                            .tooltip("Save without connecting immediately")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.save(false, cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("btn-save-connect")
                                            .focusable()
                                            .h(px(28.0))
                                            .px(px(12.0))
                                            .rounded(px(2.0))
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
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.save(true, cx);
                                            }))
                                            .child("Save & Connect"),
                                    ),
                            ),
                    ),
            )
    }
}
