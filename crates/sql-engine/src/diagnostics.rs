use std::ops::Range;

use dbmng_database::{DatabaseEngine, QueryLanguage};
use serde::{Deserialize, Serialize};
use sqlparser::parser::Parser;

use crate::dialect::sqlparser_dialect;
use crate::lexer::{tokenize, TokenKind};
use crate::statements::split_statements;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiagnosticSeverity {
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlDiagnostic {
    pub range: Range<usize>,
    pub line: usize,
    pub column: usize,
    pub severity: DiagnosticSeverity,
    pub message: String,
}

/// Run dialect-aware syntax diagnostics over all statements in `sql`.
///
/// Diagnostics are advisory only — parser failures never block query execution.
pub fn diagnose(sql: &str, engine: DatabaseEngine) -> Vec<SqlDiagnostic> {
    if engine.query_language() != QueryLanguage::Sql {
        return Vec::new();
    }
    let dialect = sqlparser_dialect(engine);
    let statements = split_statements(sql, engine);
    let mut diagnostics = Vec::new();

    for stmt in statements {
        if let Err(err) = Parser::parse_sql(dialect.as_ref(), &stmt.sql) {
            let raw = err.to_string();
            let (clean_msg, loc) = parse_error_location(&raw);
            let diag_range = narrow_diagnostic_range(
                sql,
                &stmt.sql,
                stmt.range,
                clean_msg,
                loc,
                engine,
            );
            let (line, column) = offset_to_line_col(sql, diag_range.start);
            diagnostics.push(SqlDiagnostic {
                range: diag_range,
                line,
                column,
                severity: DiagnosticSeverity::Error,
                message: clean_msg.to_string(),
            });
        }
    }

    diagnostics
}

fn parse_error_location(raw: &str) -> (&str, Option<(usize, usize)>) {
    let stripped = raw.strip_prefix("sql parser error: ").unwrap_or(raw);
    if let Some((msg, loc)) = stripped.rsplit_once(" at Line: ")
        && let Some((line_str, col_str)) = loc.split_once(", Column: ")
        && let (Ok(line), Ok(col)) = (
            line_str.trim().parse::<usize>(),
            col_str.trim().parse::<usize>(),
        )
        && line > 0
        && col > 0
    {
        return (msg, Some((line, col)));
    }
    (stripped, None)
}

fn narrow_diagnostic_range(
    full_sql: &str,
    stmt_sql: &str,
    stmt_range: Range<usize>,
    clean_msg: &str,
    loc: Option<(usize, usize)>,
    engine: DatabaseEngine,
) -> Range<usize> {
    let tokens: Vec<_> = tokenize(stmt_sql, engine)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace))
        .collect();
    if tokens.is_empty() {
        return stmt_range;
    }

    let picked = if let Some((rel_line, rel_col)) = loc {
        let rel_off = line_col_to_offset(stmt_sql, rel_line, rel_col);
        tokens
            .iter()
            .find(|t| t.range.start <= rel_off && rel_off < t.range.end)
            .or_else(|| tokens.iter().find(|t| t.range.start >= rel_off))
            .or_else(|| tokens.last())
    } else if clean_msg.contains("EOF") {
        tokens.last()
    } else {
        tokens.first()
    };

    match picked {
        Some(tok) => {
            let start = stmt_range.start.saturating_add(tok.range.start).min(full_sql.len());
            let end = stmt_range
                .start
                .saturating_add(tok.range.end)
                .min(full_sql.len())
                .max(start);
            start..end
        }
        None => stmt_range,
    }
}

fn line_col_to_offset(text: &str, target_line: usize, target_col: usize) -> usize {
    let mut line = 1usize;
    let mut col = 1usize;
    for (idx, ch) in text.char_indices() {
        if line == target_line && col == target_col {
            return idx;
        }
        if ch == '\n' {
            if line == target_line {
                return idx;
            }
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    text.len()
}

fn offset_to_line_col(text: &str, offset: usize) -> (usize, usize) {
    let mut line = 1;
    let mut col = 1;
    for (idx, ch) in text.char_indices() {
        if idx >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrows_single_word_error_on_second_line() {
        let sql = "SELECT 1 AS hello;\nBEPIS";
        let diags = diagnose(sql, DatabaseEngine::Postgres);
        assert_eq!(diags.len(), 1);
        let d = &diags[0];
        assert_eq!(d.line, 2);
        assert_eq!(d.column, 1);
        assert_eq!(&sql[d.range.clone()], "BEPIS");
        assert!(!d.message.contains("at Line:"));
    }

    #[test]
    fn narrows_multiline_statement_error_to_offending_line() {
        let sql = "SELECT *\nFROM users\nWHERE = 1";
        let diags = diagnose(sql, DatabaseEngine::Postgres);
        assert_eq!(diags.len(), 1);
        let d = &diags[0];
        assert_eq!(d.line, 3);
        assert!(!d.message.contains("at Line:"));
        assert_eq!(&sql[d.range.clone()], "=");
    }

    #[test]
    fn highlights_last_token_on_unexpected_eof() {
        let sql = "SELECT 1 FROM";
        let diags = diagnose(sql, DatabaseEngine::Postgres);
        assert_eq!(diags.len(), 1);
        let d = &diags[0];
        assert_eq!(d.line, 1);
        assert!(!d.range.is_empty());
        assert_eq!(&sql[d.range.clone()], "FROM");
    }
}
