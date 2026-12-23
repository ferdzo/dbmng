use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use dbmng_core::{
    ConnectionRef, CoreError, DbmngCore, ExecutionEvent, ExecutionId, ExecutionOptions, SessionId,
};
use dbmng_database::{
    ColumnMeta, ConnectionConfig, DatabaseEngine, DbError, DbValue, MutexExt, QueryEvent,
    QueryOptions,
};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use uuid::Uuid;

use super::McpConfig;

const MAX_CELL_BYTES: usize = 4096;
const HARD_MAX_ROWS: usize = 1000;
const INLINE_COLS_TABLE_LIMIT: usize = 15;
const MAX_LISTED_TABLES: usize = 200;

/// Cancellation handle tracked per in-flight JSON-RPC request.
pub struct InFlightRequest {
    cancelled: AtomicBool,
    notify: Notify,
    execution_id: StdMutex<Option<ExecutionId>>,
}

impl InFlightRequest {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            notify: Notify::new(),
            execution_id: StdMutex::new(None),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub async fn cancelled(&self) {
        let notified = self.notify.notified();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }

    fn set_execution_id(&self, id: ExecutionId) {
        let mut slot = self.execution_id.lock_ignore_poison();
        *slot = Some(id);
    }

    fn mark_cancelled(&self) -> Option<ExecutionId> {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
        let slot = self.execution_id.lock_ignore_poison();
        *slot
    }
}

/// Stateful per-process MCP context holding lazy reusable sessions and in-flight requests.
pub struct McpContext {
    core: Arc<DbmngCore>,
    config: McpConfig,
    sessions: AsyncMutex<HashMap<(String, Option<String>), SessionId>>,
    in_flight: StdMutex<HashMap<String, Arc<InFlightRequest>>>,
}

impl McpContext {
    pub fn new(core: Arc<DbmngCore>, config: McpConfig) -> Self {
        Self {
            core,
            config,
            sessions: AsyncMutex::new(HashMap::new()),
            in_flight: StdMutex::new(HashMap::new()),
        }
    }

    pub fn register_request(&self, req_id: &Value) -> Option<Arc<InFlightRequest>> {
        let key = req_id.to_string();
        let mut map = self.in_flight.lock_ignore_poison();
        if map.contains_key(&key) {
            return None;
        }
        let handle = Arc::new(InFlightRequest::new());
        map.insert(key, Arc::clone(&handle));
        Some(handle)
    }

    pub fn finish_request(&self, req_id: &Value) {
        let mut map = self.in_flight.lock_ignore_poison();
        map.remove(&req_id.to_string());
    }

    /// Cancel a specific in-flight request by JSON-RPC `requestId`, or all if `None`.
    pub async fn cancel_request(&self, request_id: Option<&Value>) {
        let exec_ids: Vec<ExecutionId> = {
            let map = self.in_flight.lock_ignore_poison();
            match request_id {
                Some(id) => map
                    .get(&id.to_string())
                    .and_then(|req| req.mark_cancelled())
                    .into_iter()
                    .collect(),
                None => map
                    .values()
                    .filter_map(|req| req.mark_cancelled())
                    .collect(),
            }
        };

        for exec_id in exec_ids {
            let _ = self.core.cancel(exec_id).await;
        }
    }

