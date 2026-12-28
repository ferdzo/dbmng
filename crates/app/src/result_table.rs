use dbmng_database::{DatabaseEngine, DbValue};
use dbmng_result_engine::{
    EditableTableContext, ResultBuffer, RowChangeSet, SortDirection, StagedValue,
};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::table::{Column, ColumnSort, TableDelegate, TableState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::theme::GraphitePalette;

/// Bounded `io::Write` adapter that buffers raw bytes up to `max_bytes + 4`
/// before decoding UTF-8 once, preventing corruption of multi-byte characters
/// split across `serde_json::to_writer` chunk boundaries.
struct LimitedInlineWriter {
    bytes: Vec<u8>,
    max_bytes: usize,
    truncated: bool,
}

impl LimitedInlineWriter {
    fn new(max_bytes: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(max_bytes.saturating_add(4)),
            max_bytes,
            truncated: false,
        }
    }

    fn into_inline_string(self, max_chars: usize) -> String {
        let valid_len = match std::str::from_utf8(&self.bytes) {
            Ok(_) => self.bytes.len(),
            Err(e) => e.valid_up_to(),
        };
        let valid_str = std::str::from_utf8(&self.bytes[..valid_len]).unwrap_or("");
        let mut out = String::with_capacity(valid_str.len() + 4);
        let mut count = 0usize;
        let mut char_truncated = false;
        for ch in valid_str.chars() {
            if count >= max_chars {
                char_truncated = true;
                break;
            }
            match ch {
                '\r' => continue,
                '\n' => out.push_str(" ↵ "),
                c => out.push(c),
            }
            count += 1;
        }
        if self.truncated || char_truncated || valid_len < self.bytes.len() {
            out.push('…');
        }
        out
    }
}

impl std::io::Write for LimitedInlineWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let cap = self.max_bytes.saturating_add(4);
        let remaining = cap.saturating_sub(self.bytes.len());
        if remaining == 0 {
            self.truncated = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "limit reached",
            ));
        }
        let take = data.len().min(remaining);
        self.bytes.extend_from_slice(&data[..take]);
        if take < data.len() {
            self.truncated = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "limit reached",
            ));
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Fast bounded inline formatter for result grid cells.
/// Never clones or shapes multi-KB text/JSON blobs during scrolling.
fn format_inline_cell(value: &DbValue, max_chars: usize) -> String {
    let truncate_inline = |s: &str| -> String {
        let mut out = String::with_capacity(s.len().min(max_chars + 4));
        let mut count = 0usize;
        for ch in s.chars() {
            if count >= max_chars {
                out.push('…');
                break;
            }
            match ch {
                '\r' => continue,
                '\n' => out.push_str(" ↵ "),
                c => out.push(c),
            }
            count += 1;
        }
        out
    };

    match value {
        DbValue::Null => "NULL".to_string(),
        DbValue::Text(s) => truncate_inline(s),
        DbValue::Json(v) => {
            let mut w = LimitedInlineWriter::new(max_chars.saturating_mul(4));
            let _ = serde_json::to_writer(&mut w, v);
            w.into_inline_string(max_chars)
        }
        DbValue::Bytes(b) => {
            let preview_bytes = b.len().min(32);
            let mut out = String::with_capacity(2 + preview_bytes * 2 + 16);
            out.push_str("0x");
            for byte in &b[..preview_bytes] {
                use std::fmt::Write;
                let _ = write!(&mut out, "{byte:02X}");
            }
            if b.len() > preview_bytes {
                out.push_str(&format!("… ({} B)", b.len()));
            }
            out
        }
        other => truncate_inline(&other.to_display_string()),
    }
}

