
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;


use super::palette::{next_palette_idx, PALETTE_GROUPS};
use super::state::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_command_palette(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let entries = self.palette_entries();
        let total_count = entries.len();
        let selected_idx = if total_count == 0 {
            0
        } else {
            self.palette_selected_idx.min(total_count - 1)
        };

        // Group entries in stable section order so the palette is immediately scannable
        let mut list_items: Vec<AnyElement> = Vec::new();
        let mut flat_idx = 0usize;
        for &(badge_key, group_title) in PALETTE_GROUPS {
            let group_entries: Vec<&PaletteEntry> =
                entries.iter().filter(|e| e.badge == badge_key).collect();
            if group_entries.is_empty() {
                continue;
            }
            list_items.push(
                div()
                    .px(px(10.0))
                    .pt(if list_items.is_empty() {
                        px(4.0)
                    } else {
                        px(10.0)
                    })
                    .pb(px(4.0))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_muted)
                    .child(group_title)
                    .into_any_element(),
            );
            for entry in group_entries {
                let idx = flat_idx;
                flat_idx += 1;
                let is_sel = idx == selected_idx;
                let act = entry.action.clone();
                let label = entry.label.clone();
                let detail = entry.detail.clone();
                let entry_engine = entry.engine;
                let entry_status = entry.conn_status;
                list_items.push(
                    div()
                        .id(ElementId::Name(format!("pal-{idx}").into()))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(2.0))
                        .border_l_2()
                        .border_color(if is_sel {
                            p.accent
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .bg(if is_sel {
                            p.selected
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .hover(|s| s.bg(if is_sel { p.selected } else { p.hover }))
                        .active(|s| s.bg(p.pressed))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.run_palette_action(act.clone(), window, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .min_w_0()
                                .when_some(entry_engine, |el, eng| {
                                    el.child(self.render_engine_mark(eng))
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.0))
                                        .font_weight(if is_sel {
                                            FontWeight::MEDIUM
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(p.fg_primary)
                                        .child(label),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .flex_shrink_0()
                                .when_some(
                                    entry_status,
                                    |el, (status_lbl, is_live, is_connecting)| {
                                        let color = if is_live {
                                            p.success
                                        } else if is_connecting {
                                            p.warning
                                        } else {
                                            p.fg_muted
                                        };
                                        el.child(
                                            div()
                                                .px(px(5.0))
                                                .py(px(1.0))
                                                .rounded(px(3.0))
                                                .bg(color.opacity(0.14))
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(color)
                                                .child(status_lbl),
                                        )
                                    },
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.fg_muted)
                                        .child(detail),
                                )
                                .when(is_sel, |el| {
                                    el.child(
                                        div()
                                            .px(px(4.0))
                                            .py(px(1.0))
                                            .rounded(px(3.0))
                                            .bg(p.elevated)
                                            .text_size(px(10.0))
                                            .text_color(p.accent)
                                            .child("↵"),
                                    )
                                }),
                        )
                        .into_any_element(),
                );
            }
        }

        div()
            .id("command-palette-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.45))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(64.0))
            .on_click(cx.listener(|this, _, window, cx| {
                this.palette_open = false;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("command-palette-box")
                    .w(px(560.0))
                    .max_w(relative(0.92))
                    .bg(p.overlay)
                    .border_1()
                    .border_color(p.border_strong)
                    .rounded(px(3.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                        let mods = ev.keystroke.modifiers;
                        if mods.control || mods.alt || mods.platform {
                            return;
                        }
                        let count = this.palette_entries().len();
                        if count == 0 {
                            return;
                        }
                        match ev.keystroke.key.as_str() {
                            "down" => {
                                this.palette_selected_idx =
                                    next_palette_idx(this.palette_selected_idx, count, true);
                                cx.stop_propagation();
                                cx.notify();
                            }
                            "up" => {
                                this.palette_selected_idx =
                                    next_palette_idx(this.palette_selected_idx, count, false);
                                cx.stop_propagation();
                                cx.notify();
                            }
                            _ => {}
                        }
                    }))
                    .child(
                        div()
                            .p_2()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .child(Input::new(&self.palette_input)),
                    )
                    .child(
                        div()
                            .max_h(px(340.0))
                            .overflow_y_scrollbar()
                            .px(px(6.0))
                            .py(px(6.0))
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .when(list_items.is_empty(), |el| {
                                el.child(
                                    div()
                                        .p_4()
                                        .text_size(px(12.5))
                                        .text_color(p.fg_muted)
                                        .child("No matching connections, tables, or commands."),
                                )
                            })
                            .children(list_items),
                    )
                    // Clear bottom boundary & navigation hint bar
                    .child(
                        div()
                            .h(px(28.0))
                            .px_3()
                            .bg(p.toolbar)
                            .border_t_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(11.0))
                            .text_color(p.fg_muted)
                            .child("↑↓ to navigate · Enter to run · Esc to close")
                            .child(format!(
                                "{} {}",
                                total_count,
                                if total_count == 1 { "item" } else { "items" }
                            )),
                    ),
            )
    }

    // --- Graphite v0.2.0 UI Rendering ---


}
