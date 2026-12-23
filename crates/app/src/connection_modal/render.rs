use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Escape, Input, MoveDown, MoveUp};
use gpui_kit::component::{FocusTrapElement, Icon, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::{ConnectionModal, ConnectionModalEvent, FormTab};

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

        let visible_providers = self.visible_providers();

        let engine_badge = |icon_asset: &'static str, brand_color_hex: u32, size_px: f32| {
            let brand_color: Hsla = rgb(brand_color_hex).into();
            div()
                .w(px(size_px))
                .h(px(size_px))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(
                    svg()
                        .path(icon_asset)
                        .size(px(size_px))
                        .text_color(brand_color),
                )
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
                    .key_context("ConnectionModal")
                    .track_focus(&self.focus_handle)
                    .tab_stop(false)
                    .w(if is_editing { px(480.0) } else { px(700.0) })
                    .max_w(relative(0.94))
                    .bg(p.overlay)
                    .border_1()
                    .border_color(p.border_strong)
                    .rounded(px(3.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            if !this.focus_handle.contains_focused(window, cx) {
                                window.focus(&this.focus_handle, cx);
                            }
                        }),
                    )
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .on_action(cx.listener(|this, _: &Escape, _, cx| {
                        let _ = this;
                        cx.emit(ConnectionModalEvent::Cancelled);
                    }))
                    .on_action(cx.listener(|this, _: &MoveUp, window, cx| {
                        if this.editing_id.is_none()
                            && (this
                                .search_input
                                .read(cx)
                                .focus_handle(cx)
                                .is_focused(window)
                                || this.focus_handle.is_focused(window))
                        {
                            this.step_provider(false, window, cx);
                        }
                    }))
                    .on_action(cx.listener(|this, _: &MoveDown, window, cx| {
                        if this.editing_id.is_none()
                            && (this
                                .search_input
                                .read(cx)
                                .focus_handle(cx)
                                .is_focused(window)
                                || this.focus_handle.is_focused(window))
                        {
                            this.step_provider(true, window, cx);
                        }
                    }))
                    .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        let mods = ev.keystroke.modifiers;
                        let key = ev.keystroke.key.as_str();
                        if key == "escape" && !mods.control && !mods.alt && !mods.platform {
                            cx.emit(ConnectionModalEvent::Cancelled);
                            cx.stop_propagation();
                            return;
                        }
                        if this.editing_id.is_none()
                            && !mods.control
                            && !mods.alt
                            && !mods.platform
                            && !mods.shift
                            && matches!(key, "up" | "down")
                        {
                            let search_focused = this
                                .search_input
                                .read(cx)
                                .focus_handle(cx)
                                .is_focused(window);
                            let root_focused = this.focus_handle.is_focused(window);
                            if search_focused || root_focused {
                                this.step_provider(key == "down", window, cx);
                                cx.stop_propagation();
                            }
                        }
                    }))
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
                                                                    if !this
                                                                        .focus_handle
                                                                        .contains_focused(window, cx)
                                                                    {
                                                                        window.focus(
                                                                            &this.focus_handle,
                                                                            cx,
                                                                        );
                                                                    }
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
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.form_tab = FormTab::General;
                                                            let fh = this
                                                                .name_input
                                                                .read(cx)
                                                                .focus_handle(cx);
                                                            window.focus(&fh, cx);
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
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.form_tab = FormTab::Tls;
                                                            if matches!(
                                                                this.tls_mode,
                                                                dbmng_database::TlsMode::VerifyCa
                                                                    | dbmng_database::TlsMode::VerifyFull
                                                            ) {
                                                                let fh = this
                                                                    .ca_cert_input
                                                                    .read(cx)
                                                                    .focus_handle(cx);
                                                                window.focus(&fh, cx);
                                                            } else {
                                                                window.focus(
                                                                    &this.focus_handle,
                                                                    cx,
                                                                );
                                                            }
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
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.form_tab = FormTab::Ssh;
                                                            let fh = this
                                                                .ssh_host_input
                                                                .read(cx)
                                                                .focus_handle(cx);
                                                            window.focus(&fh, cx);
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
                                    .when(is_file_based, |el| {
                                        el.child(self.render_sqlite_fields(cx))
                                    })
                                    .when(!is_file_based, |el| {
                                        el.child(self.render_network_fields(cx))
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
                    )
                    .focus_trap("connection-modal", &self.focus_handle),
            )
    }
}
