//! Dialect-aware SQL intelligence engine.
//!
//! Provides infallible lexing/highlighting, statement boundary detection,
//! cursor-scoped statement extraction, syntax diagnostics via `sqlparser`,
//! table alias resolution, and catalog-backed autocomplete.

pub mod completion;
pub mod diagnostics;
pub mod dialect;
pub mod edit_target;
pub mod explain;
pub mod format;
pub mod lexer;
pub mod monitor;
pub mod readonly;
pub mod safety;
pub mod statements;
pub mod variables;

pub use completion::{CompletionItem, CompletionKind, TableAlias, complete, resolve_table_aliases};
pub use diagnostics::{DiagnosticSeverity, SqlDiagnostic, diagnose};
pub use dialect::{quote_identifier, quote_qualified};
pub use edit_target::{SimpleTableTarget, extract_single_table_select, supports_grid_editing};
pub use explain::build_explain_sql;
pub use format::format_sql;
pub use lexer::{HighlightKind, HighlightSpan, Token, TokenKind, highlight, tokenize};
pub use monitor::{SessionMonitorSpec, build_kill_query_sql, session_monitor_spec};
pub use readonly::check_read_only_sql;
pub use safety::{DestructiveKind, DestructiveWarning, detect_destructive_statements};
pub use statements::{
    IncrementalSplit, StatementSpan, extract_complete_statements, split_statements,
    statement_at_cursor,
};
pub use variables::{extract_variables, substitute_variables};

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::{
        CatalogCache, ColumnInfo, DatabaseEngine, DatabaseInfo, NamespaceInfo, NamespaceModel,
        TableDetails, TableInfo, TableKind,
    };

    fn sample_catalog() -> CatalogCache {
        let mut cache = CatalogCache::new(NamespaceModel::DatabaseAndSchema);
        cache.set_databases(vec![DatabaseInfo {
            name: "dbmng_dev".into(),
            is_current: true,
        }]);
        cache.set_namespaces(
            "dbmng_dev",
            vec![NamespaceInfo {
                database: "dbmng_dev".into(),
                name: "public".into(),
                is_system: false,
            }],
        );
        cache.set_tables(
            "dbmng_dev",
            "public",
            vec![
                TableInfo {
                    database: "dbmng_dev".into(),
                    namespace: "public".into(),
                    name: "users".into(),
                    kind: TableKind::Table,
                    estimated_rows: Some(10),
                    comment: None,
                },
                TableInfo {
                    database: "dbmng_dev".into(),
                    namespace: "public".into(),
                    name: "orders".into(),
                    kind: TableKind::Table,
                    estimated_rows: Some(20),
                    comment: None,
                },
            ],
        );
        cache.set_table_details(
            "dbmng_dev",
            "public",
            "users",
            TableDetails {
                columns: vec![
                    ColumnInfo {
                        name: "id".into(),
                        data_type: "int4".into(),
                        nullable: false,
                        default_value: None,
                        is_primary_key: true,
                        ordinal_position: 1,
                        comment: None,
                    },
                    ColumnInfo {
                        name: "email".into(),
                        data_type: "varchar".into(),
                        nullable: false,
                        default_value: None,
                        is_primary_key: false,
                        ordinal_position: 2,
                        comment: None,
                    },
                ],
                ..Default::default()
            },
        );
        cache
    }

    #[test]
    fn splits_statements_respecting_strings_comments_and_dollar_quotes() {
        let sql = r#"
            -- first statement; with semicolon in comment
            SELECT 'hello; world';
            CREATE FUNCTION f() RETURNS int AS $$
                SELECT 1; SELECT 2;
            $$ LANGUAGE SQL;
            SELECT 42
        "#;
        let stmts = split_statements(sql, DatabaseEngine::Postgres);
        assert_eq!(stmts.len(), 3);
        assert!(stmts[0].sql.starts_with("SELECT 'hello; world'"));
        assert!(stmts[1].sql.contains("$$"));
        assert_eq!(stmts[2].sql, "SELECT 42");
    }

    #[test]
    fn selects_statement_at_cursor() {
        let sql = "SELECT 1;\nSELECT 2;\nSELECT 3;";
        let stmt1 = statement_at_cursor(sql, 4, DatabaseEngine::Postgres).unwrap();
        assert_eq!(stmt1.sql, "SELECT 1");

        let stmt2 = statement_at_cursor(sql, 15, DatabaseEngine::Postgres).unwrap();
        assert_eq!(stmt2.sql, "SELECT 2");

        let stmt3 = statement_at_cursor(sql, sql.len(), DatabaseEngine::Postgres).unwrap();
        assert_eq!(stmt3.sql, "SELECT 3");
    }

    #[test]
    fn dialect_specific_diagnostics() {
        // PostgreSQL `ILIKE` and `::int` are valid in Postgres
        let pg_diags = diagnose(
            "SELECT 'a'::text WHERE 'foo' ILIKE 'f%'",
            DatabaseEngine::Postgres,
        );
        assert!(pg_diags.is_empty(), "got: {pg_diags:?}");

        // MySQL backticks are valid in MySQL
        let my_diags = diagnose("SELECT `id` FROM `users` LIMIT 10", DatabaseEngine::MySql);
        assert!(my_diags.is_empty(), "got: {my_diags:?}");

        // Invalid SQL produces diagnostic without panicking
        let bad = diagnose("SELECT FROM WHERE", DatabaseEngine::Postgres);
        assert_eq!(bad.len(), 1);
    }

    #[test]
    fn resolves_aliases_and_completes_columns_on_incomplete_sql() {
        let catalog = sample_catalog();
        let sql = "SELECT u.em FROM public.users u JOIN orders o ON o.user_id = u.id";
        let cursor = "SELECT u.em".len();
        let items = complete(sql, cursor, DatabaseEngine::Postgres, Some(&catalog));

        assert!(!items.is_empty());
        assert_eq!(items[0].label, "email");
        assert_eq!(items[0].kind, CompletionKind::Column);
    }

    #[test]
    fn completes_tables_after_from_and_schema_dot() {
        let catalog = sample_catalog();
        let sql = "SELECT * FROM us";
        let items = complete(sql, sql.len(), DatabaseEngine::Postgres, Some(&catalog));
        assert!(
            items
                .iter()
                .any(|i| i.label == "users" && i.kind == CompletionKind::Table)
        );

        let sql2 = "SELECT * FROM public.";
        let items2 = complete(sql2, sql2.len(), DatabaseEngine::Postgres, Some(&catalog));
        assert!(items2.iter().any(|i| i.label == "users"));
        assert!(items2.iter().any(|i| i.label == "orders"));
    }

    #[test]
    fn highlights_sql_tokens() {
        let spans = highlight("SELECT 42, 'hi' -- note", DatabaseEngine::Postgres);
        assert!(spans.iter().any(|s| s.kind == HighlightKind::Keyword));
        assert!(spans.iter().any(|s| s.kind == HighlightKind::Number));
        assert!(spans.iter().any(|s| s.kind == HighlightKind::String));
        assert!(spans.iter().any(|s| s.kind == HighlightKind::Comment));
    }

    #[test]
    fn suggests_fk_join_condition_after_on() {
        let mut catalog = sample_catalog();
        catalog.set_table_details(
            "dbmng_dev",
            "public",
            "orders",
            TableDetails {
                columns: vec![ColumnInfo {
                    name: "user_id".into(),
                    data_type: "int4".into(),
                    nullable: false,
                    default_value: None,
                    is_primary_key: false,
                    ordinal_position: 1,
                    comment: None,
                }],
                foreign_keys: vec![dbmng_database::ForeignKeyInfo {
                    name: "fk_orders_users".into(),
                    columns: vec!["user_id".into()],
                    referenced_namespace: "public".into(),
                    referenced_table: "users".into(),
                    referenced_columns: vec!["id".into()],
                    on_update: None,
                    on_delete: None,
                }],
                ..Default::default()
            },
        );
        let sql = "SELECT * FROM users u JOIN orders o ON ";
        let items = complete(sql, sql.len(), DatabaseEngine::Postgres, Some(&catalog));
        assert!(!items.is_empty());
        assert_eq!(items[0].label, "o.user_id = u.id");
    }
}
