use std::ops::Range;

use dbmng_database::{DatabaseEngine, QueryLanguage};
use serde::{Deserialize, Serialize};
use sqlparser::parser::Parser;

use crate::dialect::sqlparser_dialect;
use crate::statements::split_statements;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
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
            let (line, column) = offset_to_line_col(sql, stmt.range.start);
            diagnostics.push(SqlDiagnostic {
                range: stmt.range,
                line,
                column,
                severity: DiagnosticSeverity::Error,
                message: err.to_string(),
            });
        }
    }

    diagnostics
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
