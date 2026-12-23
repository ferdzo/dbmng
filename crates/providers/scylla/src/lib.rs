//! Pure-Rust ScyllaDB & Apache Cassandra provider backed by the official `scylla` async CQL driver.

mod catalog;
mod tls;
mod types;

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dbmng_database::{
    ColumnMeta, ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine,
    DatabaseProvider, DatabaseSession, DbError, DbResult, DbValue, ProviderDescriptor,
    QueryCanceller, QueryEvent, QueryExecutionHandle, QueryOptions, SessionInfo, TransactionState,
};
use futures::StreamExt;
use scylla::client::session::Session;
use scylla::client::session_builder::SessionBuilder;
use scylla::statement::unprepared::Statement;
use scylla::value::Row;
use tokio::sync::{RwLock, mpsc};
use tokio::task::AbortHandle;

use crate::tls::build_tls_context;
use crate::types::{column_type_name, cql_value_to_db_value};

pub(crate) fn map_scylla_err(err: impl std::fmt::Display) -> DbError {
    DbError::query_message(err.to_string())
}

struct TaskCanceller {
    abort_handle: AbortHandle,
}

#[async_trait]
impl QueryCanceller for TaskCanceller {
    async fn cancel(&self) -> DbResult<()> {
        self.abort_handle.abort();
        Ok(())
    }
}

/// Persistent ScyllaDB / Apache Cassandra CQL session.
pub struct ScyllaSession {
    engine: DatabaseEngine,
    pub(crate) session: Arc<Session>,
    pub(crate) active_keyspace: Arc<RwLock<Option<String>>>,
    read_only: bool,
}

fn is_cql_read_only(cql: &str) -> bool {
    let trimmed = cql.trim();
    let head = trimmed
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(
        head.as_str(),
        "SELECT" | "DESCRIBE" | "DESC" | "LIST" | "USE"
    )
}

/// Parse a CQL `USE <keyspace>` statement into `(keyspace_name, case_sensitive)`.
/// Unquoted CQL identifiers fold to lowercase with `case_sensitive = false`;
/// double-quoted identifiers preserve case (with `""` unescaped) and set `case_sensitive = true`.
fn extract_use_keyspace(cql: &str) -> Option<(String, bool)> {
    let trimmed = cql.trim().trim_end_matches(';').trim();
    let split_idx = trimmed.find(char::is_whitespace)?;
    let (first, rest) = trimmed.split_at(split_idx);
    if !first.eq_ignore_ascii_case("USE") {
        return None;
    }
    let arg = rest.trim();
    if arg.is_empty() {
        return None;
    }
    if let Some(after_open) = arg.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = after_open.chars().peekable();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    out.push('"');
                } else {
                    closed = true;
                    break;
                }
            } else {
                out.push(ch);
            }
        }
        if !closed || out.is_empty() || chars.any(|c| !c.is_whitespace()) {
            return None;
        }
        Some((out, true))
    } else {
        if arg.contains(char::is_whitespace) {
            return None;
        }
        Some((arg.to_ascii_lowercase(), false))
    }
}

fn parse_keyspace_arg(raw: &str) -> (String, bool) {
    let s = raw.trim();
    if let Some(after_open) = s.strip_prefix('"')
        && let Some(inner) = after_open.strip_suffix('"')
    {
        return (inner.replace("\"\"", "\""), true);
    }
    (s.to_string(), true)
}

#[async_trait]
impl DatabaseSession for ScyllaSession {
    fn engine(&self) -> DatabaseEngine {
        self.engine
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::cql()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        let active_ks = self.active_keyspace.read().await.clone();
        let (release, cluster) = match self
            .session
            .query_unpaged(
                "SELECT release_version, cluster_name FROM system.local",
                &[],
            )
            .await
        {
            Ok(res) => res
                .into_rows_result()
                .ok()
                .and_then(|r| r.maybe_first_row::<(Option<String>, Option<String>)>().ok())
                .flatten()
                .unwrap_or((None, None)),
            Err(_) => (None, None),
        };

        let label = self.engine.display_name();
        let server_version = match (release, cluster) {
            (Some(v), Some(c)) if !c.is_empty() => format!("{label} {v} ({c})"),
            (Some(v), _) => format!("{label} {v}"),
            _ => label.to_string(),
        };

        Ok(SessionInfo {
            server_version,
            current_database: active_ks.clone(),
            current_namespace: active_ks,
            transaction_state: TransactionState::Idle,
            backend_pid: None,
        })
    }

