use dbmng_result_engine::ExecutionStatus;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::RopeExt;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::*;

use super::DbmngWorkspace;
use super::state::*;

impl DbmngWorkspace {
    pub(super) fn render_messages_view(
        &self,
        tab: &QueryTab,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let mut items: Vec<AnyElement> = Vec::new();
        let (err_opt, affected_opt, dur_ms) = {
            let buf = &tab.table.read(cx).delegate().buffer;
            (buf.error.clone(), buf.rows_affected, buf.duration_ms)
        };

        // Per-statement script execution log when multiple statements were executed
        if tab.result_sets.len() > 1 {
            for rs in &tab.result_sets {
                let (badge, color, summary) = match rs.buffer.status {
                    ExecutionStatus::Completed => {
                        let detail = if !rs.buffer.columns.is_empty() {
                            format!(
                                "{} rows · {} ms",
                                rs.buffer.total_rows_seen, rs.buffer.duration_ms
                            )
                        } else if let Some(aff) = rs.buffer.rows_affected {
                            format!("{aff} rows affected · {} ms", rs.buffer.duration_ms)
                        } else {
                            format!("Completed · {} ms", rs.buffer.duration_ms)
                        };
                        ("OK", p.success, detail)
                    }
                    ExecutionStatus::Failed => (
                        "ERR",
                        p.error,
                        rs.buffer
                            .error
                            .as_ref()
                            .map(|e| e.to_string())
                            .unwrap_or_else(|| "Execution failed".into()),
                    ),
                    ExecutionStatus::Running => ("RUN", p.accent, "Running...".into()),
                    ExecutionStatus::Cancelled => ("STOP", p.warning, "Cancelled".into()),
                    ExecutionStatus::Idle => (
                        "SKIP",
                        p.fg_muted,
                        "Skipped (stopped on prior error)".into(),
                    ),
                };
                let preview = rs
                    .sql
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                items.push(
                    div()
                        .px_3()
                        .py_2()
                        .rounded(px(2.0))
                        .bg(p.panel)
                        .border_1()
                        .border_color(if rs.buffer.status == ExecutionStatus::Failed {
                            p.error.opacity(0.45)
                        } else {
                            p.border_subtle
                        })
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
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
                                                .px(px(5.0))
                                                .py(px(1.0))
                                                .rounded(px(3.0))
                                                .bg(color.opacity(0.16))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(color)
                                                .child(badge),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.fg_primary)
                                                .child(format!(
                                                    "Statement #{}",
                                                    rs.statement_index + 1
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(
                                            if rs.buffer.status == ExecutionStatus::Failed {
                                                p.error
                                            } else {
                                                p.fg_muted
                                            },
                                        )
                                        .child(summary),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.fg_muted)
                                .truncate()
                                .child(preview),
                        )
                        .into_any_element(),
                );
            }
        }

        if let Some(err) = &err_opt {
            items.push(
                div()
                    .p_3()
                    .rounded(px(2.0))
                    .bg(p.error.opacity(0.12))
                    .border_1()
                    .border_color(p.error.opacity(0.4))
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .size(px(15.0))
                            .text_color(p.error),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.fg_primary)
                            .child(err.to_string()),
                    )
                    .into_any_element(),
            );
        }

        if let Some(affected) = affected_opt {
            items.push(
                div()
                    .p_3()
                    .rounded(px(2.0))
                    .bg(p.success.opacity(0.1))
                    .border_1()
                    .border_color(p.success.opacity(0.35))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Check)
                            .size(px(14.0))
                            .text_color(p.success),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.fg_primary)
                            .child(format!(
                                "Statement completed in {dur_ms} ms · {affected} rows affected."
                            )),
                    )
                    .into_any_element(),
            );
        }

        let tab_id = tab.id;
        for (diag_idx, diag) in tab.diagnostics.iter().enumerate() {
            let jump_offset = diag.range.start;
            items.push(
                div()
                    .id(ElementId::Name(format!("msg-diag-{diag_idx}").into()))
                    .px_3()
                    .py_2()
                    .rounded(px(2.0))
                    .bg(p.error.opacity(0.10))
                    .border_1()
                    .border_color(p.error.opacity(0.35))
                    .hover(|s| s.bg(p.error.opacity(0.16)))
                    .cursor_pointer()
                    .flex()
                    .items_start()
                    .gap_2()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(target_tab) = this.tabs.iter().find(|t| t.id == tab_id) {
                            let editor = target_tab.editor.clone();
                            editor.update(cx, |state, cx| {
                                let offset = jump_offset.min(state.text().len());
                                let pos = state.text().offset_to_position(offset);
                                state.set_cursor_position(pos, window, cx);
                            });
                            cx.notify();
                        }
                    }))
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .size(px(14.0))
                            .text_color(p.error),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.fg_primary)
                            .child(format!(
                                "Syntax error (Ln {}, Col {}): {}",
                                diag.line, diag.column, diag.message
                            )),
                    )
                    .into_any_element(),
            );
        }

        if items.is_empty() {
            items.push(
                div()
                    .text_size(px(12.5))
                    .text_color(p.fg_muted)
                    .child("No errors or diagnostics.")
                    .into_any_element(),
            );
        }

        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .children(items)
    }
}
