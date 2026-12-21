
use dbmng_database::{
    NamespaceModel, TransactionState,
};
use dbmng_result_engine::ExecutionStatus;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    Icon, Sizable,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;


use super::keys::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_editor_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let active_tab = self.tabs.get(self.active_tab_idx);
        let tab_conn_id = self.active_tab_connection_id();
        let active_session = self.active_tab_session();
        let active_cfg = self.active_tab_config();
        let is_running = active_tab
            .map(|t| {
                t.active_execution.is_some()
                    || t.table.read(cx).delegate().buffer.status == ExecutionStatus::Running
            })
            .unwrap_or(false);
        let has_selection = active_tab
            .map(|t| !t.editor.read(cx).selected_value().trim().is_empty())
            .unwrap_or(false);
        let can_execute = active_session.is_some() && !is_running;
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
            .w_full()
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
                                active_session
                                    .as_ref()
                                    .filter(|(_, sess, _, _)| {
                                        sess.capabilities().supports_transactions
                                    }),
                                |el, (_, _, s_info, _)| {
                                let tx_state = s_info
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
                                            .rounded(px(2.0))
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
                                                let is_live = active_session.is_some();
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
                                    active_session.is_none() && self.connecting_id != Some(*id)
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
                                                    .rounded(px(2.0))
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
    }
}
