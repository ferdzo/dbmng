use dbmng_database::{SshAuthMethod, TlsMode};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Selectable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::{ConnectionModal, FormTab};

fn field_group(
    palette: crate::theme::GraphitePalette,
    label: &'static str,
    input: &Entity<InputState>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.fg_secondary)
                .child(label),
        )
        .child(Input::new(input).small())
}

impl ConnectionModal {
    pub(super) fn render_sqlite_fields(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let field = |label: &'static str, input: &Entity<InputState>| field_group(p, label, input);
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(field("Connection name", &self.name_input))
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

    }

    pub(super) fn render_network_fields(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let field = |label: &'static str, input: &Entity<InputState>| field_group(p, label, input);
        let is_file_based = false;
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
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

    }
}
