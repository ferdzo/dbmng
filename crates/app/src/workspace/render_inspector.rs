use dbmng_database::DatabaseEngine;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Editor;
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::DbmngWorkspace;
use super::state::*;

impl DbmngWorkspace {
    pub(super) fn render_table_inspector(
        &self,
        insp: &InspectedTable,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        let engine = self
            .connections
            .iter()
            .find(|c| c.id == insp.conn_id)
            .map(|c| c.engine);
        let conn_name = self
            .connections
            .iter()
            .find(|c| c.id == insp.conn_id)
            .map(|c| c.name.clone())
            .unwrap_or_default();

        let (col_count, key_count, idx_count, trig_count) = insp
            .details
            .as_ref()
            .map(|d| {
                (
                    d.columns.len(),
                    d.foreign_keys.len() + d.constraints.len(),
                    d.indexes.len(),
                    d.triggers.len(),
                )
            })
            .unwrap_or((0, 0, 0, 0));

        let section_tab = |id: &'static str, label: String, target: InspectorSection| {
            let active = insp.section == target;
            div()
                .id(id)
                .h_full()
                .px(px(10.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .border_b_2()
                .border_color(if active {
                    p.accent
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                })
                .text_size(px(12.0))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active { p.fg_primary } else { p.fg_secondary })
                .hover(|s| s.text_color(p.fg_primary))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(cur) = this.inspected_table.as_mut() {
                        cur.section = target;
                        cx.notify();
                    }
                }))
                .child(label)
        };

        let ddl_for_copy = insp
            .details
            .as_ref()
            .and_then(|d| {
                d.render_ddl(
                    engine.unwrap_or(DatabaseEngine::Postgres),
                    Some(&insp.namespace),
                    &insp.table,
                )
            })
            .unwrap_or_default();
        let has_ddl = !ddl_for_copy.trim().is_empty();
        let refresh_conn = insp.conn_id;
        let refresh_db = insp.database.clone();
        let refresh_ns = insp.namespace.clone();
        let refresh_tbl = insp.table.clone();
        let refresh_sec = insp.section;

        let body: AnyElement = if insp.loading {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_size(px(12.5))
                .text_color(p.fg_muted)
                .child(
                    Icon::new(IconName::Clock)
                        .size(px(14.0))
                        .text_color(p.accent),
                )
                .child(format!(
                    "Loading structure & DDL for {}.{}...",
                    insp.namespace, insp.table
                ))
                .into_any_element()
        } else if let Some(ref err) = insp.error {
            div()
                .flex_1()
                .p_4()
                .flex()
                .items_start()
                .gap_2()
                .text_size(px(12.5))
                .text_color(p.error)
                .child(Icon::new(IconName::CircleAlert).size(px(14.0)).mt(px(2.0)))
                .child(err.clone())
                .into_any_element()
        } else {
            match insp.section {
                InspectorSection::Ddl => div()
                    .flex_1()
                    .min_h_0()
                    .bg(p.editor)
                    .child(
                        Editor::new(&insp.ddl_editor)
                            .readonly(true)
                            .appearance(false)
                            .bordered(false)
                            .h_full(),
                    )
                    .into_any_element(),
                InspectorSection::Columns => self.render_inspector_columns(insp),
                InspectorSection::Keys => self.render_inspector_keys(insp),
                InspectorSection::Indexes => self.render_inspector_indexes(insp),
                InspectorSection::Triggers => self.render_inspector_triggers(insp),
            }
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.grid_bg)
            .border_t_1()
            .border_color(p.border_strong)
            // Unified 32px Inspector Header
            .child(
                div()
                    .h(px(32.0))
                    .px_3()
                    .bg(p.toolbar)
                    .border_b_1()
                    .border_color(p.border_default)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .when_some(engine, |el, eng| el.child(self.render_engine_mark(eng)))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_primary)
                                    .child(format!("{}.{}", insp.namespace, insp.table)),
                            )
                            .when(!conn_name.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(p.fg_muted)
                                        .child(format!("@{conn_name}")),
                                )
                            })
                            .child(div().w(px(1.0)).h(px(16.0)).bg(p.border_subtle).mx_1())
                            .child(section_tab(
                                "insp-tab-cols",
                                format!("Columns ({col_count})"),
                                InspectorSection::Columns,
                            ))
                            .child(section_tab(
                                "insp-tab-keys",
                                format!("Keys & Constraints ({key_count})"),
                                InspectorSection::Keys,
                            ))
                            .child(section_tab(
                                "insp-tab-idx",
                                format!("Indexes ({idx_count})"),
                                InspectorSection::Indexes,
                            ))
                            .child(section_tab(
                                "insp-tab-triggers",
                                format!("Triggers ({trig_count})"),
                                InspectorSection::Triggers,
                            ))
                            .child(section_tab(
                                "insp-tab-ddl",
                                "DDL".to_string(),
                                InspectorSection::Ddl,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .when(has_ddl, |el| {
                                let copy_val = ddl_for_copy.clone();
                                el.child(
                                    Button::new("insp-copy-ddl")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Copy)
                                        .label("Copy DDL")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy_text(copy_val.clone(), "DDL", cx);
                                        })),
                                )
                                .child(
                                    Button::new("insp-open-ddl")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::FileCode)
                                        .label("Open in Tab")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_inspected_ddl_in_tab(window, cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("insp-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .tooltip("Refresh Structure & DDL")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.inspect_table(
                                            refresh_conn,
                                            refresh_db.clone(),
                                            refresh_ns.clone(),
                                            refresh_tbl.clone(),
                                            refresh_sec,
                                            true,
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("insp-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .tooltip("Close Inspector (Return to Results)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inspected_table = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(body)
            .into_any_element()
    }
}
