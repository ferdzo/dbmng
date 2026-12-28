use dbmng_database::{DatabaseEngine, QueryLanguage};
use sqlparser::ast::{Expr, GroupByExpr, ObjectName, SelectItem, SetExpr, Statement, TableFactor};
use sqlparser::parser::Parser;

use crate::dialect::sqlparser_dialect;

/// Single base table targeted by a simple `SELECT` query suitable for inline grid editing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimpleTableTarget {
    pub namespace: Option<String>,
    pub table: String,
}

/// Returns whether the given database engine supports transactional single-table grid editing.
pub fn supports_grid_editing(engine: DatabaseEngine) -> bool {
    engine.query_language() == QueryLanguage::Sql
        && matches!(
            engine,
            DatabaseEngine::Postgres
                | DatabaseEngine::MySql
                | DatabaseEngine::MariaDb
                | DatabaseEngine::Sqlite
                | DatabaseEngine::CockroachDb
                | DatabaseEngine::TiDb
                | DatabaseEngine::Mssql
                | DatabaseEngine::Oracle
        )
}

/// Analyze `sql` and return its single base table target if the query is safe for
/// primary-key-based inline editing (`SELECT` of plain columns or `*` from one table,
/// without `JOIN`, `GROUP BY`, `HAVING`, `DISTINCT`, `UNION`, CTEs, aliases, expressions,
/// or table-valued functions).
pub fn extract_single_table_select(sql: &str, engine: DatabaseEngine) -> Option<SimpleTableTarget> {
    if !supports_grid_editing(engine) {
        return None;
    }

    let trimmed = sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return None;
    }

    let dialect = sqlparser_dialect(engine);
    let stmts = Parser::parse_sql(dialect.as_ref(), trimmed).ok()?;
    if stmts.len() != 1 {
        return None;
    }

    let Statement::Query(query) = &stmts[0] else {
        return None;
    };

    if query.with.is_some() {
        return None;
    }

    let SetExpr::Select(select) = query.body.as_ref() else {
        return None;
    };

    if select.distinct.is_some() || select.having.is_some() {
        return None;
    }

    match &select.group_by {
        GroupByExpr::Expressions(exprs, _) if exprs.is_empty() => {}
        _ => return None,
    }

    if select.from.len() != 1 || !select.from[0].joins.is_empty() {
        return None;
    }

    let TableFactor::Table {
        name, args: None, ..
    } = &select.from[0].relation
    else {
        return None;
    };

    for item in &select.projection {
        match item {
            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _) => {}
            SelectItem::UnnamedExpr(Expr::Identifier(_) | Expr::CompoundIdentifier(_)) => {}
            _ => return None,
        }
    }

    extract_namespace_and_table(name)
}

fn extract_namespace_and_table(name: &ObjectName) -> Option<SimpleTableTarget> {
    let parts: Vec<String> = name
        .0
        .iter()
        .map(|part| part.as_ident().map(|i| i.value.clone()))
        .collect::<Option<Vec<_>>>()?;

    match parts.as_slice() {
        [] => None,
        [table] => Some(SimpleTableTarget {
            namespace: None,
            table: table.clone(),
        }),
        [ns, table] => Some(SimpleTableTarget {
            namespace: Some(ns.clone()),
            table: table.clone(),
        }),
        [.., ns, table] => Some(SimpleTableTarget {
            namespace: Some(ns.clone()),
            table: table.clone(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_simple_single_table_selects() {
        assert_eq!(
            extract_single_table_select("SELECT * FROM users;", DatabaseEngine::Postgres),
            Some(SimpleTableTarget {
                namespace: None,
                table: "users".to_string(),
            })
        );

        assert_eq!(
            extract_single_table_select(
                "SELECT id, name FROM public.users WHERE active = TRUE ORDER BY id LIMIT 50",
                DatabaseEngine::Postgres,
            ),
            Some(SimpleTableTarget {
                namespace: Some("public".to_string()),
                table: "users".to_string(),
            })
        );

        assert_eq!(
            extract_single_table_select(
                "SELECT u.* FROM mydb.public.users u",
                DatabaseEngine::Postgres,
            ),
            Some(SimpleTableTarget {
                namespace: Some("public".to_string()),
                table: "users".to_string(),
            })
        );

        assert_eq!(
            extract_single_table_select(
                "SELECT `id`, `email` FROM `app`.`users`",
                DatabaseEngine::MySql
            ),
            Some(SimpleTableTarget {
                namespace: Some("app".to_string()),
                table: "users".to_string(),
            })
        );
    }

    #[test]
    fn rejects_non_editable_queries_and_engines() {
        let rejected = [
            (
                "SELECT u.id FROM users u JOIN orders o ON o.user_id = u.id",
                DatabaseEngine::Postgres,
            ),
            (
                "SELECT status FROM orders GROUP BY status",
                DatabaseEngine::Postgres,
            ),
            ("SELECT DISTINCT email FROM users", DatabaseEngine::Postgres),
            (
                "SELECT id FROM users UNION SELECT id FROM admins",
                DatabaseEngine::Postgres,
            ),
            (
                "WITH cte AS (SELECT id FROM users) SELECT id FROM cte",
                DatabaseEngine::Postgres,
            ),
            ("SELECT id AS user_id FROM users", DatabaseEngine::Postgres),
            ("SELECT count(*) FROM users", DatabaseEngine::Postgres),
            (
                "SELECT * FROM generate_series(1, 5)",
                DatabaseEngine::Postgres,
            ),
            ("SELECT 1; SELECT 2;", DatabaseEngine::Sqlite),
            ("DELETE FROM users WHERE id = 1", DatabaseEngine::Postgres),
            ("SELECT * FROM events", DatabaseEngine::ClickHouse),
            ("SELECT * FROM events", DatabaseEngine::ScyllaDb),
            ("GET mykey", DatabaseEngine::Redis),
            ("db.users.find({})", DatabaseEngine::MongoDb),
        ];

        for (sql, engine) in rejected {
            assert_eq!(
                extract_single_table_select(sql, engine),
                None,
                "expected None for ({engine:?}) {sql}"
            );
        }
    }
}
