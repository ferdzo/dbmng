use std::process::ExitCode;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::tools::{McpContext, tool_definitions};

const SUPPORTED_PROTOCOL_VERSION: &str = "2024-11-05";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
const MAX_MCP_LINE_BYTES: usize = 10 * 1024 * 1024;
const MAX_CONCURRENT_TOOL_CALLS: usize = 16;

enum BoundedLine {
    Eof,
    Line(String),
    TooLarge,
}

async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<BoundedLine> {
    buf.clear();
    let mut too_large = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return if too_large {
                Ok(BoundedLine::TooLarge)
            } else if buf.is_empty() {
                Ok(BoundedLine::Eof)
            } else {
                let s = String::from_utf8(std::mem::take(buf))
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                Ok(BoundedLine::Line(s))
            };
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let chunk_len = pos + 1;
            if !too_large {
                if buf.len() + chunk_len <= max_bytes {
                    buf.extend_from_slice(&available[..chunk_len]);
                } else {
                    too_large = true;
                    buf.clear();
                }
            }
            reader.consume(chunk_len);
            return if too_large {
                Ok(BoundedLine::TooLarge)
            } else {
                let s = String::from_utf8(std::mem::take(buf))
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                Ok(BoundedLine::Line(s))
            };
        } else {
            let chunk_len = available.len();
            if !too_large {
                if buf.len() + chunk_len <= max_bytes {
                    buf.extend_from_slice(available);
                } else {
                    too_large = true;
                    buf.clear();
                }
            }
            reader.consume(chunk_len);
        }
    }
}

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

    let mut reader = BufReader::new(reader);
    let mut line_buf = Vec::new();
    let mut active_tasks: JoinSet<()> = JoinSet::new();
    let mut exit_code = ExitCode::SUCCESS;

    loop {
        let line = match read_bounded_line(&mut reader, &mut line_buf, MAX_MCP_LINE_BYTES).await {
            Ok(BoundedLine::Line(line)) => line,
            Ok(BoundedLine::TooLarge) => {
                let _ = out_tx
                    .send(json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {
                            "code": -32600,
                            "message": "Invalid Request: message exceeds maximum frame size (10 MiB)"
                        }
                    }))
                    .await;
                continue;
            }
            Ok(BoundedLine::Eof) => break,
            Err(e) => {
                eprintln!("error: failed to read MCP input: {e}");
                ctx.cancel_request(None).await;
                exit_code = ExitCode::FAILURE;
                break;
            }
        };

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

        if !req.is_object() {
            let _ = out_tx
                .send(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32600, "message": "Invalid Request: expected JSON object" }
                }))
                .await;
            continue;
        }

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        // Notifications have no `id` and must not receive a JSON-RPC response.
        let req_id = match id {
            None => {
                if method == "notifications/cancelled"
                    && let Some(target_id) = params.get("requestId").filter(|v| !v.is_null())
                {
                    ctx.cancel_request(Some(target_id)).await;
                }
                continue;
            }
            Some(Value::String(s)) => Value::String(s),
            Some(Value::Number(n)) => Value::Number(n),
            Some(_) => {
                let _ = out_tx
                    .send(json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {
                            "code": -32600,
                            "message": "Invalid Request: id must be a string or number"
                        }
                    }))
                    .await;
                continue;
            }
        };

        match method {
            "initialize" => {
                let negotiated_ver = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v))
                    .unwrap_or(SUPPORTED_PROTOCOL_VERSION);
                let _ = out_tx
                    .send(json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "protocolVersion": negotiated_ver,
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

                // Reap any already-completed tasks so the JoinSet stays bounded.
                while active_tasks.try_join_next().is_some() {}

                if active_tasks.len() >= MAX_CONCURRENT_TOOL_CALLS {
                    let _ = out_tx
                        .send(json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": -32000,
                                "message": "Server busy: too many concurrent tool calls"
                            }
                        }))
                        .await;
                    continue;
                }

                let Some(handle) = ctx.register_request(&req_id) else {
                    let _ = out_tx
                        .send(json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": -32600,
                                "message": format!("Invalid Request: duplicate in-flight request id {req_id}")
                            }
                        }))
                        .await;
                    continue;
                };
                let ctx_task = Arc::clone(&ctx);
                let out_task = out_tx.clone();

                active_tasks.spawn(async move {
                    let call_result = tokio::select! {
                        biased;
                        _ = handle.cancelled() => None,
                        res = ctx_task.call_tool(&name, &arguments, &handle) => Some(res),
                    };

                    ctx_task.finish_request(&req_id);

                    if !handle.is_cancelled()
                        && let Some(result) = call_result
                    {
                        let _ = out_task
                            .send(json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": result
                            }))
                            .await;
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

    exit_code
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
        let ctx = Arc::new(McpContext::new(
            core,
            McpConfig {
                allow_sqlite_paths: true,
                ..Default::default()
            },
        ));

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
        let ctx = Arc::new(McpContext::new(
            core,
            McpConfig {
                allow_sqlite_paths: true,
                ..Default::default()
            },
        ));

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

    #[tokio::test]
    async fn mcp_initialize_negotiates_protocol_version() {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        let ctx = Arc::new(McpContext::new(core, McpConfig::default()));

        let (mut client_in, server_in) = tokio::io::duplex(8192);
        let (server_out, client_out) = tokio::io::duplex(8192);
        let server = tokio::spawn(serve_io(ctx, server_in, server_out));

        let reqs = [
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18" }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "initialize",
                "params": { "protocolVersion": "9999-01-01" }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "initialize",
                "params": {}
            }),
        ];
        for r in &reqs {
            client_in
                .write_all(format!("{r}\n").as_bytes())
                .await
                .unwrap();
        }
        drop(client_in);

        let mut lines = BufReader::new(client_out).lines();
        let r1: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let r2: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let r3: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();

        assert_eq!(r1["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r2["result"]["protocolVersion"], SUPPORTED_PROTOCOL_VERSION);
        assert_eq!(r3["result"]["protocolVersion"], SUPPORTED_PROTOCOL_VERSION);

        let _ = server.await;
    }

    #[tokio::test]
    async fn mcp_rejects_null_and_invalid_request_ids() {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        let ctx = Arc::new(McpContext::new(core, McpConfig::default()));

        let (mut client_in, server_in) = tokio::io::duplex(8192);
        let (server_out, client_out) = tokio::io::duplex(8192);
        let server = tokio::spawn(serve_io(ctx, server_in, server_out));

        let req_null = json!({ "jsonrpc": "2.0", "id": null, "method": "ping" });
        let req_bool = json!({ "jsonrpc": "2.0", "id": true, "method": "ping" });
        client_in
            .write_all(format!("{req_null}\n{req_bool}\n").as_bytes())
            .await
            .unwrap();
        drop(client_in);

        let mut lines = BufReader::new(client_out).lines();
        let r1: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let r2: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(r1["id"], Value::Null);
        assert_eq!(r1["error"]["code"], -32600);
        assert_eq!(r2["id"], Value::Null);
        assert_eq!(r2["error"]["code"], -32600);

        let _ = server.await;
    }

    #[tokio::test]
    async fn mcp_rejects_duplicate_in_flight_request_id() {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        let ctx = Arc::new(McpContext::new(
            core,
            McpConfig {
                allow_sqlite_paths: true,
                ..Default::default()
            },
        ));

        let (mut client_in, server_in) = tokio::io::duplex(8192);
        let (server_out, client_out) = tokio::io::duplex(8192);
        let server = tokio::spawn(serve_io(ctx, server_in, server_out));

        let slow = json!({
            "jsonrpc": "2.0",
            "id": 77,
            "method": "tools/call",
            "params": {
                "name": "query",
                "arguments": {
                    "connection": ":memory:",
                    "query": "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < 50000000) SELECT count(*) FROM cnt"
                }
            }
        });
        let dup = json!({
            "jsonrpc": "2.0",
            "id": 77,
            "method": "tools/call",
            "params": {
                "name": "inspect",
                "arguments": {}
            }
        });
        let cancel = json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": 77 }
        });

        client_in
            .write_all(format!("{slow}\n{dup}\n{cancel}\n").as_bytes())
            .await
            .unwrap();
        client_in.flush().await.unwrap();

        let mut lines = BufReader::new(client_out).lines();
        let line = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
            .await
            .expect("duplicate id error should arrive promptly")
            .unwrap()
            .unwrap();
        let resp: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(resp["id"], 77);
        assert_eq!(resp["error"]["code"], -32600);
        assert!(
            resp["error"]["message"]
                .as_str()
                .unwrap()
                .contains("duplicate")
        );

        drop(client_in);
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }

    #[tokio::test]
    async fn mcp_invalid_utf8_on_stdin_returns_failure() {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        let ctx = Arc::new(McpContext::new(core, McpConfig::default()));

        let (mut client_in, server_in) = tokio::io::duplex(1024);
        let (server_out, _client_out) = tokio::io::duplex(1024);

        client_in.write_all(&[0xff, 0xfe, b'\n']).await.unwrap();
        drop(client_in);

        let code = serve_io(ctx, server_in, server_out).await;
        assert_eq!(format!("{code:?}"), format!("{:?}", ExitCode::FAILURE));
    }

    #[tokio::test]
    async fn mcp_oversized_frame_returns_error_and_continues() {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        let ctx = Arc::new(McpContext::new(core, McpConfig::default()));

        let (mut client_in, server_in) = tokio::io::duplex(64 * 1024);
        let (server_out, client_out) = tokio::io::duplex(8192);

        let server = tokio::spawn(serve_io(ctx, server_in, server_out));

        let writer = tokio::spawn(async move {
            let chunk = vec![b'a'; 64 * 1024];
            let mut remaining = MAX_MCP_LINE_BYTES + 128;
            while remaining > 0 {
                let n = remaining.min(chunk.len());
                client_in.write_all(&chunk[..n]).await.unwrap();
                remaining -= n;
            }
            client_in
                .write_all(b"\n{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"ping\"}\n")
                .await
                .unwrap();
            client_in.flush().await.unwrap();
            drop(client_in);
        });

        let mut lines = BufReader::new(client_out).lines();
        let err_line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("oversized frame error should arrive")
            .unwrap()
            .unwrap();
        let err_resp: Value = serde_json::from_str(&err_line).unwrap();
        assert_eq!(err_resp["error"]["code"], -32600);
        assert!(
            err_resp["error"]["message"]
                .as_str()
                .unwrap()
                .contains("frame size")
        );

        let ping_line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("ping response should arrive after oversized frame")
            .unwrap()
            .unwrap();
        let ping_resp: Value = serde_json::from_str(&ping_line).unwrap();
        assert_eq!(ping_resp["id"], 99);
        assert!(ping_resp.get("result").is_some());

        writer.await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }
}
