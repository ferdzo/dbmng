
use dbmng_storage::{
    QueryHistoryEntry, SavedQuery,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    Icon, Sizable,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;


use super::keys::*;
use super::state::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let heading = match self.activity {
            ActivityView::Explorer => "Database Explorer",
            ActivityView::Saved => "Saved Queries",
            ActivityView::History => "History",
        };

        div()
            .size_full()
            .bg(p.panel)
            .border_r_1()
            .border_color(p.border_default)
            .overflow_hidden()
            .flex()
            .flex_col()
            // Sidebar header (32px, Graphite Flat sentence case)
            .child(
                div()
                    .h(px(32.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_primary)
                            .child(heading),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .when(self.activity == ActivityView::Explorer, |el| {
                                el.child(
                                    Button::new("sb-refresh")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::RefreshCw)
                                        .tooltip("Refresh Catalog")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.refresh_active_catalog(cx);
                                        })),
                                )
                                .child(
                                    Button::new("sb-add-conn")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Plus)
                                        .tooltip(format!("New Connection ({})", mod_key("N")))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_connection_modal(None, window, cx);
                                        })),
                                )
                            }),
                    ),
            )
            // Flat bottom-bordered filter field
            .child(
                div()
                    .px(px(8.0))
                    .pb(px(4.0))
                    .mb(px(4.0))
                    .border_b_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(12.0))
                            .text_color(p.fg_muted)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.sidebar_filter_input).appearance(false).xsmall()),
                    ),
            )
            // Scrollable sidebar body
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .pb_2()
                    .child(match self.activity {
                        ActivityView::Explorer => self.render_unified_tree(cx).into_any_element(),
                        ActivityView::Saved => self.render_saved_queries(cx).into_any_element(),
                        ActivityView::History => self.render_history(cx).into_any_element(),
                    }),
            )
    }

    /// Unified connection + database + schema + table + column tree per Graphite spec.
    /// No always-visible edit/delete buttons per row; actions live in right-click context menus.

    pub(super) fn render_saved_queries(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let filter = self.sidebar_filter.trim().to_ascii_lowercase();
        let filtered: Vec<&SavedQuery> = self
            .saved_queries
            .iter()
            .filter(|q| {
                filter.is_empty()
                    || q.name.to_ascii_lowercase().contains(&filter)
                    || q.sql.to_ascii_lowercase().contains(&filter)
            })
            .collect();

        if filtered.is_empty() {
            return div()
                .p_4()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.fg_primary)
                        .child("No saved queries"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.fg_muted)
                        .child(format!(
                            "Press {} in any SQL tab to save a query here.",
                            mod_key("S")
                        )),
                )
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .children(filtered.into_iter().map(|q| {
                let name = q.name.clone();
                let sql = q.sql.clone();
                let q_id = q.id;
                let name_m = q.name.clone();
                let sql_m = q.sql.clone();
                let sql_copy = q.sql.clone();
                let updated_label = q.updated_at.format("%b %d · %H:%M").to_string();
                let preview = q
                    .sql
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && !l.starts_with("--"))
                    .unwrap_or_else(|| q.sql.trim())
                    .to_string();
                let view_sq = cx.entity().downgrade();
                div()
                    .id(ElementId::Name(format!("sq-{}", q.id).into()))
                    .px_2()
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_tab(name.clone(), sql.clone(), window, cx);
                        if let Some(tab) = this.tabs.last_mut() {
                            tab.saved_query_id = Some(q_id);
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.fg_primary)
                                    .child(q.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(10.5))
                                    .text_color(p.fg_muted)
                                    .child(updated_label),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.fg_muted)
                            .truncate()
                            .child(preview),
                    )
                    .context_menu(move |menu, _, _| {
                        let v1 = view_sq.clone();
                        let v2 = view_sq.clone();
                        let v3 = view_sq.clone();
                        let n1 = name_m.clone();
                        let s1 = sql_m.clone();
                        let s2 = sql_copy.clone();
                        menu.item(PopupMenuItem::new("Open in New Tab").on_click(
                            move |_, window, cx| {
                                let _ = v1.update(cx, |ws, cx| {
                                    ws.add_tab(n1.clone(), s1.clone(), window, cx);
                                });
                            },
                        ))
                        .item(PopupMenuItem::new("Copy SQL").on_click(move |_, _, cx| {
                            let _ = v2.update(cx, |ws, cx| {
                                ws.copy_text(s2.clone(), "SQL", cx);
                            });
                        }))
                        .separator()
                        .item(PopupMenuItem::new("Delete Saved Query").danger().on_click(
                            move |_, _, cx| {
                                let _ = v3.update(cx, |ws, cx| {
                                    ws.delete_saved_query(q_id, cx);
                                });
                            },
                        ))
                    })
            }))
            .into_any_element()
    }

    pub(super) fn render_history(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let filter = self.sidebar_filter.trim().to_ascii_lowercase();
        let filtered: Vec<&QueryHistoryEntry> = self
            .query_history
            .iter()
            .filter(|h| filter.is_empty() || h.sql.to_ascii_lowercase().contains(&filter))
            .collect();

        if filtered.is_empty() {
            return div()
                .p_4()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.fg_primary)
                        .child("No query history"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.fg_muted)
                        .child("Executed queries will appear here with timing and status."),
                )
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .children(filtered.into_iter().map(|h| {
                let sql = h.sql.clone();
                let tip_end = h
                    .sql
                    .char_indices()
                    .nth(600)
                    .map(|(idx, _)| idx)
                    .unwrap_or(h.sql.len());
                let full_sql_tip: SharedString = if tip_end < h.sql.len() {
                    format!("{}…", &h.sql[..tip_end]).into()
                } else {
                    h.sql.clone().into()
                };
                let time_label = h.executed_at.format("%H:%M:%S").to_string();
                let preview_end = h
                    .sql
                    .char_indices()
                    .nth(200)
                    .map(|(idx, _)| idx)
                    .unwrap_or(h.sql.len());
                let mut preview = String::with_capacity(preview_end.min(200));
                for line in h.sql[..preview_end].lines() {
                    let t = line.trim();
                    if t.is_empty() {
                        continue;
                    }
                    if !preview.is_empty() {
                        preview.push(' ');
                    }
                    preview.push_str(t);
                    if preview.len() >= 180 {
                        break;
                    }
                }
                let conn_meta = h
                    .connection_id
                    .and_then(|cid| self.connections.iter().find(|c| c.id == cid))
                    .map(|cfg| {
                        let label = match cfg.database.as_deref().filter(|s| !s.is_empty()) {
                            Some(db) => format!("{} · {db}", cfg.name),
                            None => cfg.name.clone(),
                        };
                        (cfg.engine, label)
                    });
                div()
                    .id(ElementId::Name(format!("hist-{}", h.id).into()))
                    .px_2()
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .tooltip(move |window, cx| {
                        Tooltip::new(full_sql_tip.clone()).build(window, cx)
                    })
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_tab("History".into(), sql.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_size(px(11.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .px(px(5.0))
                                            .py(px(1.0))
                                            .rounded(px(3.0))
                                            .bg(if h.success {
                                                p.success.opacity(0.14)
                                            } else {
                                                p.error.opacity(0.16)
                                            })
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(10.0))
                                            .text_color(if h.success { p.success } else { p.error })
                                            .child(if h.success { "OK" } else { "ERR" }),
                                    )
                                    .child(div().text_color(p.fg_muted).child(time_label)),
                            )
                            .child(
                                div()
                                    .text_color(p.fg_muted)
                                    .child(format!("{} ms", h.duration_ms)),
                            ),
                    )
                    .when_some(conn_meta, |el, (eng, label)| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .min_w_0()
                                .child(self.render_engine_mark(eng))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .text_color(p.fg_secondary)
                                        .child(label),
                                ),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.fg_primary)
                            .truncate()
                            .child(preview),
                    )
            }))
            .into_any_element()
    }


}
