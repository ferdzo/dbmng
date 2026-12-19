
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;


use super::state::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_inspector_keys(&self, insp: &InspectedTable) -> AnyElement {
        let p = self.palette;
                    let fks = insp
                        .details
                        .as_ref()
                        .map(|d| d.foreign_keys.clone())
                        .unwrap_or_default();
                    let cons = insp
                        .details
                        .as_ref()
                        .map(|d| d.constraints.clone())
                        .unwrap_or_default();
                    if fks.is_empty() && cons.is_empty() {
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(p.fg_muted)
                            .child("No foreign keys or constraints defined on this object.")
                            .into_any_element()
                    } else {
                        div()
                            .id("insp-keys-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .when(!fks.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.fg_muted)
                                                .child("FOREIGN KEYS"),
                                        )
                                        .children(fks.into_iter().map(|fk| {
                                            let mut actions = Vec::new();
                                            if let Some(d) = fk.on_delete {
                                                actions.push(format!("ON DELETE {d}"));
                                            }
                                            if let Some(u) = fk.on_update {
                                                actions.push(format!("ON UPDATE {u}"));
                                            }
                                            let target = format!(
                                                "({}) → {}.{}({})",
                                                fk.columns.join(", "),
                                                fk.referenced_namespace,
                                                fk.referenced_table,
                                                fk.referenced_columns.join(", ")
                                            );
                                            div()
                                                .px_3()
                                                .py(px(6.0))
                                                .rounded(px(4.0))
                                                .bg(p.panel)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_3()
                                                .text_size(px(12.0))
                                                .child(
                                                    div()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.fg_primary)
                                                        .child(fk.name),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_color(p.info)
                                                        .child(target),
                                                )
                                                .when(!actions.is_empty(), |r| {
                                                    r.child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(p.fg_muted)
                                                            .child(actions.join(" · ")),
                                                    )
                                                })
                                        })),
                                )
                            })
                            .when(!cons.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.fg_muted)
                                                .child("CONSTRAINTS"),
                                        )
                                        .children(cons.into_iter().map(|c| {
                                            div()
                                                .px_3()
                                                .py(px(6.0))
                                                .rounded(px(4.0))
                                                .bg(p.panel)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .flex()
                                                .items_center()
                                                .gap_3()
                                                .text_size(px(12.0))
                                                .child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(px(3.0))
                                                        .bg(p.accent.opacity(0.14))
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.accent)
                                                        .child(c.kind),
                                                )
                                                .child(
                                                    div()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.fg_primary)
                                                        .child(c.name),
                                                )
                                                .when_some(c.definition, |r, def| {
                                                    r.child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_size(px(11.5))
                                                            .text_color(p.fg_secondary)
                                                            .child(def),
                                                    )
                                                })
                                        })),
                                )
                            })
                            .into_any_element()
                    }

    }

    pub(super) fn render_inspector_indexes(&self, insp: &InspectedTable) -> AnyElement {
        let p = self.palette;
                    let idxs = insp
                        .details
                        .as_ref()
                        .map(|d| d.indexes.clone())
                        .unwrap_or_default();
                    if idxs.is_empty() {
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(p.fg_muted)
                            .child("No indexes defined on this object.")
                            .into_any_element()
                    } else {
                        div()
                            .id("insp-idx-scroll")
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
                                    .child(div().w(px(220.0)).child("Index Name"))
                                    .child(div().w(px(110.0)).child("Flags"))
                                    .child(div().flex_1().min_w_0().child("Columns"))
                                    .child(div().w(px(90.0)).child("Method")),
                            )
                            .children(idxs.into_iter().enumerate().map(|(ix, idx)| {
                                let bg = if ix % 2 == 1 {
                                    p.panel.opacity(0.45)
                                } else {
                                    hsla(0.0, 0.0, 0.0, 0.0)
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
                                            .w(px(220.0))
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.fg_primary)
                                            .child(idx.name),
                                    )
                                    .child(
                                        div()
                                            .w(px(110.0))
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .when(idx.is_primary, |el| {
                                                el.child(
                                                    div()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded(px(3.0))
                                                        .bg(p.accent.opacity(0.16))
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.accent)
                                                        .child("PRIMARY"),
                                                )
                                            })
                                            .when(idx.is_unique && !idx.is_primary, |el| {
                                                el.child(
                                                    div()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded(px(3.0))
                                                        .bg(p.success.opacity(0.16))
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.success)
                                                        .child("UNIQUE"),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(p.fg_secondary)
                                            .child(idx.columns.join(", ")),
                                    )
                                    .child(
                                        div()
                                            .w(px(90.0))
                                            .text_size(px(11.0))
                                            .text_color(p.fg_muted)
                                            .child(idx.index_type.unwrap_or_else(|| "—".into())),
                                    )
                            }))
                            .into_any_element()
                    }

    }

    pub(super) fn render_inspector_triggers(&self, insp: &InspectedTable) -> AnyElement {
        let p = self.palette;
                    let triggers = insp
                        .details
                        .as_ref()
                        .map(|d| d.triggers.clone())
                        .unwrap_or_default();
                    if triggers.is_empty() {
                        div()
                            .p_6()
                            .text_size(px(12.0))
                            .text_color(p.fg_muted)
                            .child("No triggers defined on this table.")
                            .into_any_element()
                    } else {
                        div()
                            .id("insp-triggers-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(triggers.into_iter().enumerate().map(|(i, trig)| {
                                let timing_events = match (&trig.timing, trig.events.is_empty()) {
                                    (Some(t), false) => format!("{t} {}", trig.events.join(" OR ")),
                                    (Some(t), true) => t.clone(),
                                    (None, false) => trig.events.join(" OR "),
                                    (None, true) => "Trigger".to_string(),
                                };
                                let status_label = if trig.enabled { "ENABLED" } else { "DISABLED" };
                                let status_color = if trig.enabled { p.success } else { p.warning };
                                div()
                                    .id(("insp-trig-row", i))
                                    .p_3()
                                    .bg(p.panel)
                                    .border_1()
                                    .border_color(p.border_default)
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .text_size(px(12.0))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(p.fg_primary)
                                                            .child(trig.name),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(p.fg_muted)
                                                            .child(timing_events),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(status_color)
                                                    .child(status_label),
                                            ),
                                    )
                                    .when_some(trig.definition, |el, def| {
                                        el.child(
                                            div()
                                                .p_2()
                                                .bg(p.editor)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .text_size(px(11.0))
                                                .text_color(p.fg_secondary)
                                                .child(def),
                                        )
                                    })
                            }))
                            .into_any_element()
                    }
    }
}
