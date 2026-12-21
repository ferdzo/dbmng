
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{
    default_context_menu, Editor, Redo, Undo,
};
use gpui_kit::component::{
    Icon, Sizable,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;


use super::keys::*;
use super::state::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_editor_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let active_tab = self.tabs.get(self.active_tab_idx);

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.editor)
            .child(self.render_editor_tab_bar(cx))
            .child(self.render_editor_toolbar(cx))
            // Large-file safe preview banner with direct disk streaming execution
            .when_some(
                active_tab.and_then(|t| t.large_file_preview.clone()),
                |el, (size_bytes, reason)| {
                    let tab_idx = self.active_tab_idx;
                    let is_streaming = active_tab.is_some_and(|t| t.active_execution.is_some());
                    el.child(
                        div()
                            .h(px(32.0))
                            .px_3()
                            .bg(p.accent.opacity(0.10))
                            .border_b_1()
                            .border_color(p.accent.opacity(0.30))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(p.fg_primary)
                                    .child(format!(
                                        "Preview ({reason}, {:.1} MB) — first {} KB",
                                        size_bytes as f64 / (1024.0 * 1024.0),
                                        LARGE_PREVIEW_BYTES / 1024
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_shrink_0()
                                    .child(if is_streaming {
                                        Button::new("stream-stop")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Square)
                                            .label("Stop Stream")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.cancel_active_query(cx);
                                            }))
                                            .into_any_element()
                                    } else {
                                        Button::new("stream-run-file")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Play)
                                            .label("Run Full File from Disk")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.stream_execute_sql_file(tab_idx, cx);
                                            }))
                                            .into_any_element()
                                    }),
                            ),
                    )
                },
            )
            // External file change banner (non-intrusive, only when disk file changed outside dbmng)
            .when(
                active_tab.is_some_and(|t| t.external_change_detected),
                |el| {
                    let tab_idx = self.active_tab_idx;
                    el.child(
                        div()
                            .h(px(30.0))
                            .px_3()
                            .bg(p.warning.opacity(0.12))
                            .border_b_1()
                            .border_color(p.warning.opacity(0.35))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(px(11.5))
                                    .text_color(p.fg_primary)
                                    .child(
                                        Icon::new(IconName::CircleAlert)
                                            .size(px(13.0))
                                            .text_color(p.warning),
                                    )
                                    .child("This SQL file was modified on disk outside dbmng."),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("ext-keep-mine")
                                            .ghost()
                                            .xsmall()
                                            .label("Keep Mine")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(tab) = this.tabs.get_mut(tab_idx) {
                                                    tab.external_change_detected = false;
                                                    if let Some(path) = tab.file_path.as_ref() {
                                                        tab.file_mtime = std::fs::metadata(path)
                                                            .ok()
                                                            .and_then(|m| m.modified().ok());
                                                    }
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("ext-reload")
                                            .ghost()
                                            .xsmall()
                                            .label("Reload from Disk")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.reload_tab_from_disk(tab_idx, window, cx);
                                            })),
                                    ),
                            ),
                    )
                },
            )
            // 3. SQL Code Editor (fills 100% of remaining pane height)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(p.editor)
                    .flex()
                    .flex_col()
                    .when_some(active_tab, |el, tab| {
                        let editor_entity = tab.editor.clone();
                        el.child(
                            Editor::new(&tab.editor)
                                .h(relative(1.0))
                                .bordered(false)
                                .context_menu(move |menu, _, cx| {
                                    let caps = editor_entity.read(cx).context_menu_capabilities();
                                    let menu = default_context_menu(menu, caps);
                                    menu.separator()
                                        .menu("Undo", Box::new(Undo))
                                        .menu("Redo", Box::new(Redo))
                                        .separator()
                                        .menu("Run Statement at Cursor", Box::new(RunStatement))
                                        .menu("Run All Statements", Box::new(RunAll))
                                        .menu("Explain Statement", Box::new(ExplainStatement))
                                        .menu("Select Current Statement", Box::new(SelectStatement))
                                        .menu("Format SQL", Box::new(FormatSql))
                                        .menu("Save Query", Box::new(SaveQueryAction))
                                }),
                        )
                    })
                    .when(active_tab.is_none(), |el| {
                        el.child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .text_color(p.fg_muted)
                                        .child("No open tabs"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            Button::new("empty-new-tab")
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Plus)
                                                .label(format!("New Query ({})", mod_key("T")))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.add_tab(
                                                        "Query 1".into(),
                                                        String::new(),
                                                        window,
                                                        cx,
                                                    );
                                                })),
                                        )
                                        .child(
                                            Button::new("empty-open-file")
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::FolderOpen)
                                                .label(format!("Open File ({})", mod_key("O")))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.open_sql_file(window, cx);
                                                })),
                                        ),
                                ),
                        )
                    }),
            )
    }

}
