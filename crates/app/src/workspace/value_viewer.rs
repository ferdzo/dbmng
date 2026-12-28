use dbmng_result_engine::StagedValue;
use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Editor;
use gpui_kit::component::table::TableState;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::result_table::{ResultTableDelegate, try_pretty_json};

use super::DbmngWorkspace;
use super::state::*;

impl DbmngWorkspace {
    pub(super) fn reset_value_viewer(&mut self) {
        self.value_viewer_open = false;
        self.value_viewer_cell = None;
        self.value_viewer_full_column = false;
    }

    pub(super) fn sync_value_viewer_from_table(
        &mut self,
        table: &Entity<TableState<ResultTableDelegate>>,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if col_ix == 0 {
            return;
        }
        let data_col = col_ix - 1;
        let (cell_info, default_full_col) = {
            let delegate = table.read(cx).delegate();
            let page = delegate.buffer.current_page_range();
            let page_len = page.len();
            let col_meta = delegate.buffer.columns.get(data_col);
            let edit_col = delegate
                .edit_ctx
                .as_ref()
                .and_then(|ctx| ctx.columns.get(data_col))
                .and_then(Option::as_ref);

            if row_ix >= page_len {
                let insert_idx = row_ix - page_len;
                let staged = delegate
                    .changes
                    .inserted_rows
                    .get(insert_idx)
                    .and_then(|r| r.get(&data_col));
                let (raw_text, is_null) = match staged {
                    Some(StagedValue::Null) => (String::new(), true),
                    Some(StagedValue::Text(s)) => (s.clone(), false),
                    None => (String::new(), false),
                };
                let info = col_meta.map(|col| InspectedCell {
                    row_num: page.start + row_ix + 1,
                    column_name: col.name.clone(),
                    native_type: col.native_type.to_ascii_uppercase(),
                    raw_text,
                    pretty_json: None,
                    is_null,
                    full_column_text: None,
                    full_column_rows: 0,
                    raw_row_idx: None,
                    insert_row_idx: Some(insert_idx),
                    col_idx: data_col,
                    editable: edit_col.is_some(),
                    nullable: edit_col.is_some_and(|c| c.nullable),
                    has_staged_edit: staged.is_some(),
                });
                (info, false)
            } else {
                let visible_idx = page.start + row_ix;
                let raw_row_idx = delegate.buffer.raw_row_index(visible_idx);
                let is_deleted = raw_row_idx.is_some_and(|r| delegate.changes.is_row_deleted(r));
                let staged = raw_row_idx.and_then(|r| delegate.changes.staged_cell(r, data_col));
                let val = delegate
                    .buffer
                    .visible_row(visible_idx)
                    .and_then(|r| r.get(data_col));
                let total_rows = delegate.buffer.visible_row_count();
                let is_plan_col = delegate.buffer.columns.len() == 1
                    && total_rows > 1
                    && col_meta.is_some_and(|c| {
                        let upper = c.name.to_ascii_uppercase();
                        upper.contains("QUERY PLAN") || upper == "PLAN" || upper == "EXPLAIN"
                    });
                let (full_column_text, full_column_rows) = if total_rows > 1 {
                    const MAX_JOIN_ROWS: usize = 2_000;
                    const MAX_JOIN_BYTES: usize = 512 * 1024;
                    let mut joined = String::new();
                    let mut count = 0usize;
                    for idx in 0..total_rows.min(MAX_JOIN_ROWS) {
                        if let Some(cell_val) = delegate
                            .buffer
                            .visible_row(idx)
                            .and_then(|r| r.get(data_col))
                        {
                            if count > 0 {
                                joined.push('\n');
                            }
                            let piece = cell_val.to_display_string();
                            if joined.len() + piece.len() > MAX_JOIN_BYTES {
                                joined.push_str(&format!(
                                    "\n-- [Truncated after {count} of {total_rows} rows]"
                                ));
                                break;
                            }
                            joined.push_str(&piece);
                            count += 1;
                        }
                    }
                    if total_rows > MAX_JOIN_ROWS {
                        joined.push_str(&format!(
                            "\n-- [Showing first {MAX_JOIN_ROWS} of {total_rows} rows]"
                        ));
                    }
                    (Some(joined), count)
                } else {
                    (None, total_rows)
                };
                let info = match (col_meta, val) {
                    (Some(col), Some(v)) => {
                        let (raw_text, is_null, pretty_json) = match staged {
                            Some(StagedValue::Null) => (String::new(), true, None),
                            Some(StagedValue::Text(s)) => (s.clone(), false, None),
                            None => (v.to_display_string(), v.is_null(), try_pretty_json(v)),
                        };
                        Some(InspectedCell {
                            row_num: visible_idx + 1,
                            column_name: col.name.clone(),
                            native_type: col.native_type.to_ascii_uppercase(),
                            raw_text,
                            pretty_json,
                            is_null,
                            full_column_text,
                            full_column_rows,
                            raw_row_idx,
                            insert_row_idx: None,
                            col_idx: data_col,
                            editable: edit_col.is_some() && !is_deleted,
                            nullable: edit_col.is_some_and(|c| c.nullable),
                            has_staged_edit: staged.is_some(),
                        })
                    }
                    _ => None,
                };
                (info, is_plan_col)
            }
        };
        self.value_viewer_full_column = default_full_col;
        self.value_viewer_cell = cell_info;
        self.refresh_value_viewer_editor(window, cx);
        cx.notify();
    }

