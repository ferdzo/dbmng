
use dbmng_result_engine::ExecutionStatus;
use gpui_kit::assets::IconName;
use gpui_kit::component::table::DataTable;
use gpui_kit::component::{
    h_resizable, resizable_panel, Icon, Sizable,
};
use gpui_kit::*;


use super::keys::*;
use super::state::*;
use super::DbmngWorkspace;

impl DbmngWorkspace {
    pub(super) fn render_results_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(ref insp) = self.inspected_table {
            return self.render_table_inspector(insp, cx);
        }
        let p = self.palette;
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return div().size_full().bg(p.grid_bg).into_any_element();
        };

        let (
            _page_row_count,
            _page_start,
            _page_end,
            col_count,
            has_error,
            status,
            visible_rows,
            total_rows_seen,
            duration_ms,
            truncated,
        ) = {
            let buf = &tab.table.read(cx).delegate().buffer;
            let pr = buf.current_page_range();
            (
                pr.len(),
                pr.start,
                pr.end,
                buf.columns.len(),
                buf.error.is_some(),
                buf.status,
                buf.visible_row_count(),
                buf.total_rows_seen,
                buf.duration_ms,
                buf.truncated,
            )
        };
        let _msg_count = tab.diagnostics.len() + usize::from(has_error);

        let _stats_text = if status == ExecutionStatus::Running {
            "Running...".to_string()
        } else if total_rows_seen > 0 || duration_ms > 0 {
            format!(
                "{} rows{} · {} ms",
                visible_rows,
                if truncated { " (capped)" } else { "" },
                duration_ms
            )
        } else {
            String::new()
        };

        let has_rows = col_count > 0;

        div()
            .size_full()
            .bg(p.grid_bg)
            .border_t_1()
            .border_color(p.border_strong)
            .flex()
            .flex_col()
            .child(self.render_results_header(tab, cx))
            // Body: Messages view OR centered empty state OR gpui-kit native DataTable
            .child(div().flex_1().min_h_0().flex().flex_col().child(
                if tab.results_tab == ResultsViewTab::Messages {
                    self.render_messages_view(tab, cx).into_any_element()
                } else if !has_rows {
                    let (icon, icon_color, title, subtitle) = match status {
                        ExecutionStatus::Idle => (
                            IconName::Play,
                            p.fg_muted,
                            "No results yet",
                            format!(
                                "Press {} to run the statement at cursor, or double-click a table in the sidebar.",
                                mod_key(ENTER_LABEL)
                            ),
                        ),
                        ExecutionStatus::Running => (
                            IconName::Clock,
                            p.accent,
                            "Executing query...",
                            "Streaming rows from database server. Press Esc to cancel.".to_string(),
                        ),
                        ExecutionStatus::Cancelled => (
                            IconName::Square,
                            p.warning,
                            "Query cancelled",
                            "Execution was stopped before returning rows.".to_string(),
                        ),
                        ExecutionStatus::Completed => (
                            IconName::Check,
                            p.success,
                            "Statement completed",
                            "The command succeeded with no result rows to display.".to_string(),
                        ),
                        ExecutionStatus::Failed => (
                            IconName::CircleAlert,
                            p.error,
                            "Query failed",
                            "Open the Messages tab to inspect the database error.".to_string(),
                        ),
                    };
                    div()
                        .flex_1()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .px_6()
                        .child(Icon::new(icon).size(px(20.0)).text_color(icon_color))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.fg_primary)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p.fg_muted)
                                .child(subtitle),
                        )
                        .into_any_element()
                } else if self.value_viewer_open {
                    h_resizable("results-value-split")
                        .child(
                            resizable_panel().child(
                                DataTable::new(&tab.table)
                                    .xsmall()
                                    .stripe(false)
                                    .bordered(false)
                                    .header_row_height(px(36.0)),
                            ),
                        )
                        .child(
                            resizable_panel()
                                .size(px(340.0))
                                .size_range(px(220.0)..px(720.0))
                                .child(self.render_value_viewer_drawer(cx)),
                        )
                        .into_any_element()
                } else {
                    DataTable::new(&tab.table)
                        .xsmall()
                        .stripe(false)
                        .bordered(false)
                        .header_row_height(px(36.0))
                        .into_any_element()
                },
            ))
            .into_any_element()
    }

}
