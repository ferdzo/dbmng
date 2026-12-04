use std::sync::Arc;

use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseEngine, TlsConfig, TlsMode,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use uuid::Uuid;

use crate::runtime::AppRuntime;

/// Event emitted when the connection dialog saves or closes.
#[derive(Debug, Clone)]
pub enum ConnectionModalEvent {
    Saved {
        config: ConnectionConfig,
        password: Option<String>,
    },
    Cancelled,
}

pub struct ConnectionModal {
    editing_id: Option<Uuid>,
    engine: DatabaseEngine,
    tls_mode: TlsMode,
    read_only: bool,
    name_input: Entity<InputState>,
    host_input: Entity<InputState>,
    port_input: Entity<InputState>,
    database_input: Entity<InputState>,
    username_input: Entity<InputState>,
    password_input: Entity<InputState>,
    ca_cert_input: Entity<InputState>,
    test_status: Option<Result<String, String>>,
    testing: bool,
    runtime: Arc<AppRuntime>,
}

impl EventEmitter<ConnectionModalEvent> for ConnectionModal {}

impl ConnectionModal {
    pub fn new(
        existing: Option<(ConnectionConfig, Option<String>)>,
        runtime: Arc<AppRuntime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (editing_id, engine, tls_mode, read_only, name, host, port, database, user, pwd, ca) =
            if let Some((cfg, pwd)) = existing {
                (
                    Some(cfg.id),
                    cfg.engine,
                    cfg.tls.mode,
                    cfg.read_only,
                    cfg.name,
                    cfg.host,
                    cfg.port.to_string(),
                    cfg.database.unwrap_or_default(),
                    cfg.username,
                    pwd.unwrap_or_default(),
                    cfg.tls.ca_cert_path.unwrap_or_default(),
                )
            } else {
                (
                    None,
                    DatabaseEngine::Postgres,
                    TlsMode::Disable,
                    false,
                    "Local PostgreSQL".to_string(),
                    "127.0.0.1".to_string(),
                    "15432".to_string(),
                    "dbmng_dev".to_string(),
                    "dbmng".to_string(),
                    "dbmng_dev_password".to_string(),
                    String::new(),
                )
            };

        let make_input = |val: String, placeholder: &'static str, masked: bool, window: &mut Window, cx: &mut Context<Self>| {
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

        Self {
            editing_id,
            engine,
            tls_mode,
            read_only,
            name_input: make_input(name, "Connection name", false, window, cx),
            host_input: make_input(host, "127.0.0.1", false, window, cx),
            port_input: make_input(port, "5432", false, window, cx),
            database_input: make_input(database, "Database name", false, window, cx),
            username_input: make_input(user, "Username", false, window, cx),
            password_input: make_input(pwd, "Password (stored in OS keyring)", true, window, cx),
            ca_cert_input: make_input(ca, "Optional CA cert PEM path", false, window, cx),
            test_status: None,
            testing: false,
            runtime,
        }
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

        let mut cfg = ConnectionConfig::new(
            if name.trim().is_empty() {
                format!("{}@{host}", self.engine.display_name())
            } else {
                name.trim().to_string()
            },
            self.engine,
            if host.trim().is_empty() {
                "127.0.0.1".to_string()
            } else {
                host.trim().to_string()
            },
            port,
            username.trim().to_string(),
            if db.trim().is_empty() {
                None
            } else {
                Some(db.trim().to_string())
            },
        );
        if let Some(id) = self.editing_id {
            cfg.id = id;
        }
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

        let creds = ConnectionCredentials {
            password: if password.is_empty() {
                None
            } else {
                Some(password)
            },
        };
        (cfg, creds)
    }

