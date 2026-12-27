use std::path::{Component, Path, PathBuf};

use dbmng_core::{ConnectionRef, CoreError, DbmngCore, SessionId};
use dbmng_database::{ConnectionConfig, DatabaseEngine, DbError};
use uuid::Uuid;

use super::context::McpContext;

pub(super) enum ResolvedTarget {
    Saved(Box<ConnectionConfig>),
    SqlitePath {
        raw: String,
        canonical: String,
        cache_key: String,
    },
}

pub(super) struct CachedSession {
    pub(super) id: SessionId,
    pub(super) cache_key: (String, Option<String>),
    pub(super) engine: DatabaseEngine,
}

impl McpContext {
    pub(super) fn is_connection_allowed(&self, cfg: &ConnectionConfig) -> bool {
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

    pub(super) fn resolve_target(&self, conn_target: &str) -> Result<ResolvedTarget, String> {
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

    pub(super) async fn evict_session(&self, cache_key: &(String, Option<String>), sid: SessionId) {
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

    pub(super) async fn get_or_open_session(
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

pub(super) fn is_stale_session_error(err: &CoreError) -> bool {
    match err {
        CoreError::SessionNotFound(_) => true,
        CoreError::Database(db_err) => is_stale_db_error(db_err),
        _ => false,
    }
}

pub(super) fn is_stale_db_error(err: &DbError) -> bool {
    err.is_connection_lost() || is_connection_lost_message(&err.to_string())
}

pub(super) async fn resolve_context(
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::{Value, json};

    use super::*;
    use crate::mcp::McpConfig;
    use crate::mcp::tools::InFlightRequest;

    fn new_ctx(cfg: McpConfig) -> McpContext {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        McpContext::new(core, cfg)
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
}
