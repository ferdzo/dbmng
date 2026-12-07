use std::collections::HashMap;
use std::sync::Arc;

use dbmng_core::{
    ConnectionRef, DbmngCore, ExecutionEvent, ExecutionId, ExecutionOptions, SessionId,
};
use dbmng_database::{ColumnMeta, ConnectionConfig, DbValue, QueryEvent, QueryOptions};
use serde_json::{json, Map, Value};

use super::McpConfig;

const MAX_CELL_BYTES: usize = 4096;
const HARD_MAX_ROWS: usize = 1000;

/// Stateful per-process MCP context holding lazy reusable sessions.
pub struct McpContext {
    core: Arc<DbmngCore>,
    config: McpConfig,
    sessions: HashMap<(String, Option<String>), SessionId>,
    active_execution: Option<ExecutionId>,
}

impl McpContext {
    pub fn new(core: Arc<DbmngCore>, config: McpConfig) -> Self {
        Self {
            core,
            config,
            sessions: HashMap::new(),
            active_execution: None,
        }
    }

    pub async fn cancel_active(&mut self) {
        if let Some(exec_id) = self.active_execution.take() {
            let _ = self.core.cancel(exec_id).await;
        }
    }

    pub async fn call_tool(&mut self, name: &str, args: &Value) -> Value {
        let res = match name {
            "list_connections" => self.tool_list_connections(),
            "list_databases" => self.tool_list_databases(args).await,
            "list_tables" => self.tool_list_tables(args).await,
            "describe_table" => self.tool_describe_table(args).await,
            "query" => self.tool_query(args).await,
            other => Err(format!("Unknown tool: {other}")),
        };

        match res {
            Ok(text) => json!({
                "content": [{ "type": "text", "text": text }],
                "isError": false
            }),
            Err(msg) => json!({
                "content": [{ "type": "text", "text": msg }],
                "isError": true
            }),
        }
    }

    fn is_connection_allowed(&self, cfg: &ConnectionConfig) -> bool {
        if self.config.allowed_connections.is_empty() {
            return true;
        }
        let id_str = cfg.id.to_string();
        self.config.allowed_connections.iter().any(|allowed| {
            allowed.eq_ignore_ascii_case(&cfg.name) || allowed.eq_ignore_ascii_case(&id_str)
        })
    }

    async fn get_or_open_session(
        &mut self,
        conn_target: &str,
        database: Option<&str>,
    ) -> Result<SessionId, String> {
        let cfg = self
            .core
            .resolve_connection(ConnectionRef::parse(conn_target))
            .map_err(|e| e.to_string())?;
        if !self.is_connection_allowed(&cfg) {
            return Err(format!(
                "Connection '{}' is not in the MCP allowlist",
                cfg.name
            ));
        }

        let db_key = database.filter(|s| !s.is_empty()).map(str::to_string);
        let cache_key = (cfg.id.to_string(), db_key.clone());
        if let Some(&sid) = self.sessions.get(&cache_key) {
            return Ok(sid);
        }

        let sid = self
            .core
            .open_session(ConnectionRef::parse(conn_target), db_key.as_deref())
            .await
            .map_err(|e| e.to_string())?;
        self.sessions.insert(cache_key, sid);
        Ok(sid)
    }

    fn tool_list_connections(&self) -> Result<String, String> {
        let conns = self.core.list_connections().map_err(|e| e.to_string())?;
        let items: Vec<Value> = conns
            .into_iter()
            .filter(|c| self.is_connection_allowed(c))
            .map(|c| {
                json!({
                    "name": c.name,
                    "engine": c.engine.display_name(),
                    "target": c.summary(),
                    "read_only": c.read_only || !self.config.allow_write,
                })
            })
            .collect();
        serde_json::to_string_pretty(&json!({
            "mode": if self.config.allow_write { "read-write" } else { "read-only" },
            "connections": items,
        }))
        .map_err(|e| e.to_string())
    }

