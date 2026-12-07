//! Pure-Rust async Redis & Valkey provider (RESP2/RESP3 over Tokio + rustls).

mod commands;
mod format;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ColumnInfo, ConnectionConfig, ConnectionCredentials, DatabaseCapabilities,
    DatabaseEngine, DatabaseInfo, DatabaseProvider, DatabaseSession, DbError, DbResult,
    NamespaceInfo, ProviderDescriptor, QueryEvent, QueryExecutionHandle, QueryOptions, RoutineInfo,
    SessionInfo, StructuredDbError, TableDetails, TableInfo, TableKind, TransactionState,
};
use redis::aio::MultiplexedConnection;
use tokio::sync::{mpsc, Mutex};

const NAMESPACE_SCAN_BUDGET: usize = 300;
const KEYS_PER_PREFIX_LIMIT: usize = 50;
const ROOT_PREFIX_LABEL: &str = "(root)";

/// Database provider supporting both Redis and Valkey over RESP.
pub struct RedisProvider {
    engine: DatabaseEngine,
}

impl RedisProvider {
    pub fn redis() -> Self {
        Self {
            engine: DatabaseEngine::Redis,
        }
    }

    pub fn valkey() -> Self {
        Self {
            engine: DatabaseEngine::Valkey,
        }
    }
}

#[async_trait]
impl DatabaseProvider for RedisProvider {
    fn engine(&self) -> DatabaseEngine {
        self.engine
    }

    fn descriptor(&self) -> ProviderDescriptor {
        match self.engine {
            DatabaseEngine::Valkey => ProviderDescriptor {
                engine: DatabaseEngine::Valkey,
                display_name: "Valkey",
                description: "In-memory key-value store",
                aliases: &["valkey", "kv", "cache", "resp"],
                icon_asset: "engines/valkey.svg",
                brand_color_hex: 0x4F6DF5,
                default_port: 6379,
                default_username: "",
                is_file_based: false,
                capabilities: DatabaseCapabilities::redis(),
            },
            _ => ProviderDescriptor {
                engine: DatabaseEngine::Redis,
                display_name: "Redis",
                description: "In-memory key-value store",
                aliases: &["redis", "kv", "cache", "resp"],
                icon_asset: "engines/redis.svg",
                brand_color_hex: 0xDC382D,
                default_port: 6379,
                default_username: "",
                is_file_based: false,
                capabilities: DatabaseCapabilities::redis(),
            },
        }
    }

    async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<String> {
        let session = self.connect(config, credentials).await?;
        let info = session.session_info().await?;
        let _ = session.close().await;
        Ok(info.server_version)
    }

    async fn connect(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        let db_index = parse_db_index(config.database.as_deref());
        let url = build_redis_url(config, credentials, db_index);
        let client =
            redis::Client::open(url).map_err(|e| DbError::ConnectionFailed(e.to_string()))?;

        let timeout = Duration::from_secs(config.connect_timeout_secs.max(3));
        let mut conn = tokio::time::timeout(timeout, client.get_multiplexed_async_connection())
            .await
            .map_err(|_| {
                DbError::Timeout(format!(
                    "Timed out connecting to {}:{}",
                    config.host, config.port
                ))
            })?
            .map_err(|e| {
                let msg = e.to_string();
                if msg.contains("WRONGPASS") || msg.contains("NOAUTH") {
                    DbError::AuthenticationFailed(msg)
                } else {
                    DbError::ConnectionFailed(msg)
                }
            })?;

        let server_version = fetch_server_version(&mut conn, self.engine).await;
        Ok(Arc::new(RedisSession {
            engine: self.engine,
            conn,
            current_db: Arc::new(Mutex::new(db_index)),
            server_version,
        }))
    }
}

pub struct RedisSession {
    engine: DatabaseEngine,
    /// `MultiplexedConnection` is cheap to clone and safe for concurrent requests (zero lock contention).
    conn: MultiplexedConnection,
    current_db: Arc<Mutex<u16>>,
    server_version: String,
}

