use std::ops::Range;

use dbmng_database::{DatabaseEngine, QueryLanguage};

use crate::lexer::{tokenize, TokenKind};

/// A single SQL statement's byte range and trimmed text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementSpan {
    pub range: Range<usize>,
    pub sql: String,
}

/// Result of incremental statement extraction from a streaming buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncrementalSplit {
    /// Complete statements ready to execute.
    pub statements: Vec<StatementSpan>,
    /// Number of leading bytes in the input buffer that have been fully consumed
    /// (including terminating delimiters) and can be drained.
    pub consumed_bytes: usize,
}

/// Split a script into individual statements/commands using the engine's query language.
/// For SQL engines, splits on `;` while respecting strings, comments, and dollar-quoted blocks.
/// For Redis/Valkey command engines, splits newline-delimited commands skipping blank/comment lines.
pub fn split_statements(sql: &str, engine: DatabaseEngine) -> Vec<StatementSpan> {
    extract_complete_statements(sql, engine, true).statements
}

/// Extract only statements that are lexically complete from `input`.
///
/// For SQL engines, a statement is only complete when terminated by a top-level
/// `TokenKind::Semicolon` outside strings, dollar-quoted blocks, quoted identifiers,
/// and comments — unless `eof` is `true`, in which case any trailing statement is flushed.
///
/// For newline-delimited command engines (e.g. Redis/Valkey), only lines ending
/// with `\n` are emitted until `eof` is `true`.
pub fn extract_complete_statements(
    sql: &str,
    engine: DatabaseEngine,
    eof: bool,
) -> IncrementalSplit {
    if engine.query_language() == QueryLanguage::RedisCommand {
        return extract_complete_line_commands(sql, eof);
    }

    let tokens = tokenize(sql, engine);
    let mut statements = Vec::new();
    let mut stmt_start: Option<usize> = None;
    let mut stmt_end: usize = 0;
    let mut consumed_bytes: usize = 0;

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
                consumed_bytes = tok.range.end;
            }
            _ => {
                if stmt_start.is_none() {
                    stmt_start = Some(tok.range.start);
                }
                stmt_end = tok.range.end;
            }
        }
    }

    if eof {
        if let Some(start) = stmt_start {
            let slice = sql[start..stmt_end].trim();
            if !slice.is_empty() {
                statements.push(StatementSpan {
                    range: start..stmt_end,
                    sql: slice.to_string(),
                });
            }
        }
        consumed_bytes = sql.len();
    }

    IncrementalSplit {
        statements,
        consumed_bytes,
    }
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
fn extract_complete_line_commands(input: &str, eof: bool) -> IncrementalSplit {
    let mut statements = Vec::new();
    let mut offset = 0usize;
    let mut consumed_bytes = 0usize;
    for raw_line in input.split_inclusive('\n') {
        let ends_with_nl = raw_line.ends_with('\n');
        if !ends_with_nl && !eof {
            break;
        }
        let line_no_nl = raw_line.trim_end_matches(['\r', '\n']);
        let leading_ws = line_no_nl.len() - line_no_nl.trim_start().len();
        let trimmed = line_no_nl.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with("--") {
            let start = offset + leading_ws;
            let end = start + trimmed.len();
            statements.push(StatementSpan {
                range: start..end,
                sql: trimmed.to_string(),
            });
        }
        offset += raw_line.len();
        consumed_bytes = offset;
    }
    IncrementalSplit {
        statements,
        consumed_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_split_holds_unclosed_multiline_string_with_semicolon() {
        let mut buf = String::from("INSERT INTO t VALUES ('first;\n");
        let first = extract_complete_statements(&buf, DatabaseEngine::Sqlite, false);
        assert!(first.statements.is_empty());
        assert_eq!(first.consumed_bytes, 0);

        buf.push_str("second');\n");
        let second = extract_complete_statements(&buf, DatabaseEngine::Sqlite, false);
        assert_eq!(second.statements.len(), 1);
        assert_eq!(
            second.statements[0].sql,
            "INSERT INTO t VALUES ('first;\nsecond')"
        );
        buf.drain(..second.consumed_bytes);
        assert_eq!(buf, "\n");
    }

    #[test]
    fn incremental_split_holds_unclosed_block_comment_and_dollar_quote() {
        let comment = "/* semicolons;\n";
        let r1 = extract_complete_statements(comment, DatabaseEngine::Postgres, false);
        assert!(r1.statements.is_empty());
        assert_eq!(r1.consumed_bytes, 0);

        let dollar = "CREATE FUNCTION f() RETURNS int AS $$\nSELECT 1;\n";
        let r2 = extract_complete_statements(dollar, DatabaseEngine::Postgres, false);
        assert!(r2.statements.is_empty());
        assert_eq!(r2.consumed_bytes, 0);

        let dollar_done = format!("{dollar}$$ LANGUAGE SQL;\n");
        let r3 = extract_complete_statements(&dollar_done, DatabaseEngine::Postgres, false);
        assert_eq!(r3.statements.len(), 1);
        assert!(r3.statements[0].sql.contains("SELECT 1;"));
    }

    #[test]
    fn incremental_split_flushes_trailing_statement_only_at_eof() {
        let input = "SELECT 1; -- trailing comment;\nSELECT 2";
        let mid = extract_complete_statements(input, DatabaseEngine::Sqlite, false);
        assert_eq!(mid.statements.len(), 1);
        assert_eq!(mid.statements[0].sql, "SELECT 1");

        let rest = &input[mid.consumed_bytes..];
        let end = extract_complete_statements(rest, DatabaseEngine::Sqlite, true);
        assert_eq!(end.statements.len(), 1);
        assert_eq!(end.statements[0].sql, "SELECT 2");
        assert_eq!(end.consumed_bytes, rest.len());
    }

    #[test]
    fn incremental_split_redis_waits_for_newline_until_eof() {
        let input = "GET a\nSET b 1";
        let mid = extract_complete_statements(input, DatabaseEngine::Redis, false);
        assert_eq!(mid.statements.len(), 1);
        assert_eq!(mid.statements[0].sql, "GET a");

        let rest = &input[mid.consumed_bytes..];
        let end = extract_complete_statements(rest, DatabaseEngine::Redis, true);
        assert_eq!(end.statements.len(), 1);
        assert_eq!(end.statements[0].sql, "SET b 1");
    }
}
