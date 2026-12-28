mod framing;
#[cfg(test)]
mod tests;

use std::process::ExitCode;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::tools::{McpContext, tool_definitions};
use framing::{BoundedLine, MAX_MCP_LINE_BYTES, read_bounded_line};

const SUPPORTED_PROTOCOL_VERSION: &str = "2024-11-05";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
const MAX_CONCURRENT_TOOL_CALLS: usize = 16;

fn jsonrpc_error(id: Value, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into()
        }
    })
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
                    .send(jsonrpc_error(
                        Value::Null,
                        -32600,
                        "Invalid Request: message exceeds maximum frame size (10 MiB)",
                    ))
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
                    .send(jsonrpc_error(
                        Value::Null,
                        -32700,
                        format!("Parse error: {e}"),
                    ))
                    .await;
                continue;
            }
        };

        if !req.is_object() {
            let _ = out_tx
                .send(jsonrpc_error(
                    Value::Null,
                    -32600,
                    "Invalid Request: expected JSON object",
                ))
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
                    .send(jsonrpc_error(
                        Value::Null,
                        -32600,
                        "Invalid Request: id must be a string or number",
                    ))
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
                            "instructions": "dbmng exposes 3 tools: 'inspect' (list connections, databases, tables/collections/key prefixes with schema/DDL), 'query' (execute SQL, Redis/Valkey, or MongoDB queries/commands; read-only by default), and 'diff' (compare two schemas read-only and emit migration SQL with destructive warnings). Call inspect() if you don't know the connection name, or inspect({connection}) to get databases and objects in a single call. Avoid exploratory version queries unless asked."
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
                        .send(jsonrpc_error(
                            req_id,
                            -32000,
                            "Server busy: too many concurrent tool calls",
                        ))
                        .await;
                    continue;
                }

                let Some(handle) = ctx.register_request(&req_id) else {
                    let _ = out_tx
                        .send(jsonrpc_error(
                            req_id.clone(),
                            -32600,
                            format!("Invalid Request: duplicate in-flight request id {req_id}"),
                        ))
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
                    .send(jsonrpc_error(
                        req_id,
                        -32601,
                        format!("Method not found: {other}"),
                    ))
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
