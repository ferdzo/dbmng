use dbmng_database::DatabaseEngine;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::DbmngWorkspace;
use super::keys::*;

impl DbmngWorkspace {
    pub(super) fn render_editor_tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        div()
            .w_full()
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
                                let (tab_engine, tab_context_label): (
                                    Option<DatabaseEngine>,
                                    Option<String>,
                                ) = match tab.connection_id {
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
                                            (Some(d), Some(n))
                                                if d != n && !conn_name.is_empty() =>
                                            {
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
                                        el.bg(p.editor).child(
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
                                        el.bg(hsla(0.0, 0.0, 0.0, 0.0)).hover(|s| s.bg(p.hover))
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
                                        Some(eng) => {
                                            self.render_engine_mark(eng).into_any_element()
                                        }
                                        None => Icon::new(IconName::FileCode)
                                            .size(px(13.0))
                                            .text_color(if is_active {
                                                p.accent
                                            } else {
                                                p.fg_muted
                                            })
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
                                            .id(ElementId::Name(
                                                format!("tab-close-{}", tab.id).into(),
                                            ))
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
                                                        .group_hover(tab_group.clone(), |s| {
                                                            s.invisible()
                                                        })
                                                        .child("●"),
                                                )
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .opacity(0.0)
                                                        .group_hover(tab_group, |s| s.opacity(1.0))
                                                        .text_color(p.fg_muted)
                                                        .child(
                                                            Icon::new(IconName::X).size(px(12.0)),
                                                        ),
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
                                        .item(
                                            PopupMenuItem::new("Close All Tabs").on_click(
                                                move |_, window, cx| {
                                                    let _ = v5.update(cx, |ws, cx| {
                                                        ws.close_all_tabs(window, cx);
                                                    });
                                                },
                                            ),
                                        )
                                    })
                            })),
                    )
                    .child(
                        div().flex_shrink_0().px(px(4.0)).child(
                            Button::new("btn-new-tab")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Plus)
                                .tooltip(format!("New Query Tab ({})", mod_key("T")))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let n = this.tabs.len() + 1;
                                    this.add_tab(format!("Query {n}"), String::new(), window, cx);
                                })),
                        ),
                    ),
            )
    }
}
