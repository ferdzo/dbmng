use dbmng_database::DatabaseEngine;
use serde_json::{Value, json};

use super::context::McpContext;
use super::session::{is_stale_session_error, resolve_context};

const INLINE_COLS_TABLE_LIMIT: usize = 15;
const MAX_LISTED_TABLES: usize = 200;

impl McpContext {
    /// Unified discovery tool:
    /// - No `connection` -> list saved profiles (local SQLite only, never connects).
    /// - `connection` + `tables` -> return `CREATE TABLE` DDL for one or more tables.
    /// - `connection` (without `tables`) -> return databases + tables (with inline column
    ///   names when <= 15 tables) in a single round-trip.
    pub(super) async fn tool_inspect(&self, args: &Value) -> Result<String, String> {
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
        let refresh = args
            .get("refresh")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let requested_tables = extract_table_list(args);
        if !requested_tables.is_empty() {
            return self
                .inspect_tables_ddl(conn, database, schema, &requested_tables, refresh)
                .await;
        }

        let (mut active_sess, dbs, mut active_db, mut active_ns, mut tables) = {
            let mut last_err = String::new();
            let mut loaded = None;
            for attempt in 0..2 {
                let sess = self.get_or_open_session(conn, database).await?;
                let dbs = match self.core.list_databases(sess.id, refresh).await {
                    Ok(dbs) => dbs,
                    Err(e) if attempt == 0 && is_stale_session_error(&e) => {
                        self.evict_session(&sess.cache_key, sess.id).await;
                        last_err = e.to_string();
                        continue;
                    }
                    Err(e) => return Err(format!("Failed to list databases: {e}")),
                };

                let (db, ns) = resolve_context(&self.core, sess.id, database, schema).await;
                let tables = match self.core.list_tables(sess.id, &db, &ns, refresh).await {
                    Ok(t) => t,
                    Err(e) if attempt == 0 && is_stale_session_error(&e) => {
                        self.evict_session(&sess.cache_key, sess.id).await;
                        last_err = e.to_string();
                        continue;
                    }
                    Err(e) => {
                        return Err(format!("Failed to list tables in '{db}.{ns}': {e}"));
                    }
                };
                loaded = Some((sess, dbs, db, ns, tables));
                break;
            }
            match loaded {
                Some(v) => v,
                None => return Err(last_err),
            }
        };
        let db_names: Vec<String> = dbs.iter().map(|d| d.name.clone()).collect();

        // If database wasn't specified and the default maintenance DB has 0 tables,
        // automatically inspect the first non-system user database in this same call.
        if database.is_none()
            && tables.is_empty()
            && active_sess.engine != DatabaseEngine::Sqlite
            && let Some(user_db) = db_names
                .iter()
                .find(|d| *d != &active_db && !is_system_db(d))
                .cloned()
            && let Ok(user_sess) = self.get_or_open_session(conn, Some(&user_db)).await
        {
            let (u_db, u_ns) =
                resolve_context(&self.core, user_sess.id, Some(&user_db), schema).await;
            if let Ok(user_tables) = self
                .core
                .list_tables(user_sess.id, &u_db, &u_ns, refresh)
                .await
            {
                active_sess = user_sess;
                active_db = u_db;
                active_ns = u_ns;
                tables = user_tables;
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
                match self
                    .core
                    .table_details(active_sess.id, &active_db, &t.namespace, &t.name, refresh)
                    .await
                {
                    Ok(d) => {
                        let cols: Vec<String> = d
                            .columns
                            .into_iter()
                            .map(|c| {
                                if c.is_primary_key {
                                    format!("{} (PK, {})", c.name, c.data_type)
                                } else {
                                    format!("{} ({})", c.name, c.data_type)
                                }
                            })
                            .collect();
                        out_tables.push(json!({
                            "schema": t.namespace,
                            "name": t.name,
                            "kind": format!("{:?}", t.kind),
                            "columns": cols,
                        }));
                    }
                    Err(e) if is_stale_session_error(&e) => {
                        self.evict_session(&active_sess.cache_key, active_sess.id)
                            .await;
                        return Err(format!("Failed to inspect table '{}': {e}", t.name));
                    }
                    Err(e) => {
                        out_tables.push(json!({
                            "schema": t.namespace,
                            "name": t.name,
                            "kind": format!("{:?}", t.kind),
                            "columns": Value::Null,
                            "columns_error": e.to_string(),
                        }));
                    }
                }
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
        &self,
        conn: &str,
        database: Option<&str>,
        schema: Option<&str>,
        requested_tables: &[String],
        refresh: bool,
    ) -> Result<String, String> {
        let mut last_err = String::new();
        for attempt in 0..2 {
            let sess = self.get_or_open_session(conn, database).await?;
            let (db_name, default_ns) =
                resolve_context(&self.core, sess.id, database, schema).await;

            let mut parts = Vec::with_capacity(requested_tables.len());
            let mut retry = false;
            for raw_table in requested_tables {
                let (ns, table_name) = match raw_table.split_once('.') {
                    Some((s, t)) if schema.is_none() => (s.to_string(), t.to_string()),
                    _ => (default_ns.clone(), raw_table.clone()),
                };
                let details = match self
                    .core
                    .table_details(sess.id, &db_name, &ns, &table_name, refresh)
                    .await
                {
                    Ok(d) => d,
                    Err(e) if attempt == 0 && is_stale_session_error(&e) => {
                        self.evict_session(&sess.cache_key, sess.id).await;
                        last_err = format!("{raw_table}: {e}");
                        retry = true;
                        break;
                    }
                    Err(e) => return Err(format!("{raw_table}: {e}")),
                };
                let ddl = details
                    .render_ddl(
                        sess.engine,
                        (!ns.is_empty()).then_some(ns.as_str()),
                        &table_name,
                    )
                    .unwrap_or_else(|| serde_json::to_string_pretty(&details).unwrap_or_default());
                parts.push(ddl);
            }
            if !retry {
                return Ok(parts.join("\n\n"));
            }
        }
        Err(last_err)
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
        "postgres"
            | "template0"
            | "template1"
            | "mysql"
            | "information_schema"
            | "performance_schema"
            | "sys"
    )
}
