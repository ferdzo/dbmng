use dbmng_core::{ErTableNode, ER_HEADER_HEIGHT, ER_MAX_VISIBLE_COLS, ER_ROW_HEIGHT};
use dbmng_database::TableKind;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::{ErDiagramEvent, ErDiagramView};

impl ErDiagramView {
    pub(super) fn render_table_card(
        &self,
        idx: usize,
        node: &ErTableNode,
        highlighted: bool,
        selected: bool,
        dimmed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let z = self.zoom;
        let screen_x = node.x * z + self.pan.x;
        let screen_y = node.y * z + self.pan.y;
        let card_w = node.width * z;
        let card_h = node.height * z;
        let header_h = ER_HEADER_HEIGHT * z;
        let row_h = ER_ROW_HEIGHT * z;
        let compact = z < 0.52;

        let border_col = if selected {
            p.accent
        } else if highlighted {
            p.border_focus
        } else {
            p.border_strong
        };
        let header_bg = if selected || highlighted {
            p.elevated
        } else {
            p.panel
        };

        let table_title = node.qualified_name();
        let conn_id = self.conn_id;
        let db = node.database.clone();
        let ns = node.namespace.clone();
        let tbl = node.name.clone();
        let icon = match node.kind {
            TableKind::View | TableKind::MaterializedView => IconName::Eye,
            _ => IconName::Table2,
        };

        div()
            .id(ElementId::Name(format!("er-card-{idx}").into()))
            .absolute()
            .left(px(screen_x))
            .top(px(screen_y))
            .w(px(card_w))
            .h(px(card_h))
            .bg(p.editor)
            .border_1()
            .border_color(border_col)
            .when(dimmed, |el| el.opacity(0.35))
            .overflow_hidden()
            .cursor_grab()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.hovered_node = Some(idx);
                } else if this.hovered_node == Some(idx) {
                    this.hovered_node = None;
                }
                cx.notify();
            }))
            .on_click(cx.listener(move |_, ev: &ClickEvent, _, cx| {
                if ev.click_count() >= 2 {
                    cx.emit(ErDiagramEvent::BrowseTable {
                        conn_id,
                        database: db.clone(),
                        namespace: ns.clone(),
                        table: tbl.clone(),
                    });
                }
            }))
            .child(
                div()
                    .h(px(header_h))
                    .px(px((8.0 * z).max(4.0)))
                    .bg(header_bg)
                    .border_b_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .gap(px((6.0 * z).max(3.0)))
                    .child(
                        Icon::new(icon)
                            .size(px((13.0 * z).max(9.0)))
                            .text_color(if selected { p.accent } else { p.fg_secondary }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px((12.0 * z).max(9.0)))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_primary)
                            .truncate()
                            .child(table_title),
                    ),
            )
            .when(!compact, |el| {
                let shown = node.columns.len().min(ER_MAX_VISIBLE_COLS);
                let extra = node.columns.len().saturating_sub(ER_MAX_VISIBLE_COLS);
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .py(px((3.0 * z).max(1.0)))
                        .children(node.columns.iter().take(shown).map(|col| {
                            let badge = if col.is_primary_key && col.is_foreign_key {
                                Some(("PK,FK", p.warning))
                            } else if col.is_primary_key {
                                Some(("PK", p.accent))
                            } else if col.is_foreign_key {
                                Some(("FK", p.info))
                            } else {
                                None
                            };
                            div()
                                .h(px(row_h))
                                .px(px((8.0 * z).max(4.0)))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px((6.0 * z).max(2.0)))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px((4.0 * z).max(2.0)))
                                        .min_w_0()
                                        .flex_1()
                                        .when_some(badge, |el, (label, color)| {
                                            el.child(
                                                div()
                                                    .text_size(px((9.5 * z).max(7.0)))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(color)
                                                    .flex_shrink_0()
                                                    .child(label),
                                            )
                                        })
                                        .child(
                                            div()
                                                .text_size(px((11.0 * z).max(8.0)))
                                                .text_color(if col.is_primary_key {
                                                    p.fg_primary
                                                } else {
                                                    p.fg_secondary
                                                })
                                                .truncate()
                                                .child(col.name.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px((10.0 * z).max(7.5)))
                                        .text_color(p.fg_muted)
                                        .flex_shrink_0()
                                        .child(col.data_type.clone()),
                                )
                        }))
                        .when(extra > 0, |el| {
                            el.child(
                                div()
                                    .h(px(row_h))
                                    .px(px((8.0 * z).max(4.0)))
                                    .flex()
                                    .items_center()
                                    .text_size(px((10.5 * z).max(7.5)))
                                    .text_color(p.fg_muted)
                                    .child(format!("+{extra} more columns")),
                            )
                        }),
                )
            })
    }

}
