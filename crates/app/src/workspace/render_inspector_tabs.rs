
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;


use super::state::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_inspector_columns(&self, insp: &InspectedTable) -> AnyElement {
        let p = self.palette;
                    let cols = insp
                        .details
                        .as_ref()
                        .map(|d| d.columns.clone())
                        .unwrap_or_default();
                    div()
                        .id("insp-cols-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(px(26.0))
                                .px_3()
                                .bg(p.toolbar)
                                .border_b_1()
                                .border_color(p.border_subtle)
                                .flex()
                                .items_center()
                                .gap_3()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.fg_muted)
                                .child(div().w(px(28.0)).child("#"))
                                .child(div().w(px(190.0)).child("Column"))
                                .child(div().w(px(170.0)).child("Type"))
                                .child(div().w(px(120.0)).child("Attributes"))
                                .child(div().flex_1().min_w_0().child("Default / Comment")),
                        )
                        .children(cols.into_iter().enumerate().map(|(ix, col)| {
                            let bg = if ix % 2 == 1 {
                                p.panel.opacity(0.45)
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            };
                            let default_and_comment = match (col.default_value, col.comment) {
                                (Some(d), Some(c)) => format!("{d}  -- {c}"),
                                (Some(d), None) => d,
                                (None, Some(c)) => format!("-- {c}"),
                                (None, None) => "—".to_string(),
                            };
                            div()
                                .h(px(26.0))
                                .px_3()
                                .bg(bg)
                                .border_b_1()
                                .border_color(p.border_subtle.opacity(0.5))
                                .flex()
                                .items_center()
                                .gap_3()
                                .text_size(px(12.0))
                                .child(
                                    div()
                                        .w(px(28.0))
                                        .text_size(px(11.0))
                                        .text_color(p.fg_muted)
                                        .child((ix + 1).to_string()),
                                )
                                .child(
                                    div()
                                        .w(px(190.0))
                                        .truncate()
                                        .font_weight(if col.is_primary_key {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(p.fg_primary)
                                        .child(col.name),
                                )
                                .child(
                                    div()
                                        .w(px(170.0))
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(p.info)
                                        .child(col.data_type),
                                )
                                .child(
                                    div()
                                        .w(px(120.0))
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .when(col.is_primary_key, |el| {
                                            el.child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(3.0))
                                                    .bg(p.accent.opacity(0.16))
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(p.accent)
                                                    .child("PK"),
                                            )
                                        })
                                        .child(
                                            div()
                                                .px(px(5.0))
                                                .py(px(1.0))
                                                .rounded(px(3.0))
                                                .bg(if col.nullable {
                                                    p.elevated
                                                } else {
                                                    p.warning.opacity(0.14)
                                                })
                                                .text_size(px(10.0))
                                                .text_color(if col.nullable {
                                                    p.fg_muted
                                                } else {
                                                    p.warning
                                                })
                                                .child(if col.nullable {
                                                    "NULL"
                                                } else {
                                                    "NOT NULL"
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(p.fg_secondary)
                                        .child(default_and_comment),
                                )
                        }))
                        .into_any_element()

    }

}
