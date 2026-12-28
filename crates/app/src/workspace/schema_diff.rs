use std::sync::Arc;

use dbmng_core::{SchemaDiff, SchemaScope};
use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use uuid::Uuid;

use super::DbmngWorkspace;

pub(super) struct SchemaDiffModalState {
    pub(super) source_conn: Option<Uuid>,
    pub(super) target_conn: Option<Uuid>,
    pub(super) loading: bool,
    pub(super) error: Option<String>,
    pub(super) diff: Option<SchemaDiff>,
}

impl DbmngWorkspace {
    pub(super) fn open_schema_diff_modal(&mut self, cx: &mut Context<Self>) {
        let mut live_ids: Vec<Uuid> = self.live_connections.keys().copied().collect();
        live_ids.sort();
        let source_conn = live_ids.first().copied();
        let target_conn = live_ids.get(1).copied().or(source_conn);
        self.schema_diff_modal = Some(SchemaDiffModalState {
            source_conn,
            target_conn,
            loading: false,
            error: None,
            diff: None,
        });
        cx.notify();
    }

    pub(super) fn run_schema_diff(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.schema_diff_modal.as_mut() else {
            return;
        };
        let (Some(src_id), Some(tgt_id)) = (state.source_conn, state.target_conn) else {
            state.error = Some("Select both source and target live connections.".to_string());
            cx.notify();
            return;
        };
        let (Some(src_live), Some(tgt_live)) = (
            self.live_connections.get(&src_id),
            self.live_connections.get(&tgt_id),
        ) else {
            state.error = Some("Connect both source and target databases first.".to_string());
            cx.notify();
            return;
        };

        let src_sid = src_live.session_id;
        let tgt_sid = tgt_live.session_id;
        let src_db = src_live
            .session_info
            .as_ref()
            .and_then(|i| i.current_database.clone())
            .or_else(|| src_live.config.database.clone())
            .unwrap_or_default();
        let src_ns = src_live
            .session_info
            .as_ref()
            .and_then(|i| i.current_namespace.clone())
            .unwrap_or_else(|| src_db.clone());
        let tgt_db = tgt_live
            .session_info
            .as_ref()
            .and_then(|i| i.current_database.clone())
            .or_else(|| tgt_live.config.database.clone())
            .unwrap_or_default();
        let tgt_ns = tgt_live
            .session_info
            .as_ref()
            .and_then(|i| i.current_namespace.clone())
            .unwrap_or_else(|| tgt_db.clone());

        state.loading = true;
        state.error = None;
        state.diff = None;
        cx.notify();

        let src_scope = SchemaScope {
            database: src_db,
            namespace: src_ns,
        };
        let tgt_scope = SchemaScope {
            database: tgt_db,
            namespace: tgt_ns,
        };
        let core = Arc::clone(&self.runtime.core);
        let task = self.runtime.rt.handle().spawn(async move {
            core.diff_schemas(src_sid, &src_scope, tgt_sid, &tgt_scope, true)
                .await
        });

        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |ws, cx| {
                let Some(modal) = ws.schema_diff_modal.as_mut() else {
                    return;
                };
                modal.loading = false;
                match res {
                    Ok(Ok(diff)) => {
                        modal.diff = Some(diff);
                    }
                    Ok(Err(e)) => {
                        modal.error = Some(e.to_string());
                    }
                    Err(e) => {
                        modal.error = Some(format!("Schema diff task failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_schema_diff_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(state) = self.schema_diff_modal.as_ref() else {
            return div().into_any_element();
        };
        let p = self.palette;
        let mut live_list: Vec<(Uuid, String)> = self
            .live_connections
            .iter()
            .map(|(&id, live)| (id, live.config.name.clone()))
            .collect();
        live_list.sort_by(|a, b| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()));

        let source_conn = state.source_conn;
        let target_conn = state.target_conn;
        let loading = state.loading;
        let error = state.error.clone();
        let diff_script = state.diff.as_ref().map(|d| d.render_migration_script());
        let diff_summary = state.diff.as_ref().map(|d| d.summary());
        let destructive = state
            .diff
            .as_ref()
            .map(|d| d.destructive_changes.clone())
            .unwrap_or_default();
        let change_lines: Vec<(&'static str, String, bool)> = state
            .diff
            .as_ref()
            .map(|d| {
                let mut items = Vec::new();
                for t in &d.added_tables {
                    items.push(("ADD", format!("table {}", t.name), false));
                }
                for t in &d.removed_tables {
                    items.push(("DROP", format!("table {}", t.name), true));
                }
                for t in &d.modified_tables {
                    items.push((
                        "ALTER",
                        format!(
                            "table {} (+{} -{} ~{} cols)",
                            t.name,
                            t.added_columns.len(),
                            t.removed_columns.len(),
                            t.modified_columns.len()
                        ),
                        !t.removed_columns.is_empty(),
                    ));
                }
                for v in &d.added_views {
                    items.push(("ADD", format!("view {}", v.name), false));
                }
                for v in &d.removed_views {
                    items.push(("DROP", format!("view {}", v.name), true));
                }
                for v in &d.modified_views {
                    items.push(("ALTER", format!("view {}", v.name), false));
                }
                items
            })
            .unwrap_or_default();

        let render_picker = |id_prefix: &'static str,
                             selected: Option<Uuid>,
                             is_source: bool,
                             cx: &mut Context<Self>|
         -> AnyElement {
            div()
                .flex()
                .flex_wrap()
                .gap(px(4.0))
                .children(live_list.iter().enumerate().map(|(i, (cid, name))| {
                    let cid = *cid;
                    let active = selected == Some(cid);
                    div()
                        .id((id_prefix, i))
                        .px(px(8.0))
                        .py(px(3.0))
                        .cursor_pointer()
                        .border_1()
                        .border_color(if active { p.accent } else { p.border_subtle })
                        .bg(if active { p.selected } else { p.panel })
                        .text_size(px(11.5))
                        .text_color(if active { p.fg_primary } else { p.fg_secondary })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(m) = this.schema_diff_modal.as_mut() {
                                if is_source {
                                    m.source_conn = Some(cid);
                                } else {
                                    m.target_conn = Some(cid);
                                }
                                cx.notify();
                            }
                        }))
                        .child(name.clone())
                }))
                .into_any_element()
        };

        let src_picker = render_picker("sdiff-src", source_conn, true, cx);
        let tgt_picker = render_picker("sdiff-tgt", target_conn, false, cx);

        div()
            .id("schema-diff-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, window, cx| {
                this.schema_diff_modal = None;
                this.restore_workspace_focus(window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("schema-diff-dialog")
                    .w(px(820.0))
                    .max_h(px(580.0))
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
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_primary)
                                    .child("Compare Schemas"),
                            )
                            .child(
                                div()
                                    .id("sdiff-run")
                                    .h(px(26.0))
                                    .px(px(12.0))
                                    .bg(p.accent)
                                    .hover(|s| s.bg(p.accent.opacity(0.9)))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.fg_inverse)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_schema_diff(cx);
                                    }))
                                    .child(if loading { "Comparing..." } else { "Compare" }),
                            ),
                    )
                    .child(if live_list.is_empty() {
                        div()
                            .p_3()
                            .bg(p.panel)
                            .border_1()
                            .border_color(p.border_subtle)
                            .text_size(px(12.0))
                            .text_color(p.fg_secondary)
                            .child("Connect two databases in the sidebar to compare their schemas.")
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_2()
                            .bg(p.panel)
                            .border_1()
                            .border_color(p.border_subtle)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(110.0))
                                            .text_size(px(11.5))
                                            .text_color(p.fg_muted)
                                            .child("Source (desired)"),
                                    )
                                    .child(src_picker),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(110.0))
                                            .text_size(px(11.5))
                                            .text_color(p.fg_muted)
                                            .child("Target (current)"),
                                    )
                                    .child(tgt_picker),
                            )
                            .into_any_element()
                    })
                    .when_some(error, |el, err| {
                        el.child(
                            div()
                                .p_2()
                                .bg(p.panel)
                                .border_1()
                                .border_color(p.error)
                                .text_size(px(12.0))
                                .text_color(p.error)
                                .child(err),
                        )
                    })
                    .when_some(diff_script.clone(), |el, script| {
                        let summary_text = diff_summary.clone().unwrap_or_default();
                        el.child(
                            div()
                                .flex()
                                .gap_3()
                                .h(px(300.0))
                                .child(
                                    div()
                                        .w(px(290.0))
                                        .h_full()
                                        .bg(p.panel)
                                        .border_1()
                                        .border_color(p.border_subtle)
                                        .p_2()
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.0))
                                        .overflow_y_scrollbar()
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.fg_primary)
                                                .child(summary_text),
                                        )
                                        .children(destructive.iter().enumerate().map(|(i, d)| {
                                            div()
                                                .id(("sdiff-warn", i))
                                                .p(px(5.0))
                                                .border_1()
                                                .border_color(p.warning)
                                                .text_size(px(11.0))
                                                .text_color(p.warning)
                                                .child(format!("{}: {}", d.object, d.reason))
                                        }))
                                        .children(change_lines.into_iter().enumerate().map(
                                            |(i, (verb, label, is_destr))| {
                                                let color = if is_destr {
                                                    p.error
                                                } else if verb == "ADD" {
                                                    p.success
                                                } else {
                                                    p.warning
                                                };
                                                div()
                                                    .id(("sdiff-line", i))
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .text_size(px(11.5))
                                                    .child(
                                                        div()
                                                            .text_size(px(10.0))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(color)
                                                            .child(verb),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(p.fg_primary)
                                                            .truncate()
                                                            .child(label),
                                                    )
                                            },
                                        )),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .h_full()
                                        .bg(p.panel)
                                        .border_1()
                                        .border_color(p.border_subtle)
                                        .p_2()
                                        .overflow_y_scrollbar()
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .font_family("monospace")
                                                .text_color(p.fg_primary)
                                                .child(script),
                                        ),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .when_some(diff_script.clone(), |el, script| {
                                let open_sql = script.clone();
                                el.child(
                                    Button::new("sdiff-copy")
                                        .ghost()
                                        .small()
                                        .label("Copy SQL")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy_text(script.clone(), "migration SQL", cx);
                                        })),
                                )
                                .child(
                                    Button::new("sdiff-open-tab")
                                        .ghost()
                                        .small()
                                        .label("Open in Tab")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let tgt = this
                                                .schema_diff_modal
                                                .as_ref()
                                                .and_then(|m| m.target_conn);
                                            this.schema_diff_modal = None;
                                            this.add_tab(
                                                "Migration Diff".to_string(),
                                                open_sql.clone(),
                                                window,
                                                cx,
                                            );
                                            if let Some(tab) =
                                                this.tabs.get_mut(this.active_tab_idx)
                                            {
                                                tab.connection_id = tgt;
                                            }
                                            this.restore_workspace_focus(window, cx);
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new("sdiff-close")
                                    .ghost()
                                    .small()
                                    .label("Close")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.schema_diff_modal = None;
                                        this.restore_workspace_focus(window, cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}
