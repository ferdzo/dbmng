use std::collections::HashMap;

use dbmng_sql_engine::substitute_variables;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::Sizable;
use gpui_kit::*;


use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_destructive_confirm_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some((tab_id, _, warnings)) = self.pending_destructive_exec.as_ref() else {
            return div().into_any_element();
        };
        let tab_id = *tab_id;
        let p = self.palette;
        let conn_name = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.connection_id)
            .and_then(|cid| self.connections.iter().find(|c| c.id == cid))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "current connection".to_string());
        let warnings = warnings.clone();

        div()
            .id("destructive-confirm-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, window, cx| {
                this.pending_destructive_exec = None;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("destructive-confirm-dialog")
                    .w(px(460.0))
                    .bg(p.elevated)
                    .border_1()
                    .border_color(p.border_strong)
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
                                    .text_color(p.warning)
                                    .child("Confirm destructive statement"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.fg_secondary)
                                    .child(format!("Target connection: {conn_name}")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .max_h(px(180.0))
                            .overflow_y_scrollbar()
                            .children(warnings.into_iter().enumerate().map(|(i, w)| {
                                div()
                                    .id(("destructive-warn", i))
                                    .p_2()
                                    .bg(p.panel)
                                    .border_1()
                                    .border_color(p.border_subtle)
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.fg_primary)
                                            .child(w.summary),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(p.fg_muted)
                                            .truncate()
                                            .child(w.preview),
                                    )
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("destructive-dlg-cancel")
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pending_destructive_exec = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("destructive-dlg-confirm")
                                    .focusable()
                                    .h(px(28.0))
                                    .px(px(12.0))
                                    .bg(p.error)
                                    .hover(|s| s.bg(p.error.opacity(0.9)))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.fg_inverse)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some((tid, stmts, _)) =
                                            this.pending_destructive_exec.take()
                                        {
                                            this.restore_workspace_focus(window, cx);
                                            this.execute_script_confirmed(tid, stmts, cx);
                                        }
                                    }))
                                    .child("Execute Anyway"),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_var_prompt_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.pending_var_prompt.is_none() || self.var_prompt_inputs.is_empty() {
            return div().into_any_element();
        }
        let p = self.palette;
        let inputs = self.var_prompt_inputs.clone();

        div()
            .id("var-prompt-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, window, cx| {
                this.pending_var_prompt = None;
                this.var_prompt_inputs.clear();
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("var-prompt-dialog")
                    .w(px(420.0))
                    .bg(p.elevated)
                    .border_1()
                    .border_color(p.border_strong)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_primary)
                            .child("Query Parameters"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .max_h(px(240.0))
                            .overflow_y_scrollbar()
                            .children(inputs.into_iter().enumerate().map(|(i, (name, input))| {
                                div()
                                    .id(("var-prompt-row", i))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.fg_secondary)
                                            .child(name),
                                    )
                                    .child(Input::new(&input).small())
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("var-prompt-cancel")
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pending_var_prompt = None;
                                        this.var_prompt_inputs.clear();
                                        this.restore_workspace_focus(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("var-prompt-run")
                                    .focusable()
                                    .h(px(28.0))
                                    .px(px(12.0))
                                    .bg(p.accent)
                                    .hover(|s| s.bg(p.accent.opacity(0.9)))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.fg_inverse)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let Some((tab_id, stmts, _)) =
                                            this.pending_var_prompt.take()
                                        else {
                                            return;
                                        };
                                        let mut values = HashMap::new();
                                        for (name, input) in this.var_prompt_inputs.drain(..) {
                                            let val = input.read(cx).value().to_string();
                                            this.last_variable_values
                                                .insert(name.clone(), val.clone());
                                            values.insert(name, val);
                                        }
                                        let engine = this.tab_engine(tab_id);
                                        let mut substituted = Vec::with_capacity(stmts.len());
                                        for s in stmts {
                                            match substitute_variables(&s, &values, engine) {
                                                Ok(rendered) => substituted.push(rendered),
                                                Err(missing) => {
                                                    this.status_message = Some(format!(
                                                        "Missing query parameter(s): {}",
                                                        missing.join(", ")
                                                    ));
                                                    this.restore_workspace_focus(window, cx);
                                                    cx.notify();
                                                    return;
                                                }
                                            }
                                        }
                                        this.restore_workspace_focus(window, cx);
                                        this.execute_script_after_vars(tab_id, substituted, cx);
                                    }))
                                    .child("Run"),
                            ),
                    ),
            )
            .into_any_element()
    }


}