#[async_trait]
impl CatalogProvider for RedisSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let current = *self.current_db.lock().await;
        let mut conn = self.conn.clone();

        // Parse `INFO keyspace` so we only list non-empty DBs (plus the active DB),
        // avoiding 16 cluttered empty db0..db15 nodes.
        let keyspace: String = redis::cmd("INFO")
            .arg("keyspace")
            .query_async(&mut conn)
            .await
            .unwrap_or_default();

        let mut db_indices = BTreeSet::new();
        db_indices.insert(current);
        for line in keyspace.lines() {
            let trimmed = line.trim();
            if let Some((name, _rest)) = trimmed.split_once(':')
                && let Some(num) = name.strip_prefix("db").and_then(|s| s.parse::<u16>().ok())
            {
                db_indices.insert(num);
            }
        }

        Ok(db_indices
            .into_iter()
            .map(|idx| DatabaseInfo {
                name: format!("db{idx}"),
                is_current: idx == current,
            })
            .collect())
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        let db_idx = parse_db_index(Some(database));
        let mut conn = self.conn.clone();
        select_db(&mut conn, db_idx).await?;

        // Fast bounded SCAN to discover `:` key-prefix namespaces (e.g. `audit:events-api-registry`).
        let mut prefixes = BTreeSet::new();
        let mut cursor: u64 = 0;
        let mut seen = 0usize;

        for _ in 0..30 {
            let (next_cursor, batch): (u64, Vec<String>) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("COUNT")
                .arg(100)
                .query_async(&mut conn)
                .await
                .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?;

            seen += batch.len();
            for key in batch {
                prefixes.insert(extract_key_prefix(&key));
            }
            cursor = next_cursor;
            if cursor == 0 || seen >= NAMESPACE_SCAN_BUDGET || prefixes.len() >= 40 {
                break;
            }
        }

        let db_label = format!("db{db_idx}");
        Ok(prefixes
            .into_iter()
            .map(|prefix| NamespaceInfo {
                database: db_label.clone(),
                name: prefix,
                is_system: false,
            })
            .collect())
    }

    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        let db_idx = parse_db_index(Some(database));
        let mut conn = self.conn.clone();
        select_db(&mut conn, db_idx).await?;

        let mut keys = Vec::with_capacity(KEYS_PER_PREFIX_LIMIT);
        let mut cursor: u64 = 0;
        let is_root = namespace.is_empty() || namespace == ROOT_PREFIX_LABEL;
        let pattern = if is_root {
            None
        } else {
            Some(format!("{namespace}:*"))
        };

        for _ in 0..5 {
            let mut cmd = redis::cmd("SCAN");
            cmd.arg(cursor);
            if let Some(pat) = &pattern {
                cmd.arg("MATCH").arg(pat);
            }
            cmd.arg("COUNT").arg(KEYS_PER_PREFIX_LIMIT);

            let (next_cursor, batch): (u64, Vec<String>) = cmd
                .query_async(&mut conn)
                .await
                .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?;

            for k in batch {
                if is_root && k.contains(':') {
                    continue;
                }
                keys.push(k);
                if keys.len() >= KEYS_PER_PREFIX_LIMIT {
                    break;
                }
            }
            cursor = next_cursor;
            if cursor == 0 || keys.len() >= KEYS_PER_PREFIX_LIMIT {
                break;
            }
        }

        keys.sort();
        keys.dedup();
        keys.truncate(KEYS_PER_PREFIX_LIMIT);

        // Pipeline TYPE for all scanned keys in a single round-trip.
        let types: Vec<String> = if keys.is_empty() {
            Vec::new()
        } else {
            let mut pipe = redis::pipe();
            for k in &keys {
                pipe.cmd("TYPE").arg(k);
            }
            pipe.query_async(&mut conn).await.unwrap_or_default()
        };

        let db_label = format!("db{db_idx}");
        let ns_label = if namespace.is_empty() {
            ROOT_PREFIX_LABEL.to_string()
        } else {
            namespace.to_string()
        };

        Ok(keys
            .into_iter()
            .enumerate()
            .map(|(idx, key)| TableInfo {
                database: db_label.clone(),
                namespace: ns_label.clone(),
                name: key,
                kind: TableKind::Key,
                estimated_rows: None,
                comment: types.get(idx).cloned(),
            })
            .collect())
    }

    async fn list_routines(&self, _database: &str, _namespace: &str) -> DbResult<Vec<RoutineInfo>> {
        Ok(Vec::new())
    }

    async fn get_table_details(
        &self,
        database: &str,
        _namespace: &str,
        table: &str,
    ) -> DbResult<TableDetails> {
        let db_idx = parse_db_index(Some(database));
        let mut conn = self.conn.clone();
        select_db(&mut conn, db_idx).await?;

        // Pipeline TYPE, TTL, and OBJECT ENCODING in 1 round-trip.
        let (key_type, ttl, encoding): (String, i64, Option<String>) = redis::pipe()
            .cmd("TYPE")
            .arg(table)
            .cmd("TTL")
            .arg(table)
            .cmd("OBJECT")
            .arg("ENCODING")
            .arg(table)
            .query_async(&mut conn)
            .await
            .unwrap_or_else(|_| ("unknown".to_string(), -1, None));

        let (len_cmd, read_cmd) = match key_type.as_str() {
            "hash" => (
                Some("HLEN"),
                format!("HGETALL {}", self.engine.quote_identifier(table)),
            ),
            "list" => (
                Some("LLEN"),
                format!("LRANGE {} 0 99", self.engine.quote_identifier(table)),
            ),
            "set" => (
                Some("SCARD"),
                format!("SMEMBERS {}", self.engine.quote_identifier(table)),
            ),
            "zset" => (
                Some("ZCARD"),
                format!(
                    "ZRANGE {} 0 99 WITHSCORES",
                    self.engine.quote_identifier(table)
                ),
            ),
            "stream" => (
                Some("XLEN"),
                format!("XRANGE {} - + COUNT 100", self.engine.quote_identifier(table)),
            ),
            _ => (
                Some("STRLEN"),
                format!("GET {}", self.engine.quote_identifier(table)),
            ),
        };

        let length_val: Option<i64> = match len_cmd {
            Some(c) => redis::cmd(c).arg(table).query_async(&mut conn).await.ok(),
            None => None,
        };

        let ttl_label = match ttl {
            -1 => "persistent (no expiry)".to_string(),
            -2 => "missing / expired".to_string(),
            s => format!("{s}s"),
        };
        let encoding_label = encoding.unwrap_or_else(|| "—".to_string());

        let summary_ddl = format!(
            "-- Key: {table}\n-- Type: {key_type}\n-- Encoding: {encoding_label}\n-- TTL: {ttl_label}\n-- Length: {}\n\n{read_cmd}",
            length_val
                .map(|n| n.to_string())
                .unwrap_or_else(|| "—".to_string())
        );

        let columns = vec![
            ColumnInfo {
                name: "type".into(),
                data_type: key_type,
                nullable: false,
                default_value: None,
                is_primary_key: false,
                ordinal_position: 1,
                comment: None,
            },
            ColumnInfo {
                name: "ttl".into(),
                data_type: ttl_label,
                nullable: false,
                default_value: None,
                is_primary_key: false,
                ordinal_position: 2,
                comment: None,
            },
            ColumnInfo {
                name: "encoding".into(),
                data_type: encoding_label,
                nullable: true,
                default_value: None,
                is_primary_key: false,
                ordinal_position: 3,
                comment: None,
            },
            ColumnInfo {
                name: "length".into(),
                data_type: length_val
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "—".to_string()),
                nullable: true,
                default_value: None,
                is_primary_key: false,
                ordinal_position: 4,
                comment: None,
            },
        ];

        Ok(TableDetails {
            columns,
            ddl: Some(summary_ddl),
            ..Default::default()
        })
    }
}

