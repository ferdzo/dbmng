use dbmng_result_engine::{format_cell, ResultBuffer, SortDirection};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::table::{Column, ColumnSort, TableDelegate, TableState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::theme::GraphitePalette;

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

        for (c_idx, col) in self.buffer.columns.iter().enumerate() {
            let mut max_chars = col.name.len().max(col.native_type.len());
            for r in 0..sample_count {
                if let Some(val) = self
                    .buffer
                    .visible_row(page.start + r)
                    .and_then(|row| row.get(c_idx))
                {
                    let len = val.to_display_string().len();
                    if len > max_chars {
                        max_chars = len;
                    }
                }
            }
            let width = ((max_chars as f32) * 7.8 + 28.0).clamp(92.0, 320.0);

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
                    .max_width(640.0)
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
        let cell = self
            .buffer
            .visible_row(visible_idx)
            .and_then(|row| row.get(data_col))
            .map(format_cell);

        let Some(cell) = cell else {
            return div().into_any_element();
        };

        let text_color = if cell.is_null {
            p.grid_null
        } else if cell.align_right {
            p.grid_number
        } else {
            p.fg_primary
        };

        div()
            .size_full()
            .flex()
            .items_center()
            .when(cell.align_right, |el| el.justify_end())
            .child(
                div()
                    .text_size(px(12.0))
                    .truncate()
                    .text_color(text_color)
                    .when(cell.is_null, |el| el.italic())
                    .child(cell.text),
            )
            .into_any_element()
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let visible_idx = self.visible_row_index(row_ix);
        let tsv = self.buffer.format_row_tsv(visible_idx);
        let json = self.buffer.format_row_json(visible_idx);

        let mut m = menu;
        if let Some(tsv_str) = tsv {
            m = m.item(PopupMenuItem::new("Copy Row (TSV)").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(tsv_str.clone()));
            }));
        }
        if let Some(json_str) = json {
            m = m.item(PopupMenuItem::new("Copy Row (JSON)").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(json_str.clone()));
            }));
        }
        m
    }
}
