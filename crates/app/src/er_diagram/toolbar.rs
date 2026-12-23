use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::{ErDiagramEvent, ErDiagramView};

impl ErDiagramView {
    pub(super) fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let scope_label = match &self.namespace {
            Some(ns) if ns != &self.database => {
                format!("{} / {}.{}", self.conn_name, self.database, ns)
            }
            _ => format!("{} / {}", self.conn_name, self.database),
        };
        let stats_label = if let Some(data) = &self.data {
            if data.truncated {
                format!(
                    "{}/{} tables · {} relations (capped)",
                    data.tables.len(),
                    data.total_tables_in_scope,
                    data.edges.len()
                )
            } else {
                format!(
                    "{} tables · {} relations",
                    data.tables.len(),
                    data.edges.len()
                )
            }
        } else if self.loading {
            "Loading schema...".to_string()
        } else {
            String::new()
        };
        let zoom_pct = format!("{}%", (self.zoom * 100.0).round() as i32);

        div()
            .h(px(36.0))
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
                    .gap(px(8.0))
                    .min_w_0()
                    .child(
                        Icon::new(IconName::Network)
                            .size(px(14.0))
                            .text_color(p.accent),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_primary)
                            .truncate()
                            .child(format!("ER Diagram · {scope_label}")),
                    )
                    .when(!stats_label.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.fg_muted)
                                .flex_shrink_0()
                                .child(stats_label),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .w(px(160.0))
                            .child(Input::new(&self.filter_input).xsmall()),
                    )
                    .child(
                        Button::new("er-zoom-out")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Minus)
                            .tooltip("Zoom Out")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.zoom_by(1.0 / 1.15, None, cx)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(42.0))
                            .text_center()
                            .text_size(px(11.5))
                            .text_color(p.fg_secondary)
                            .child(zoom_pct),
                    )
                    .child(
                        Button::new("er-zoom-in")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip("Zoom In")
                            .on_click(cx.listener(|this, _, _, cx| this.zoom_by(1.15, None, cx))),
                    )
                    .child(
                        Button::new("er-fit")
                            .ghost()
                            .xsmall()
                            .label("Fit")
                            .tooltip("Fit diagram to view")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.fit_to_view();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("er-relayout")
                            .ghost()
                            .xsmall()
                            .label("Auto Layout")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(data) = &mut this.data {
                                    data.relayout();
                                    this.fit_to_view();
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("er-mermaid")
                            .ghost()
                            .xsmall()
                            .label("Mermaid")
                            .tooltip("Copy Mermaid erDiagram to clipboard")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(data) = &this.data {
                                    cx.emit(ErDiagramEvent::CopyExport {
                                        text: data.to_mermaid(),
                                        label: "Mermaid ER diagram",
                                    });
                                }
                            })),
                    )
                    .child(
                        Button::new("er-svg")
                            .ghost()
                            .xsmall()
                            .label("SVG")
                            .tooltip("Copy SVG to clipboard")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(data) = &this.data {
                                    cx.emit(ErDiagramEvent::CopyExport {
                                        text: data.to_svg(),
                                        label: "ER diagram SVG",
                                    });
                                }
                            })),
                    )
                    .child(
                        Button::new("er-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Refresh Schema")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ErDiagramEvent::Refresh);
                            })),
                    )
                    .child(
                        Button::new("er-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip("Close ER Diagram")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ErDiagramEvent::Close);
                            })),
                    ),
            )
    }

    pub(super) fn render_selection_footer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let data = self.data.as_ref()?;
        let idx = self.selected_node?;
        let node = data.tables.get(idx)?;
        let p = self.palette;

        let fk_count = data
            .edges
            .iter()
            .filter(|e| e.from_idx == idx || e.to_idx == idx)
            .count();

        let conn_id = self.conn_id;
        let db1 = node.database.clone();
        let ns1 = node.namespace.clone();
        let t1 = node.name.clone();
        let db2 = node.database.clone();
        let ns2 = node.namespace.clone();
        let t2 = node.name.clone();

        Some(
            div()
                .h(px(30.0))
                .px_3()
                .bg(p.panel)
                .border_t_1()
                .border_color(p.border_default)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_size(px(12.0))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.fg_primary)
                                .child(node.qualified_name()),
                        )
                        .child(div().text_color(p.fg_muted).child(format!(
                            "{} columns · {} relations",
                            node.columns.len(),
                            fk_count
                        ))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            Button::new("er-sel-browse")
                                .ghost()
                                .xsmall()
                                .label("Browse Data")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(ErDiagramEvent::BrowseTable {
                                        conn_id,
                                        database: db1.clone(),
                                        namespace: ns1.clone(),
                                        table: t1.clone(),
                                    });
                                })),
                        )
                        .child(
                            Button::new("er-sel-inspect")
                                .ghost()
                                .xsmall()
                                .label("Inspect Structure")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(ErDiagramEvent::InspectTable {
                                        conn_id,
                                        database: db2.clone(),
                                        namespace: ns2.clone(),
                                        table: t2.clone(),
                                    });
                                })),
                        ),
                ),
        )
    }
}