    async fn ping(&self) -> DbResult<()> {
        self.session
            .query_unpaged("SELECT now() FROM system.local", &[])
            .await
            .map_err(map_scylla_err)?;
        Ok(())
    }

    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle> {
        let trimmed = sql.trim().to_string();
        if self.read_only && !trimmed.is_empty() && !is_cql_read_only(&trimmed) {
            return Err(DbError::query_message(
                "Connection is in read-only mode; write CQL statements are blocked.",
            ));
        }

        let (tx, rx) = mpsc::channel(options.channel_capacity.max(1));
        let session = Arc::clone(&self.session);
        let active_ks = Arc::clone(&self.active_keyspace);

        let join = tokio::spawn(async move {
            let started = Instant::now();
            if trimmed.is_empty() {
                let _ = tx
                    .send(QueryEvent::Complete {
                        rows_affected: None,
                        total_rows_streamed: 0,
                        duration_ms: 0,
                    })
                    .await;
                return;
            }

            // Handle `USE <keyspace>` via driver's dedicated method so all node pools switch.
            if let Some((ks, case_sensitive)) = extract_use_keyspace(&trimmed) {
                match session.use_keyspace(&ks, case_sensitive).await {
                    Ok(()) => {
                        *active_ks.write().await = Some(ks);
                        let _ = tx
                            .send(QueryEvent::Complete {
                                rows_affected: None,
                                total_rows_streamed: 0,
                                duration_ms: started.elapsed().as_millis() as u64,
                            })
                            .await;
                    }
                    Err(e) => {
                        let _ = tx.send(QueryEvent::Error(map_scylla_err(e))).await;
                    }
                }
                return;
            }

            let mut stmt = Statement::new(trimmed.clone());
            let page_size = (options.batch_size.clamp(64, 5000)) as i32;
            stmt.set_page_size(page_size);

            match session.query_iter(stmt, &[]).await {
                Ok(pager) => {
                    let specs = pager.column_specs();
                    let col_count = specs.len();
                    if col_count == 0 {
                        let _ = tx
                            .send(QueryEvent::Complete {
                                rows_affected: None,
                                total_rows_streamed: 0,
                                duration_ms: started.elapsed().as_millis() as u64,
                            })
                            .await;
                        return;
                    }

                    let cols: Vec<ColumnMeta> = specs
                        .iter()
                        .enumerate()
                        .map(|(i, spec)| ColumnMeta {
                            name: spec.name().to_string(),
                            native_type: column_type_name(spec.typ()),
                            nullable: Some(true),
                            ordinal: i,
                        })
                        .collect();

                    if tx.send(QueryEvent::Columns(cols)).await.is_err() {
                        return;
                    }

                    let mut stream = match pager.rows_stream::<Row>() {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = tx.send(QueryEvent::Error(map_scylla_err(e))).await;
                            return;
                        }
                    };

                    let batch_size = options.batch_size.max(1);
                    let mut batch = Vec::with_capacity(batch_size);
                    let mut total_rows = 0usize;

                    while let Some(item) = stream.next().await {
                        match item {
                            Ok(row) => {
                                let decoded: Vec<DbValue> = row
                                    .columns
                                    .into_iter()
                                    .map(|opt| {
                                        opt.map(cql_value_to_db_value).unwrap_or(DbValue::Null)
                                    })
                                    .collect();
                                batch.push(decoded);
                                total_rows += 1;

                                if batch.len() >= batch_size {
                                    let to_send = std::mem::replace(
                                        &mut batch,
                                        Vec::with_capacity(batch_size),
                                    );
                                    if tx.send(QueryEvent::RowsBatch(to_send)).await.is_err() {
                                        return;
                                    }
                                }

                                if let Some(limit) = options.max_rows
                                    && total_rows >= limit
                                {
                                    break;
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(QueryEvent::Error(map_scylla_err(e))).await;
                                return;
                            }
                        }
                    }

                    if !batch.is_empty() && tx.send(QueryEvent::RowsBatch(batch)).await.is_err() {
                        return;
                    }

                    let _ = tx
                        .send(QueryEvent::Complete {
                            rows_affected: None,
                            total_rows_streamed: total_rows,
                            duration_ms: started.elapsed().as_millis() as u64,
                        })
                        .await;
                }
                Err(e) => {
                    let _ = tx.send(QueryEvent::Error(map_scylla_err(e))).await;
                }
            }
        });

        Ok(QueryExecutionHandle {
            events: rx,
            canceller: Some(Arc::new(TaskCanceller {
                abort_handle: join.abort_handle(),
            })),
        })
    }

    async fn begin_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "CQL does not support interactive multi-statement transactions.".into(),
        ))
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "CQL does not support interactive multi-statement transactions.".into(),
        ))
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "CQL does not support interactive multi-statement transactions.".into(),
        ))
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        let (ks, case_sensitive) = parse_keyspace_arg(namespace);
        self.session
            .use_keyspace(&ks, case_sensitive)
            .await
            .map_err(map_scylla_err)?;
        *self.active_keyspace.write().await = Some(ks);
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        Ok(())
    }
}

