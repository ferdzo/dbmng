
use dbmng_database::{
    ConnectionConfig, 
};
use dbmng_sql_engine::session_monitor_spec;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;


use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_unified_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let filter = self.sidebar_filter.trim().to_ascii_lowercase();
        let mut nodes: Vec<AnyElement> = Vec::new();

        if self.connections.is_empty() {
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.fg_primary)
                        .child("No database connections"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.fg_muted)
                        .child("Connect to a PostgreSQL or MySQL server to explore schemas and run queries."),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .id("empty-new-conn")
                                .focusable()
                                .h(px(28.0))
                                .px(px(10.0))
                                .rounded(px(2.0))
                                .bg(p.accent)
                                .hover(|s| s.bg(p.accent.opacity(0.9)))
                                .active(|s| s.bg(p.accent.opacity(0.8)))
                                .focus(|s| s.border_1().border_color(p.fg_primary))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(5.0))
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.fg_inverse)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_connection_modal(None, window, cx);
                                }))
                                .child(Icon::new(IconName::Plus).size(px(13.0)))
                                .child("New Connection"),
                        ),
                )
                .into_any_element();
        }

        let mut ordered_conns: Vec<&ConnectionConfig> = self.connections.iter().collect();
        let has_groups = ordered_conns.iter().any(|c| c.group_name().is_some());
        if has_groups {
            ordered_conns.sort_by(|a, b| match (a.group_name(), b.group_name()) {
                (Some(ga), Some(gb)) => ga
                    .to_ascii_lowercase()
                    .cmp(&gb.to_ascii_lowercase())
                    .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()),
            });
        }

        let mut last_group: Option<String> = None;
        let mut emitted_ungrouped_header = false;

        for cfg in ordered_conns {
            if has_groups {
                if let Some(grp) = cfg.group_name() {
                    if last_group.as_deref() != Some(grp) {
                        last_group = Some(grp.to_string());
                        let is_collapsed = self.collapsed_groups.contains(grp);
                        let grp_toggle = grp.to_string();
                        nodes.push(
                            div()
                                .id(ElementId::Name(format!("tree-grp-{grp}").into()))
                                .h(px(22.0))
                                .px_2()
                                .cursor_pointer()
                                .hover(|s| s.bg(p.hover))
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.collapsed_groups.remove(&grp_toggle) {
                                        this.collapsed_groups.insert(grp_toggle.clone());
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    Icon::new(if is_collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .size(px(11.0))
                                    .text_color(p.fg_muted),
                                )
                                .child(
                                    Icon::new(IconName::Folder)
                                        .size(px(12.0))
                                        .text_color(p.fg_muted),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.fg_secondary)
                                        .truncate()
                                        .child(grp.to_string()),
                                )
                                .into_any_element(),
                        );
                    }
                    if self.collapsed_groups.contains(grp) {
                        continue;
                    }
                } else if !emitted_ungrouped_header && last_group.is_some() {
                    emitted_ungrouped_header = true;
                    nodes.push(div().h(px(1.0)).bg(p.border_subtle).my_1().into_any_element());
                }
            }

            let conn_id = cfg.id;
            let is_live = self.live_connections.contains_key(&conn_id);
            let is_connecting = self.connecting_id == Some(conn_id);
            let is_expanded = is_live && self.expanded_connections.contains(&conn_id);
            let tree_key = format!("conn:{conn_id}");
            let is_selected = self.selected_tree_key.as_deref() == Some(tree_key.as_str());

            let cfg_menu_edit = cfg.clone();
            let view_conn = cx.entity().downgrade();

            // Connection row (depth 0, 24px flat square row + visible SVG logo)
            nodes.push(
                div()
                    .id(ElementId::Name(format!("tree-conn-{conn_id}").into()))
                    .h(px(24.0))
                    .px_2()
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
                    .when_some(cfg.environment_tag().map(str::to_string), |el, env| {
                        let env_lower = env.to_ascii_lowercase();
                        let env_color = match env_lower.as_str() {
                            "prod" | "production" => p.error,
                            "staging" | "stage" => p.warning,
                            "dev" | "development" | "local" => p.success,
                            _ => p.fg_muted,
                        };
                        el.child(
                            div()
                                .px(px(4.0))
                                .py(px(1.0))
                                .border_1()
                                .border_color(env_color.opacity(0.4))
                                .text_size(px(9.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(env_color)
                                .flex_shrink_0()
                                .child(env),
                        )
                    })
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
                        let v5 = view_conn.clone();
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
                        if is_live && session_monitor_spec(cfg_for_edit.engine).is_some() {
                            m = m.item(PopupMenuItem::new("Session Monitor").on_click(
                                move |_, window, cx| {
                                    let _ = v5.update(cx, |ws, cx| {
                                        ws.open_session_monitor(conn_id, window, cx);
                                    });
                                },
                            ));
                        }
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
            let _model = live.catalog.namespace_model;

            self.push_database_tree_nodes(&mut nodes, conn_id, live, &filter, cx);
        }

        div()
            .flex()
            .flex_col()
            .gap(px(1.0))
            .children(nodes)
            .into_any_element()
    }
}
