use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use dbmng_core::DbmngCore;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::framing::MAX_MCP_LINE_BYTES;
use super::{SUPPORTED_PROTOCOL_VERSION, serve_io};
use crate::mcp::McpConfig;
use crate::mcp::tools::McpContext;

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