    async fn tool_list_databases(&mut self, args: &Value) -> Result<String, String> {
        let conn = required_str(args, "connection")?;
        let refresh = args.get("refresh").and_then(Value::as_bool).unwrap_or(false);
        let sid = self.get_or_open_session(conn, None).await?;
        let dbs = self
            .core
            .list_databases(sid, refresh)
            .await
            .map_err(|e| e.to_string())?;
        let items: Vec<Value> = dbs
            .into_iter()
            .map(|d| json!({ "name": d.name, "is_current": d.is_current }))
            .collect();
        serde_json::to_string_pretty(&items).map_err(|e| e.to_string())
    }

    async fn tool_list_tables(&mut self, args: &Value) -> Result<String, String> {
        let conn = required_str(args, "connection")?;
        let database = args.get("database").and_then(Value::as_str);
        let schema = args.get("schema").and_then(Value::as_str);
        let filter = args
            .get("filter")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase);
        let refresh = args.get("refresh").and_then(Value::as_bool).unwrap_or(false);

        let sid = self.get_or_open_session(conn, database).await?;
        let (db_name, ns_name) = resolve_context(&self.core, sid, database, schema).await;
        let tables = self
            .core
            .list_tables(sid, &db_name, &ns_name, refresh)
            .await
            .map_err(|e| e.to_string())?;

        let items: Vec<Value> = tables
            .into_iter()
            .filter(|t| {
                filter
                    .as_deref()
                    .is_none_or(|f| t.name.to_ascii_lowercase().contains(f))
            })
            .map(|t| {
                json!({
                    "schema": t.namespace,
                    "name": t.name,
                    "kind": format!("{:?}", t.kind),
                    "estimated_rows": t.estimated_rows,
                })
            })
            .collect();
        serde_json::to_string_pretty(&json!({
            "database": db_name,
            "schema": ns_name,
            "tables": items,
        }))
        .map_err(|e| e.to_string())
    }

    async fn tool_describe_table(&mut self, args: &Value) -> Result<String, String> {
        let conn = required_str(args, "connection")?;
        let raw_table = required_str(args, "table")?;
        let database = args.get("database").and_then(Value::as_str);
        let schema = args.get("schema").and_then(Value::as_str);
        let format = args.get("format").and_then(Value::as_str).unwrap_or("ddl");
        let refresh = args.get("refresh").and_then(Value::as_bool).unwrap_or(false);

        let (parsed_schema, table_name) = match raw_table.split_once('.') {
            Some((s, t)) if schema.is_none() => (Some(s), t),
            _ => (schema, raw_table),
        };

        let sid = self.get_or_open_session(conn, database).await?;
        let engine = self
            .core
            .session_handle(sid)
            .map(|s| s.engine())
            .map_err(|e| e.to_string())?;
        let (db_name, ns_name) = resolve_context(&self.core, sid, database, parsed_schema).await;

        let details = self
            .core
            .table_details(sid, &db_name, &ns_name, table_name, refresh)
            .await
            .map_err(|e| e.to_string())?;

        if format.eq_ignore_ascii_case("json") {
            serde_json::to_string_pretty(&details).map_err(|e| e.to_string())
        } else {
            Ok(details
                .render_ddl(
                    engine,
                    (!ns_name.is_empty()).then_some(ns_name.as_str()),
                    table_name,
                )
                .unwrap_or_else(|| {
                    serde_json::to_string_pretty(&details).unwrap_or_default()
                }))
        }
    }

    async fn tool_query(&mut self, args: &Value) -> Result<String, String> {
        let conn = required_str(args, "connection")?;
        let sql = required_str(args, "sql")?;
        let database = args.get("database").and_then(Value::as_str);
        let max_rows = args
            .get("max_rows")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).clamp(1, HARD_MAX_ROWS))
            .unwrap_or(self.config.default_max_rows);

        let sid = self.get_or_open_session(conn, database).await?;
        let opts = ExecutionOptions {
            query: QueryOptions {
                max_rows: Some(max_rows + 1), // fetch +1 to detect truncation accurately
                ..QueryOptions::default()
            },
            read_only: !self.config.allow_write,
        };

        let mut stream = self
            .core
            .execute_sql_with_options(sid, sql, opts)
            .await
            .map_err(|e| e.to_string())?;
        self.active_execution = Some(stream.execution_id);

        let mut columns: Vec<ColumnMeta> = Vec::new();
        let mut rows: Vec<Value> = Vec::new();
        let mut truncated = false;
        let mut rows_affected = None;
        let mut duration_ms = 0u64;

        while let Some(ev) = stream.events.recv().await {
            match ev {
                ExecutionEvent::Query(QueryEvent::Columns(cols)) => {
                    columns = cols;
                }
                ExecutionEvent::Query(QueryEvent::RowsBatch(batch)) => {
                    for row in batch {
                        if rows.len() < max_rows {
                            rows.push(row_to_bounded_json(&columns, &row));
                        } else {
                            truncated = true;
                        }
                    }
                }
                ExecutionEvent::Query(QueryEvent::Error(err)) => {
                    self.active_execution = None;
                    return Err(err.to_string());
                }
                ExecutionEvent::StatementFinished {
                    duration_ms: d,
                    rows_affected: aff,
                    ..
                } => {
                    duration_ms += d;
                    if aff.is_some() {
                        rows_affected = aff;
                    }
                }
                _ => {}
            }
        }
        self.active_execution = None;

        let col_names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
        serde_json::to_string_pretty(&json!({
            "columns": col_names,
            "row_count": rows.len(),
            "truncated": truncated,
            "rows_affected": rows_affected,
            "duration_ms": duration_ms,
            "rows": rows,
        }))
        .map_err(|e| e.to_string())
    }
}

