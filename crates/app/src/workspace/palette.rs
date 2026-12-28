use dbmng_result_engine::ExportFormat;
use gpui_kit::*;

use super::DbmngWorkspace;
use super::keys::*;
use super::state::*;

pub(super) const PALETTE_GROUPS: &[(&str, &str)] = &[
    ("CONN", "CONNECTIONS"),
    ("ER", "ER DIAGRAMS"),
    ("TABLE", "TABLES"),
    ("DDL", "DDL"),
    ("SAVED", "SAVED QUERIES"),
    ("CMD", "COMMANDS"),
];

pub(super) fn order_palette_entries_by_group(entries: &mut [PaletteEntry]) {
    entries.sort_by_key(|e| {
        PALETTE_GROUPS
            .iter()
            .position(|(badge, _)| *badge == e.badge)
            .unwrap_or(PALETTE_GROUPS.len())
    });
}

pub(super) fn next_palette_idx(current: usize, count: usize, forward: bool) -> usize {
    if count == 0 {
        return 0;
    }
    let cur = current.min(count - 1);
    if forward {
        (cur + 1) % count
    } else if cur == 0 {
        count - 1
    } else {
        cur - 1
    }
}

impl DbmngWorkspace {
    pub(super) fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = !self.palette_open;
        if self.palette_open {
            self.palette_query.clear();
            self.palette_selected_idx = 0;
            self.palette_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            let focus = self.palette_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.restore_workspace_focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn palette_entries(&self) -> Vec<PaletteEntry> {
        let q = self.palette_query.trim().to_ascii_lowercase();
        let mut entries = Vec::new();

        for cfg in &self.connections {
            let is_live = self.live_connections.contains_key(&cfg.id);
            let is_connecting = self.connecting_id == Some(cfg.id);
            let status_label = if is_live {
                "Connected"
            } else if is_connecting {
                "Connecting..."
            } else {
                "Disconnected"
            };
            entries.push(PaletteEntry {
                label: cfg.name.clone(),
                detail: cfg.summary(),
                badge: "CONN",
                engine: Some(cfg.engine),
                conn_status: Some((status_label, is_live, is_connecting)),
                action: PaletteAction::Connect(cfg.id),
            });
        }

        for (&conn_id, live) in &self.live_connections {
            if live.config.engine.query_language() == dbmng_database::QueryLanguage::Sql {
                for db in &live.catalog.databases {
                    entries.push(PaletteEntry {
                        label: format!("ER Diagram · {}", db.name),
                        detail: format!("{} · Schema relationship diagram", live.config.name),
                        badge: "ER",
                        engine: None,
                        conn_status: None,
                        action: PaletteAction::ViewErDiagram {
                            conn_id,
                            database: db.name.clone(),
                            namespace: None,
                        },
                    });
                }
            }
            for tbl in live.catalog.all_tables() {
                entries.push(PaletteEntry {
                    label: format!("{}.{}", tbl.namespace, tbl.name),
                    detail: format!("{} · {}", live.config.name, tbl.kind.label()),
                    badge: "TABLE",
                    engine: None,
                    conn_status: None,
                    action: PaletteAction::BrowseTable {
                        conn_id,
                        database: tbl.database.clone(),
                        namespace: tbl.namespace.clone(),
                        table: tbl.name.clone(),
                    },
                });
                entries.push(PaletteEntry {
                    label: format!("Inspect {}.{}", tbl.namespace, tbl.name),
                    detail: format!("{} · Structure & DDL", live.config.name),
                    badge: "DDL",
                    engine: None,
                    conn_status: None,
                    action: PaletteAction::InspectTable {
                        conn_id,
                        database: tbl.database.clone(),
                        namespace: tbl.namespace.clone(),
                        table: tbl.name.clone(),
                    },
                });
            }
        }

        for sq in &self.saved_queries {
            entries.push(PaletteEntry {
                label: sq.name.clone(),
                detail: sq.sql.replace('\n', " "),
                badge: "SAVED",
                engine: None,
                conn_status: None,
                action: PaletteAction::OpenSavedQuery {
                    name: sq.name.clone(),
                    sql: sq.sql.clone(),
                },
            });
        }

        entries.extend([
            PaletteEntry {
                label: "New Query Tab".into(),
                detail: mod_key("T"),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::NewTab,
            },
            PaletteEntry {
                label: "New Database Connection".into(),
                detail: mod_key("N"),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::NewConnection,
            },
            PaletteEntry {
                label: "Refresh Database Catalog".into(),
                detail: "Reload databases, schemas, and tables".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::RefreshCatalog,
            },
            PaletteEntry {
                label: "Session Monitor".into(),
                detail: "Inspect active queries / sessions".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::SessionMonitor,
            },
            PaletteEntry {
                label: "Compare Schemas (Diff)".into(),
                detail: "Diff two live connections and generate migration SQL".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::CompareSchemas,
            },
            PaletteEntry {
                label: "Toggle Dark / Light Theme".into(),
                detail: "Switch between dark and light Graphite themes".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ToggleTheme,
            },
            PaletteEntry {
                label: "Toggle Sidebar".into(),
                detail: mod_key("B"),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ToggleSidebar,
            },
            PaletteEntry {
                label: "Format SQL".into(),
                detail: mod_shift_key("F"),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::FormatSql,
            },
            PaletteEntry {
                label: "Explain Statement".into(),
                detail: mod_shift_key("E"),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExplainStatement { analyze: false },
            },
            PaletteEntry {
                label: "Explain Analyze Statement".into(),
                detail: "Run read-only EXPLAIN ANALYZE".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExplainStatement { analyze: true },
            },
            PaletteEntry {
                label: "Export Result to CSV".into(),
                detail: "Save fetched rows as CSV".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExportResult(ExportFormat::Csv),
            },
            PaletteEntry {
                label: "Export Result to JSON".into(),
                detail: "Save fetched rows as JSON array".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExportResult(ExportFormat::Json),
            },
            PaletteEntry {
                label: "Export Result to JSONL".into(),
                detail: "Save fetched rows as newline-delimited JSON".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExportResult(ExportFormat::Jsonl),
            },
            PaletteEntry {
                label: "Export Result as SQL INSERT".into(),
                detail: "Save fetched rows as INSERT statements".into(),
                badge: "CMD",
                engine: None,
                conn_status: None,
                action: PaletteAction::ExportResult(ExportFormat::SqlInsert),
            },
        ]);

        if !q.is_empty() {
            entries.retain(|e| {
                e.label.to_ascii_lowercase().contains(&q)
                    || e.detail.to_ascii_lowercase().contains(&q)
                    || e.badge.to_ascii_lowercase().contains(&q)
            });
        }
        entries.truncate(14);
        order_palette_entries_by_group(&mut entries);
        entries
    }

    pub(super) fn run_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette_open = false;
        let opens_modal = matches!(
            action,
            PaletteAction::NewConnection | PaletteAction::CompareSchemas
        );
        match action {
            PaletteAction::Connect(id) => self.connect_or_activate(id, cx),
            PaletteAction::BrowseTable {
                conn_id,
                database,
                namespace,
                table,
            } => self.browse_table(conn_id, database, namespace, table, window, cx),
            PaletteAction::InspectTable {
                conn_id,
                database,
                namespace,
                table,
            } => self.inspect_table(
                conn_id,
                database,
                namespace,
                table,
                InspectorSection::Columns,
                false,
                window,
                cx,
            ),
            PaletteAction::ViewErDiagram {
                conn_id,
                database,
                namespace,
            } => self.open_er_diagram(conn_id, database, namespace, window, cx),
            PaletteAction::OpenSavedQuery { name, sql } => self.add_tab(name, sql, window, cx),
            PaletteAction::NewTab => {
                let n = self.tabs.len() + 1;
                self.add_tab(format!("Query {n}"), String::new(), window, cx);
            }
            PaletteAction::NewConnection => self.open_connection_modal(None, window, cx),
            PaletteAction::RefreshCatalog => self.refresh_active_catalog(cx),
            PaletteAction::CompareSchemas => self.open_schema_diff_modal(cx),
            PaletteAction::SessionMonitor => {
                if let Some(cid) = self
                    .active_tab_connection_id()
                    .or(self.active_connection_id)
                {
                    self.open_session_monitor(cid, window, cx);
                }
            }
            PaletteAction::ToggleTheme => self.toggle_theme(window, cx),
            PaletteAction::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                cx.notify();
            }
            PaletteAction::FormatSql => self.format_active_sql(window, cx),
            PaletteAction::ExplainStatement { analyze } => {
                self.explain_statement_at_cursor(analyze, cx);
            }
            PaletteAction::ExportResult(fmt) => self.export_result(fmt, cx),
        }
        if !opens_modal {
            self.restore_workspace_focus(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::{PaletteAction, PaletteEntry};
    use super::{PALETTE_GROUPS, next_palette_idx, order_palette_entries_by_group};

    fn dummy_entry(label: &str, badge: &'static str) -> PaletteEntry {
        PaletteEntry {
            label: label.into(),
            detail: String::new(),
            badge,
            engine: None,
            conn_status: None,
            action: PaletteAction::NewTab,
        }
    }

    #[test]
    fn palette_groups_include_er_and_ddl() {
        assert!(PALETTE_GROUPS.iter().any(|(b, _)| *b == "ER"));
        assert!(PALETTE_GROUPS.iter().any(|(b, _)| *b == "DDL"));
    }

    #[test]
    fn order_palette_entries_groups_stably() {
        let mut entries = vec![
            dummy_entry("t1", "TABLE"),
            dummy_entry("d1", "DDL"),
            dummy_entry("t2", "TABLE"),
            dummy_entry("d2", "DDL"),
            dummy_entry("er1", "ER"),
            dummy_entry("c1", "CMD"),
            dummy_entry("conn1", "CONN"),
        ];
        order_palette_entries_by_group(&mut entries);
        let ordered: Vec<&str> = entries.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(ordered, vec!["conn1", "er1", "t1", "t2", "d1", "d2", "c1"]);
    }

    #[test]
    fn next_palette_idx_wraps_and_clamps() {
        assert_eq!(next_palette_idx(0, 0, true), 0);
        assert_eq!(next_palette_idx(0, 0, false), 0);
        assert_eq!(next_palette_idx(0, 3, true), 1);
        assert_eq!(next_palette_idx(2, 3, true), 0);
        assert_eq!(next_palette_idx(0, 3, false), 2);
        assert_eq!(next_palette_idx(99, 3, true), 0);
        assert_eq!(next_palette_idx(99, 3, false), 1);
    }
}
