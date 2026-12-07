use dbmng_database::DbValue;
use dbmng_result_engine::{ResultBuffer, SortDirection};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::table::{Column, ColumnSort, TableDelegate, TableState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::theme::GraphitePalette;

/// Bounded `io::Write` adapter that stops `serde_json::to_writer` as soon as
/// `max_chars` characters have been captured, avoiding full-blob serialization on scroll frames.
struct LimitedInlineWriter {
    buf: String,
    chars: usize,
    max_chars: usize,
    truncated: bool,
}

impl std::io::Write for LimitedInlineWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let s = String::from_utf8_lossy(data);
        for ch in s.chars() {
            if self.chars >= self.max_chars {
                self.truncated = true;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "limit reached",
                ));
            }
            match ch {
                '\r' => continue,
                '\n' => self.buf.push_str(" ↵ "),
                c => self.buf.push(c),
            }
            self.chars += 1;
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
            let mut w = LimitedInlineWriter {
                buf: String::with_capacity(max_chars + 4),
                chars: 0,
                max_chars,
                truncated: false,
            };
            let _ = serde_json::to_writer(&mut w, v);
            if w.truncated {
                w.buf.push('…');
            }
            w.buf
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

/// Format a single `DbValue` as a SQL literal for `Copy Row as SQL INSERT`.
fn db_value_to_sql_literal(val: &DbValue) -> String {
    match val {
        DbValue::Null => "NULL".to_string(),
        DbValue::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        DbValue::Int16(n) => n.to_string(),
        DbValue::Int32(n) => n.to_string(),
        DbValue::Int64(n) => n.to_string(),
        DbValue::UInt64(n) => n.to_string(),
        DbValue::Float32(f) => f.to_string(),
        DbValue::Float64(f) => f.to_string(),
        DbValue::Decimal(d) => d.to_string(),
        _ => format!("'{}'", val.to_display_string().replace('\'', "''")),
    }
}

/// Format a visible row as a portable `INSERT INTO <table> (...) VALUES (...);` statement.
pub fn format_row_sql_insert(buffer: &ResultBuffer, visible_idx: usize) -> Option<String> {
    let row = buffer.visible_row(visible_idx)?;
    if buffer.columns.is_empty() {
        return None;
    }
    let cols = buffer
        .columns
        .iter()
        .map(|c| format!("\"{}\"", c.name.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(", ");
    let vals = row
        .iter()
        .map(db_value_to_sql_literal)
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!("INSERT INTO \"table_name\" ({cols}) VALUES ({vals});"))
}

/// Format a single visible row as RFC-4180 CSV.
pub fn format_row_csv(buffer: &ResultBuffer, visible_idx: usize) -> Option<String> {
    let row = buffer.visible_row(visible_idx)?;
    let cells = row
        .iter()
        .map(|v| {
            if v.is_null() {
                String::new()
            } else {
                let s = v.to_display_string();
                if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
                    format!("\"{}\"", s.replace('"', "\"\""))
                } else {
                    s
                }
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    Some(cells)
}

/// `gpui-kit` `TableDelegate` backed by `ResultBuffer` for native resizable columns,
/// sticky typed headers, sorting, virtualization, and keyboard navigation.
pub struct ResultTableDelegate {
    pub buffer: ResultBuffer,
    pub palette: GraphitePalette,
    columns: Vec<Column>,
}

impl ResultTableDelegate {
    pub fn new(buffer: ResultBuffer, palette: GraphitePalette) -> Self {
        let mut delegate = Self {
            buffer,
            palette,
            columns: Vec::new(),
        };
        delegate.rebuild_columns();
        delegate
    }

    pub fn rebuild_columns(&mut self) {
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
            let mut max_chars = col.name.chars().count().max(col.native_type.chars().count());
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
            let width = ((max_chars as f32) * 7.8 + 32.0).clamp(92.0, default_max_width);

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
        self.buffer.current_page_range().len()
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
            ColumnSort::Ascending => {
                self.buffer.sort_column = Some(data_col);
                self.buffer.sort_direction = SortDirection::Desc; // toggle flips to Asc
                self.buffer.toggle_sort(data_col);
            }
            ColumnSort::Descending => {
                self.buffer.sort_column = Some(data_col);
                self.buffer.sort_direction = SortDirection::Asc; // toggle flips to Desc
                self.buffer.toggle_sort(data_col);
            }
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
        let visible_idx = self.visible_row_index(row_ix);

        if col_ix == 0 {
            return div()
                .size_full()
                .flex()
                .items_center()
                .text_size(px(11.0))
                .text_color(p.fg_muted)
                .child(format!("{}", visible_idx + 1))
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

        let is_null = value.is_null();
        let align_right = value.is_numeric();
        let text_color = if is_null {
            p.grid_null
        } else if align_right {
            p.grid_number
        } else {
            p.fg_primary
        };

        // Cap inline cell text to 320 chars BEFORE handing to GPUI's text shaper so
        // wide JSON/text blobs never stall 60fps scrolling while still filling wide columns.
        let display_inline = format_inline_cell(value, 320);

        div()
            .size_full()
            .flex()
            .items_center()
            .when(align_right, |el| el.justify_end())
            .child(
                div()
                    .text_size(px(12.0))
                    .truncate()
                    .text_color(text_color)
                    .when(is_null, |el| el.italic())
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
        let visible_idx = self.visible_row_index(row_ix);
        let selected_col = cx.entity().read(cx).selected_cell().map(|(_, c)| c);

        let mut m = menu;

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
                m = m.item(PopupMenuItem::new("Copy Cell Value").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(raw.clone()));
                }));
                if let Some(pj) = pretty_json {
                    m = m.item(
                        PopupMenuItem::new("Copy Cell (Pretty JSON)").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(pj.clone()));
                        }),
                    );
                }
            }
            if let Some(col_meta) = self.buffer.columns.get(data_col) {
                let col_name = col_meta.name.clone();
                m = m.item(PopupMenuItem::new("Copy Column Name").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(col_name.clone()));
                }));
            }
            m = m.separator();
        }

        if let Some(json_str) = self.buffer.format_row_json(visible_idx) {
            m = m.item(PopupMenuItem::new("Copy Row (JSON)").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(json_str.clone()));
            }));
        }
        if let Some(sql_str) = format_row_sql_insert(&self.buffer, visible_idx) {
            m = m.item(PopupMenuItem::new("Copy Row (SQL INSERT)").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(sql_str.clone()));
            }));
        }
        if let Some(tsv_str) = self.buffer.format_row_tsv(visible_idx) {
            m = m.item(PopupMenuItem::new("Copy Row (TSV)").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(tsv_str.clone()));
            }));
        }
        if let Some(csv_str) = format_row_csv(&self.buffer, visible_idx) {
            m = m.item(PopupMenuItem::new("Copy Row (CSV)").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(csv_str.clone()));
            }));
        }
        m
    }
}
