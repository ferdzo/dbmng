
use dbmng_database::{
    NamespaceModel,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::Icon;
use gpui_kit::*;
use uuid::Uuid;


use super::state::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn push_database_tree_nodes(
        &self,
        mut nodes: &mut Vec<AnyElement>,
        conn_id: Uuid,
        live: &LiveConnection,
        filter: &str,
        cx: &mut Context<Self>,
    ) {
        let p = self.palette;
        let model = live.catalog.namespace_model;
            // Depth 1: Databases
            for db in &live.catalog.databases {
                let db_name = db.name.clone();
                let db_expanded = self.expanded_dbs.contains(&(conn_id, db_name.clone()));
                let db_key = format!("db:{conn_id}:{db_name}");
                let db_selected = self.selected_tree_key.as_deref() == Some(db_key.as_str());
                let db_click = db_name.clone();
                let db_t = db_name.clone();
                let db_copy = db_name.clone();
                let view_db = cx.entity().downgrade();

                nodes.push(
                    div()
                        .id(ElementId::Name(format!("db-{conn_id}-{db_name}").into()))
                        .h(px(24.0))
                        .pl(px(22.0))
                        .pr_2()
                        .cursor_pointer()
                        .bg(if db_selected {
                            p.selected
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .hover(|s| s.bg(if db_selected { p.selected } else { p.hover }))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_expand_database(conn_id, db_click.clone(), cx);
                        }))
                        .child(
                            Icon::new(if db_expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(13.0))
                            .text_color(p.fg_muted),
                        )
                        .child(
                            Icon::new(IconName::Database)
                                .size(px(14.0))
                                .text_color(p.accent),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(if db.is_current {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(p.fg_primary)
                                .truncate()
                                .child(db_name.clone()),
                        )
                        .context_menu({
                            let is_sql = live.config.engine.query_language()
                                == dbmng_database::QueryLanguage::Sql;
                            move |menu, _, _| {
                            let v1 = view_db.clone();
                            let v2 = view_db.clone();
                            let v3 = view_db.clone();
                            let v4 = view_db.clone();
                            let v5 = view_db.clone();
                            let dbt = db_t.clone();
                            let dbc = db_copy.clone();
                            let db_console = db_copy.clone();
                            let db_er = db_copy.clone();
                            let m = menu.item(
                                PopupMenuItem::new(if db_expanded { "Collapse" } else { "Expand" })
                                    .on_click(move |_, _, cx| {
                                        let _ = v1.update(cx, |ws, cx| {
                                            ws.toggle_expand_database(conn_id, dbt.clone(), cx);
                                        });
                                    }),
                            )
                            .item(PopupMenuItem::new("New Query Console").on_click(
                                move |_, window, cx| {
                                    let _ = v4.update(cx, |ws, cx| {
                                        ws.add_tab(
                                            format!("{db_console} console"),
                                            String::new(),
                                            window,
                                            cx,
                                        );
                                        if let Some(tab) = ws.tabs.last_mut() {
                                            tab.connection_id = Some(conn_id);
                                        }
                                        ws.sync_completion_state();
                                        if ws.needs_tab_db_switch(conn_id, &db_console) {
                                            ws.switch_tab_database_and_run(
                                                conn_id,
                                                db_console.clone(),
                                                None,
                                                cx,
                                            );
                                        }
                                    });
                                },
                            ));
                            let m = if is_sql {
                                m.item(PopupMenuItem::new("View ER Diagram").on_click(
                                    move |_, window, cx| {
                                        let _ = v5.update(cx, |ws, cx| {
                                            ws.open_er_diagram(
                                                conn_id,
                                                db_er.clone(),
                                                None,
                                                window,
                                                cx,
                                            );
                                        });
                                    },
                                ))
                            } else {
                                m
                            };
                            m.item(PopupMenuItem::new("Refresh Catalog").on_click(
                                move |_, _, cx| {
                                    let _ = v2.update(cx, |ws, cx| {
                                        ws.refresh_active_catalog(cx);
                                    });
                                },
                            ))
                            .separator()
                            .item(PopupMenuItem::new("Copy Database Name").on_click(
                                move |_, _, cx| {
                                    let _ = v3.update(cx, |ws, cx| {
                                        ws.copy_text(dbc.clone(), "database name", cx);
                                    });
                                },
                            ))
                            }
                        })
                        .into_any_element(),
                );

                if !db_expanded {
                    continue;
                }

                match model {
                    NamespaceModel::DatabaseAsSchema => {
                        if let Some(tables) = live.catalog.get_tables(&db_name, &db_name) {
                            for tbl in tables {
                                if !filter.is_empty()
                                    && !tbl.name.to_ascii_lowercase().contains(&filter)
                                {
                                    continue;
                                }
                                self.push_table_tree_nodes(
                                    &mut nodes,
                                    conn_id,
                                    live,
                                    &db_name,
                                    &db_name,
                                    tbl,
                                    38.0,
                                    cx,
                                );
                            }
                        }
                    }
                    NamespaceModel::DatabaseAndSchema => {
                        if let Some(schemas) = live.catalog.namespaces.get(&db_name) {
                            for ns in schemas.iter().filter(|n| !n.is_system) {
                                let ns_name = ns.name.clone();
                                let ns_expanded = self.expanded_namespaces.contains(&(
                                    conn_id,
                                    db_name.clone(),
                                    ns_name.clone(),
                                ));
                                let ns_key = format!("ns:{conn_id}:{db_name}:{ns_name}");
                                let ns_selected =
                                    self.selected_tree_key.as_deref() == Some(ns_key.as_str());
                                let db_c = db_name.clone();
                                let ns_c = ns_name.clone();
                                let is_redis = live.config.engine.query_language()
                                    == dbmng_database::QueryLanguage::RedisCommand;

                                nodes.push(
                                    div()
                                        .id(ElementId::Name(
                                            format!("ns-{conn_id}-{db_name}-{ns_name}").into(),
                                        ))
                                        .h(px(24.0))
                                        .pl(px(38.0))
                                        .pr_2()
                                        .cursor_pointer()
                                        .bg(if ns_selected {
                                            p.selected
                                        } else {
                                            hsla(0.0, 0.0, 0.0, 0.0)
                                        })
                                        .hover(|s| {
                                            s.bg(if ns_selected { p.selected } else { p.hover })
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .on_click(cx.listener(
                                            move |this, ev: &ClickEvent, window, cx| {
                                                if is_redis && ev.click_count() >= 2 {
                                                    this.browse_redis_prefix(
                                                        conn_id,
                                                        db_c.clone(),
                                                        Some(ns_c.clone()),
                                                        window,
                                                        cx,
                                                    );
                                                } else {
                                                    this.toggle_expand_namespace(
                                                        conn_id,
                                                        db_c.clone(),
                                                        ns_c.clone(),
                                                        cx,
                                                    );
                                                }
                                            },
                                        ))
                                        .child(
                                            Icon::new(if ns_expanded {
                                                IconName::ChevronDown
                                            } else {
                                                IconName::ChevronRight
                                            })
                                            .size(px(13.0))
                                            .text_color(p.fg_muted),
                                        )
                                        .child(
                                            Icon::new(IconName::Folder)
                                                .size(px(14.0))
                                                .text_color(p.warning),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .text_color(p.fg_primary)
                                                .truncate()
                                                .child(ns_name.clone()),
                                        )
                                        .context_menu({
                                            let view_ns = cx.entity().downgrade();
                                            let db_ns = db_name.clone();
                                            let ns_er = ns_name.clone();
                                            let ns_tog = ns_name.clone();
                                            let is_sql = live.config.engine.query_language()
                                                == dbmng_database::QueryLanguage::Sql;
                                            move |menu, _, _| {
                                                let v1 = view_ns.clone();
                                                let v2 = view_ns.clone();
                                                let db1 = db_ns.clone();
                                                let db2 = db_ns.clone();
                                                let ns1 = ns_tog.clone();
                                                let ns2 = ns_er.clone();
                                                let m = menu.item(
                                                    PopupMenuItem::new(if ns_expanded {
                                                        "Collapse"
                                                    } else {
                                                        "Expand"
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        let _ = v1.update(cx, |ws, cx| {
                                                            ws.toggle_expand_namespace(
                                                                conn_id,
                                                                db1.clone(),
                                                                ns1.clone(),
                                                                cx,
                                                            );
                                                        });
                                                    }),
                                                );
                                                if is_sql {
                                                    m.item(
                                                        PopupMenuItem::new("View ER Diagram")
                                                            .on_click(move |_, window, cx| {
                                                                let _ = v2.update(cx, |ws, cx| {
                                                                    ws.open_er_diagram(
                                                                        conn_id,
                                                                        db2.clone(),
                                                                        Some(ns2.clone()),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                });
                                                            }),
                                                    )
                                                } else {
                                                    m
                                                }
                                            }
                                        })
                                        .into_any_element(),
                                );

                                if ns_expanded {
                                    if let Some(tables) = live.catalog.get_tables(&db_name, &ns_name)
                                    {
                                        for tbl in tables {
                                            if !filter.is_empty()
                                                && !tbl.name.to_ascii_lowercase().contains(&filter)
                                            {
                                                continue;
                                            }
                                            self.push_table_tree_nodes(
                                                &mut nodes,
                                                conn_id,
                                                live,
                                                &db_name,
                                                &ns_name,
                                                tbl,
                                                54.0,
                                                cx,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
    }
}
