mod context;
mod diff;
mod inspect;
mod query;
mod session;

use serde_json::{Value, json};

pub use context::{InFlightRequest, McpContext};

impl McpContext {
    pub async fn call_tool(&self, name: &str, args: &Value, request: &InFlightRequest) -> Value {
        let res = match name {
            "inspect" => self.tool_inspect(args).await,
            "query" => self.tool_query(args, request).await,
            "diff" => self.tool_diff(args).await,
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
}

pub fn tool_definitions() -> Value {
    json!([
        {
            "name": "inspect",
            "description": "Discover saved database connections, databases, tables/collections/key prefixes (with columns when <= 15 objects), or full DDL/schema in one call. Omit 'connection' to list saved connections; pass 'connection' to list databases & objects; pass 'tables' to fetch DDL/schema.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Saved connection name, UUID, or SQLite path. Omit to list saved connections." },
                    "database": { "type": "string", "description": "Optional target database name" },
                    "schema": { "type": "string", "description": "Optional target schema/namespace (e.g. public)" },
                    "tables": { "type": "array", "items": { "type": "string" }, "description": "Optional table/collection/key names (or schema.table) to fetch full DDL or schema details" },
                    "filter": { "type": "string", "description": "Optional case-insensitive substring filter on object names" },
                    "refresh": { "type": "boolean", "description": "Bypass catalog cache" }
                }
            }
        },
        {
            "name": "query",
            "description": "Execute a query or command against a database connection (SQL, Redis/Valkey commands, MongoDB JSON commands, etc.). Read-only by default unless dbmng mcp was started with --allow-write. Results are bounded by max_rows and cell size.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Saved connection name, UUID, or SQLite path" },
                    "query": { "type": "string", "description": "Query or command string to execute (SQL, Redis/Valkey command, MongoDB JSON command, etc.)" },
                    "database": { "type": "string", "description": "Optional target database override" },
                    "max_rows": { "type": "integer", "description": "Maximum rows to return (default: 100, max: 1000)" }
                },
                "required": ["connection", "query"]
            }
        },
        {
            "name": "diff",
            "description": "Compare two database schemas (source = desired state, target = current state) in read-only mode and return structured drift, destructive warnings, and dialect-aware migration SQL.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source_connection": { "type": "string", "description": "Desired schema connection name, UUID, or SQLite path" },
                    "target_connection": { "type": "string", "description": "Current schema connection name, UUID, or SQLite path" },
                    "source_database": { "type": "string", "description": "Optional source database override" },
                    "source_schema": { "type": "string", "description": "Optional source schema/namespace override" },
                    "target_database": { "type": "string", "description": "Optional target database override" },
                    "target_schema": { "type": "string", "description": "Optional target schema/namespace override" },
                    "refresh": { "type": "boolean", "description": "Bypass catalog cache" }
                },
                "required": ["source_connection", "target_connection"]
            }
        }
    ])
}
