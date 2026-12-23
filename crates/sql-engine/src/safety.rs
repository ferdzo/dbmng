use dbmng_database::{DatabaseEngine, QueryLanguage};
use sqlparser::ast::Statement;
use sqlparser::parser::Parser;

use crate::dialect::sqlparser_dialect;
use crate::lexer::{TokenKind, tokenize};
use crate::statements::split_statements;

/// Classification of a potentially destructive statement detected before execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestructiveKind {
    UpdateWithoutWhere,
    DeleteWithoutWhere,
    Drop,
    Truncate,
    RedisFlush,
}

/// Warning describing a single destructive statement in a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestructiveWarning {
    pub statement_index: usize,
    pub kind: DestructiveKind,
    pub summary: String,
    pub preview: String,
}

/// Inspect a list of SQL statements (or Redis/Valkey commands) and return warnings
/// for destructive operations:
/// - `UPDATE` without a `WHERE` clause
/// - `DELETE` without a `WHERE` clause
/// - `DROP` (TABLE / DATABASE / SCHEMA / VIEW / etc.)
/// - `TRUNCATE`
/// - Redis/Valkey `FLUSHDB` / `FLUSHALL`
pub fn detect_destructive_statements(
    statements: &[String],
    engine: DatabaseEngine,
) -> Vec<DestructiveWarning> {
    let mut warnings = Vec::new();

    for (idx, raw) in statements.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }

        if engine.query_language() == QueryLanguage::RedisCommand {
            for span in split_statements(trimmed, engine) {
                if let Some((kind, summary)) = check_redis_destructive(&span.sql) {
                    warnings.push(DestructiveWarning {
                        statement_index: idx,
                        kind,
                        summary,
                        preview: compact_preview(&span.sql),
                    });
                }
            }
            continue;
        }
        if engine.query_language() == QueryLanguage::MongoQuery {
            let lower = trimmed.to_ascii_lowercase();
            let warning = if lower.contains(".drop(")
                || lower.contains("\"drop\"")
                || lower.contains("\"dropdatabase\"")
            {
                Some((
                    DestructiveKind::Drop,
                    "MongoDB DROP permanently deletes a collection or database".to_string(),
                ))
            } else if lower.contains(".deletemany({})") || lower.contains(".deletemany( {} )") {
                Some((
                    DestructiveKind::DeleteWithoutWhere,
                    "MongoDB deleteMany({}) will delete every document in the collection"
                        .to_string(),
                ))
            } else if lower.contains(".updatemany({},") || lower.contains(".updatemany( {},") {
                Some((
                    DestructiveKind::UpdateWithoutWhere,
                    "MongoDB updateMany({}, ...) will modify every document in the collection"
                        .to_string(),
                ))
            } else {
                None
            };
            if let Some((kind, summary)) = warning {
                warnings.push(DestructiveWarning {
                    statement_index: idx,
                    kind,
                    summary,
                    preview: compact_preview(trimmed),
                });
            }
            continue;
        }

        let dialect = sqlparser_dialect(engine);
        match Parser::parse_sql(dialect.as_ref(), trimmed) {
            Ok(parsed) => {
                for stmt in &parsed {
                    if let Some((kind, summary)) = classify_ast_statement(stmt) {
                        warnings.push(DestructiveWarning {
                            statement_index: idx,
                            kind,
                            summary,
                            preview: compact_preview(trimmed),
                        });
                    }
                }
            }
            Err(_) => {
                if let Some((kind, summary)) = classify_fallback_tokens(trimmed, engine) {
                    warnings.push(DestructiveWarning {
                        statement_index: idx,
                        kind,
                        summary,
                        preview: compact_preview(trimmed),
                    });
                }
            }
        }
    }

    warnings
}

fn check_redis_destructive(cmd: &str) -> Option<(DestructiveKind, String)> {
    let first = cmd.split_whitespace().next()?.to_ascii_uppercase();
    match first.as_str() {
        "FLUSHDB" => Some((
            DestructiveKind::RedisFlush,
            "FLUSHDB deletes all keys in the current database".to_string(),
        )),
        "FLUSHALL" => Some((
            DestructiveKind::RedisFlush,
            "FLUSHALL deletes all keys across every database".to_string(),
        )),
        _ => None,
    }
}