/// Try to pretty-print a `DbValue` as formatted JSON (for JSON/JSONB columns or JSON-shaped text).
pub fn try_pretty_json(val: &DbValue) -> Option<String> {
    match val {
        DbValue::Json(v) => serde_json::to_string_pretty(v).ok(),
        DbValue::Text(s) => {
            let trimmed = s.trim();
            if (trimmed.starts_with('{') && trimmed.ends_with('}'))
                || (trimmed.starts_with('[') && trimmed.ends_with(']'))
            {
                let parsed: serde_json::Value = serde_json::from_str(trimmed).ok()?;
                serde_json::to_string_pretty(&parsed).ok()
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `gpui-kit` `TableDelegate` backed by `ResultBuffer` for native resizable columns,
/// sticky typed headers, sorting, virtualization, and keyboard navigation.
pub struct ResultTableDelegate {
    pub buffer: ResultBuffer,
    pub palette: GraphitePalette,
    pub engine: DatabaseEngine,
    pub table_name: Option<String>,
    pub edit_ctx: Option<EditableTableContext>,
    pub changes: RowChangeSet,
    columns: Vec<Column>,
}

impl ResultTableDelegate {
    pub fn new(buffer: ResultBuffer, palette: GraphitePalette) -> Self {
        let mut delegate = Self {
            buffer,
            palette,
            engine: DatabaseEngine::Postgres,
            table_name: None,
            edit_ctx: None,
            changes: RowChangeSet::default(),
            columns: Vec::new(),
        };
        delegate.rebuild_columns();
        delegate
    }

    /// Sets the SQL dialect and target table name used by "Copy Row (SQL INSERT)".
    pub fn set_sql_context(&mut self, engine: DatabaseEngine, table_name: Option<String>) {
        self.engine = engine;
        self.table_name = table_name;
    }

    pub fn clear_edit_state(&mut self) {
        self.edit_ctx = None;
        self.changes.clear();
    }

    pub fn rebuild_columns(&mut self) {
        let same_schema = self.columns.len() == self.buffer.columns.len() + 1
            && self.buffer.columns.iter().enumerate().all(|(i, c)| {
                self.columns
                    .get(i + 1)
                    .is_some_and(|existing| existing.name.as_ref() == c.name.as_str())
            });

        let mut cols = Vec::with_capacity(self.buffer.columns.len() + 1);
        // Fixed left row-number gutter
        cols.push(
            Column::new("__row_num__", "#")
                .width(52.0)
                .min_width(44.0)
                .max_width(80.0)
                .fixed_left()
                .resizable(false)
                .selectable(false),
        );

        let page = self.buffer.current_page_range();
        let sample_count = page.len().min(50);
        let data_col_count = self.buffer.columns.len();
        // Let tables with 1-4 columns use the available horizontal space instead of
        // truncating early with empty space to the right; keep wider tables balanced.
        let default_max_width: f32 = match data_col_count {
            1 => 960.0,
            2 => 560.0,
            3..=4 => 440.0,
            _ => 340.0,
        };

        for (c_idx, col) in self.buffer.columns.iter().enumerate() {
            let width = if same_schema {
                self.columns[c_idx + 1].width
            } else {
                let mut max_chars = col
                    .name
                    .chars()
                    .count()
                    .max(col.native_type.chars().count());
                for r in 0..sample_count {
                    if let Some(val) = self
                        .buffer
                        .visible_row(page.start + r)
                        .and_then(|row| row.get(c_idx))
                    {
                        let len = format_inline_cell(val, 140).chars().count();
                        if len > max_chars {
                            max_chars = len;
                        }
                    }
                }
                px(((max_chars as f32) * 7.8 + 32.0).clamp(92.0, default_max_width))
            };

            let sort = if self.buffer.sort_column == Some(c_idx) {
                match self.buffer.sort_direction {
                    SortDirection::Asc => ColumnSort::Ascending,
                    SortDirection::Desc => ColumnSort::Descending,
                }
            } else {
                ColumnSort::Default
            };

            cols.push(
                Column::new(format!("col_{c_idx}_{}", col.name), col.name.clone())
                    .width(width)
                    .min_width(72.0)
                    .max_width(2400.0)
                    .sortable()
                    .sort(sort)
                    .resizable(true),
            );
        }

        self.columns = cols;
    }

    fn visible_row_index(&self, row_ix: usize) -> usize {
        self.buffer.current_page_range().start + row_ix
    }
}

impl TableDelegate for ResultTableDelegate {
    fn columns_count(&self, _cx: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.buffer.current_page_range().len() + self.changes.inserted_rows.len()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        self.columns
            .get(col_ix)
            .cloned()
            .unwrap_or_else(|| Column::new("", ""))
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        if col_ix == 0 {
            return;
        }
        let data_col = col_ix - 1;
        match sort {
            ColumnSort::Default => self.buffer.clear_sort(),
            ColumnSort::Ascending => self.buffer.set_sort(data_col, SortDirection::Asc),
            ColumnSort::Descending => self.buffer.set_sort(data_col, SortDirection::Desc),
        }
        self.rebuild_columns();
        cx.notify();
    }

    fn fit_column(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> Option<Pixels> {
        if col_ix == 0 {
            return Some(px(52.0));
        }
        let data_col = col_ix - 1;
        let col = self.buffer.columns.get(data_col)?;
        let mut max_chars = col.name.len().max(col.native_type.len());
        let page = self.buffer.current_page_range();
        for r in page.clone().take(200) {
            if let Some(val) = self.buffer.visible_row(r).and_then(|row| row.get(data_col)) {
                max_chars = max_chars.max(val.to_display_string().len());
            }
        }
        Some(px(((max_chars as f32) * 7.8 + 32.0).clamp(80.0, 560.0)))
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let p = self.palette;
        if col_ix == 0 {
            return div()
                .size_full()
                .flex()
                .items_center()
                .text_size(px(11.0))
                .text_color(p.fg_muted)
                .child("#")
                .into_any_element();
        }
        let data_col = col_ix - 1;
        let (name, native_type) = self
            .buffer
            .columns
            .get(data_col)
            .map(|c| (c.name.clone(), c.native_type.to_ascii_uppercase()))
            .unwrap_or_default();

        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_primary)
                    .truncate()
                    .child(name),
            )
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(p.fg_muted)
                    .truncate()
                    .child(native_type),
            )
            .into_any_element()
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let p = self.palette;
        let page = self.buffer.current_page_range();
        let page_len = page.len();

        // Staged inserted rows are rendered below the current page.
        if row_ix >= page_len {
            let insert_idx = row_ix - page_len;
            if col_ix == 0 {
                return div()
                    .size_full()
                    .flex()
                    .items_center()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.success)
                    .child("+")
                    .into_any_element();
            }
            let data_col = col_ix - 1;
            let staged = self
                .changes
                .inserted_rows
                .get(insert_idx)
                .and_then(|row| row.get(&data_col));
            let (display_inline, is_placeholder, is_null) = match staged {
                Some(StagedValue::Null) => ("NULL".to_string(), false, true),
                Some(StagedValue::Text(s)) => {
                    let mut out = String::with_capacity(s.len().min(324));
                    for (count, ch) in s.chars().enumerate() {
                        if count >= 320 {
                            out.push('…');
                            break;
                        }
                        match ch {
                            '\r' => continue,
                            '\n' => out.push_str(" ↵ "),
                            c => out.push(c),
                        }
                    }
                    (out, false, false)
                }
                None => ("DEFAULT".to_string(), true, false),
            };
            let text_color = if is_null || is_placeholder {
                p.grid_null
            } else {
                p.fg_primary
            };
            return div()
                .size_full()
                .bg(p.success.opacity(0.08))
                .flex()
                .items_center()
                .child(
                    div()
                        .text_size(px(12.0))
                        .truncate()
                        .text_color(text_color)
                        .when(is_null || is_placeholder, |el| el.italic())
                        .child(display_inline),
                )
                .into_any_element();
        }

        let visible_idx = self.visible_row_index(row_ix);
        let raw_row_idx = self.buffer.raw_row_index(visible_idx);
        let is_deleted = raw_row_idx.is_some_and(|r| self.changes.is_row_deleted(r));
        let has_row_updates = raw_row_idx.is_some_and(|r| self.changes.has_row_updates(r));

        if col_ix == 0 {
            let (label, color) = if is_deleted {
                ("×".to_string(), p.error)
            } else if has_row_updates {
                (format!("{}•", visible_idx + 1), p.warning)
            } else {
                (format!("{}", visible_idx + 1), p.fg_muted)
            };
            return div()
                .size_full()
                .flex()
                .items_center()
                .text_size(px(11.0))
                .text_color(color)
                .child(label)
                .into_any_element();
        }

        let data_col = col_ix - 1;
        let Some(value) = self
            .buffer
            .visible_row(visible_idx)
            .and_then(|row| row.get(data_col))
        else {
            return div().into_any_element();
        };

        let staged = raw_row_idx.and_then(|r| self.changes.staged_cell(r, data_col));
        let is_updated = staged.is_some();
        let (is_null, align_right, display_inline) = match staged {
            Some(StagedValue::Null) => (true, false, "NULL".to_string()),
            Some(StagedValue::Text(s)) => {
                let mut out = String::with_capacity(s.len().min(324));
                for (count, ch) in s.chars().enumerate() {
                    if count >= 320 {
                        out.push('…');
                        break;
                    }
                    match ch {
                        '\r' => continue,
                        '\n' => out.push_str(" ↵ "),
                        c => out.push(c),
                    }
                }
                (false, value.is_numeric(), out)
            }
            None => (
                value.is_null(),
                value.is_numeric(),
                // Cap inline cell text to 320 chars BEFORE handing to GPUI's text shaper so
                // wide JSON/text blobs never stall 60fps scrolling while still filling wide columns.
                format_inline_cell(value, 320),
            ),
        };
        let text_color = if is_deleted {
            p.fg_muted
        } else if is_null {
            p.grid_null
        } else if align_right {
            p.grid_number
        } else {
            p.fg_primary
        };

        div()
            .size_full()
            .when(is_deleted, |el| el.bg(p.error.opacity(0.08)))
            .when(!is_deleted && is_updated, |el| {
                el.bg(p.warning.opacity(0.14))
                    .border_l_2()
                    .border_color(p.warning)
            })
            .flex()
            .items_center()
            .when(align_right, |el| el.justify_end())
            .child(
                div()
                    .text_size(px(12.0))
                    .truncate()
                    .text_color(text_color)
                    .when(is_null, |el| el.italic())
                    .when(is_deleted, |el| el.line_through())
                    .child(display_inline),
            )
            .into_any_element()
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let page = self.buffer.current_page_range();
        let page_len = page.len();
        let table_weak = cx.entity().downgrade();
        // `TableDelegate::context_menu` only receives `row_ix` in gpui-component 0.12.
        // Prefer `TableState::right_clicked_cell()` when available, falling back to `selected_cell()`.
        let selected_col = {
            let table = cx.entity().read(cx);
            table
                .right_clicked_cell()
                .map(|(_, c)| c)
                .or_else(|| table.selected_cell().map(|(_, c)| c))
        };

        let mut m = menu;

        // Inserted row context menu
        if row_ix >= page_len {
            let insert_idx = row_ix - page_len;
            if let Some(col_ix) = selected_col
                && col_ix > 0
            {
                let data_col = col_ix - 1;
                let editable_col = self
                    .edit_ctx
                    .as_ref()
                    .and_then(|ctx| ctx.columns.get(data_col))
                    .and_then(Option::as_ref);
                if let Some(col) = editable_col {
                    if col.nullable {
                        let tw = table_weak.clone();
                        m = m.item(PopupMenuItem::new("Set Cell to NULL").on_click(
                            move |_, _, cx| {
                                if let Some(tbl) = tw.upgrade() {
                                    tbl.update(cx, |t, cx| {
                                        t.delegate_mut().changes.set_inserted_cell(
                                            insert_idx,
                                            data_col,
                                            StagedValue::Null,
                                        );
                                        t.refresh(cx);
                                    });
                                }
                            },
                        ));
                    }
                    let tw = table_weak.clone();
                    m = m.item(PopupMenuItem::new("Revert Cell to DEFAULT").on_click(
                        move |_, _, cx| {
                            if let Some(tbl) = tw.upgrade() {
                                tbl.update(cx, |t, cx| {
                                    t.delegate_mut()
                                        .changes
                                        .revert_inserted_cell(insert_idx, data_col);
                                    t.refresh(cx);
                                });
                            }
                        },
                    ));
                    m = m.separator();
                }
            }
            let tw = table_weak;
            m = m.item(
                PopupMenuItem::new("Remove New Row").on_click(move |_, _, cx| {
                    if let Some(tbl) = tw.upgrade() {
                        tbl.update(cx, |t, cx| {
                            t.delegate_mut().changes.remove_inserted_row(insert_idx);
                            t.refresh(cx);
                        });
                    }
                }),
            );
            return m;
        }

        let visible_idx = self.visible_row_index(row_ix);
        let raw_row_idx = self.buffer.raw_row_index(visible_idx);
        let is_deleted = raw_row_idx.is_some_and(|r| self.changes.is_row_deleted(r));

        if let Some(col_ix) = selected_col
            && col_ix > 0
        {
            let data_col = col_ix - 1;
            if let Some(val) = self
                .buffer
                .visible_row(visible_idx)
                .and_then(|r| r.get(data_col))
            {
                let raw = val.to_display_string();
                let pretty_json = try_pretty_json(val);
                m = m.item(
                    PopupMenuItem::new("Copy Cell Value").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(raw.clone()));
                    }),
                );
                if let Some(pj) = pretty_json {
                    m = m.item(PopupMenuItem::new("Copy Cell (Pretty JSON)").on_click(
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(pj.clone()));
                        },
                    ));
                }
            }
            if let Some(col_meta) = self.buffer.columns.get(data_col) {
                let col_name = col_meta.name.clone();
                m = m.item(
                    PopupMenuItem::new("Copy Column Name").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(col_name.clone()));
                    }),
                );
            }
            m = m.separator();
        }

        if let Some(raw_idx) = raw_row_idx
            && let Some(edit_ctx) = self.edit_ctx.as_ref()
        {
            if let Some(col_ix) = selected_col
                && col_ix > 0
            {
                let data_col = col_ix - 1;
                let editable_col = edit_ctx.columns.get(data_col).and_then(Option::as_ref);
                if let Some(col) = editable_col
                    && !is_deleted
                    && col.nullable
                {
                    let tw = table_weak.clone();
                    m = m.item(
                        PopupMenuItem::new("Set Cell to NULL").on_click(move |_, _, cx| {
                            if let Some(tbl) = tw.upgrade() {
                                tbl.update(cx, |t, cx| {
                                    if let Some(orig) = t
                                        .delegate()
                                        .buffer
                                        .raw_row(raw_idx)
                                        .and_then(|r| r.get(data_col))
                                        .cloned()
                                    {
                                        t.delegate_mut().changes.stage_cell_edit(
                                            raw_idx,
                                            data_col,
                                            StagedValue::Null,
                                            &orig,
                                        );
                                        t.refresh(cx);
                                    }
                                });
                            }
                        }),
                    );
                }
                if self.changes.staged_cell(raw_idx, data_col).is_some() {
                    let tw = table_weak.clone();
                    m = m.item(PopupMenuItem::new("Revert Cell").on_click(move |_, _, cx| {
                        if let Some(tbl) = tw.upgrade() {
                            tbl.update(cx, |t, cx| {
                                t.delegate_mut().changes.revert_cell(raw_idx, data_col);
                                t.refresh(cx);
                            });
                        }
                    }));
                }
            }
            let del_label = if is_deleted {
                "Undo Delete Row"
            } else {
                "Delete Row"
            };
            let tw = table_weak;
            m = m.item(PopupMenuItem::new(del_label).on_click(move |_, _, cx| {
                if let Some(tbl) = tw.upgrade() {
                    tbl.update(cx, |t, cx| {
                        t.delegate_mut().changes.toggle_delete_row(raw_idx);
                        t.refresh(cx);
                    });
                }
            }));
            m = m.separator();
        }

        if let Some(json_str) = self.buffer.format_row_json(visible_idx) {
            m = m.item(
                PopupMenuItem::new("Copy Row (JSON)").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(json_str.clone()));
                }),
            );
        }
        let table_name = self.table_name.as_deref().unwrap_or("table_name");
        if let Some(sql_str) =
            self.buffer
                .format_row_sql_insert(visible_idx, table_name, self.engine)
        {
            m = m.item(
                PopupMenuItem::new("Copy Row (SQL INSERT)").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(sql_str.clone()));
                }),
            );
        }
        if let Some(tsv_str) = self.buffer.format_row_tsv(visible_idx) {
            m = m.item(
                PopupMenuItem::new("Copy Row (TSV)").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(tsv_str.clone()));
                }),
            );
        }
        if let Some(csv_str) = self.buffer.format_row_csv(visible_idx) {
            m = m.item(
                PopupMenuItem::new("Copy Row (CSV)").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(csv_str.clone()));
                }),
            );
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::LimitedInlineWriter;
    use std::io::Write;

    #[test]
    fn limited_inline_writer_preserves_split_multibyte_utf8() {
        let mut w = LimitedInlineWriter::new(16);
        let euro = "€".as_bytes(); // 3 bytes: E2 82 AC
        let rocket = "🚀".as_bytes(); // 4 bytes: F0 9F 9A 80
        w.write_all(b"\"").unwrap();
        // Split every multi-byte character across separate write calls
        w.write_all(&euro[..1]).unwrap();
        w.write_all(&euro[1..]).unwrap();
        w.write_all(&rocket[..2]).unwrap();
        w.write_all(&rocket[2..]).unwrap();
        w.write_all(b"\"").unwrap();
        let out = w.into_inline_string(16);
        assert_eq!(out, "\"€🚀\"");
        assert!(!out.contains('\u{FFFD}'));
    }

    #[test]
    fn limited_inline_writer_truncates_on_valid_utf8_boundary() {
        let mut w = LimitedInlineWriter::new(2); // cap = 6 bytes
        // 1 ASCII byte + 1 4-byte emoji (5 bytes) + partial 4-byte emoji (1 byte written before cap)
        let _ = w.write(b"a\xF0\x9F\x9A\x80\xF0\x9F\x9A\x80");
        let out = w.into_inline_string(10);
        assert_eq!(out, "a🚀…");
        assert!(!out.contains('\u{FFFD}'));
    }

    #[test]
    fn format_inline_cell_handles_null_newlines_truncation_json_and_bytes() {
        use super::format_inline_cell;
        use dbmng_database::DbValue;

        assert_eq!(format_inline_cell(&DbValue::Null, 20), "NULL");
        assert_eq!(
            format_inline_cell(&DbValue::Text("a\r\nb\nc".into()), 20),
            "a ↵ b ↵ c"
        );
        assert_eq!(
            format_inline_cell(&DbValue::Text("abcdefghij".into()), 5),
            "abcde…"
        );
        assert_eq!(
            format_inline_cell(&DbValue::Json(serde_json::json!({"k": 1})), 20),
            "{\"k\":1}"
        );
        assert_eq!(
            format_inline_cell(
                &DbValue::Json(serde_json::json!({"long_key": "long_value"})),
                8
            ),
            "{\"long_k…"
        );
        assert_eq!(
            format_inline_cell(&DbValue::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]), 40),
            "0xDEADBEEF"
        );
        let big = vec![0xAAu8; 40];
        let rendered = format_inline_cell(&DbValue::Bytes(big), 120);
        assert!(rendered.starts_with("0x"));
        assert!(rendered.ends_with("… (40 B)"), "got: {rendered}");
        assert_eq!(format_inline_cell(&DbValue::Int64(42), 20), "42");
        assert_eq!(format_inline_cell(&DbValue::Bool(true), 20), "true");
    }

    #[test]
    fn try_pretty_json_formats_json_values_and_rejects_plain_text() {
        use super::try_pretty_json;
        use dbmng_database::DbValue;

        let pretty_val = try_pretty_json(&DbValue::Json(serde_json::json!({"a": 1}))).unwrap();
        assert!(pretty_val.contains("\n  \"a\": 1\n"));

        let pretty_obj = try_pretty_json(&DbValue::Text(" {\"b\": 2} ".into())).unwrap();
        assert!(pretty_obj.contains("\"b\": 2"));

        let pretty_arr = try_pretty_json(&DbValue::Text("[1,2]".into())).unwrap();
        assert!(pretty_arr.contains("[\n  1,\n  2\n]"));

        assert!(try_pretty_json(&DbValue::Text("{invalid}".into())).is_none());
        assert!(try_pretty_json(&DbValue::Text("hello world".into())).is_none());
        assert!(try_pretty_json(&DbValue::Int64(123)).is_none());
    }
}
