use std::time::Instant;

use clickhouse::query::BytesCursor;
use dbmng_database::{ColumnMeta, DbError, DbValue, QueryEvent};
use tokio::sync::mpsc;

/// Returns `true` for read/inspection queries that produce a tabular result set
/// and do not already specify an explicit `FORMAT ...` clause.
pub(crate) fn should_stream_rows(sql: &str) -> bool {
    let stripped = strip_sql_comments_and_literals(sql);
    let trimmed = stripped.trim().trim_end_matches(';');
    if has_format_clause(trimmed) {
        return false;
    }
    let first = trimmed
        .trim_start_matches(|c: char| c.is_whitespace() || c == '(')
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(
        first.as_str(),
        "SELECT" | "WITH" | "SHOW" | "DESCRIBE" | "DESC" | "EXPLAIN" | "EXISTS"
    )
}

/// Replace SQL comments (`--`, `/* */`), single-quoted strings, and quoted identifiers
/// with spaces so keyword classification never matches inside literals or comments.
fn strip_sql_comments_and_literals(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(' ');
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
        } else if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && quote == b'\'' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == quote {
                    if bytes.get(i + 1) == Some(&quote) {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(' ');
        } else {
            let ch = sql[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn has_format_clause(stripped: &str) -> bool {
    let bytes = stripped.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &stripped[start..i];
            if word.eq_ignore_ascii_case("FORMAT") {
                // Skip whitespace to distinguish `format(...)` function calls from `FORMAT <name>`.
                let mut j = i;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if bytes.get(j) != Some(&b'(') {
                    return true;
                }
            }
        } else {
            i += 1;
        }
    }
    false
}

/// Convert a JSON value emitted by ClickHouse's `JSONCompactEachRowWithNamesAndTypes`
/// format into a typed `DbValue` using the column's native ClickHouse type string.
pub(crate) fn decode_ch_value(val: serde_json::Value, ch_type: &str) -> DbValue {
    match val {
        serde_json::Value::Null => DbValue::Null,
        serde_json::Value::Bool(b) => DbValue::Bool(b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                DbValue::Int64(i)
            } else if let Some(u) = n.as_u64() {
                DbValue::UInt64(u)
            } else if let Some(f) = n.as_f64() {
                DbValue::Float64(f)
            } else {
                DbValue::Text(n.to_string())
            }
        }
        serde_json::Value::String(s) => {
            let lower = ch_type.to_ascii_lowercase();
            if lower.starts_with("aggregatefunction(") {
                return DbValue::Bytes(s.into_bytes());
            }
            if lower.contains("bool") {
                if s == "true" || s == "1" {
                    return DbValue::Bool(true);
                } else if s == "false" || s == "0" {
                    return DbValue::Bool(false);
                }
            }
            if lower.contains("uint64")
                && let Ok(u) = s.parse::<u64>()
            {
                return DbValue::UInt64(u);
            }
            if (lower.contains("int64")
                || lower.contains("int32")
                || lower.contains("int16")
                || lower.contains("int8"))
                && !lower.contains("uint64")
                && let Ok(i) = s.parse::<i64>()
            {
                return DbValue::Int64(i);
            }
            DbValue::Text(s)
        }
        other => DbValue::Json(other),
    }
}

/// Stream a `JSONCompactEachRowWithNamesAndTypes` `BytesCursor` incrementally,
/// emitting `QueryEvent::Columns` and bounded `QueryEvent::RowsBatch` frames with
/// backpressure and `max_rows` enforcement.
pub(crate) async fn stream_compact_rows(
    mut cursor: BytesCursor,
    batch_size: usize,
    max_rows: Option<usize>,
    started: Instant,
    tx: &mpsc::Sender<QueryEvent>,
) {
    let mut parser = CompactLineParser::new();
    let mut col_types: Vec<String> = Vec::new();
    let mut batch: Vec<Vec<DbValue>> = Vec::with_capacity(batch_size.min(1024));
    let mut total_rows = 0usize;
    let mut line_buf: Vec<u8> = Vec::with_capacity(8192);

    loop {
        match cursor.next().await {
            Ok(Some(chunk)) => {
                line_buf.extend_from_slice(&chunk);
                let mut start = 0usize;

                while let Some(rel_nl) = line_buf[start..].iter().position(|&b| b == b'\n') {
                    let line = &line_buf[start..start + rel_nl];
                    start += rel_nl + 1;

                    if let Err(err) = handle_line(
                        line,
                        &mut parser,
                        &mut col_types,
                        &mut batch,
                        &mut total_rows,
                        batch_size,
                        max_rows,
                        tx,
                    )
                    .await
                    {
                        match err {
                            LineControl::StopConsumerClosed => return,
                            LineControl::ReachedMaxRows => {
                                flush_and_complete(&mut batch, total_rows, started, tx).await;
                                return;
                            }
                            LineControl::ParseError(msg) => {
                                let _ = tx
                                    .send(QueryEvent::Error(DbError::query_message(msg)))
                                    .await;
                                return;
                            }
                        }
                    }
                }

                if start > 0 {
                    line_buf.drain(..start);
                }
            }
            Ok(None) => break,
            Err(err) => {
                let _ = tx.send(QueryEvent::Error(crate::map_ch_error(err))).await;
                return;
            }
        }
    }

    // Handle a final line without a trailing newline, if any.
    if !line_buf.is_empty()
        && let Err(err) = handle_line(
            &line_buf,
            &mut parser,
            &mut col_types,
            &mut batch,
            &mut total_rows,
            batch_size,
            max_rows,
            tx,
        )
        .await
        {
            match err {
                LineControl::StopConsumerClosed => return,
                LineControl::ReachedMaxRows => {}
                LineControl::ParseError(msg) => {
                    let _ = tx
                        .send(QueryEvent::Error(DbError::query_message(msg)))
                        .await;
                    return;
                }
            }
        }

    flush_and_complete(&mut batch, total_rows, started, tx).await;
}

