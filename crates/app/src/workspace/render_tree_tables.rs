
use dbmng_database::{
    
    TableKind,
};
use dbmng_sql_engine::quote_qualified;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use uuid::Uuid;


use super::state::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_table_tree_nodes(
        &self,
        nodes: &mut Vec<AnyElement>,
        conn_id: Uuid,
        live: &LiveConnection,
        db_name: &str,
        ns_name: &str,
        tbl: &dbmng_database::TableInfo,
        indent: f32,
        cx: &mut Context<Self>,
    ) {
        let p = self.palette;
        let t_name = tbl.name.clone();
        let expanded = self.expanded_tables.contains(&(
            conn_id,
            db_name.to_string(),
            ns_name.to_string(),
            t_name.clone(),
        ));
        let tbl_key = format!("tbl:{conn_id}:{db_name}:{ns_name}:{t_name}");
        let is_selected = self.selected_tree_key.as_deref() == Some(tbl_key.as_str());

        let db_c = db_name.to_string();
        let ns_c = ns_name.to_string();
        let t_c = t_name.clone();
        let db_menu = db_name.to_string();
        let ns_menu = ns_name.to_string();
        let t_menu = t_name.clone();
        let engine = live.config.engine;
        let view_tbl = cx.entity().downgrade();

        let (icon, icon_color) = match tbl.kind {
            TableKind::Table => (IconName::Table2, p.accent),
            TableKind::View | TableKind::MaterializedView => (IconName::Eye, p.fg_secondary),
            TableKind::Key => (IconName::KeyRound, p.accent),
            TableKind::Collection => (IconName::Folder, p.accent),
        };

        let group_name: SharedString = format!("tbl-row-{conn_id}-{db_name}-{ns_name}-{t_name}").into();
        let db_hover_inspect = db_name.to_string();
        let ns_hover_inspect = ns_name.to_string();
        let t_hover_inspect = t_name.clone();
        let db_hover_browse = db_name.to_string();
        let ns_hover_browse = ns_name.to_string();
        let t_hover_browse = t_name.clone();

        nodes.push(
            div()
                .id(ElementId::Name(
                    format!("tbl-{conn_id}-{db_name}-{ns_name}-{t_name}").into(),
                ))
                .group(group_name.clone())
                .h(px(24.0))
                .pl(px(indent))
                .pr_2()
                .cursor_pointer()
                .bg(if is_selected {
                    p.selected
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                })
                .hover(|s| s.bg(if is_selected { p.selected } else { p.hover }))
                .active(|s| s.bg(p.pressed))
                .flex()
                .items_center()
                .gap(px(6.0))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    if ev.click_count() >= 2 {
                        this.browse_table(
                            conn_id,
                            db_c.clone(),
                            ns_c.clone(),
                            t_c.clone(),
                            window,
                            cx,
                        );
                    } else {
                        this.toggle_expand_table(
                            conn_id,
                            db_c.clone(),
                            ns_c.clone(),
                            t_c.clone(),
                            cx,
                        );
                    }
                }))
                .child(
                    Icon::new(if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(px(13.0))
                    .text_color(p.fg_muted),
                )
                .child(Icon::new(icon).size(px(14.0)).text_color(icon_color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .text_color(p.fg_primary)
                        .truncate()
                        .child(if tbl.kind == TableKind::Key {
                            t_name
                                .strip_prefix(&format!("{ns_name}:"))
                                .unwrap_or(&t_name)
                                .to_string()
                        } else {
                            t_name.clone()
                        }),
                )
                .when(tbl.kind == TableKind::Key, |el| {
                    el.when_some(tbl.comment.clone(), |el, key_type| {
                        el.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(p.fg_muted)
                                .flex_shrink_0()
                                .child(key_type),
                        )
                    })
                })
                // Hover-revealed quick inspect (Structure & DDL) & browse icons (zero layout shift)
                .child(
                    div()
                        .id(ElementId::Name(
                            format!("tbl-ddl-{conn_id}-{db_name}-{ns_name}-{t_name}").into(),
                        ))
                        .opacity(0.0)
                        .group_hover(group_name.clone(), |s| s.opacity(1.0))
                        .p(px(2.0))
                        .rounded(px(3.0))
                        .text_color(p.fg_muted)
                        .hover(|s| s.text_color(p.accent).bg(p.elevated))
                        .tooltip(|window, cx| {
                            Tooltip::new("Inspect Structure & DDL").build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.inspect_table(
                                conn_id,
                                db_hover_inspect.clone(),
                                ns_hover_inspect.clone(),
                                t_hover_inspect.clone(),
                                InspectorSection::Ddl,
                                false,
                                window,
                                cx,
                            );
                        }))
                        .child(Icon::new(IconName::FileCode).size(px(11.0))),
                )
                .child(
                    div()
                        .id(ElementId::Name(
                            format!("tbl-quick-{conn_id}-{db_name}-{ns_name}-{t_name}").into(),
                        ))
                        .opacity(0.0)
                        .group_hover(group_name, |s| s.opacity(1.0))
                        .p(px(2.0))
                        .rounded(px(3.0))
                        .text_color(p.fg_muted)
                        .hover(|s| s.text_color(p.success).bg(p.elevated))
                        .tooltip(|window, cx| Tooltip::new("Browse Data").build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.browse_table(
                                conn_id,
                                db_hover_browse.clone(),
                                ns_hover_browse.clone(),
                                t_hover_browse.clone(),
                                window,
                                cx,
                            );
                        }))
                        .child(Icon::new(IconName::Play).size(px(11.0))),
                )
                .context_menu(move |menu, _, _| {
                    let v1 = view_tbl.clone();
                    let v2 = view_tbl.clone();
                    let v3 = view_tbl.clone();
                    let v4 = view_tbl.clone();
                    let v5 = view_tbl.clone();
                    let v6 = view_tbl.clone();
                    let v7 = view_tbl.clone();
                    let (db1, ns1, t1) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let (db2, ns2, t2) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let (db3, ns3, t3) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let (db4, ns4, t4) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let (db6, ns6, t6) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let (db7, ns7, t7) = (db_menu.clone(), ns_menu.clone(), t_menu.clone());
                    let qualified = quote_qualified(engine, Some(&ns_menu), &t_menu);

                    menu.item(PopupMenuItem::new("Browse Data").on_click(
                        move |_, window, cx| {
                            let _ = v1.update(cx, |ws, cx| {
                                ws.browse_table(
                                    conn_id,
                                    db1.clone(),
                                    ns1.clone(),
                                    t1.clone(),
                                    window,
                                    cx,
                                );
                            });
                        },
                    ))
                    .item(PopupMenuItem::new("Inspect Structure").on_click(
                        move |_, window, cx| {
                            let _ = v6.update(cx, |ws, cx| {
                                ws.inspect_table(
                                    conn_id,
                                    db6.clone(),
                                    ns6.clone(),
                                    t6.clone(),
                                    InspectorSection::Columns,
                                    false,
                                    window,
                                    cx,
                                );
                            });
                        },
                    ))
                    .item(PopupMenuItem::new("View DDL").on_click(
                        move |_, window, cx| {
                            let _ = v7.update(cx, |ws, cx| {
                                ws.inspect_table(
                                    conn_id,
                                    db7.clone(),
                                    ns7.clone(),
                                    t7.clone(),
                                    InspectorSection::Ddl,
                                    false,
                                    window,
                                    cx,
                                );
                            });
                        },
                    ))
                    .separator()
                    .item(PopupMenuItem::new("New SELECT Query").on_click(
                        move |_, window, cx| {
                            let _ = v2.update(cx, |ws, cx| {
                                ws.open_select_template(
                                    conn_id,
                                    db2.clone(),
                                    ns2.clone(),
                                    t2.clone(),
                                    window,
                                    cx,
                                );
                            });
                        },
                    ))
                    .item(PopupMenuItem::new("Count Rows").on_click(
                        move |_, window, cx| {
                            let _ = v3.update(cx, |ws, cx| {
                                ws.count_table_rows(
                                    conn_id,
                                    db3.clone(),
                                    ns3.clone(),
                                    t3.clone(),
                                    window,
                                    cx,
                                );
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
                                ws.toggle_expand_table(
                                    conn_id,
                                    db4.clone(),
                                    ns4.clone(),
                                    t4.clone(),
                                    cx,
                                );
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

        if expanded
            && let Some(details) = live.catalog.get_table_details(db_name, ns_name, &t_name) {
                for col in &details.columns {
                    nodes.push(
                        div()
                            .h(px(24.0))
                            .pl(px(indent + 20.0))
                            .pr_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .min_w_0()
                                    .child(
                                        Icon::new(if col.is_primary_key {
                                            IconName::KeyRound
                                        } else {
                                            IconName::Columns3
                                        })
                                        .size(px(12.0))
                                        .text_color(if col.is_primary_key {
                                            p.fg_secondary
                                        } else {
                                            p.fg_muted
                                        }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(p.fg_primary)
                                            .truncate()
                                            .child(col.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p.fg_muted)
                                    .flex_shrink_0()
                                    .child(col.data_type.clone()),
                            )
                            .into_any_element(),
                    );
                }
            }
    }


}
