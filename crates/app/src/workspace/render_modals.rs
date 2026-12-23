use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::*;

use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_save_query_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let Some((tab_id, close_after_save)) = self.save_dialog_tab else {
            return div().into_any_element();
        };

        div()
            .id("save-query-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.5))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, window, cx| {
                this.save_dialog_tab = None;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("save-query-dialog")
                    .w(px(400.0))
                    .max_w(relative(0.92))
                    .bg(p.overlay)
                    .border_1()
                    .border_color(p.border_strong)
                    .rounded(px(3.0))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_primary)
                                    .child("Save Query"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(p.fg_muted)
                                    .child("Saved to local Saved Queries library."),
                            ),
                    )
                    .child(Input::new(&self.save_name_input).small())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                Button::new("save-dlg-to-file")
                                    .ghost()
                                    .small()
                                    .label("Save to .sql File...")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.save_dialog_tab = None;
                                        this.save_sql_file_as(tab_id, close_after_save, window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("save-dlg-cancel")
                                            .ghost()
                                            .small()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.save_dialog_tab = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("save-dlg-confirm")
                                            .focusable()
                                            .h(px(28.0))
                                            .px(px(12.0))
                                            .rounded(px(2.0))
                                            .bg(p.accent)
                                            .hover(|s| s.bg(p.accent.opacity(0.9)))
                                            .active(|s| s.bg(p.accent.opacity(0.8)))
                                            .focus(|s| s.border_1().border_color(p.fg_primary))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.fg_inverse)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let name = this
                                                    .save_name_input
                                                    .read(cx)
                                                    .value()
                                                    .to_string();
                                                this.commit_save_query(
                                                    tab_id,
                                                    None,
                                                    name,
                                                    close_after_save,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(if close_after_save {
                                                "Save & Close"
                                            } else {
                                                "Save"
                                            }),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_close_confirm_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let Some(tab_id) = self.pending_close_tab else {
            return div().into_any_element();
        };
        let title = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Query".into());

        div()
            .id("close-confirm-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.5))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, window, cx| {
                this.pending_close_tab = None;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("close-confirm-dialog")
                    .w(px(400.0))
                    .max_w(relative(0.92))
                    .bg(p.overlay)
                    .border_1()
                    .border_color(p.border_strong)
                    .rounded(px(3.0))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_primary)
                                    .child(format!("Unsaved changes in '{title}'")),
                            )
                            .child(
                                div().text_size(px(12.0)).text_color(p.fg_secondary).child(
                                    "Save this query to Saved Queries before closing the tab?",
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                Button::new("close-dlg-discard")
                                    .ghost()
                                    .small()
                                    .label("Discard")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.force_close_tab_by_id(tab_id, window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("close-dlg-cancel")
                                            .ghost()
                                            .small()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.pending_close_tab = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("close-dlg-save")
                                            .focusable()
                                            .h(px(28.0))
                                            .px(px(12.0))
                                            .rounded(px(2.0))
                                            .bg(p.accent)
                                            .hover(|s| s.bg(p.accent.opacity(0.9)))
                                            .active(|s| s.bg(p.accent.opacity(0.8)))
                                            .focus(|s| s.border_1().border_color(p.fg_primary))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.fg_inverse)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.pending_close_tab = None;
                                                if let Some(idx) = this.tab_index_by_id(tab_id) {
                                                    this.open_save_dialog(idx, true, window, cx);
                                                } else {
                                                    cx.notify();
                                                }
                                            }))
                                            .child("Save & Close"),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}