#[async_trait]
impl DatabaseSession for RedisSession {
    fn engine(&self) -> DatabaseEngine {
        self.engine
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::redis()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        let db = format!("db{}", *self.current_db.lock().await);
        Ok(SessionInfo {
            server_version: self.server_version.clone(),
            current_database: Some(db.clone()),
            current_namespace: Some(db),
            transaction_state: TransactionState::Idle,
            backend_pid: None,
        })
    }

    async fn ping(&self) -> DbResult<()> {
        let mut conn = self.conn.clone();
        let _: String = redis::cmd("PING")
            .query_async(&mut conn)
            .await
            .map_err(|e| DbError::ConnectionLost(e.to_string()))?;
        Ok(())
    }

    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle> {
        let args = commands::parse_command_args(sql.trim())
            .map_err(|e| DbError::QueryError(StructuredDbError::new(e)))?;
        let Some(cmd) = commands::build_cmd(&args) else {
            return Err(DbError::QueryError(StructuredDbError::new(
                "Empty Redis/Valkey command",
            )));
        };

        let cmd_upper = args[0].to_ascii_uppercase();
        let mut conn = self.conn.clone();
        let current_db = Arc::clone(&self.current_db);
        let (tx, rx) = mpsc::channel(options.channel_capacity.max(4));

        tokio::spawn(async move {
            let started = Instant::now();
            let result = cmd.query_async::<redis::Value>(&mut conn).await;

            match result {
                Ok(val) => {
                    if cmd_upper == "SELECT"
                        && let Some(idx) = args.get(1).and_then(|s| s.parse::<u16>().ok())
                    {
                        *current_db.lock().await = idx;
                    }

                    let (cols, mut rows) = if cmd_upper == "SCAN" {
                        enrich_scan_result(&mut conn, val).await
                    } else {
                        format::resp_to_table(&cmd_upper, &args, val)
                    };
                    if let Some(limit) = options.max_rows {
                        rows.truncate(limit);
                    }
                    let total = rows.len();
                    let _ = tx.send(QueryEvent::Columns(cols)).await;
                    let chunk_size = options.batch_size.max(1);
                    for chunk in rows.chunks(chunk_size) {
                        if tx.send(QueryEvent::RowsBatch(chunk.to_vec())).await.is_err() {
                            return;
                        }
                    }
                    let _ = tx
                        .send(QueryEvent::Complete {
                            rows_affected: None,
                            total_rows_streamed: total,
                            duration_ms: started.elapsed().as_millis() as u64,
                        })
                        .await;
                }
                Err(e) => {
                    let _ = tx
                        .send(QueryEvent::Error(DbError::QueryError(
                            StructuredDbError::new(e.to_string()),
                        )))
                        .await;
                }
            }
        });

        Ok(QueryExecutionHandle {
            events: rx,
            canceller: None,
        })
    }

