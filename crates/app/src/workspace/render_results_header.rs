use dbmng_result_engine::{ExecutionStatus, ExportFormat};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::DbmngWorkspace;
use super::keys::*;
use super::state::*;

impl DbmngWorkspace {
    pub(super) fn render_results_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return div().size_full().bg(p.grid_bg).into_any_element();
        };

        let (
            page_row_count,
            page_start,
            page_end,
            col_count,
            has_error,
            status,
            visible_rows,
            total_rows_seen,
            duration_ms,
            truncated,
            is_editable,
            staged_count,
        ) = {
            let d = tab.table.read(cx).delegate();
            let buf = &d.buffer;
            let pr = buf.current_page_range();
            (
                pr.len(),
                pr.start,
                pr.end,
                buf.columns.len(),
                buf.error.is_some(),
                buf.status,
                buf.visible_row_count(),
                buf.total_rows_seen,
                buf.duration_ms,
                buf.truncated,
                d.edit_ctx.is_some(),
                d.changes.statement_count(),
            )
        };
        let msg_count = tab.diagnostics.len() + usize::from(has_error);

        let stats_text = if status == ExecutionStatus::Running {
            "Running...".to_string()
        } else if total_rows_seen > 0 || duration_ms > 0 {
            format!(
                "{} rows{} · {} ms",
                visible_rows,
                if truncated { " (capped)" } else { "" },
                duration_ms
            )
        } else {
            String::new()
        };

        let has_rows = col_count > 0;

        div()
            .w_full()
            // Single unified 32px Results header (tabs + stats on left; contextual actions on right only when rows exist)
            .child(
                div()
                    .h(px(32.0))
                    .px_3()
                    .bg(p.panel)
                    .border_b_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_4()
                            .flex_shrink_0()
                            .when(tab.result_sets.len() <= 1, |el| {
                                el.child(
                                    div()
                                        .id("res-tab-result")
                                        .h(px(32.0))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .border_b_2()
                                        .border_color(if tab.results_tab == ResultsViewTab::Result {
                                            p.accent
                                        } else {
                                            hsla(0.0, 0.0, 0.0, 0.0)
                                        })
                                        .text_size(px(12.5))
                                        .font_weight(if tab.results_tab == ResultsViewTab::Result {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if tab.results_tab == ResultsViewTab::Result {
                                            p.fg_primary
                                        } else {
                                            p.fg_muted
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(t) = this.tabs.get_mut(this.active_tab_idx)
                                            {
                                                t.results_tab = ResultsViewTab::Result;
                                                cx.notify();
                                            }
                                        }))
                                        .child("Result"),
                                )
                            })
                            .when(tab.result_sets.len() > 1, |el| {
                                el.children(tab.result_sets.iter().enumerate().map(|(rs_idx, rs)| {
                                    let is_active = tab.results_tab == ResultsViewTab::Result
                                        && tab.active_result_set_idx == rs_idx;
                                    let dot_color = match rs.buffer.status {
                                        ExecutionStatus::Failed => Some(p.error),
                                        ExecutionStatus::Completed if !rs.buffer.columns.is_empty() => {
                                            Some(p.success)
                                        }
                                        ExecutionStatus::Running => Some(p.accent),
                                        _ => None,
                                    };
                                    let tip: SharedString = format!(
                                        "Statement #{}: {} ({} ms)",
                                        rs.statement_index + 1,
                                        rs.sql.lines().next().unwrap_or("").trim(),
                                        rs.buffer.duration_ms
                                    )
                                    .into();
                                    div()
                                        .id(ElementId::Name(format!("res-set-{rs_idx}").into()))
                                        .h(px(32.0))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .border_b_2()
                                        .border_color(if is_active {
                                            p.accent
                                        } else {
                                            hsla(0.0, 0.0, 0.0, 0.0)
                                        })
                                        .text_size(px(12.0))
                                        .font_weight(if is_active {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if is_active {
                                            p.fg_primary
                                        } else {
                                            p.fg_muted
                                        })
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(tip.clone()).build(window, cx)
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.select_result_set(rs_idx, cx);
                                        }))
                                        .when_some(dot_color, |el, c| {
                                            el.child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(c))
                                        })
                                        .child(format!("Result {}", rs_idx + 1))
                                }))
                            })
                            .child(
                                div()
                                    .id("res-tab-messages")
                                    .h(px(32.0))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .border_b_2()
                                    .border_color(if tab.results_tab == ResultsViewTab::Messages {
                                        p.accent
                                    } else {
                                        hsla(0.0, 0.0, 0.0, 0.0)
                                    })
                                    .text_size(px(12.5))
                                    .font_weight(if tab.results_tab == ResultsViewTab::Messages {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if tab.results_tab == ResultsViewTab::Messages {
                                        p.fg_primary
                                    } else {
                                        p.fg_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(t) = this.tabs.get_mut(this.active_tab_idx) {
                                            t.results_tab = ResultsViewTab::Messages;
                                            cx.notify();
                                        }
                                    }))
                                    .child("Messages")
                                    .when(msg_count > 0, |el| {
                                        el.child(
                                            div()
                                                .px(px(5.0))
                                                .rounded(px(3.0))
                                                .bg(p.error.opacity(0.2))
                                                .text_size(px(10.5))
                                                .text_color(p.error)
                                                .child(msg_count.to_string()),
                                        )
                                    }),
                            )
                            .when(!stats_text.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.fg_muted)
                                        .child(stats_text),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .min_w_0()
                            .when(
                                tab.results_tab == ResultsViewTab::Result && has_rows,
                                |el| {
                                    el.child(
                                        div()
                                            .w(px(180.0))
                                            .mr_1()
                                            .px(px(4.0))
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
                                                div().flex_1().min_w_0().child(
                                                    Input::new(&tab.filter_input)
                                                        .appearance(false)
                                                        .xsmall(),
                                                ),
                                            ),
                                    )
                                    .child(
                                        Button::new("res-copy-cell")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Copy)
                                            .tooltip(format!(
                                                "Copy Selected Cell ({})",
                                                mod_key("C")
                                            ))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.copy_selected_cell(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("res-copy-row")
                                            .ghost()
                                            .xsmall()
                                            .label("Row")
                                            .tooltip(format!(
                                                "Copy Selected Row as TSV ({})",
                                                mod_shift_key("C")
                                            ))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.copy_selected_row(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("res-copy-row-json")
                                            .ghost()
                                            .xsmall()
                                            .label("JSON")
                                            .tooltip("Copy Selected Row as JSON")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.copy_selected_row_json(cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .relative()
                                            .child(
                                                Button::new("res-export-menu")
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::Download)
                                                    .label("Export")
                                                    .tooltip("Export Result (CSV, JSON, JSONL, SQL INSERT)")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.export_menu_open = !this.export_menu_open;
                                                        cx.notify();
                                                    })),
                                            )
                                            .when(self.export_menu_open, |el| {
                                                el.child(
                                                    deferred(
                                                        anchored()
                                                            .snap_to_window_with_margin(px(8.0))
                                                            .child(
                                                                div()
                                                                    .occlude()
                                                                    .pt(px(2.0))
                                                                    .child(
                                                                        div()
                                                                            .id("res-export-menu-popup")
                                                                            .w(px(160.0))
                                                                            .bg(p.elevated)
                                                                            .border_1()
                                                                            .border_color(p.border_strong)
                                                                            .py_1()
                                                                            .flex()
                                                                            .flex_col()
                                                                            .on_mouse_down_out(cx.listener(
                                                                                |this, _, _, cx| {
                                                                                    this.export_menu_open = false;
                                                                                    cx.notify();
                                                                                },
                                                                            ))
                                                                            .on_click(|_, _, cx| {
                                                                                cx.stop_propagation();
                                                                            })
                                                                            .children(
                                                                                [
                                                                                    ExportFormat::Csv,
                                                                                    ExportFormat::Json,
                                                                                    ExportFormat::Jsonl,
                                                                                    ExportFormat::SqlInsert,
                                                                                ]
                                                                                .into_iter()
                                                                                .enumerate()
                                                                                .map(|(ix, fmt)| {
                                                                                    div()
                                                                                        .id(("res-export-opt", ix))
                                                                                        .px_3()
                                                                                        .py_1()
                                                                                        .text_xs()
                                                                                        .text_color(p.fg_primary)
                                                                                        .cursor_pointer()
                                                                                        .hover(|s| s.bg(p.hover))
                                                                                        .on_click(cx.listener(
                                                                                            move |this, _, _, cx| {
                                                                                                this.export_result(fmt, cx);
                                                                                            },
                                                                                        ))
                                                                                        .child(format!(
                                                                                            "Export {}...",
                                                                                            fmt.label()
                                                                                        ))
                                                                                }),
                                                                            ),
                                                                    ),
                                                            ),
                                                    )
                                                    .with_priority(3),
                                                )
                                            }),
                                    )
                                    .when(is_editable, |el| {
                                        el.child(
                                            Button::new("res-add-row")
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Plus)
                                                .label("Row")
                                                .tooltip("Stage a new row")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.add_staged_row(window, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("res-del-row")
                                                .ghost()
                                                .xsmall()
                                                .label("Del Row")
                                                .tooltip("Mark selected row for deletion")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.delete_selected_row(window, cx);
                                                })),
                                        )
                                        .when(staged_count > 0, |el| {
                                            el.child(
                                                div()
                                                    .id("res-review-sql")
                                                    .h(px(22.0))
                                                    .px(px(8.0))
                                                    .bg(p.accent)
                                                    .hover(|s| s.bg(p.accent.opacity(0.9)))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(p.fg_inverse)
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.open_staged_review(cx);
                                                    }))
                                                    .child(format!("Review SQL ({staged_count})")),
                                            )
                                            .child(
                                                Button::new("res-discard-edits")
                                                    .ghost()
                                                    .xsmall()
                                                    .label("Discard")
                                                    .tooltip("Discard all staged grid edits")
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.discard_staged_changes(window, cx);
                                                    })),
                                            )
                                        })
                                        .child(div().w(px(1.0)).h(px(14.0)).bg(p.border_subtle).mx_1())
                                    })
                                    .child(
                                        Button::new("res-kill-query")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Close)
                                            .label("Kill")
                                            .tooltip("Kill Selected Session / Query (Session Monitor)")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.kill_selected_session(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("res-fk-jump")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::ArrowRight)
                                            .label("FK")
                                            .tooltip("Jump to Referenced Foreign-Key Row")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.jump_to_foreign_key(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("res-toggle-vv")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::PanelRight)
                                            .label("Value")
                                            .tooltip("Toggle Cell Value Viewer (or double-click any cell)")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.value_viewer_open = !this.value_viewer_open;
                                                if this.value_viewer_open {
                                                    if let Some(tab) = this.tabs.get(this.active_tab_idx)
                                                        && let Some((r, c)) = tab.table.read(cx).selected_cell()
                                                        && c > 0
                                                    {
                                                        let tbl = tab.table.clone();
                                                        this.sync_value_viewer_from_table(&tbl, r, c, window, cx);
                                                    } else {
                                                        this.value_viewer_cell = None;
                                                        this.value_viewer_full_column = false;
                                                        this.refresh_value_viewer_editor(window, cx);
                                                    }
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(div().w(px(1.0)).h(px(14.0)).bg(p.border_subtle).mx_1())
                                    .child(
                                        Button::new("res-prev")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::ChevronLeft)
                                            .tooltip("Previous Page")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(tab) =
                                                    this.tabs.get(this.active_tab_idx)
                                                {
                                                    tab.table.update(cx, |t, cx| {
                                                        let prev = t
                                                            .delegate()
                                                            .buffer
                                                            .current_page
                                                            .saturating_sub(1);
                                                        t.delegate_mut().buffer.set_page(prev);
                                                        t.refresh(cx);
                                                    });
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(p.fg_secondary)
                                            .px_1()
                                            .child(if page_row_count == 0 {
                                                "0–0".to_string()
                                            } else {
                                                format!("{}–{}", page_start + 1, page_end)
                                            }),
                                    )
                                    .child(
                                        Button::new("res-next")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::ChevronRight)
                                            .tooltip("Next Page")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(tab) =
                                                    this.tabs.get(this.active_tab_idx)
                                                {
                                                    tab.table.update(cx, |t, cx| {
                                                        let next =
                                                            t.delegate().buffer.current_page + 1;
                                                        t.delegate_mut().buffer.set_page(next);
                                                        t.refresh(cx);
                                                    });
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                    .child(div().w(px(1.0)).h(px(14.0)).bg(p.border_subtle).mx_1())
                                },
                            )
                            .child(
                                Button::new("res-hide-panel")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .tooltip(format!("Hide Results Panel ({})", mod_key("J")))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.results_open = false;
                                        this.persist_workspace_state(cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}
