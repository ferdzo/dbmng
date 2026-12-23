
use dbmng_database::{
    TransactionState,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;


use super::keys::*;
use super::state::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_activity_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;

        type RailClick = Box<dyn Fn(&mut DbmngWorkspace, &ClickEvent, &mut Window, &mut Context<DbmngWorkspace>)>;
        let rail_btn = |id: &'static str,
                        icon: IconName,
                        label: SharedString,
                        active: bool,
                        on_click: RailClick| {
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


    pub(super) fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let (active_conn_meta, tx_state) =
            if let Some((cid, _, s_info, _)) = self.active_tab_session() {
                let meta = self
                    .connections
                    .iter()
                    .find(|c| c.id == cid)
                    .map(|c| (c.name.clone(), c.engine.display_name()));
                let tx = s_info
                    .map(|i| i.transaction_state)
                    .unwrap_or(TransactionState::Idle);
                (meta, tx)
            } else if self.tabs.is_empty() {
                let live = self
                    .active_connection_id
                    .and_then(|id| self.live_connections.get(&id));
                let meta = live.map(|l| (l.config.name.clone(), l.config.engine.display_name()));
                let tx = live
                    .and_then(|l| l.session_info.as_ref())
                    .map(|i| i.transaction_state)
                    .unwrap_or(TransactionState::Idle);
                (meta, tx)
            } else {
                (None, TransactionState::Idle)
            };
        let is_connected = active_conn_meta.is_some();
        let status = self
            .status_message
            .clone()
            .unwrap_or_else(|| "Ready".to_string());
        let active_tab = self.tabs.get(self.active_tab_idx);
        let cursor_pos = active_tab.map(|t| t.editor.read(cx).cursor_position());
        let cursor_text = cursor_pos
            .map(|pos| format!("Ln {}, Col {}", pos.line + 1, pos.character + 1))
            .unwrap_or_default();
        let (error_count, first_error_summary) = if let Some(tab) = active_tab {
            let diag_count = tab.diagnostics.len();
            let exec_error_msg = tab
                .table
                .read(cx)
                .delegate()
                .buffer
                .error
                .as_ref()
                .map(|e| e.to_string());
            let count = diag_count + usize::from(exec_error_msg.is_some());
            let summary = exec_error_msg.or_else(|| {
                tab.diagnostics
                    .first()
                    .map(|d| format!("Ln {}, Col {}: {}", d.line, d.column, d.message))
            });
            (count, summary)
        } else {
            (0, None)
        };
        let error_label = if error_count == 1 {
            "1 Error".to_string()
        } else {
            format!("{error_count} Errors")
        };
        let error_tooltip: SharedString = match first_error_summary.as_deref() {
            Some(summary) => format!("{summary} — Click to open Messages").into(),
            None => "Click to open Messages".into(),
        };
        let show_error_in_status = error_count > 0
            && first_error_summary.is_some()
            && self
                .status_message
                .as_deref()
                .is_none_or(|s| s == "Ready");
        let right_status = if show_error_in_status {
            first_error_summary.unwrap_or(status)
        } else {
            status
        };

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
            // Primary left: connection state + active connection name + clickable error counter
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(px(380.0))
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
                            .text_color(if is_connected {
                                p.success
                            } else {
                                p.fg_muted
                            })
                            .child(if is_connected { "●" } else { "○" }),
                    )
                    .when_some(active_conn_meta, |el, (conn_name, engine_name)| {
                        el.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.fg_primary)
                                .child(conn_name),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(p.fg_muted)
                                .child(engine_name),
                        )
                    })
                    .when(!is_connected, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_color(p.fg_muted)
                                .child("Not connected"),
                        )
                    })
                    .when(error_count > 0, |el| {
                        el.child(
                            div()
                                .id("status-error-counter")
                                .flex_shrink_0()
                                .h(px(18.0))
                                .px(px(6.0))
                                .rounded(px(2.0))
                                .bg(p.error.opacity(0.14))
                                .border_1()
                                .border_color(p.error.opacity(0.35))
                                .hover(|s| s.bg(p.error.opacity(0.22)))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_color(p.error)
                                .font_weight(FontWeight::MEDIUM)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(error_tooltip.clone()).build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let on_messages = this
                                        .tabs
                                        .get(this.active_tab_idx)
                                        .is_some_and(|t| t.results_tab == ResultsViewTab::Messages);
                                    if this.results_open && on_messages {
                                        this.results_open = false;
                                    } else {
                                        this.results_open = true;
                                        if let Some(tab) = this.tabs.get_mut(this.active_tab_idx) {
                                            tab.results_tab = ResultsViewTab::Messages;
                                        }
                                    }
                                    this.persist_workspace_state(cx);
                                    cx.notify();
                                }))
                                .child(
                                    Icon::new(IconName::CircleAlert)
                                        .size(px(11.5))
                                        .text_color(p.error),
                                )
                                .child(error_label),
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
                            .text_color(if show_error_in_status {
                                p.error
                            } else {
                                p.fg_secondary
                            })
                            .child(right_status),
                    )
                    .when(
                        is_connected && tx_state != TransactionState::Idle,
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
