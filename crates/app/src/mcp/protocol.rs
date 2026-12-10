use std::process::ExitCode;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::tools::{tool_definitions, McpContext};

const SUPPORTED_PROTOCOL_VERSION: &str = "2024-11-05";

/// Serve MCP JSON-RPC 2.0 messages line-by-line over stdin/stdout until EOF.
/// Stdout is strictly reserved for JSON-RPC frames; diagnostics go to stderr.
pub async fn serve_stdio(ctx: Arc<McpContext>) -> ExitCode {
    serve_io(ctx, tokio::io::stdin(), tokio::io::stdout()).await
}

/// Core JSON-RPC 2.0 loop parameterized over async I/O streams so incoming
/// notifications (`notifications/cancelled`) and control requests (`ping`) are
/// handled concurrently with active `tools/call` executions.
pub(crate) async fn serve_io<R, W>(ctx: Arc<McpContext>, reader: R, mut writer: W) -> ExitCode
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out_tx, mut out_rx) = mpsc::channel::<Value>(64);
    let ctx_writer = Arc::clone(&ctx);

    let writer_task = tokio::spawn(async move {
        while let Some(value) = out_rx.recv().await {
            if let Ok(mut buf) = serde_json::to_vec(&value) {
                buf.push(b'\n');
                if writer.write_all(&buf).await.is_err() || writer.flush().await.is_err() {
                    ctx_writer.cancel_request(None).await;
                    break;
                }
            }
        }
    });

    let mut lines = BufReader::new(reader).lines();
    let mut active_tasks: JoinSet<()> = JoinSet::new();

    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let _ = out_tx
                    .send(json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32700, "message": format!("Parse error: {e}") }
                    }))
                    .await;
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        // Notifications have no `id` and must not receive a JSON-RPC response.
        if id.is_none() {
            if method == "notifications/cancelled" {
                let target_id = params.get("requestId");
                ctx.cancel_request(target_id).await;
            }
            continue;
        }
        let req_id = id.unwrap();

        match method {
            "initialize" => {
                let client_ver = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(SUPPORTED_PROTOCOL_VERSION);
                let _ = out_tx
                    .send(json!({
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
                            "instructions": "dbmng exposes 2 tools: 'inspect' (list connections, databases, tables/collections/key prefixes with schema/DDL) and 'query' (execute SQL, Redis/Valkey, or MongoDB queries/commands; read-only by default). Call inspect() if you don't know the connection name, or inspect({connection}) to get databases and objects in a single call. Avoid exploratory version queries unless asked."
                        }
                    }))
                    .await;
            }
            "ping" => {
                let _ = out_tx
                    .send(json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {}
                    }))
                    .await;
            }
            "tools/list" => {
                let _ = out_tx
                    .send(json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": { "tools": tool_definitions() }
                    }))
                    .await;
            }
            "tools/call" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));

                let handle = ctx.register_request(&req_id);
                let ctx_task = Arc::clone(&ctx);
                let out_task = out_tx.clone();

                // Reap any already-completed tasks so the JoinSet stays bounded.
                while active_tasks.try_join_next().is_some() {}

                active_tasks.spawn(async move {
                    let call_result = tokio::select! {
                        biased;
                        _ = handle.cancelled() => None,
                        res = ctx_task.call_tool(&name, &arguments, &handle) => Some(res),
                    };

                    ctx_task.finish_request(&req_id);

                    if !handle.is_cancelled() {
                        if let Some(result) = call_result {
                            let _ = out_task
                                .send(json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "result": result
                                }))
                                .await;
                        }
                    }
                });
            }
            other => {
                let _ = out_tx
                    .send(json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {
                            "code": -32601,
                            "message": format!("Method not found: {other}")
                        }
                    }))
                    .await;
            }
        }
    }

    // Drain in-flight requests started before stdin EOF (supports piped one-shot
    // invocations; any cancelled requests exit immediately).
    while active_tasks.join_next().await.is_some() {}
    drop(out_tx);
    let _ = writer_task.await;

    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::McpConfig;
    use dbmng_core::DbmngCore;
    use std::time::Duration;

    #[tokio::test]
    async fn mcp_multi_statement_returns_separate_result_sets() {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        let ctx = Arc::new(McpContext::new(core, McpConfig::default()));

        let (mut client_in, server_in) = tokio::io::duplex(8192);
        let (server_out, client_out) = tokio::io::duplex(8192);

        let server = tokio::spawn(serve_io(ctx, server_in, server_out));

        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "query",
                "arguments": {
                    "connection": ":memory:",
                    "query": "SELECT 1 AS first; SELECT 2 AS second;"
                }
            }
        });
        client_in
            .write_all(format!("{req}\n").as_bytes())
            .await
            .unwrap();
        drop(client_in);

        let mut lines = BufReader::new(client_out).lines();
        let line = lines.next_line().await.unwrap().unwrap();
        let resp: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["result"]["isError"], false);

        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        let payload: Value = serde_json::from_str(text).unwrap();
        assert_eq!(payload["statement_count"], 2);
        assert_eq!(payload["results"][0]["columns"], json!(["first"]));
        assert_eq!(payload["results"][0]["rows"], json!([{ "first": 1 }]));
        assert_eq!(payload["results"][1]["columns"], json!(["second"]));
        assert_eq!(payload["results"][1]["rows"], json!([{ "second": 2 }]));

        let _ = server.await;
    }

    #[tokio::test]
    async fn mcp_cancellation_and_ping_do_not_block_on_long_query() {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        let ctx = Arc::new(McpContext::new(core, McpConfig::default()));

        let (mut client_in, server_in) = tokio::io::duplex(8192);
        let (server_out, client_out) = tokio::io::duplex(8192);

        let server = tokio::spawn(serve_io(ctx, server_in, server_out));

        // Send a slow recursive SQLite query, then immediately cancel it and send ping.
        let slow_query = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "query",
                "arguments": {
                    "connection": ":memory:",
                    "query": "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < 50000000) SELECT count(*) FROM cnt"
                }
            }
        });
        let cancel = json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": 10 }
        });
        let ping = json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "ping"
        });

        client_in
            .write_all(format!("{slow_query}\n{cancel}\n{ping}\n").as_bytes())
            .await
            .unwrap();
        client_in.flush().await.unwrap();

        let mut lines = BufReader::new(client_out).lines();
        let line = tokio::time::timeout(Duration::from_millis(500), lines.next_line())
            .await
            .expect("ping must respond immediately without waiting for slow query")
            .unwrap()
            .unwrap();
        let resp: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(resp["id"], 11);
        assert_eq!(resp["result"], json!({}));

        drop(client_in);
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }
}