    pub(super) fn value_viewer_display_text<'a>(&self, cell: &'a InspectedCell) -> &'a str {
        if self.value_viewer_full_column
            && let Some(ref full) = cell.full_column_text
        {
            return full.as_str();
        }
        if cell.is_null {
            return "NULL";
        }
        if self.value_viewer_pretty
            && let Some(ref pj) = cell.pretty_json
        {
            return pj.as_str();
        }
        if self.value_viewer_trim && !cell.raw_text.contains('\n') {
            return cell.raw_text.trim();
        }
        cell.raw_text.as_str()
    }

    pub(super) fn refresh_value_viewer_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = match self.value_viewer_cell.as_ref() {
            None => "Select or double-click any cell in the result grid to inspect its full value."
                .to_string(),
            Some(cell) => {
                let text = self.value_viewer_display_text(cell);
                // Keep Value Viewer crash-proof even on multi-MB database blobs.
                const MAX_VIEWER_CHARS: usize = 128 * 1024;
                if text.len() > MAX_VIEWER_CHARS {
                    let clipped: String = text.chars().take(MAX_VIEWER_CHARS).collect();
                    format!(
                        "{clipped}\n\n-- [Preview truncated at 128 KB of {} bytes — use Copy to copy the full value]",
                        text.len()
                    )
                } else {
                    text.to_string()
                }
            }
        };
        self.value_viewer_editor
            .update(cx, |e, cx| e.set_value(content, window, cx));
    }

    pub(super) fn render_value_viewer_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let cell = self.value_viewer_cell.as_ref();
        let has_full_col = cell.is_some_and(|c| c.full_column_text.is_some());
        let in_full_col = self.value_viewer_full_column && has_full_col;
        let has_pretty = !in_full_col && cell.is_some_and(|c| c.pretty_json.is_some());
        let has_trimmable_ws = !in_full_col
            && !has_pretty
            && cell.is_some_and(|c| {
                !c.is_null && !c.raw_text.contains('\n') && c.raw_text.trim() != c.raw_text
            });
        let copy_displayed = cell.map(|c| self.value_viewer_display_text(c).to_string());
        let copy_raw = cell.map(|c| c.raw_text.clone());
        let can_edit_cell = !in_full_col && cell.is_some_and(|c| c.editable);
        let can_set_null = can_edit_cell && cell.is_some_and(|c| c.nullable);
        let can_revert = can_edit_cell && cell.is_some_and(|c| c.has_staged_edit);

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.editor)
            .border_l_1()
            .border_color(p.border_subtle)
            // Drawer Header
            .child(
                div()
                    .h(px(32.0))
                    .px(px(10.0))
                    .bg(p.toolbar)
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_primary)
                                    .truncate()
                                    .child(
                                        cell.map(|c| c.column_name.clone())
                                            .unwrap_or_else(|| "Value Viewer".into()),
                                    ),
                            )
                            .when_some(cell.map(|c| c.native_type.clone()), |el, ty| {
                                el.child(
                                    div()
                                        .px(px(5.0))
                                        .py(px(1.0))
                                        .rounded(px(3.0))
                                        .bg(p.elevated)
                                        .text_size(px(10.0))
                                        .text_color(p.fg_muted)
                                        .flex_shrink_0()
                                        .child(ty),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .when(has_full_col, |el| {
                                el.child(
                                    Button::new("vv-toggle-full-col")
                                        .ghost()
                                        .xsmall()
                                        .label(if in_full_col { "All Rows" } else { "Cell" })
                                        .tooltip("Toggle between single cell and full column text")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.value_viewer_full_column =
                                                !this.value_viewer_full_column;
                                            this.refresh_value_viewer_editor(window, cx);
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(has_pretty, |el| {
                                el.child(
                                    Button::new("vv-toggle-pretty")
                                        .ghost()
                                        .xsmall()
                                        .label(if self.value_viewer_pretty {
                                            "Pretty"
                                        } else {
                                            "Raw"
                                        })
                                        .tooltip("Toggle Pretty JSON / Raw text")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.value_viewer_pretty = !this.value_viewer_pretty;
                                            this.refresh_value_viewer_editor(window, cx);
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(has_trimmable_ws, |el| {
                                el.child(
                                    Button::new("vv-toggle-trim")
                                        .ghost()
                                        .xsmall()
                                        .label(if self.value_viewer_trim {
                                            "Trimmed"
                                        } else {
                                            "Raw"
                                        })
                                        .tooltip("Toggle trimming leading/trailing whitespace")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.value_viewer_trim = !this.value_viewer_trim;
                                            this.refresh_value_viewer_editor(window, cx);
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(can_edit_cell, |el| {
                                el.child(
                                    Button::new("vv-stage")
                                        .ghost()
                                        .xsmall()
                                        .label("Stage")
                                        .tooltip("Stage edited value for Review SQL")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.stage_value_viewer_edit(window, cx);
                                        })),
                                )
                            })
                            .when(can_set_null, |el| {
                                el.child(
                                    Button::new("vv-null")
                                        .ghost()
                                        .xsmall()
                                        .label("NULL")
                                        .tooltip("Stage NULL for this cell")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.stage_value_viewer_null(window, cx);
                                        })),
                                )
                            })
                            .when(can_revert, |el| {
                                el.child(
                                    Button::new("vv-revert")
                                        .ghost()
                                        .xsmall()
                                        .label("Revert")
                                        .tooltip("Revert staged edit on this cell")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.revert_value_viewer_cell(window, cx);
                                        })),
                                )
                            })
                            .when_some(copy_displayed, |el, val| {
                                el.child(
                                    Button::new("vv-copy")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Copy)
                                        .label("Copy")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy_text(val.clone(), "cell value", cx);
                                        })),
                                )
                            })
                            .when(has_pretty && self.value_viewer_pretty, |el| {
                                if let Some(raw) = copy_raw {
                                    el.child(
                                        Button::new("vv-copy-raw")
                                            .ghost()
                                            .xsmall()
                                            .label("Raw")
                                            .tooltip("Copy compact raw value")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.copy_text(raw.clone(), "raw value", cx);
                                            })),
                                    )
                                } else {
                                    el
                                }
                            })
                            .child(
                                Button::new("vv-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .tooltip("Close Value Viewer")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.value_viewer_open = false;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // Metadata strip
            .when_some(cell, |el, c| {
                let active_text = self.value_viewer_display_text(c);
                let len_label = if !in_full_col && c.is_null {
                    "NULL".to_string()
                } else {
                    format!(
                        "{} chars · {} bytes",
                        active_text.chars().count(),
                        active_text.len()
                    )
                };
                let scope_label = if in_full_col {
                    format!("All {} rows", c.full_column_rows)
                } else {
                    format!("Row {}", c.row_num)
                };
                el.child(
                    div()
                        .h(px(22.0))
                        .px(px(10.0))
                        .bg(p.panel)
                        .border_b_1()
                        .border_color(p.border_subtle.opacity(0.6))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(10.5))
                        .text_color(p.fg_muted)
                        .child(scope_label)
                        .child(len_label),
                )
            })
            // Word-wrapped viewer (editable when viewing a single cell of a PK-backed table)
            .child(
                div().flex_1().min_h_0().child(
                    Editor::new(&self.value_viewer_editor)
                        .readonly(!can_edit_cell)
                        .appearance(false)
                        .bordered(false)
                        .h_full(),
                ),
            )
            .into_any_element()
    }
}
