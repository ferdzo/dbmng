use super::keys::*;

use gpui_kit::component::input::InputState;
use gpui_kit::component::{h_resizable, resizable_panel, v_resizable, window_border};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::DbmngWorkspace;

impl Render for DbmngWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((_, _, ref names)) = self.pending_var_prompt
            && self.var_prompt_inputs.is_empty()
        {
            for name in names {
                let default_val = self
                    .last_variable_values
                    .get(name)
                    .cloned()
                    .unwrap_or_default();
                let placeholder = format!("Value for {name}...");
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(default_val)
                });
                self.var_prompt_inputs.push((name.clone(), input));
            }
            if let Some((_, first)) = self.var_prompt_inputs.first() {
                let fh = first.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            }
        }
        let p = self.palette;

        window_border()
            .shadow_size(px(0.0))
            .resize_hit_size(px(4.0))
            .child(
                div()
                    .key_context("DbmngWorkspace")
                    .track_focus(&self.focus_handle)
                    .on_action(cx.listener(|this, _: &RunStatement, _, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.run_statement_at_cursor(cx);
                    }))
                    .on_action(cx.listener(|this, _: &RunAll, _, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.run_all_statements(cx);
                    }))
                    .on_action(cx.listener(|this, _: &SelectStatement, _, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.select_current_statement(cx);
                    }))
                    .on_action(cx.listener(|this, _: &FormatSql, window, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.format_active_sql(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &ExplainStatement, _, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.explain_statement_at_cursor(false, cx);
                    }))
                    .on_action(cx.listener(|this, _: &CancelQuery, window, cx| {
                        if this.save_dialog_tab.is_some() {
                            this.save_dialog_tab = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.pending_var_prompt.is_some() {
                            this.pending_var_prompt = None;
                            this.var_prompt_inputs.clear();
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.schema_diff_modal.is_some() {
                            this.schema_diff_modal = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.pending_staged_review.is_some() {
                            this.pending_staged_review = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.pending_destructive_exec.is_some() {
                            this.pending_destructive_exec = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.pending_close_tab.is_some() {
                            this.pending_close_tab = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.tab_conn_menu_open {
                            this.tab_conn_menu_open = false;
                            cx.notify();
                        } else if this.namespace_menu_open {
                            this.namespace_menu_open = false;
                            cx.notify();
                        } else if this.export_menu_open {
                            this.export_menu_open = false;
                            cx.notify();
                        } else if this.open_menu.is_some() {
                            this.open_menu = None;
                            cx.notify();
                        } else if this.palette_open {
                            this.palette_open = false;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.connection_modal.is_some() {
                            this.connection_modal = None;
                            this._modal_sub = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.er_diagram.is_some() {
                            this.er_diagram = None;
                            this._er_sub = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else {
                            this.cancel_active_query(cx);
                        }
                    }))
                    .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        let n = this.tabs.len() + 1;
                        this.add_tab(format!("Query {n}"), String::new(), window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                        // Close any open modal/overlay first; then close active query tab;
                        // if only a single empty clean tab remains, close the app window.
                        if this.save_dialog_tab.is_some() {
                            this.save_dialog_tab = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.pending_var_prompt.is_some() {
                            this.pending_var_prompt = None;
                            this.var_prompt_inputs.clear();
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.schema_diff_modal.is_some() {
                            this.schema_diff_modal = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.pending_staged_review.is_some() {
                            this.pending_staged_review = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.pending_destructive_exec.is_some() {
                            this.pending_destructive_exec = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.pending_close_tab.is_some() {
                            this.pending_close_tab = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.connection_modal.is_some() {
                            this.connection_modal = None;
                            this._modal_sub = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.palette_open {
                            this.palette_open = false;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.er_diagram.is_some() {
                            this.er_diagram = None;
                            this._er_sub = None;
                            this.restore_workspace_focus(window, cx);
                            cx.notify();
                        } else if this.tabs.is_empty() {
                            window.remove_window();
                        } else {
                            let idx = this.active_tab_idx;
                            this.close_tab(idx, window, cx);
                        }
                    }))
                    .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.reopen_closed_tab(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &OpenSqlFile, window, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.open_sql_file(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &SaveQueryAction, window, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.save_current_query(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &SaveSqlFileAs, window, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        if let Some(tab_id) = this.tabs.get(this.active_tab_idx).map(|t| t.id) {
                            this.save_sql_file_as(tab_id, false, window, cx);
                        }
                    }))
                    .on_action(cx.listener(|this, _: &ToggleTheme, window, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.toggle_theme(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &NewConnection, window, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.open_connection_modal(None, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.sidebar_open = !this.sidebar_open;
                        cx.notify();
                    }))
                    .on_action(cx.listener(|this, _: &ToggleResults, _, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.results_open = !this.results_open;
                        this.persist_workspace_state(cx);
                        cx.notify();
                    }))
                    .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                        if this.connection_modal.is_some() {
                            return;
                        }
                        this.open_command_palette(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &CopyGridCell, _, cx| {
                        this.copy_selected_cell(cx);
                    }))
                    .on_action(cx.listener(|this, _: &CopyGridRow, _, cx| {
                        this.copy_selected_row(cx);
                    }))
                    .on_action(cx.listener(|_, _: &QuitApp, _, cx| {
                        cx.quit();
                    }))
                    .relative()
                    .size_full()
                    .bg(p.canvas)
                    .text_color(p.fg_primary)
                    .flex()
                    .flex_col()
                    .child(self.render_titlebar(cx))
                    // Graphite Flat v0.4.0: continuous edge-to-edge square panels with 1px separators
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(self.render_activity_bar(cx))
                            .child(div().flex_1().min_w_0().h_full().child({
                                let render_work = |this: &Self, cx: &mut Context<Self>| {
                                    if let Some(er) = &this.er_diagram {
                                        div()
                                            .size_full()
                                            .overflow_hidden()
                                            .bg(p.editor)
                                            .child(er.clone())
                                            .into_any_element()
                                    } else if this.results_open {
                                        v_resizable("editor-result-v-split")
                                            .child(
                                                resizable_panel()
                                                    .size(px(340.0))
                                                    .size_range(px(140.0)..px(900.0))
                                                    .child(
                                                        div()
                                                            .size_full()
                                                            .overflow_hidden()
                                                            .bg(p.editor)
                                                            .child(this.render_editor_panel(cx)),
                                                    ),
                                            )
                                            .child(
                                                resizable_panel()
                                                    .size_range(px(140.0)..px(900.0))
                                                    .child(
                                                        div()
                                                            .size_full()
                                                            .overflow_hidden()
                                                            .bg(p.grid_bg)
                                                            .child(this.render_results_panel(cx)),
                                                    ),
                                            )
                                            .into_any_element()
                                    } else {
                                        div()
                                            .size_full()
                                            .overflow_hidden()
                                            .bg(p.editor)
                                            .child(this.render_editor_panel(cx))
                                            .into_any_element()
                                    }
                                };

                                if self.sidebar_open {
                                    h_resizable("main-h-split")
                                        .child(
                                            resizable_panel()
                                                .size(px(260.0))
                                                .size_range(px(180.0)..px(460.0))
                                                .child(
                                                    div()
                                                        .size_full()
                                                        .child(self.render_sidebar(cx)),
                                                ),
                                        )
                                        .child(
                                            resizable_panel().child(
                                                div().size_full().child(render_work(self, cx)),
                                            ),
                                        )
                                        .into_any_element()
                                } else {
                                    render_work(self, cx).into_any_element()
                                }
                            })),
                    )
                    .child(self.render_status_bar(cx))
                    .when(self.palette_open, |el| {
                        el.child(self.render_command_palette(cx))
                    })
                    .when(self.save_dialog_tab.is_some(), |el| {
                        el.child(self.render_save_query_modal(cx))
                    })
                    .when(self.pending_close_tab.is_some(), |el| {
                        el.child(self.render_close_confirm_modal(cx))
                    })
                    .when(self.pending_destructive_exec.is_some(), |el| {
                        el.child(self.render_destructive_confirm_modal(cx))
                    })
                    .when(self.pending_staged_review.is_some(), |el| {
                        el.child(self.render_staged_review_modal(cx))
                    })
                    .when(self.pending_var_prompt.is_some(), |el| {
                        el.child(self.render_var_prompt_modal(cx))
                    })
                    .when(self.schema_diff_modal.is_some(), |el| {
                        el.child(self.render_schema_diff_modal(cx))
                    })
                    .when_some(self.connection_modal.clone(), |el, modal| el.child(modal)),
            )
    }
}