    pub async fn call_tool(&self, name: &str, args: &Value, request: &InFlightRequest) -> Value {
        let res = match name {
            "inspect" => self.tool_inspect(args).await,
            "query" => self.tool_query(args, request).await,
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

    fn is_sqlite_path_allowed(&self, raw: &str, canonical: &str) -> bool {
        if self.config.allow_sqlite_paths {
            return true;
        }
        self.config.allowed_connections.iter().any(|allowed| {
            let a = allowed.trim();
            if raw == ":memory:" {
                a == ":memory:"
            } else {
                a == raw || a == canonical
            }
        })
    }

    fn resolve_target(&self, conn_target: &str) -> Result<ResolvedTarget, String> {
        let trimmed = conn_target.trim();
        if trimmed.is_empty() {
            return Err("Missing required string argument 'connection'".to_string());
        }

        // Always check saved profiles first (by UUID or case-insensitive name)
        // before falling back to ad-hoc SQLite paths.
        let saved = self.core.list_connections().map_err(|e| e.to_string())?;
        if let Ok(id) = Uuid::parse_str(trimmed)
            && let Some(cfg) = saved.iter().find(|c| c.id == id).cloned()
        {
            if !self.is_connection_allowed(&cfg) {
                return Err(format!(
                    "Connection '{}' is not in the MCP allowlist",
                    cfg.name
                ));
            }
            return Ok(ResolvedTarget::Saved(Box::new(cfg)));
        }

        let mut matches = saved
            .into_iter()
            .filter(|c| c.name.eq_ignore_ascii_case(trimmed));
        if let Some(first) = matches.next() {
            if matches.next().is_some() {
                return Err(CoreError::AmbiguousConnection(trimmed.to_string()).to_string());
            }
            if !self.is_connection_allowed(&first) {
                return Err(format!(
                    "Connection '{}' is not in the MCP allowlist",
                    first.name
                ));
            }
            return Ok(ResolvedTarget::Saved(Box::new(first)));
        }

        match ConnectionRef::parse(trimmed) {
            ConnectionRef::SqlitePath(path) => {
                let canonical = canonicalize_sqlite_path(path);
                if !self.is_sqlite_path_allowed(path, &canonical) {
                    return Err(format!(
                        "Ad-hoc SQLite path '{path}' is disabled; pass --allow-sqlite-paths or explicitly allowlist it with -c"
                    ));
                }
                let cache_key = format!("sqlite:{canonical}");
                Ok(ResolvedTarget::SqlitePath {
                    raw: path.to_string(),
                    canonical,
                    cache_key,
                })
            }
            ConnectionRef::Id(_) | ConnectionRef::Name(_) => {
                Err(CoreError::ConnectionNotFound(trimmed.to_string()).to_string())
            }
        }
    }

    async fn evict_session(&self, cache_key: &(String, Option<String>), sid: SessionId) {
        let should_close = {
            let mut sessions = self.sessions.lock().await;
            if sessions.get(cache_key) == Some(&sid) {
                sessions.remove(cache_key);
                true
            } else {
                false
            }
        };
        if should_close {
            let _ = self.core.close_session(sid).await;
        }
    }

    async fn get_or_open_session(
        &self,
        conn_target: &str,
        database: Option<&str>,
    ) -> Result<CachedSession, String> {
        let resolved = self.resolve_target(conn_target)?;
        let (cache_key, open_db_override) = match &resolved {
            ResolvedTarget::SqlitePath {
                raw,
                canonical,
                cache_key,
            } => {
                if let Some(db) = database
                    .filter(|s| !s.is_empty() && *s != "main" && *s != raw && *s != canonical)
                {
                    return Err(format!(
                        "Cannot override SQLite target path with database '{db}'"
                    ));
                }
                ((cache_key.clone(), None), None)
            }
            ResolvedTarget::Saved(cfg) => {
                let db_key = if cfg.engine == DatabaseEngine::Sqlite {
                    let configured = cfg.database.as_deref();
                    if let Some(db) =
                        database.filter(|s| !s.is_empty() && *s != "main" && Some(*s) != configured)
                    {
                        return Err(format!(
                            "Cannot override SQLite target path with database '{db}'"
                        ));
                    }
                    None
                } else {
                    database.filter(|s| !s.is_empty()).map(str::to_string)
                };
                ((cfg.id.to_string(), db_key.clone()), db_key)
            }
        };

        {
            let mut sessions = self.sessions.lock().await;
            if let Some(&sid) = sessions.get(&cache_key) {
                if let Ok(handle) = self.core.session_handle(sid) {
                    return Ok(CachedSession {
                        id: sid,
                        cache_key,
                        engine: handle.engine(),
                    });
                }
                sessions.remove(&cache_key);
            }
        }

        let open_res = match &resolved {
            ResolvedTarget::Saved(cfg) => {
                self.core
                    .open_session_with_read_only(
                        ConnectionRef::Id(cfg.id),
                        open_db_override.as_deref(),
                        !self.config.allow_write,
                    )
                    .await
            }
            ResolvedTarget::SqlitePath { canonical, .. } => {
                self.core
                    .open_session_with_read_only(
                        ConnectionRef::SqlitePath(canonical),
                        None,
                        !self.config.allow_write,
                    )
                    .await
            }
        };
        let sid = open_res.map_err(|e| e.to_string())?;
        let engine = match self.core.session_handle(sid) {
            Ok(h) => h.engine(),
            Err(e) => {
                let _ = self.core.close_session(sid).await;
                return Err(e.to_string());
            }
        };

        let mut sessions = self.sessions.lock().await;
        if let Some(&existing) = sessions.get(&cache_key) {
            if let Ok(existing_handle) = self.core.session_handle(existing) {
                drop(sessions);
                let _ = self.core.close_session(sid).await;
                return Ok(CachedSession {
                    id: existing,
                    cache_key,
                    engine: existing_handle.engine(),
                });
            }
            sessions.remove(&cache_key);
        }
        sessions.insert(cache_key.clone(), sid);
        Ok(CachedSession {
            id: sid,
            cache_key,
            engine,
        })
    }

    /// Unified discovery tool:
    /// - No `connection` -> list saved profiles (local SQLite only, never connects).
    /// - `connection` + `tables` -> return `CREATE TABLE` DDL for one or more tables.
    /// - `connection` (without `tables`) -> return databases + tables (with inline column
    ///   names when <= 15 tables) in a single round-trip.
    async fn tool_inspect(&self, args: &Value) -> Result<String, String> {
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

    async fn tool_query(&self, args: &Value, request: &InFlightRequest) -> Result<String, String> {
        let conn = required_str(args, "connection")?;
        let query = args
            .get("query")
            .or_else(|| args.get("sql"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Missing required parameter 'query'".to_string())?;
        let database = args
            .get("database")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let max_rows = parse_max_rows(args, self.config.default_max_rows)?;

        let mut last_err = String::new();
        for attempt in 0..2 {
            if request.is_cancelled() {
                return Err("Query cancelled".to_string());
            }

            let sess = self.get_or_open_session(conn, database).await?;
            let opts = ExecutionOptions {
                query: QueryOptions {
                    max_rows: Some(max_rows + 1),
                    ..QueryOptions::default()
                },
                read_only: !self.config.allow_write,
            };

            let mut stream = match self
                .core
                .execute_sql_with_options(sess.id, query, opts)
                .await
            {
                Ok(stream) => stream,
                Err(e) if attempt == 0 && is_stale_session_error(&e) => {
                    self.evict_session(&sess.cache_key, sess.id).await;
                    last_err = e.to_string();
                    continue;
                }
                Err(e) => return Err(e.to_string()),
            };
            let exec_id = stream.execution_id;
            request.set_execution_id(exec_id);

            if request.is_cancelled() {
                let _ = self.core.cancel(exec_id).await;
                return Err("Query cancelled".to_string());
            }

            let mut statements: Vec<StatementResult> = Vec::new();
            let mut total_duration_ms = 0u64;
            let mut total_rows = 0usize;
            let mut retry_stale = false;

            loop {
                let next_ev = tokio::select! {
                    biased;
                    _ = request.cancelled() => {
                        let _ = self.core.cancel(exec_id).await;
                        return Err("Query cancelled".to_string());
                    }
                    ev = stream.events.recv() => ev,
                };

                let Some(ev) = next_ev else {
                    break;
                };

                match ev {
                    ExecutionEvent::StatementStarted { index, .. } => {
                        statements.push(StatementResult::new(index));
                    }
                    ExecutionEvent::Query(QueryEvent::Columns(cols)) => {
                        if statements.is_empty() {
                            statements.push(StatementResult::new(0));
                        }
                        if let Some(cur) = statements.last_mut() {
                            cur.columns = cols;
                        }
                    }
                    ExecutionEvent::Query(QueryEvent::RowsBatch(batch)) => {
                        if statements.is_empty() {
                            statements.push(StatementResult::new(0));
                        }
                        if let Some(cur) = statements.last_mut() {
                            for row in batch {
                                if cur.rows.len() < max_rows && total_rows < max_rows {
                                    cur.rows.push(row_to_bounded_json(&cur.columns, &row));
                                    total_rows += 1;
                                } else {
                                    cur.truncated = true;
                                }
                            }
                        }
                    }
                    ExecutionEvent::Query(QueryEvent::Error(err)) => {
                        if is_stale_db_error(&err) {
                            self.evict_session(&sess.cache_key, sess.id).await;
                            let has_output = statements.iter().any(|s| {
                                !s.rows.is_empty() || s.rows_affected.is_some() || s.duration_ms > 0
                            });
                            if attempt == 0
                                && !has_output
                                && !self.config.allow_write
                                && !request.is_cancelled()
                            {
                                last_err = err.to_string();
                                retry_stale = true;
                                break;
                            }
                        }
                        return Err(err.to_string());
                    }
                    ExecutionEvent::StatementFinished {
                        duration_ms: d,
                        rows_affected: aff,
                        ..
                    } => {
                        total_duration_ms += d;
                        if let Some(cur) = statements.last_mut() {
                            cur.duration_ms = d;
                            if aff.is_some() {
                                cur.rows_affected = aff;
                            }
                        }
                    }
                    _ => {}
                }
            }

            if retry_stale {
                drop(stream);
                continue;
            }

            let payload = match statements.len() {
                0 => json!({
                    "columns": [],
                    "row_count": 0,
                    "truncated": false,
                    "rows_affected": null,
                    "duration_ms": total_duration_ms,
                    "rows": [],
                }),
                1 => statements[0].to_json(false),
                count => json!({
                    "statement_count": count,
                    "duration_ms": total_duration_ms,
                    "results": statements.iter().map(|s| s.to_json(true)).collect::<Vec<_>>(),
                }),
            };

            return serde_json::to_string_pretty(&payload).map_err(|e| e.to_string());
        }

        Err(last_err)
    }
}

enum ResolvedTarget {
    Saved(Box<ConnectionConfig>),
    SqlitePath {
        raw: String,
        canonical: String,
        cache_key: String,
    },
}

struct CachedSession {
    id: SessionId,
    cache_key: (String, Option<String>),
    engine: DatabaseEngine,
}

fn canonicalize_sqlite_path(path: &str) -> String {
    if path == ":memory:" {
        return ":memory:".to_string();
    }
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon.to_string_lossy().into_owned();
    }
    let raw_path = Path::new(path);
    let abs = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(raw_path)
    } else {
        raw_path.to_path_buf()
    };
    if let (Some(parent), Some(file_name)) = (abs.parent(), abs.file_name())
        && let Ok(canon_parent) = std::fs::canonicalize(parent)
    {
        return canon_parent.join(file_name).to_string_lossy().into_owned();
    }
    normalize_path_lexical(&abs)
}

fn normalize_path_lexical(path: &Path) -> String {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out.to_string_lossy().into_owned()
}

fn is_connection_lost_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("connection closed")
        || lower.contains("connection lost")
        || lower.contains("broken pipe")
        || lower.contains("connection reset")
        || lower.contains("unexpected eof")
        || lower.contains("socket closed")
        || lower.contains("session expired")
}

fn is_stale_session_error(err: &CoreError) -> bool {
    match err {
        CoreError::SessionNotFound(_) => true,
        CoreError::Database(db_err) => is_stale_db_error(db_err),
        _ => false,
    }
}

fn is_stale_db_error(err: &DbError) -> bool {
    err.is_connection_lost() || is_connection_lost_message(&err.to_string())
}

fn parse_max_rows(args: &Value, default_max_rows: usize) -> Result<usize, String> {
    match args.get("max_rows") {
        None | Some(Value::Null) => Ok(default_max_rows),
        Some(v) => match v.as_u64() {
            Some(n) if (1..=HARD_MAX_ROWS as u64).contains(&n) => Ok(n as usize),
            Some(n) if n > HARD_MAX_ROWS as u64 => Err(format!(
                "Invalid 'max_rows': must be an integer between 1 and {HARD_MAX_ROWS} (got {n})"
            )),
            _ => Err(format!(
                "Invalid 'max_rows': must be a positive integer between 1 and {HARD_MAX_ROWS}"
            )),
        },
    }
}

struct StatementResult {
    index: usize,
    columns: Vec<ColumnMeta>,
    rows: Vec<Value>,
    truncated: bool,
    rows_affected: Option<u64>,
    duration_ms: u64,
}

impl StatementResult {
    fn new(index: usize) -> Self {
        Self {
            index,
            columns: Vec::new(),
            rows: Vec::new(),
            truncated: false,
            rows_affected: None,
            duration_ms: 0,
        }
    }

    fn to_json(&self, include_index: bool) -> Value {
        let col_names: Vec<&str> = self.columns.iter().map(|c| c.name.as_str()).collect();
        if include_index {
            json!({
                "index": self.index,
                "columns": col_names,
                "row_count": self.rows.len(),
                "truncated": self.truncated,
                "rows_affected": self.rows_affected,
                "duration_ms": self.duration_ms,
                "rows": self.rows,
            })
        } else {
            json!({
                "columns": col_names,
                "row_count": self.rows.len(),
                "truncated": self.truncated,
                "rows_affected": self.rows_affected,
                "duration_ms": self.duration_ms,
                "rows": self.rows,
            })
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
        "postgres"
            | "template0"
            | "template1"
            | "mysql"
            | "information_schema"
            | "performance_schema"
            | "sys"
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
                Value::String(format!(
                    "{}… [truncated {} bytes]",
                    &s[..end],
                    s.len() - end
                ))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn new_ctx(cfg: McpConfig) -> McpContext {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        McpContext::new(core, cfg)
    }

    #[tokio::test]
    async fn ad_hoc_sqlite_paths_blocked_by_default() {
        let ctx = new_ctx(McpConfig::default());
        let req = InFlightRequest::new();

        for target in [
            ":memory:",
            "dbmng.db",
            "/tmp/some-test.sqlite",
            "./local.sqlite3",
        ] {
            let res = ctx
                .tool_query(&json!({ "connection": target, "query": "SELECT 1" }), &req)
                .await;
            let err = res.expect_err(&format!("expected {target} to be rejected"));
            assert!(
                err.contains("disabled") || err.contains("allow-sqlite-paths"),
                "unexpected error for {target}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn allowlist_does_not_match_sqlite_basename() {
        let ctx = new_ctx(McpConfig {
            allowed_connections: vec!["mydb.sqlite".to_string()],
            ..Default::default()
        });
        let req = InFlightRequest::new();

        let err = ctx
            .tool_query(
                &json!({ "connection": "/tmp/mydb.sqlite", "query": "SELECT 1" }),
                &req,
            )
            .await
            .expect_err("basename allowlist entry must not match arbitrary directory path");
        assert!(err.contains("disabled") || err.contains("allow-sqlite-paths"));
    }

    #[tokio::test]
    async fn explicit_memory_allowlist_reuses_same_session_and_state() {
        let ctx = new_ctx(McpConfig {
            allow_write: true,
            allowed_connections: vec![":memory:".to_string()],
            ..Default::default()
        });
        let req = InFlightRequest::new();

        let s1 = ctx.get_or_open_session(":memory:", None).await.unwrap();
        let s2 = ctx.get_or_open_session(":memory:", None).await.unwrap();
        assert_eq!(
            s1.id, s2.id,
            "repeated :memory: calls must reuse the same session"
        );

        ctx.tool_query(
            &json!({
                "connection": ":memory:",
                "query": "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT); INSERT INTO items (name) VALUES ('ok');"
            }),
            &req,
        )
        .await
        .unwrap();

        let out = ctx
            .tool_query(
                &json!({
                    "connection": ":memory:",
                    "query": "SELECT name FROM items"
                }),
                &req,
            )
            .await
            .unwrap();
        let payload: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(payload["rows"], json!([{ "name": "ok" }]));
    }

    #[tokio::test]
    async fn sqlite_database_override_cannot_escape_allowlisted_path() {
        let ctx = new_ctx(McpConfig {
            allowed_connections: vec![":memory:".to_string()],
            ..Default::default()
        });
        let req = InFlightRequest::new();

        let err = ctx
            .tool_query(
                &json!({
                    "connection": ":memory:",
                    "database": "/tmp/escape.db",
                    "query": "SELECT 1"
                }),
                &req,
            )
            .await
            .expect_err("database override must not redirect SQLite target path");
        assert!(err.contains("Cannot override SQLite target path"));
    }

    #[tokio::test]
    async fn saved_profile_matched_before_sqlite_path_fallback() {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        let saved = ConnectionConfig::new(
            "mydb.sqlite",
            DatabaseEngine::Postgres,
            "db.example.internal",
            5432,
            "reader",
            Some("app".to_string()),
        );
        core.save_connection(&saved, None).unwrap();

        let ctx = McpContext::new(
            core,
            McpConfig {
                allowed_connections: vec!["MYDB.SQLITE".to_string()],
                ..Default::default()
            },
        );

        let by_name = ctx.resolve_target("mydb.sqlite").unwrap();
        match by_name {
            ResolvedTarget::Saved(cfg) => assert_eq!(cfg.id, saved.id),
            ResolvedTarget::SqlitePath { .. } => {
                panic!("expected saved profile match, got ad-hoc SqlitePath")
            }
        }

        let by_id = ctx.resolve_target(&saved.id.to_string()).unwrap();
        match by_id {
            ResolvedTarget::Saved(cfg) => assert_eq!(cfg.id, saved.id),
            ResolvedTarget::SqlitePath { .. } => {
                panic!("expected saved profile UUID match, got ad-hoc SqlitePath")
            }
        }
    }

    #[tokio::test]
    async fn tool_query_rejects_invalid_max_rows() {
        let ctx = new_ctx(McpConfig {
            allow_sqlite_paths: true,
            ..Default::default()
        });
        let req = InFlightRequest::new();

        for bad in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!("10"),
            json!(1001),
            json!(true),
        ] {
            let err = ctx
                .tool_query(
                    &json!({
                        "connection": ":memory:",
                        "query": "SELECT 1",
                        "max_rows": bad
                    }),
                    &req,
                )
                .await
                .expect_err(&format!("max_rows={bad} should be rejected"));
            assert!(err.contains("max_rows"), "unexpected error: {err}");
        }
    }

    #[tokio::test]
    async fn tool_query_trims_database_argument() {
        let ctx = new_ctx(McpConfig {
            allowed_connections: vec![":memory:".to_string()],
            ..Default::default()
        });
        let req = InFlightRequest::new();

        let out = ctx
            .tool_query(
                &json!({
                    "connection": ":memory:",
                    "database": "  main  ",
                    "query": "SELECT 42 AS answer"
                }),
                &req,
            )
            .await
            .unwrap();
        let payload: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(payload["rows"], json!([{ "answer": 42 }]));
    }

    #[tokio::test]
    async fn stale_cached_session_evicts_and_reconnects_once() {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        let ctx = McpContext::new(
            Arc::clone(&core),
            McpConfig {
                allow_sqlite_paths: true,
                ..Default::default()
            },
        );
        let req = InFlightRequest::new();

        let first = ctx.get_or_open_session(":memory:", None).await.unwrap();
        core.close_session(first.id).await.unwrap();

        let out = ctx
            .tool_query(
                &json!({
                    "connection": ":memory:",
                    "query": "SELECT 7 AS ok"
                }),
                &req,
            )
            .await
            .unwrap();
        let payload: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(payload["rows"], json!([{ "ok": 7 }]));

        let second = ctx.get_or_open_session(":memory:", None).await.unwrap();
        assert_ne!(first.id, second.id);
    }

    #[tokio::test]
    async fn concurrent_get_or_open_session_deduplicates_without_leak() {
        let ctx = Arc::new(new_ctx(McpConfig {
            allow_sqlite_paths: true,
            ..Default::default()
        }));

        let mut handles = Vec::new();
        for _ in 0..8 {
            let c = Arc::clone(&ctx);
            handles.push(tokio::spawn(async move {
                c.get_or_open_session(":memory:", None).await.unwrap().id
            }));
        }

        let mut ids = Vec::new();
        for h in handles {
            ids.push(h.await.unwrap());
        }
        let first = ids[0];
        assert!(
            ids.iter().all(|id| *id == first),
            "all concurrent callers must converge on one SessionId"
        );
        assert_eq!(ctx.sessions.lock().await.len(), 1);
    }

    #[test]
    fn register_request_rejects_duplicate_in_flight_id() {
        let ctx = new_ctx(McpConfig::default());
        let id = json!(42);
        let first = ctx
            .register_request(&id)
            .expect("first registration succeeds");
        assert!(
            ctx.register_request(&id).is_none(),
            "duplicate in-flight id must be rejected"
        );
        assert!(!first.is_cancelled());
        ctx.finish_request(&id);
        assert!(ctx.register_request(&id).is_some());
    }

    #[tokio::test]
    async fn tool_query_caps_total_rows_across_multiple_statements() {
        let ctx = new_ctx(McpConfig {
            allow_sqlite_paths: true,
            ..Default::default()
        });
        let req = InFlightRequest::new();
        let out = ctx
            .tool_query(
                &json!({
                    "connection": ":memory:",
                    "query": "SELECT 1 AS a UNION ALL SELECT 2; SELECT 3 AS b UNION ALL SELECT 4;",
                    "max_rows": 2
                }),
                &req,
            )
            .await
            .unwrap();
        let payload: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(payload["statement_count"], 2);
        let results = payload["results"].as_array().unwrap();
        let total: usize = results
            .iter()
            .map(|r| r["rows"].as_array().unwrap().len())
            .sum();
        assert_eq!(total, 2);
        assert_eq!(results[1]["rows"].as_array().unwrap().len(), 0);
        assert_eq!(results[1]["truncated"], true);
    }
}