    fn set_engine(&mut self, engine: DatabaseEngine, window: &mut Window, cx: &mut Context<Self>) {
        if self.engine == engine {
            return;
        }
        self.engine = engine;
        let current_port = self.port_input.read(cx).value().to_string();
        if current_port == "5432" || current_port == "15432" || current_port == "3306" || current_port == "13306" {
            let next_port = match engine {
                DatabaseEngine::Postgres => "5432",
                DatabaseEngine::MySql => "3306",
            };
            self.port_input
                .update(cx, |s, cx| s.set_value(next_port, window, cx));
        }
        self.test_status = None;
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

    fn test_connection(&mut self, cx: &mut Context<Self>) {
        let (cfg, creds) = self.build_config(cx);
        self.testing = true;
        self.test_status = None;
        cx.notify();

        let rx = self.runtime.spawn_test_connection(cfg, creds);
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            let _ = this.update(cx, |modal, cx| {
                modal.testing = false;
                modal.test_status = Some(match result {
                    Ok(Ok(version)) => Ok(format!("Connected: {version}")),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(_) => Err("Connection test task cancelled".into()),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let (config, creds) = self.build_config(cx);
        cx.emit(ConnectionModalEvent::Saved {
            config,
            password: creds.password,
        });
    }
}

impl Render for ConnectionModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let title = if self.editing_id.is_some() {
            "Edit Connection"
        } else {
            "New Database Connection"
        };

        let field_row = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(Input::new(input))
        };

        div()
            .id("connection-modal-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.55))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(520.0))
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .rounded(px(8.0))
                    .p_5()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(title),
                            )
                            .child(
                                Button::new("modal-close")
                                    .ghost()
                                    .label("✕")
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(ConnectionModalEvent::Cancelled);
                                    })),
                            ),
                    )
                    // Engine selector
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .w(px(60.0))
                                    .child("Engine"),
                            )
                            .child(
                                Button::new("eng-pg")
                                    .label("PostgreSQL")
                                    .when(self.engine == DatabaseEngine::Postgres, |b| b.primary())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.set_engine(DatabaseEngine::Postgres, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("eng-my")
                                    .label("MySQL")
                                    .when(self.engine == DatabaseEngine::MySql, |b| b.primary())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.set_engine(DatabaseEngine::MySql, window, cx);
                                    })),
                            ),
                    )
                    .child(field_row("Connection Name", &self.name_input))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(div().flex_1().child(field_row("Host", &self.host_input)))
                            .child(div().w(px(110.0)).child(field_row("Port", &self.port_input))),
                    )
                    .child(field_row("Database", &self.database_input))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .child(field_row("Username", &self.username_input)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .child(field_row("Password", &self.password_input)),
                            ),
                    )
                    // TLS & Read-only row
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                Button::new("tls-cycle")
                                    .label(format!("TLS: {}", self.tls_mode.display_name()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cycle_tls(cx);
                                    })),
                            )
                            .child(
                                Button::new("ro-toggle")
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
                        matches!(self.tls_mode, TlsMode::VerifyCa | TlsMode::VerifyFull),
                        |el| el.child(field_row("CA Certificate (PEM)", &self.ca_cert_input)),
                    )
                    // Test status banner
                    .when_some(self.test_status.clone(), |el, status| match status {
                        Ok(msg) => el.child(
                            div()
                                .p_2()
                                .rounded(px(4.0))
                                .bg(hsla(142.0 / 360.0, 0.5, 0.25, 0.25))
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(msg),
                        ),
                        Err(err) => el.child(
                            div()
                                .p_2()
                                .rounded(px(4.0))
                                .bg(hsla(0.0, 0.65, 0.4, 0.25))
                                .text_xs()
                                .text_color(theme.danger)
                                .child(err),
                        ),
                    })
                    // Footer buttons
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pt_2()
                            .child(
                                Button::new("btn-test-conn")
                                    .label(if self.testing {
                                        "Testing..."
                                    } else {
                                        "Test Connection"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if !this.testing {
                                            this.test_connection(cx);
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(Button::new("btn-cancel-conn").label("Cancel").on_click(
                                        cx.listener(|_, _, _, cx| {
                                            cx.emit(ConnectionModalEvent::Cancelled);
                                        }),
                                    ))
                                    .child(
                                        Button::new("btn-save-conn")
                                            .primary()
                                            .label("Save Connection")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.save(cx);
                                            })),
                                    ),
                            ),
                    ),
            )
    }
}
