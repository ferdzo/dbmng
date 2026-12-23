use dbmng_database::NamespaceModel;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_tab_connection_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let bound_id = self.active_tab_connection_id();

        div()
            .id("tab-conn-menu-popup")
            .min_w(px(260.0))
            .max_h(px(300.0))
            .bg(p.overlay)
            .border_1()
            .border_color(p.border_strong)
            .rounded(px(3.0))
            .p_1()
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tab_conn_menu_open = false;
                cx.notify();
            }))
            .on_click(|_, _, cx| cx.stop_propagation())
            .overflow_y_scroll()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_muted)
                    .child("TAB CONNECTION"),
            )
            .when(self.connections.is_empty(), |el| {
                el.child(
                    div()
                        .px_2()
                        .py_2()
                        .text_size(px(12.0))
                        .text_color(p.fg_muted)
                        .child("No saved connections yet."),
                )
            })
            .children(self.connections.iter().map(|cfg| {
                let cid = cfg.id;
                let is_bound = bound_id == Some(cid);
                let is_live = self.live_connections.contains_key(&cid);
                let is_connecting = self.connecting_id == Some(cid);
                let (state_text, state_color) = if is_live {
                    ("Connected", p.success)
                } else if is_connecting {
                    ("Connecting...", p.warning)
                } else {
                    ("Disconnected", p.fg_muted)
                };
                div()
                    .id(ElementId::Name(format!("tab-conn-opt-{cid}").into()))
                    .px_2()
                    .py(px(6.0))
                    .rounded(px(2.0))
                    .cursor_pointer()
                    .bg(if is_bound {
                        p.selected
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .hover(|s| s.bg(if is_bound { p.selected } else { p.hover }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.assign_tab_connection(cid, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .child(self.render_engine_mark(cfg.engine))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .font_weight(if is_bound {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(p.fg_primary)
                                    .child(cfg.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(state_color)
                                    .child(state_text),
                            )
                            .when(is_bound, |el| {
                                el.child(
                                    Icon::new(IconName::Check)
                                        .size(px(12.0))
                                        .text_color(p.accent),
                                )
                            }),
                    )
            }))
            .when_some(self.active_tab_session(), |el, (_, _, _, is_ded)| {
                el.child(div().h(px(1.0)).my_1().bg(p.border_subtle))
                    .child(if !is_ded {
                        div()
                            .id("tab-conn-open-dedicated")
                            .px_2()
                            .py(px(5.0))
                            .rounded(px(2.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .text_color(p.fg_primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_dedicated_session_for_active_tab(cx);
                            }))
                            .child(
                                Icon::new(IconName::Database)
                                    .size(px(12.0))
                                    .text_color(p.accent),
                            )
                            .child("Open Independent Session for Tab")
                            .into_any_element()
                    } else {
                        div()
                            .id("tab-conn-release-dedicated")
                            .px_2()
                            .py(px(5.0))
                            .rounded(px(2.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .text_color(p.fg_secondary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.release_dedicated_session_for_active_tab(cx);
                            }))
                            .child(Icon::new(IconName::RefreshCw).size(px(12.0)))
                            .child("Switch Back to Shared Session")
                            .into_any_element()
                    })
            })
            .child(div().h(px(1.0)).my_1().bg(p.border_subtle))
            .child(
                div()
                    .id("tab-conn-new")
                    .px_2()
                    .py(px(5.0))
                    .rounded(px(2.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(p.accent)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.tab_conn_menu_open = false;
                        this.open_connection_modal(None, window, cx);
                    }))
                    .child(Icon::new(IconName::Plus).size(px(12.0)))
                    .child("New Connection..."),
            )
            .into_any_element()
    }

    pub(super) fn render_namespace_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let Some((conn_id, _, s_info, _)) = self.active_tab_session() else {
            return div().into_any_element();
        };
        let Some(live) = self.live_connections.get(&conn_id) else {
            return div().into_any_element();
        };

        let current_db = s_info
            .and_then(|i| i.current_database.clone())
            .or_else(|| live.config.database.clone())
            .unwrap_or_default();
        let current_ns = s_info
            .and_then(|i| i.current_namespace.clone())
            .unwrap_or_else(|| current_db.clone());

        let db_options: Vec<String> = live
            .catalog
            .databases
            .iter()
            .map(|d| d.name.clone())
            .collect();

        let mut schema_options: Vec<String> = Vec::new();
        if live.catalog.namespace_model == NamespaceModel::DatabaseAndSchema {
            if let Some(ns_list) = live.catalog.namespaces.get(&current_db) {
                for ns in ns_list {
                    if !ns.is_system && !schema_options.contains(&ns.name) {
                        schema_options.push(ns.name.clone());
                    }
                }
            }
            if schema_options.is_empty() {
                for ns_list in live.catalog.namespaces.values() {
                    for ns in ns_list {
                        if !ns.is_system && !schema_options.contains(&ns.name) {
                            schema_options.push(ns.name.clone());
                        }
                    }
                }
            }
            if schema_options.is_empty() && !current_ns.is_empty() {
                schema_options.push(current_ns.clone());
            }
        }

        div()
            .id("ns-menu-popup")
            .min_w(px(220.0))
            .max_h(px(320.0))
            .bg(p.overlay)
            .border_1()
            .border_color(p.border_strong)
            .rounded(px(3.0))
            .p_1()
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.namespace_menu_open = false;
                cx.notify();
            }))
            .on_click(|_, _, cx| cx.stop_propagation())
            .overflow_y_scroll()
            .when(!db_options.is_empty(), |el| {
                el.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.fg_muted)
                        .child("DATABASE"),
                )
                .children(db_options.into_iter().map(|db| {
                    let is_curr = db == current_db;
                    let db_click = db.clone();
                    div()
                        .id(ElementId::Name(format!("db-opt-{db}").into()))
                        .px_2()
                        .py(px(5.0))
                        .rounded(px(2.0))
                        .cursor_pointer()
                        .bg(if is_curr {
                            p.selected
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .hover(|s| s.bg(p.selected))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(12.0))
                        .text_color(p.fg_primary)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.switch_tab_database(conn_id, db_click.clone(), cx);
                        }))
                        .child(db)
                        .when(is_curr, |el| {
                            el.child(
                                Icon::new(IconName::Check)
                                    .size(px(12.0))
                                    .text_color(p.accent),
                            )
                        })
                }))
            })
            .when(!schema_options.is_empty(), |el| {
                el.child(div().h(px(1.0)).my_1().bg(p.border_subtle))
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_muted)
                            .child("SCHEMA"),
                    )
                    .children(schema_options.into_iter().map(|ns| {
                        let is_curr = ns == current_ns;
                        let ns_click = ns.clone();
                        div()
                            .id(ElementId::Name(format!("ns-opt-{ns}").into()))
                            .px_2()
                            .py(px(5.0))
                            .rounded(px(2.0))
                            .cursor_pointer()
                            .bg(if is_curr {
                                p.selected
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            })
                            .hover(|s| s.bg(p.selected))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(12.0))
                            .text_color(p.fg_primary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_active_namespace(conn_id, ns_click.clone(), cx);
                            }))
                            .child(ns)
                            .when(is_curr, |el| {
                                el.child(
                                    Icon::new(IconName::Check)
                                        .size(px(12.0))
                                        .text_color(p.accent),
                                )
                            })
                    }))
            })
            .into_any_element()
    }
}
