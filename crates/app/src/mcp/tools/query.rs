use dbmng_core::{ExecutionEvent, ExecutionOptions};
use dbmng_database::{ColumnMeta, DbValue, QueryEvent, QueryOptions};
use serde_json::{Map, Value, json};

use super::context::{InFlightRequest, McpContext};
use super::session::{is_stale_db_error, is_stale_session_error};

const MAX_CELL_BYTES: usize = 4096;
const HARD_MAX_ROWS: usize = 1000;

impl McpContext {
    pub(super) async fn tool_query(
        &self,
        args: &Value,
        request: &InFlightRequest,
    ) -> Result<String, String> {
        let conn = required_str(args, "connection")?;
        let query = args
            .get("query")
            .or_else(|| args.get("sql"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Missing required parameter 'query'".to_string())?;
        let database = args
            .get("database")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let max_rows = parse_max_rows(args, self.config.default_max_rows)?;

        let mut last_err = String::new();
        for attempt in 0..2 {
            if request.is_cancelled() {
                return Err("Query cancelled".to_string());
            }

            let sess = self.get_or_open_session(conn, database).await?;
            let opts = ExecutionOptions {
                query: QueryOptions {
                    max_rows: Some(max_rows + 1),
                    ..QueryOptions::default()
                },
                read_only: !self.config.allow_write,
            };

            let mut stream = match self
                .core
                .execute_sql_with_options(sess.id, query, opts)
                .await
            {
                Ok(stream) => stream,
                Err(e) if attempt == 0 && is_stale_session_error(&e) => {
                    self.evict_session(&sess.cache_key, sess.id).await;
                    last_err = e.to_string();
                    continue;
                }
                Err(e) => return Err(e.to_string()),
            };
            let exec_id = stream.execution_id;
            request.set_execution_id(exec_id);

            if request.is_cancelled() {
                let _ = self.core.cancel(exec_id).await;
                return Err("Query cancelled".to_string());
            }

            let mut statements: Vec<StatementResult> = Vec::new();
            let mut total_duration_ms = 0u64;
            let mut total_rows = 0usize;
            let mut retry_stale = false;

            loop {
                let next_ev = tokio::select! {
                    biased;
                    _ = request.cancelled() => {
                        let _ = self.core.cancel(exec_id).await;
                        return Err("Query cancelled".to_string());
                    }
                    ev = stream.events.recv() => ev,
                };

                let Some(ev) = next_ev else {
                    break;
                };

                match ev {
                    ExecutionEvent::StatementStarted { index, .. } => {
                        statements.push(StatementResult::new(index));
                    }
                    ExecutionEvent::Query(QueryEvent::Columns(cols)) => {
                        if statements.is_empty() {
                            statements.push(StatementResult::new(0));
                        }
                        if let Some(cur) = statements.last_mut() {
                            cur.columns = cols;
                        }
                    }
                    ExecutionEvent::Query(QueryEvent::RowsBatch(batch)) => {
                        if statements.is_empty() {
                            statements.push(StatementResult::new(0));
                        }
                        if let Some(cur) = statements.last_mut() {
                            for row in batch {
                                if cur.rows.len() < max_rows && total_rows < max_rows {
                                    cur.rows.push(row_to_bounded_json(&cur.columns, &row));
                                    total_rows += 1;
                                } else {
                                    cur.truncated = true;
                                }
                            }
                        }
                    }
                    ExecutionEvent::Query(QueryEvent::Error(err)) => {
                        if is_stale_db_error(&err) {
                            self.evict_session(&sess.cache_key, sess.id).await;
                            let has_output = statements.iter().any(|s| {
                                !s.rows.is_empty() || s.rows_affected.is_some() || s.duration_ms > 0
                            });
                            if attempt == 0
                                && !has_output
                                && !self.config.allow_write
                                && !request.is_cancelled()
                            {
                                last_err = err.to_string();
                                retry_stale = true;
                                break;
                            }
                        }
                        return Err(err.to_string());
                    }
                    ExecutionEvent::StatementFinished {
                        duration_ms: d,
                        rows_affected: aff,
                        ..
                    } => {
                        total_duration_ms += d;
                        if let Some(cur) = statements.last_mut() {
                            cur.duration_ms = d;
                            if aff.is_some() {
                                cur.rows_affected = aff;
                            }
                        }
                    }
                    _ => {}
                }
            }

            if retry_stale {
                drop(stream);
                continue;
            }

            let payload = match statements.len() {
                0 => json!({
                    "columns": [],
                    "row_count": 0,
                    "truncated": false,
                    "rows_affected": null,
                    "duration_ms": total_duration_ms,
                    "rows": [],
                }),
                1 => statements[0].to_json(false),
                count => json!({
                    "statement_count": count,
                    "duration_ms": total_duration_ms,
                    "results": statements.iter().map(|s| s.to_json(true)).collect::<Vec<_>>(),
                }),
            };

            return serde_json::to_string_pretty(&payload).map_err(|e| e.to_string());
        }

        Err(last_err)
    }
}

struct StatementResult {
    index: usize,
    columns: Vec<ColumnMeta>,
    rows: Vec<Value>,
    truncated: bool,
    rows_affected: Option<u64>,
    duration_ms: u64,
}

impl StatementResult {
    fn new(index: usize) -> Self {
        Self {
            index,
            columns: Vec::new(),
            rows: Vec::new(),
            truncated: false,
            rows_affected: None,
            duration_ms: 0,
        }
    }

    fn to_json(&self, include_index: bool) -> Value {
        let col_names: Vec<&str> = self.columns.iter().map(|c| c.name.as_str()).collect();
        if include_index {
            json!({
                "index": self.index,
                "columns": col_names,
                "row_count": self.rows.len(),
                "truncated": self.truncated,
                "rows_affected": self.rows_affected,
                "duration_ms": self.duration_ms,
                "rows": self.rows,
            })
        } else {
            json!({
                "columns": col_names,
                "row_count": self.rows.len(),
                "truncated": self.truncated,
                "rows_affected": self.rows_affected,
                "duration_ms": self.duration_ms,
                "rows": self.rows,
            })
        }
    }
}

fn parse_max_rows(args: &Value, default_max_rows: usize) -> Result<usize, String> {
    match args.get("max_rows") {
        None | Some(Value::Null) => Ok(default_max_rows),
        Some(v) => match v.as_u64() {
            Some(n) if (1..=HARD_MAX_ROWS as u64).contains(&n) => Ok(n as usize),
            Some(n) if n > HARD_MAX_ROWS as u64 => Err(format!(
                "Invalid 'max_rows': must be an integer between 1 and {HARD_MAX_ROWS} (got {n})"
            )),
            _ => Err(format!(
                "Invalid 'max_rows': must be a positive integer between 1 and {HARD_MAX_ROWS}"
            )),
        },
    }
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing required string argument '{key}'"))
}

fn bounded_db_value(val: &DbValue) -> Value {
    match val {
        DbValue::Null => Value::Null,
        DbValue::Bool(b) => Value::Bool(*b),
        DbValue::Int16(i) => Value::from(*i),
        DbValue::Int32(i) => Value::from(*i),
        DbValue::Int64(i) => Value::from(*i),
        DbValue::UInt64(u) => Value::from(*u),
        DbValue::Float32(f) => serde_json::Number::from_f64(*f as f64)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(f.to_string())),
        DbValue::Float64(f) => serde_json::Number::from_f64(*f)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(f.to_string())),
        other => {
            let s = other.to_display_string();
            if s.len() > MAX_CELL_BYTES {
                let mut end = MAX_CELL_BYTES;
                while !s.is_char_boundary(end) {
                    end -= 1;
                }
                Value::String(format!(
                    "{}… [truncated {} bytes]",
                    &s[..end],
                    s.len() - end
                ))
            } else {
                Value::String(s)
            }
        }
    }
}

