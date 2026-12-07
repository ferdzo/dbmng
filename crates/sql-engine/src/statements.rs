use std::ops::Range;

use dbmng_database::{DatabaseEngine, QueryLanguage};

use crate::lexer::{tokenize, TokenKind};

/// A single SQL statement's byte range and trimmed text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementSpan {
    pub range: Range<usize>,
    pub sql: String,
}

/// Split a script into individual statements/commands using the engine's query language.
/// For SQL engines, splits on `;` while respecting strings, comments, and dollar-quoted blocks.
/// For Redis/Valkey command engines, splits newline-delimited commands skipping blank/comment lines.
pub fn split_statements(sql: &str, engine: DatabaseEngine) -> Vec<StatementSpan> {
    if engine.query_language() == QueryLanguage::RedisCommand {
        return split_line_commands(sql);
    }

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

/// Split newline-delimited commands (e.g. Redis / Valkey CLI), skipping blank lines
/// and `#` / `--` comment lines while preserving exact byte offsets.
fn split_line_commands(input: &str) -> Vec<StatementSpan> {
    let mut spans = Vec::new();
    let mut offset = 0usize;
    for raw_line in input.split_inclusive('\n') {
        let line_no_nl = raw_line.trim_end_matches(['\r', '\n']);
        let leading_ws = line_no_nl.len() - line_no_nl.trim_start().len();
        let trimmed = line_no_nl.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with("--") {
            let start = offset + leading_ws;
            let end = start + trimmed.len();
            spans.push(StatementSpan {
                range: start..end,
                sql: trimmed.to_string(),
            });
        }
        offset += raw_line.len();
    }
    spans
}
