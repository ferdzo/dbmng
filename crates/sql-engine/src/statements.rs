use std::ops::Range;

use dbmng_database::DatabaseEngine;

use crate::lexer::{tokenize, TokenKind};

/// A single SQL statement's byte range and trimmed text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementSpan {
    pub range: Range<usize>,
    pub sql: String,
}

/// Split a SQL script into individual statements while respecting strings, comments,
/// quoted identifiers, and PostgreSQL dollar-quoted blocks.
pub fn split_statements(sql: &str, engine: DatabaseEngine) -> Vec<StatementSpan> {
    let tokens = tokenize(sql, engine);
    let mut statements = Vec::new();
    let mut stmt_start: Option<usize> = None;
    let mut stmt_end: usize = 0;

    for tok in &tokens {
        match tok.kind {
            TokenKind::Whitespace | TokenKind::Comment => continue,
            TokenKind::Semicolon => {
                if let Some(start) = stmt_start.take() {
                    let slice = sql[start..stmt_end].trim();
                    if !slice.is_empty() {
                        statements.push(StatementSpan {
                            range: start..stmt_end,
                            sql: slice.to_string(),
                        });
                    }
                }
            }
            _ => {
                if stmt_start.is_none() {
                    stmt_start = Some(tok.range.start);
                }
                stmt_end = tok.range.end;
            }
        }
    }

    if let Some(start) = stmt_start {
        let slice = sql[start..stmt_end].trim();
        if !slice.is_empty() {
            statements.push(StatementSpan {
                range: start..stmt_end,
                sql: slice.to_string(),
            });
        }
    }

    statements
}

/// Return the SQL statement at or immediately before `cursor_offset` (in bytes).
pub fn statement_at_cursor(
    sql: &str,
    cursor_offset: usize,
    engine: DatabaseEngine,
) -> Option<StatementSpan> {
    let statements = split_statements(sql, engine);
    if statements.is_empty() {
        return None;
    }

    let clamped = cursor_offset.min(sql.len());

    // 1. Exact containment (including end of statement)
    if let Some(stmt) = statements
        .iter()
        .find(|s| clamped >= s.range.start && clamped <= s.range.end)
    {
        return Some(stmt.clone());
    }

    // 2. Immediately after a statement (e.g., cursor right after `;` or trailing whitespace)
    if let Some(stmt) = statements
        .iter()
        .rev()
        .find(|s| s.range.end <= clamped)
    {
        return Some(stmt.clone());
    }

    // 3. Cursor before the first statement -> select the first statement
    statements.into_iter().next()
}