/// Official pure-Rust ScyllaDB & Apache Cassandra CQL provider.
#[derive(Debug, Clone)]
pub struct ScyllaProvider {
    engine: DatabaseEngine,
}

impl ScyllaProvider {
    pub fn scylla() -> Self {
        Self {
            engine: DatabaseEngine::ScyllaDb,
        }
    }

    pub fn cassandra() -> Self {
        Self {
            engine: DatabaseEngine::Cassandra,
        }
    }
}

async fn connect_session(
    config: &ConnectionConfig,
    credentials: &ConnectionCredentials,
) -> DbResult<Session> {
    let host = if config.host.trim().is_empty() {
        "127.0.0.1"
    } else {
        config.host.trim()
    };
    let port = if config.port == 0 { 9042 } else { config.port };

    let mut builder = SessionBuilder::new()
        .connection_timeout(Duration::from_secs(config.connect_timeout_secs.max(1)));

    // Allow comma-separated contact points in `host` (e.g. "node1,node2:9042").
    for entry in host.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if entry.contains(':') {
            builder = builder.known_node(entry);
        } else {
            builder = builder.known_node(format!("{entry}:{port}"));
        }
    }

    if !config.username.trim().is_empty() {
        builder = builder.user(
            config.username.trim(),
            credentials.password.as_deref().unwrap_or(""),
        );
    }

    if let Some(ks) = config
        .database
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (ks_name, case_sensitive) = parse_keyspace_arg(ks);
        builder = builder.use_keyspace(ks_name, case_sensitive);
    }

    if let Some(tls_ctx) = build_tls_context(&config.tls)? {
        builder = builder.tls_context(Some(tls_ctx));
    }

    builder
        .build()
        .await
        .map_err(|e| DbError::ConnectionFailed(format!("CQL connection failed: {e}")))
}

#[async_trait]
impl DatabaseProvider for ScyllaProvider {
    fn engine(&self) -> DatabaseEngine {
        self.engine
    }

    fn descriptor(&self) -> ProviderDescriptor {
        self.engine.descriptor()
    }

    async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<String> {
        let session = connect_session(config, credentials).await?;
        let version = session
            .query_unpaged("SELECT release_version FROM system.local", &[])
            .await
            .ok()
            .and_then(|r| r.into_rows_result().ok())
            .and_then(|r| r.maybe_first_row::<(Option<String>,)>().ok())
            .flatten()
            .and_then(|(v,)| v);

        let label = self.engine.display_name();
        Ok(match version {
            Some(v) => format!("{label} {v}"),
            None => label.to_string(),
        })
    }

    async fn connect(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        let session = connect_session(config, credentials).await?;
        let active_ks = config
            .database
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        Ok(Arc::new(ScyllaSession {
            engine: self.engine,
            session: Arc::new(session),
            active_keyspace: Arc::new(RwLock::new(active_ks)),
            read_only: config.read_only,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_descriptors_and_cql_helpers() {
        let scylla = ScyllaProvider::scylla();
        assert_eq!(scylla.engine(), DatabaseEngine::ScyllaDb);
        assert_eq!(scylla.descriptor().default_port, 9042);
        assert_eq!(scylla.descriptor().icon_asset, "engines/scylladb.svg");

        let cassandra = ScyllaProvider::cassandra();
        assert_eq!(cassandra.engine(), DatabaseEngine::Cassandra);
        assert_eq!(cassandra.descriptor().default_port, 9042);
        assert_eq!(cassandra.descriptor().icon_asset, "engines/cassandra.svg");

        assert!(is_cql_read_only("SELECT * FROM ks.users ALLOW FILTERING"));
        assert!(is_cql_read_only("DESCRIBE KEYSPACES"));
        assert!(!is_cql_read_only("INSERT INTO ks.users (id) VALUES (1)"));
        assert!(!is_cql_read_only("DROP TABLE ks.users"));
        assert_eq!(
            extract_use_keyspace("USE \"my_ks\";"),
            Some(("my_ks".to_string(), true))
        );
        assert_eq!(
            extract_use_keyspace("USE MyKeyspace;"),
            Some(("mykeyspace".to_string(), false))
        );
        assert_eq!(
            extract_use_keyspace("USE \"MyKeyspace\""),
            Some(("MyKeyspace".to_string(), true))
        );
        assert_eq!(
            extract_use_keyspace("USE \"a\"\"b\";"),
            Some(("a\"b".to_string(), true))
        );
        assert_eq!(extract_use_keyspace("USE \"unterminated"), None);
    }
}