async fn flush_and_complete(
    batch: &mut Vec<Vec<DbValue>>,
    total_rows: usize,
    started: Instant,
    tx: &mpsc::Sender<QueryEvent>,
) {
    if !batch.is_empty() {
        let to_send = std::mem::take(batch);
        if tx.send(QueryEvent::RowsBatch(to_send)).await.is_err() {
            return;
        }
    }
    let _ = tx
        .send(QueryEvent::Complete {
            rows_affected: None,
            total_rows_streamed: total_rows,
            duration_ms: started.elapsed().as_millis() as u64,
        })
        .await;
}

enum LineControl {
    StopConsumerClosed,
    ReachedMaxRows,
    ParseError(String),
}

enum ParserStage {
    ExpectNames,
    ExpectTypes(Vec<String>),
    Rows,
}

struct CompactLineParser {
    stage: ParserStage,
}

impl CompactLineParser {
    fn new() -> Self {
        Self {
            stage: ParserStage::ExpectNames,
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_line(
    raw: &[u8],
    parser: &mut CompactLineParser,
    col_types: &mut Vec<String>,
    batch: &mut Vec<Vec<DbValue>>,
    total_rows: &mut usize,
    batch_size: usize,
    max_rows: Option<usize>,
    tx: &mpsc::Sender<QueryEvent>,
) -> Result<(), LineControl> {
    let trimmed = trim_ascii_whitespace(raw);
    if trimmed.is_empty() {
        return Ok(());
    }

    match &mut parser.stage {
        ParserStage::ExpectNames => {
            let names: Vec<String> = serde_json::from_slice(trimmed).map_err(|e| {
                LineControl::ParseError(format!("Failed to parse ClickHouse column names: {e}"))
            })?;
            parser.stage = ParserStage::ExpectTypes(names);
            Ok(())
        }
        ParserStage::ExpectTypes(names) => {
            let types: Vec<String> = serde_json::from_slice(trimmed).map_err(|e| {
                LineControl::ParseError(format!("Failed to parse ClickHouse column types: {e}"))
            })?;
            let cols: Vec<ColumnMeta> = names
                .iter()
                .enumerate()
                .map(|(ix, name)| {
                    let native_type = types.get(ix).cloned().unwrap_or_default();
                    let nullable = Some(native_type.starts_with("Nullable("));
                    ColumnMeta {
                        name: name.clone(),
                        native_type,
                        nullable,
                        ordinal: ix,
                    }
                })
                .collect();
            *col_types = types;
            parser.stage = ParserStage::Rows;
            if tx.send(QueryEvent::Columns(cols)).await.is_err() {
                return Err(LineControl::StopConsumerClosed);
            }
            Ok(())
        }
        ParserStage::Rows => {
            if let Some(limit) = max_rows
                && *total_rows >= limit
            {
                return Err(LineControl::ReachedMaxRows);
            }

            let raw_row = parse_ch_json_row(trimmed).map_err(|e| {
                LineControl::ParseError(format!("Failed to parse ClickHouse row: {e}"))
            })?;
            let row: Vec<DbValue> = raw_row
                .into_iter()
                .enumerate()
                .map(|(i, v)| {
                    let ty = col_types.get(i).map(String::as_str).unwrap_or("");
                    decode_ch_value(v, ty)
                })
                .collect();

            batch.push(row);
            *total_rows += 1;

            if batch.len() >= batch_size {
                let to_send = std::mem::replace(batch, Vec::with_capacity(batch_size.min(1024)));
                if tx.send(QueryEvent::RowsBatch(to_send)).await.is_err() {
                    return Err(LineControl::StopConsumerClosed);
                }
            }

            if let Some(limit) = max_rows
                && *total_rows >= limit
            {
                return Err(LineControl::ReachedMaxRows);
            }
            Ok(())
        }
    }
}

fn trim_ascii_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = bytes.split_last() {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

/// Parse a ClickHouse `JSONCompactEachRow` row, falling back to lossy UTF-8 and
/// lone-surrogate replacement if ClickHouse emitted binary/non-UTF-8 `String` bytes.
fn parse_ch_json_row(trimmed: &[u8]) -> Result<Vec<serde_json::Value>, serde_json::Error> {
    match serde_json::from_slice(trimmed) {
        Ok(row) => Ok(row),
        Err(_) => {
            let lossy = String::from_utf8_lossy(trimmed);
            let sanitized = sanitize_json_unicode(&lossy);
            serde_json::from_str(&sanitized)
        }
    }
}

fn sanitize_json_unicode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut in_string = false;

    while i < bytes.len() {
        let ch = input[i..].chars().next().unwrap();
        if !in_string {
            if ch == '"' {
                in_string = true;
            }
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }

        if ch == '"' {
            in_string = false;
            out.push('"');
            i += 1;
            continue;
        }

        if ch == '\\' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'u'
                && let Some(code) = parse_hex4(bytes.get(i + 2..i + 6)) {
                    if (0xD800..=0xDBFF).contains(&code) {
                        // High surrogate: keep only if immediately followed by a low surrogate.
                        if bytes.get(i + 6..i + 8) == Some(b"\\u")
                            && parse_hex4(bytes.get(i + 8..i + 12))
                                .is_some_and(|low| (0xDC00..=0xDFFF).contains(&low))
                        {
                            out.push_str(&input[i..i + 12]);
                            i += 12;
                        } else {
                            out.push_str("\\uFFFD");
                            i += 6;
                        }
                        continue;
                    } else if (0xDC00..=0xDFFF).contains(&code) {
                        // Unpaired low surrogate.
                        out.push_str("\\uFFFD");
                        i += 6;
                        continue;
                    }
                }
            // Copy escaped pair (`\\`, `\"`, `\n`, `\uXXXX`, etc.) verbatim so `\\uD800` isn't rewritten.
            if let Some(next_ch) = input[i + 1..].chars().next() {
                out.push('\\');
                out.push(next_ch);
                i += 1 + next_ch.len_utf8();
            } else {
                out.push('\\');
                i += 1;
            }
            continue;
        }

        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn parse_hex4(slice: Option<&[u8]>) -> Option<u16> {
    let s = slice?;
    if s.len() != 4 {
        return None;
    }
    let hex = std::str::from_utf8(s).ok()?;
    u16::from_str_radix(hex, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_row_producing_queries() {
        assert!(should_stream_rows("SELECT 1;"));
        assert!(should_stream_rows("  with t as (select 1) select * from t"));
        assert!(should_stream_rows("SHOW TABLES"));
        assert!(!should_stream_rows("SELECT 1 FORMAT TabSeparated"));
        assert!(!should_stream_rows("INSERT INTO t VALUES (1)"));
        assert!(!should_stream_rows("CREATE TABLE t (id UInt64) ENGINE = Memory"));

        // Leading comments and parenthesized SELECT.
        assert!(should_stream_rows("-- leading comment\n/* block */ (SELECT 1)"));
        assert!(should_stream_rows("/* FORMAT CSV */ SELECT 1"));

        // " format " inside a string literal or comment must not suppress streaming.
        assert!(should_stream_rows("SELECT 'a format b' AS msg FROM t"));
        assert!(should_stream_rows("SELECT format('{0}', x) FROM t"));

        // Real FORMAT clause after newline must still disable compact streaming.
        assert!(!should_stream_rows("SELECT 1\nFORMAT JSONEachRow"));
    }

    #[test]
    fn decodes_clickhouse_json_values() {
        assert_eq!(
            decode_ch_value(serde_json::json!("42"), "Int64"),
            DbValue::Int64(42)
        );
        assert_eq!(
            decode_ch_value(serde_json::json!("18446744073709551615"), "UInt64"),
            DbValue::UInt64(u64::MAX)
        );
        assert_eq!(
            decode_ch_value(serde_json::json!("alice"), "String"),
            DbValue::Text("alice".into())
        );
        assert_eq!(
            decode_ch_value(serde_json::Value::Null, "Nullable(String)"),
            DbValue::Null
        );
        assert_eq!(
            decode_ch_value(
                serde_json::json!("\u{0001}\u{0000}abc"),
                "AggregateFunction(quantile(0.95), Nullable(Float64))"
            ),
            DbValue::Bytes(vec![0x01, 0x00, b'a', b'b', b'c'])
        );
    }

    #[test]
    fn parses_clickhouse_rows_with_invalid_unicode_or_lone_surrogates() {
        // Lone high and low surrogates become U+FFFD while valid pairs & escaped \\u stay intact.
        let row = br#"["bad\uD83Dmid\uDC00", "ok\uD83D\uDE00", "\\uD83D"]"#;
        let parsed = parse_ch_json_row(row).unwrap();
        assert_eq!(parsed[0], serde_json::json!("bad\u{FFFD}mid\u{FFFD}"));
        assert_eq!(parsed[1], serde_json::json!("ok😀"));
        assert_eq!(parsed[2], serde_json::json!("\\uD83D"));

        // Raw invalid UTF-8 bytes inside JSON String column.
        let raw_bytes = b"[\"hello\xffworld\"]";
        let parsed_bytes = parse_ch_json_row(raw_bytes).unwrap();
        assert_eq!(parsed_bytes[0], serde_json::json!("hello\u{FFFD}world"));
    }
}
