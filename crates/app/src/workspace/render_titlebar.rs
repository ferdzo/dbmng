
use dbmng_database::DatabaseEngine;
use dbmng_result_engine::ExportFormat;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Icon, TitleBar,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;


use super::keys::*;
use super::state::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_engine_mark(&self, engine: DatabaseEngine) -> impl IntoElement {
        let desc = self.runtime.registry.descriptor(engine);
        let (path, brand_color): (&str, Hsla) = match desc {
            Some(d) => (d.icon_asset, rgb(d.brand_color_hex).into()),
            None => ("engines/postgresql.svg", self.palette.fg_muted),
        };
        div()
            .w(px(16.0))
            .h(px(16.0))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(svg().path(path).size(px(16.0)).text_color(brand_color))
    }

    pub(super) fn render_titlebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let mut menu_btn = |id: &'static str, label: &'static str, menu: TopMenu| {
            let is_open = self.open_menu == Some(menu);
            div()
                .relative()
                .child(
                    div()
                        .id(id)
                        .focusable()
                        .px(px(7.0))
                        .py(px(3.0))
                        .rounded(px(2.0))
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .bg(if is_open {
                            p.selected
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .text_color(if is_open { p.fg_primary } else { p.fg_secondary })
                        .hover(|s| s.bg(p.hover).text_color(p.fg_primary))
                        .focus(|s| s.border_1().border_color(p.border_focus))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_menu = if this.open_menu == Some(menu) {
                                None
                            } else {
                                Some(menu)
                            };
                            cx.notify();
                        }))
                        .child(label),
                )
                .when(is_open, |el| {
                    el.child(
                        deferred(
                            anchored()
                                .snap_to_window_with_margin(px(8.0))
                                .child(
                                    div()
                                        .occlude()
                                        .pt(px(2.0))
                                        .child(self.render_top_menu_dropdown(menu, cx)),
                                ),
                        )
                        .with_priority(1),
                    )
                })
        };

        TitleBar::new().child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                // Left: App name (+ in-window menu bar on Linux/Windows; macOS uses the native system menu bar)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .flex_shrink_0()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.fg_primary)
                                .pr_2()
                                .child("dbmng"),
                        )
                        .when(!cfg!(target_os = "macos"), |el| {
                            el.child(menu_btn("menu-file", "File", TopMenu::File))
                                .child(menu_btn("menu-view", "View", TopMenu::View))
                                .child(menu_btn("menu-db", "Database", TopMenu::Database))
                                .child(menu_btn("menu-query", "Query", TopMenu::Query))
                        }),
                )
                // Center: Responsive command palette search bar that shrinks gracefully
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("tb-command-trigger")
                                .focusable()
                                .flex_1()
                                .min_w(px(120.0))
                                .max_w(px(340.0))
                                .h(px(24.0))
                                .px(px(10.0))
                                .rounded(px(2.0))
                                .bg(hsla(0.0, 0.0, 0.0, 0.0))
                                .border_1()
                                .border_color(p.border_default)
                                .hover(|s| s.border_color(p.border_strong).bg(p.hover))
                                .focus(|s| s.border_color(p.border_focus))
                                .cursor_pointer()
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .text_size(px(11.5))
                                .text_color(p.fg_muted)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_menu = None;
                                    this.open_command_palette(window, cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .min_w_0()
                                        .child(
                                            Icon::new(IconName::Search)
                                                .size(px(12.0))
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .child("Search anything..."),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.0))
                                        .text_color(p.fg_muted)
                                        .child(mod_key("K")),
                                ),
                        ),
                ),
        )
    }

    pub(super) fn render_top_menu_dropdown(&self, menu: TopMenu, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;

        type MenuAction = Box<dyn Fn(&mut DbmngWorkspace, &mut Window, &mut Context<DbmngWorkspace>)>;
        let item = |id: &'static str,
                    label: &'static str,
                    shortcut: String,
                    action: MenuAction| {
            div()
                .id(id)
                .px_2()
                .py(px(6.0))
                .rounded(px(2.0))
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_menu = None;
                    action(this, window, cx);
                }))
                .child(div().text_size(px(12.0)).text_color(p.fg_primary).child(label))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.fg_muted)
                        .child(shortcut),
                )
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        match menu {
            TopMenu::File => {
                rows.push(
                    item(
                        "m-new-tab",
                        "New SQL Console",
                        mod_key("T"),
                        Box::new(|ws, window, cx| {
                            let n = ws.tabs.len() + 1;
                            ws.add_tab(format!("Query {n}"), String::new(), window, cx);
                        }),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-open-file",
                        "Open SQL File...",
                        mod_key("O"),
                        Box::new(|ws, window, cx| ws.open_sql_file(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-save",
                        "Save",
                        mod_key("S"),
                        Box::new(|ws, window, cx| ws.save_current_query(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-save-as",
                        "Save As SQL File...",
                        mod_shift_key("S"),
                        Box::new(|ws, window, cx| {
                            if let Some(tab_id) = ws.tabs.get(ws.active_tab_idx).map(|t| t.id) {
                                ws.save_sql_file_as(tab_id, false, window, cx);
                            }
                        }),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-close-tab",
                        "Close Tab",
                        mod_key("W"),
                        Box::new(|ws, window, cx| {
                            let idx = ws.active_tab_idx;
                            ws.close_tab(idx, window, cx);
                        }),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-reopen",
                        "Reopen Closed Tab",
                        mod_shift_key("T"),
                        Box::new(|ws, window, cx| ws.reopen_closed_tab(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-close-all",
                        "Close All Tabs",
                        String::new(),
                        Box::new(|ws, window, cx| ws.close_all_tabs(window, cx)),
                    )
                    .into_any_element(),
                );
            }
            TopMenu::View => {
                rows.push(
                    item(
                        "m-toggle-sb",
                        "Toggle Database Explorer",
                        mod_key("B"),
                        Box::new(|ws, _, cx| {
                            ws.sidebar_open = !ws.sidebar_open;
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-toggle-res",
                        "Toggle Results Panel",
                        mod_key("J"),
                        Box::new(|ws, _, cx| {
                            ws.results_open = !ws.results_open;
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-cmd-pal",
                        "Command Palette",
                        mod_key("K"),
                        Box::new(|ws, window, cx| ws.open_command_palette(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-theme",
                        "Toggle Dark / Light Theme",
                        String::new(),
                        Box::new(|ws, window, cx| ws.toggle_theme(window, cx)),
                    )
                    .into_any_element(),
                );
            }
            TopMenu::Database => {
                rows.push(
                    item(
                        "m-new-conn",
                        "New Connection...",
                        mod_key("N"),
                        Box::new(|ws, window, cx| ws.open_connection_modal(None, window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-refresh-cat",
                        "Refresh Metadata",
                        String::new(),
                        Box::new(|ws, _, cx| ws.refresh_active_catalog(cx)),
                    )
                    .into_any_element(),
                );
            }
            TopMenu::Query => {
                rows.push(
                    item(
                        "m-run-stmt",
                        "Run Statement at Cursor",
                        mod_key(ENTER_LABEL),
                        Box::new(|ws, _, cx| ws.run_statement_at_cursor(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-run-all",
                        "Run All Statements",
                        mod_shift_key(ENTER_LABEL),
                        Box::new(|ws, _, cx| ws.run_all_statements(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-select-stmt",
                        "Select Current Statement",
                        mod_shift_key("L"),
                        Box::new(|ws, _, cx| ws.select_current_statement(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-format-sql",
                        "Format SQL",
                        mod_shift_key("F"),
                        Box::new(|ws, window, cx| ws.format_active_sql(window, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-explain",
                        "Explain Statement",
                        mod_shift_key("E"),
                        Box::new(|ws, _, cx| ws.explain_statement_at_cursor(false, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-explain-analyze",
                        "Explain Analyze Statement",
                        String::new(),
                        Box::new(|ws, _, cx| ws.explain_statement_at_cursor(true, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-cancel",
                        "Cancel Running Query",
                        "Esc".into(),
                        Box::new(|ws, _, cx| ws.cancel_active_query(cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-export-csv",
                        "Export Result to CSV...",
                        String::new(),
                        Box::new(|ws, _, cx| ws.export_result(ExportFormat::Csv, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-export-json",
                        "Export Result to JSON...",
                        String::new(),
                        Box::new(|ws, _, cx| ws.export_result(ExportFormat::Json, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-export-jsonl",
                        "Export Result to JSONL...",
                        String::new(),
                        Box::new(|ws, _, cx| ws.export_result(ExportFormat::Jsonl, cx)),
                    )
                    .into_any_element(),
                );
                rows.push(
                    item(
                        "m-export-sql",
                        "Export Result as SQL INSERT...",
                        String::new(),
                        Box::new(|ws, _, cx| ws.export_result(ExportFormat::SqlInsert, cx)),
                    )
                    .into_any_element(),
                );
            }
        }

        div()
            .id("top-menu-popup")
            .min_w(px(230.0))
            .bg(p.overlay)
            .border_1()
            .border_color(p.border_strong)
            .rounded(px(3.0))
            .p_1()
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.open_menu = None;
                cx.notify();
            }))
            .on_click(|_, _, cx| cx.stop_propagation())
            .children(rows)
    }

}