fn row_to_bounded_json(columns: &[ColumnMeta], row: &[DbValue]) -> Value {
    let mut map = Map::with_capacity(columns.len());
    for (idx, col) in columns.iter().enumerate() {
        let val = row.get(idx).map(bounded_db_value).unwrap_or(Value::Null);
        map.insert(col.name.clone(), val);
    }
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dbmng_core::DbmngCore;

    use super::*;
    use crate::mcp::McpConfig;

    fn new_ctx(cfg: McpConfig) -> McpContext {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        McpContext::new(core, cfg)
    }

    #[tokio::test]
    async fn ad_hoc_sqlite_paths_blocked_by_default() {
        let ctx = new_ctx(McpConfig::default());
        let req = InFlightRequest::new();

        for target in [
            ":memory:",
            "dbmng.db",
            "/tmp/some-test.sqlite",
            "./local.sqlite3",
        ] {
            let res = ctx
                .tool_query(&json!({ "connection": target, "query": "SELECT 1" }), &req)
                .await;
            let err = res.expect_err(&format!("expected {target} to be rejected"));
            assert!(
                err.contains("disabled") || err.contains("allow-sqlite-paths"),
                "unexpected error for {target}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn allowlist_does_not_match_sqlite_basename() {
        let ctx = new_ctx(McpConfig {
            allowed_connections: vec!["mydb.sqlite".to_string()],
            ..Default::default()
        });
        let req = InFlightRequest::new();

        let err = ctx
            .tool_query(
                &json!({ "connection": "/tmp/mydb.sqlite", "query": "SELECT 1" }),
                &req,
            )
            .await
            .expect_err("basename allowlist entry must not match arbitrary directory path");
        assert!(err.contains("disabled") || err.contains("allow-sqlite-paths"));
    }

    #[tokio::test]
    async fn sqlite_database_override_cannot_escape_allowlisted_path() {
        let ctx = new_ctx(McpConfig {
            allowed_connections: vec![":memory:".to_string()],
            ..Default::default()
        });
        let req = InFlightRequest::new();

        let err = ctx
            .tool_query(
                &json!({
                    "connection": ":memory:",
                    "database": "/tmp/escape.db",
                    "query": "SELECT 1"
                }),
                &req,
            )
            .await
            .expect_err("database override must not redirect SQLite target path");
        assert!(err.contains("Cannot override SQLite target path"));
    }

    #[tokio::test]
    async fn tool_query_rejects_invalid_max_rows() {
        let ctx = new_ctx(McpConfig {
            allow_sqlite_paths: true,
            ..Default::default()
        });
        let req = InFlightRequest::new();

        for bad in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!("10"),
            json!(1001),
            json!(true),
        ] {
            let err = ctx
                .tool_query(
                    &json!({
                        "connection": ":memory:",
                        "query": "SELECT 1",
                        "max_rows": bad
                    }),
                    &req,
                )
                .await
                .expect_err(&format!("max_rows={bad} should be rejected"));
            assert!(err.contains("max_rows"), "unexpected error: {err}");
        }
    }

    #[tokio::test]
    async fn tool_query_trims_database_argument() {
        let ctx = new_ctx(McpConfig {
            allowed_connections: vec![":memory:".to_string()],
            ..Default::default()
        });
        let req = InFlightRequest::new();

        let out = ctx
            .tool_query(
                &json!({
                    "connection": ":memory:",
                    "database": "  main  ",
                    "query": "SELECT 42 AS answer"
                }),
                &req,
            )
            .await
            .unwrap();
        let payload: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(payload["rows"], json!([{ "answer": 42 }]));
    }

    #[tokio::test]
    async fn tool_query_caps_total_rows_across_multiple_statements() {
        let ctx = new_ctx(McpConfig {
            allow_sqlite_paths: true,
            ..Default::default()
        });
        let req = InFlightRequest::new();
        let out = ctx
            .tool_query(
                &json!({
                    "connection": ":memory:",
                    "query": "SELECT 1 AS a UNION ALL SELECT 2; SELECT 3 AS b UNION ALL SELECT 4;",
                    "max_rows": 2
                }),
                &req,
            )
            .await
            .unwrap();
        let payload: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(payload["statement_count"], 2);
        let results = payload["results"].as_array().unwrap();
        let total: usize = results
            .iter()
            .map(|r| r["rows"].as_array().unwrap().len())
            .sum();
        assert_eq!(total, 2);
        assert_eq!(results[1]["rows"].as_array().unwrap().len(), 0);
        assert_eq!(results[1]["truncated"], true);
    }
}
