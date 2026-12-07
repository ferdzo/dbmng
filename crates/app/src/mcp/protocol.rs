use std::io::{self, Write};
use std::process::ExitCode;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};

use super::tools::{tool_definitions, McpContext};

const SUPPORTED_PROTOCOL_VERSION: &str = "2024-11-05";

/// Serve MCP JSON-RPC 2.0 messages line-by-line over stdin/stdout until EOF.
/// Stdout is strictly reserved for JSON-RPC frames; diagnostics go to stderr.
pub async fn serve_stdio(ctx: &mut McpContext) -> ExitCode {
    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();

    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                write_json(&json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                }));
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        // Notifications have no `id` and must not receive a JSON-RPC response.
        if id.is_none() {
            if method == "notifications/cancelled" {
                ctx.cancel_active().await;
            }
            continue;
        }
        let req_id = id.unwrap();

        let response = match method {
            "initialize" => {
                let client_ver = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(SUPPORTED_PROTOCOL_VERSION);
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "protocolVersion": client_ver,
                        "capabilities": {
                            "tools": { "listChanged": false }
                        },
                        "serverInfo": {
                            "name": "dbmng",
                            "version": env!("CARGO_PKG_VERSION")
                        },
                        "instructions": "dbmng exposes 2 tools: 'inspect' (list connections, databases, tables with columns, or table DDL) and 'query' (execute SQL; read-only by default). Call inspect() if you don't know the connection name, or inspect({connection}) to get databases and tables in a single call. Avoid exploratory SELECT version() queries unless asked."
                    }
                })
            }
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "tools": tool_definitions() }
            }),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let call_result = ctx.call_tool(name, &arguments).await;
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": call_result
                })
            }
            other => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {other}")
                }
            }),
        };

        write_json(&response);
    }

    ExitCode::SUCCESS
}

fn write_json(value: &Value) {
    let mut stdout = io::stdout().lock();
    if serde_json::to_writer(&mut stdout, value).is_ok() {
        let _ = stdout.write_all(b"\n");
        let _ = stdout.flush();
    }
}
