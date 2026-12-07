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
const INLINE_COLS_TABLE_LIMIT: usize = 15;
const MAX_LISTED_TABLES: usize = 200;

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
            "inspect" => self.tool_inspect(args).await,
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

    /// Unified discovery tool:
    /// - No `connection` -> list saved profiles (local SQLite only, never connects).
    /// - `connection` + `tables` -> return `CREATE TABLE` DDL for one or more tables.
    /// - `connection` (without `tables`) -> return databases + tables (with inline column
    ///   names when <= 15 tables) in a single round-trip.
    async fn tool_inspect(&mut self, args: &Value) -> Result<String, String> {
        let conn = args
            .get("connection")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let Some(conn) = conn else {
            return self.list_connections_json();
        };

        let database = args
            .get("database")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let schema = args
            .get("schema")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let filter = args
            .get("filter")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let refresh = args.get("refresh").and_then(Value::as_bool).unwrap_or(false);

        let requested_tables = extract_table_list(args);
        if !requested_tables.is_empty() {
            return self
                .inspect_tables_ddl(conn, database, schema, &requested_tables, refresh)
                .await;
        }

        let sid = self.get_or_open_session(conn, database).await?;
        let dbs = self
            .core
            .list_databases(sid, refresh)
            .await
            .unwrap_or_default();
        let db_names: Vec<String> = dbs.iter().map(|d| d.name.clone()).collect();

        let (mut active_db, mut active_ns) =
            resolve_context(&self.core, sid, database, schema).await;
        let mut active_sid = sid;
        let mut tables = self
            .core
            .list_tables(active_sid, &active_db, &active_ns, refresh)
            .await
            .unwrap_or_default();

        // If database wasn't specified and the default maintenance DB has 0 tables,
        // automatically inspect the first non-system user database in this same call.
        if database.is_none() && tables.is_empty() {
            if let Some(user_db) = db_names
                .iter()
                .find(|d| *d != &active_db && !is_system_db(d))
                .cloned()
            {
                if let Ok(user_sid) = self.get_or_open_session(conn, Some(&user_db)).await {
                    let (u_db, u_ns) =
                        resolve_context(&self.core, user_sid, Some(&user_db), schema).await;
                    if let Ok(user_tables) =
                        self.core.list_tables(user_sid, &u_db, &u_ns, refresh).await
                    {
                        active_sid = user_sid;
                        active_db = u_db;
                        active_ns = u_ns;
                        tables = user_tables;
                    }
                }
            }
        }

        let filtered: Vec<_> = tables
            .into_iter()
            .filter(|t| {
                filter
                    .as_deref()
                    .is_none_or(|f| t.name.to_ascii_lowercase().contains(f))
            })
            .collect();

        let total_tables = filtered.len();
        let include_cols = total_tables <= INLINE_COLS_TABLE_LIMIT;
        let mut out_tables = Vec::with_capacity(total_tables.min(MAX_LISTED_TABLES));

        for t in filtered.into_iter().take(MAX_LISTED_TABLES) {
            if include_cols {
                let cols = self
                    .core
                    .table_details(active_sid, &active_db, &t.namespace, &t.name, refresh)
                    .await
                    .ok()
                    .map(|d| {
                        d.columns
                            .into_iter()
                            .map(|c| {
                                if c.is_primary_key {
                                    format!("{} (PK, {})", c.name, c.data_type)
                                } else {
                                    format!("{} ({})", c.name, c.data_type)
                                }
                            })
                            .collect::<Vec<_>>()
                    });
                out_tables.push(json!({
                    "schema": t.namespace,
                    "name": t.name,
                    "kind": format!("{:?}", t.kind),
                    "columns": cols,
                }));
            } else {
                out_tables.push(json!({
                    "schema": t.namespace,
                    "name": t.name,
                    "kind": format!("{:?}", t.kind),
                    "estimated_rows": t.estimated_rows,
                }));
            }
        }

        serde_json::to_string_pretty(&json!({
            "connection": conn,
            "databases": db_names,
            "inspected_database": active_db,
            "inspected_schema": active_ns,
            "total_tables": total_tables,
            "truncated": total_tables > MAX_LISTED_TABLES,
            "tables": out_tables,
        }))
        .map_err(|e| e.to_string())
    }

    async fn inspect_tables_ddl(
        &mut self,
        conn: &str,
        database: Option<&str>,
        schema: Option<&str>,
        requested_tables: &[String],
        refresh: bool,
    ) -> Result<String, String> {
        let sid = self.get_or_open_session(conn, database).await?;
        let engine = self
            .core
            .session_handle(sid)
            .map(|s| s.engine())
            .map_err(|e| e.to_string())?;
        let (db_name, default_ns) = resolve_context(&self.core, sid, database, schema).await;

        let mut parts = Vec::with_capacity(requested_tables.len());
        for raw_table in requested_tables {
            let (ns, table_name) = match raw_table.split_once('.') {
                Some((s, t)) if schema.is_none() => (s.to_string(), t.to_string()),
                _ => (default_ns.clone(), raw_table.clone()),
            };
            let details = self
                .core
                .table_details(sid, &db_name, &ns, &table_name, refresh)
                .await
                .map_err(|e| format!("{raw_table}: {e}"))?;
            let ddl = details
                .render_ddl(engine, (!ns.is_empty()).then_some(ns.as_str()), &table_name)
                .unwrap_or_else(|| serde_json::to_string_pretty(&details).unwrap_or_default());
            parts.push(ddl);
        }
        Ok(parts.join("\n\n"))
    }

    fn list_connections_json(&self) -> Result<String, String> {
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
                max_rows: Some(max_rows + 1),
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
            "name": "inspect",
            "description": "Discover saved database connections, databases, tables (with column types when <= 15 tables), or full CREATE TABLE DDL in one call. Omit 'connection' to list saved connections; pass 'connection' to list databases & tables; pass 'tables' to fetch DDL.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Saved connection name, UUID, or SQLite path. Omit to list saved connections." },
                    "database": { "type": "string", "description": "Optional target database name" },
                    "schema": { "type": "string", "description": "Optional target schema/namespace (e.g. public)" },
                    "tables": { "type": "array", "items": { "type": "string" }, "description": "Optional table names (or schema.table) to fetch full CREATE TABLE DDL" },
                    "filter": { "type": "string", "description": "Optional case-insensitive substring filter on table names" },
                    "refresh": { "type": "boolean", "description": "Bypass catalog cache" }
                }
            }
        },
        {
            "name": "query",
            "description": "Execute SQL against a database connection. Read-only by default unless dbmng mcp was started with --allow-write. Results are bounded by max_rows and cell size.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Saved connection name, UUID, or SQLite path" },
                    "sql": { "type": "string", "description": "SQL query to execute" },
                    "database": { "type": "string", "description": "Optional target database override" },
                    "max_rows": { "type": "integer", "description": "Maximum rows to return (default: 100, max: 1000)" }
                },
                "required": ["connection", "sql"]
            }
        }
    ])
}

fn extract_table_list(args: &Value) -> Vec<String> {
    if let Some(arr) = args.get("tables").and_then(Value::as_array) {
        return arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
    }
    if let Some(single) = args
        .get("table")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return vec![single.to_string()];
    }
    Vec::new()
}

fn is_system_db(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "postgres" | "template0" | "template1" | "mysql" | "information_schema" | "performance_schema" | "sys"
    )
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