fn classify_ast_statement(stmt: &Statement) -> Option<(DestructiveKind, String)> {
    match stmt {
        Statement::Update(upd) if upd.selection.is_none() => Some((
            DestructiveKind::UpdateWithoutWhere,
            "UPDATE without a WHERE clause modifies every row".to_string(),
        )),
        Statement::Delete(del) if del.selection.is_none() => Some((
            DestructiveKind::DeleteWithoutWhere,
            "DELETE without a WHERE clause removes every row".to_string(),
        )),
        Statement::Drop { object_type, .. } => Some((
            DestructiveKind::Drop,
            format!("DROP {object_type} permanently removes the object"),
        )),
        Statement::Truncate { .. } => Some((
            DestructiveKind::Truncate,
            "TRUNCATE removes all rows from the table".to_string(),
        )),
        _ => None,
    }
}

fn classify_fallback_tokens(
    sql: &str,
    engine: DatabaseEngine,
) -> Option<(DestructiveKind, String)> {
    let words: Vec<String> = tokenize(sql, engine)
        .into_iter()
        .filter(|t| matches!(t.kind, TokenKind::Keyword | TokenKind::Identifier))
        .map(|t| t.text(sql).to_ascii_uppercase())
        .collect();

    let first = words.first()?.as_str();
    match first {
        "DROP" => {
            let obj = words.get(1).map(String::as_str).unwrap_or("OBJECT");
            Some((
                DestructiveKind::Drop,
                format!("DROP {obj} permanently removes the object"),
            ))
        }
        "TRUNCATE" => Some((
            DestructiveKind::Truncate,
            "TRUNCATE removes all rows from the table".to_string(),
        )),
        "UPDATE" if !words.iter().any(|w| w == "WHERE") => Some((
            DestructiveKind::UpdateWithoutWhere,
            "UPDATE without a WHERE clause modifies every row".to_string(),
        )),
        "DELETE" if !words.iter().any(|w| w == "WHERE") => Some((
            DestructiveKind::DeleteWithoutWhere,
            "DELETE without a WHERE clause removes every row".to_string(),
        )),
        _ => None,
    }
}

fn compact_preview(sql: &str) -> String {
    let single_line: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX: usize = 96;
    if single_line.chars().count() <= MAX {
        single_line
    } else {
        let mut out: String = single_line.chars().take(MAX).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_unfiltered_update_and_delete() {
        let stmts = vec![
            "UPDATE users SET active = false".to_string(),
            "UPDATE users SET active = false WHERE id = 1".to_string(),
            "DELETE FROM sessions".to_string(),
            "DELETE FROM sessions WHERE expired = true".to_string(),
        ];
        let warnings = detect_destructive_statements(&stmts, DatabaseEngine::Postgres);
        assert_eq!(warnings.len(), 2);
        assert_eq!(warnings[0].statement_index, 0);
        assert_eq!(warnings[0].kind, DestructiveKind::UpdateWithoutWhere);
        assert_eq!(warnings[1].statement_index, 2);
        assert_eq!(warnings[1].kind, DestructiveKind::DeleteWithoutWhere);
    }

    #[test]
    fn detects_drop_truncate_and_redis_flush() {
        let sql_stmts = vec![
            "SELECT * FROM users".to_string(),
            "DROP TABLE users".to_string(),
            "TRUNCATE TABLE audit_log".to_string(),
        ];
        let warnings = detect_destructive_statements(&sql_stmts, DatabaseEngine::Postgres);
        assert_eq!(warnings.len(), 2);
        assert_eq!(warnings[0].kind, DestructiveKind::Drop);
        assert_eq!(warnings[1].kind, DestructiveKind::Truncate);

        let redis_stmts = vec!["GET foo\nFLUSHALL".to_string(), "FLUSHDB".to_string()];
        let r_warnings = detect_destructive_statements(&redis_stmts, DatabaseEngine::Redis);
        assert_eq!(r_warnings.len(), 2);
        assert_eq!(r_warnings[0].kind, DestructiveKind::RedisFlush);
        assert_eq!(r_warnings[1].kind, DestructiveKind::RedisFlush);
    }
}