pub fn tool_definitions() -> Value {
    json!([
        {
            "name": "list_connections",
            "description": "List saved dbmng database connection profiles (names, engines, targets; never passwords).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "list_databases",
            "description": "List available databases on a saved connection.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Connection name, UUID, or SQLite path" },
                    "refresh": { "type": "boolean", "description": "Bypass catalog cache" }
                },
                "required": ["connection"]
            }
        },
        {
            "name": "list_tables",
            "description": "List tables and views in a database/schema.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Connection name, UUID, or SQLite path" },
                    "database": { "type": "string", "description": "Target database name" },
                    "schema": { "type": "string", "description": "Target schema/namespace (e.g. public)" },
                    "filter": { "type": "string", "description": "Optional case-insensitive substring filter" },
                    "refresh": { "type": "boolean", "description": "Bypass catalog cache" }
                },
                "required": ["connection"]
            }
        },
        {
            "name": "describe_table",
            "description": "Inspect a table's schema, keys, and indexes. Returns concise CREATE TABLE DDL by default (or JSON with format='json').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Connection name, UUID, or SQLite path" },
                    "table": { "type": "string", "description": "Table name (or schema.table)" },
                    "database": { "type": "string", "description": "Target database name" },
                    "schema": { "type": "string", "description": "Target schema/namespace" },
                    "format": { "type": "string", "enum": ["ddl", "json"], "description": "Output format (default: ddl)" },
                    "refresh": { "type": "boolean", "description": "Bypass catalog cache" }
                },
                "required": ["connection", "table"]
            }
        },
        {
            "name": "query",
            "description": "Execute a SQL query against a database connection. Read-only by default unless dbmng mcp was started with --allow-write. Results are bounded by max_rows and cell size.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Connection name, UUID, or SQLite path" },
                    "sql": { "type": "string", "description": "SQL query to execute" },
                    "database": { "type": "string", "description": "Optional target database override" },
                    "max_rows": { "type": "integer", "description": "Maximum rows to return (default: 100, max: 1000)" }
                },
                "required": ["connection", "sql"]
            }
        }
    ])
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing required string argument '{key}'"))
}

async fn resolve_context(
    core: &DbmngCore,
    session_id: SessionId,
    database: Option<&str>,
    schema: Option<&str>,
) -> (String, String) {
    let info = core.session_info(session_id).await.ok();
    let db = database
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| info.as_ref().and_then(|i| i.current_database.clone()))
        .unwrap_or_default();
    let ns = schema
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| info.as_ref().and_then(|i| i.current_namespace.clone()))
        .unwrap_or_else(|| db.clone());
    (db, ns)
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
                Value::String(format!("{}… [truncated {} bytes]", &s[..end], s.len() - end))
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