    async fn begin_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "Explicit SQL transactions are not supported on Redis/Valkey".into(),
        ))
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "Explicit SQL transactions are not supported on Redis/Valkey".into(),
        ))
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "Explicit SQL transactions are not supported on Redis/Valkey".into(),
        ))
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        let idx = parse_db_index(Some(namespace));
        let mut conn = self.conn.clone();
        select_db(&mut conn, idx).await?;
        *self.current_db.lock().await = idx;
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        Ok(())
    }
}

/// Extract a clean namespace prefix from a Redis key (everything before the last `:`).
/// e.g. `audit:events-api-registry:222224` -> `audit:events-api-registry`; `mykey` -> `(root)`.
fn extract_key_prefix(key: &str) -> String {
    match key.rfind(':') {
        Some(pos) if pos > 0 => key[..pos].to_string(),
        _ => ROOT_PREFIX_LABEL.to_string(),
    }
}

/// Enrich a `SCAN` result `[cursor, [keys...]]` with pipelined `TYPE` and `TTL`
/// in a single round-trip so `SCAN` renders as a DataGrip-style key grid (`cursor | key | type | ttl`).
async fn enrich_scan_result(
    conn: &mut MultiplexedConnection,
    val: redis::Value,
) -> (Vec<dbmng_database::ColumnMeta>, Vec<Vec<dbmng_database::DbValue>>) {
    use dbmng_database::{ColumnMeta, DbValue};

    let redis::Value::Array(mut items) = val else {
        return format::resp_to_table("SCAN", &[], val);
    };
    if items.len() != 2 {
        return format::resp_to_table("SCAN", &[], redis::Value::Array(items));
    }
    let keys_val = items.pop().unwrap_or(redis::Value::Nil);
    let cursor_val = items.pop().unwrap_or(redis::Value::Nil);

    let cursor_str = match cursor_val {
        redis::Value::BulkString(b) => String::from_utf8_lossy(&b).into_owned(),
        redis::Value::SimpleString(s) => s,
        redis::Value::Int(i) => i.to_string(),
        _ => "0".to_string(),
    };
    let keys: Vec<String> = match keys_val {
        redis::Value::Array(arr) => arr
            .into_iter()
            .filter_map(|v| match v {
                redis::Value::BulkString(b) => Some(String::from_utf8_lossy(&b).into_owned()),
                redis::Value::SimpleString(s) => Some(s),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };

    let mut types = vec![String::new(); keys.len()];
    let mut ttls = vec![-1i64; keys.len()];
    if !keys.is_empty() && keys.len() <= 200 {
        let mut type_pipe = redis::pipe();
        let mut ttl_pipe = redis::pipe();
        for k in &keys {
            type_pipe.cmd("TYPE").arg(k);
            ttl_pipe.cmd("TTL").arg(k);
        }
        if let Ok(t) = type_pipe.query_async::<Vec<String>>(conn).await {
            types = t;
        }
        if let Ok(t) = ttl_pipe.query_async::<Vec<i64>>(conn).await {
            ttls = t;
        }
    }

    let cols = vec![
        ColumnMeta {
            ordinal: 0,
            name: "key".into(),
            native_type: "string".into(),
            nullable: Some(false),
        },
        ColumnMeta {
            ordinal: 1,
            name: "type".into(),
            native_type: "string".into(),
            nullable: Some(true),
        },
        ColumnMeta {
            ordinal: 2,
            name: "ttl".into(),
            native_type: "string".into(),
            nullable: Some(true),
        },
        ColumnMeta {
            ordinal: 3,
            name: "next_cursor".into(),
            native_type: "string".into(),
            nullable: Some(true),
        },
    ];

    let rows = keys
        .into_iter()
        .enumerate()
        .map(|(i, key)| {
            let ty = types.get(i).cloned().unwrap_or_default();
            let ttl = match ttls.get(i).copied().unwrap_or(-1) {
                -1 => "∞".to_string(),
                -2 => "expired".to_string(),
                s => format!("{s}s"),
            };
            vec![
                DbValue::Text(key),
                DbValue::Text(ty),
                DbValue::Text(ttl),
                DbValue::Text(cursor_str.clone()),
            ]
        })
        .collect();

    (cols, rows)
}

async fn select_db(conn: &mut MultiplexedConnection, idx: u16) -> DbResult<()> {
    let _: () = redis::cmd("SELECT")
        .arg(idx)
        .query_async(conn)
        .await
        .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?;
    Ok(())
}

fn parse_db_index(raw: Option<&str>) -> u16 {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    s.strip_prefix("db")
        .or_else(|| s.strip_prefix("DB"))
        .unwrap_or(s)
        .parse::<u16>()
        .unwrap_or(0)
}

fn build_redis_url(
    config: &ConnectionConfig,
    creds: &ConnectionCredentials,
    db_index: u16,
) -> String {
    let scheme = match config.tls.mode {
        dbmng_database::TlsMode::Disable => "redis",
        _ => "rediss",
    };
    let host = if config.host.trim().is_empty() {
        "127.0.0.1"
    } else {
        config.host.trim()
    };
    let port = if config.port == 0 { 6379 } else { config.port };
    let user = config.username.trim();
    let pass = creds.password.as_deref().unwrap_or("");

    let auth = match (!user.is_empty(), !pass.is_empty()) {
        (true, true) => format!("{user}:{pass}@"),
        (false, true) => format!(":{pass}@"),
        (true, false) => format!("{user}@"),
        (false, false) => String::new(),
    };

    format!("{scheme}://{auth}{host}:{port}/{db_index}")
}

async fn fetch_server_version(conn: &mut MultiplexedConnection, engine: DatabaseEngine) -> String {
    let raw: String = redis::cmd("INFO")
        .arg("server")
        .query_async(conn)
        .await
        .unwrap_or_default();
    for line in raw.lines() {
        if let Some(v) = line.strip_prefix("valkey_version:") {
            return format!("Valkey {}", v.trim());
        }
        if let Some(v) = line.strip_prefix("redis_version:") {
            return format!("{} {}", engine.display_name(), v.trim());
        }
    }
    engine.display_name().to_string()
}
