use dbmng_core::SchemaScope;
use serde_json::{Value, json};

use super::context::McpContext;
use super::session::resolve_context;

impl McpContext {
    pub(super) async fn tool_diff(&self, args: &Value) -> Result<String, String> {
        let src_conn = args
            .get("source_connection")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Missing required string argument 'source_connection'".to_string())?;
        let tgt_conn = args
            .get("target_connection")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Missing required string argument 'target_connection'".to_string())?;

        let src_db = args
            .get("source_database")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let src_schema = args
            .get("source_schema")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let tgt_db = args
            .get("target_database")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let tgt_schema = args
            .get("target_schema")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let refresh = args
            .get("refresh")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let src_sess = self.get_or_open_session(src_conn, src_db).await?;
        let tgt_sess = self.get_or_open_session(tgt_conn, tgt_db).await?;

        let (resolved_src_db, resolved_src_ns) =
            resolve_context(&self.core, src_sess.id, src_db, src_schema).await;
        let (resolved_tgt_db, resolved_tgt_ns) =
            resolve_context(&self.core, tgt_sess.id, tgt_db, tgt_schema).await;

        let src_scope = SchemaScope {
            database: resolved_src_db,
            namespace: resolved_src_ns,
        };
        let tgt_scope = SchemaScope {
            database: resolved_tgt_db,
            namespace: resolved_tgt_ns,
        };

        let diff = self
            .core
            .diff_schemas(src_sess.id, &src_scope, tgt_sess.id, &tgt_scope, refresh)
            .await
            .map_err(|e| e.to_string())?;

        serde_json::to_string_pretty(&json!({
            "summary": diff.summary(),
            "is_empty": diff.is_empty(),
            "change_count": diff.change_count(),
            "destructive_changes": diff.destructive_changes,
            "added_tables": diff.added_tables.iter().map(|t| &t.name).collect::<Vec<_>>(),
            "removed_tables": diff.removed_tables.iter().map(|t| &t.name).collect::<Vec<_>>(),
            "modified_tables": diff.modified_tables,
            "added_views": diff.added_views.iter().map(|v| &v.name).collect::<Vec<_>>(),
            "removed_views": diff.removed_views.iter().map(|v| &v.name).collect::<Vec<_>>(),
            "modified_views": diff.modified_views.iter().map(|v| &v.name).collect::<Vec<_>>(),
            "migration_sql": diff.migration_sql,
        }))
        .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dbmng_core::{ConnectionRef, DbmngCore};
    use dbmng_database::QueryOptions;
    use uuid::Uuid;

    use super::*;
    use crate::mcp::McpConfig;

    #[tokio::test]
    async fn tool_diff_compares_two_sqlite_files_and_flags_drops() {
        let src_path = std::env::temp_dir().join(format!("dbmng-mcp-src-{}.db", Uuid::new_v4()));
        let tgt_path = std::env::temp_dir().join(format!("dbmng-mcp-tgt-{}.db", Uuid::new_v4()));
        let src_str = src_path.to_string_lossy().to_string();
        let tgt_str = tgt_path.to_string_lossy().to_string();

        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        let s1 = core
            .open_session(ConnectionRef::SqlitePath(&src_str), None)
            .await
            .unwrap();
        let mut st1 = core
            .execute_sql(
                s1,
                "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL, role TEXT);
                 CREATE TABLE events (id INTEGER PRIMARY KEY);",
                QueryOptions::default(),
            )
            .await
            .unwrap();
        while st1.events.recv().await.is_some() {}
        core.close_session(s1).await.unwrap();

        let s2 = core
            .open_session(ConnectionRef::SqlitePath(&tgt_str), None)
            .await
            .unwrap();
        let mut st2 = core
            .execute_sql(
                s2,
                "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL);
                 CREATE TABLE legacy (id INTEGER PRIMARY KEY);",
                QueryOptions::default(),
            )
            .await
            .unwrap();
        while st2.events.recv().await.is_some() {}
        core.close_session(s2).await.unwrap();

        let ctx = McpContext::new(
            core,
            McpConfig {
                allow_sqlite_paths: true,
                ..Default::default()
            },
        );
        let out = ctx
            .tool_diff(&json!({
                "source_connection": src_str,
                "target_connection": tgt_str,
                "refresh": true
            }))
            .await
            .unwrap();
        let _ = std::fs::remove_file(&src_path);
        let _ = std::fs::remove_file(&tgt_path);

        let payload: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(payload["is_empty"], false);
        assert_eq!(payload["added_tables"], json!(["events"]));
        assert_eq!(payload["removed_tables"], json!(["legacy"]));
        assert_eq!(payload["modified_tables"][0]["name"], "users");
        assert!(
            payload["destructive_changes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["kind"] == "drop_table" && d["object"] == "legacy")
        );
    }

    #[tokio::test]
    async fn tool_diff_enforces_connection_allowlist() {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        let ctx = McpContext::new(
            core,
            McpConfig {
                allowed_connections: vec![":memory:".to_string()],
                ..Default::default()
            },
        );
        let err = ctx
            .tool_diff(&json!({
                "source_connection": ":memory:",
                "target_connection": "/tmp/not-allowed.sqlite"
            }))
            .await
            .expect_err("target path must be blocked by allowlist");
        assert!(err.contains("disabled") || err.contains("allow-sqlite-paths"));
    }

    #[test]
    fn tool_definitions_expose_inspect_query_and_diff() {
        let defs = crate::mcp::tools::tool_definitions();
        let names: Vec<&str> = defs
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, vec!["inspect", "query", "diff"]);
    }
}
