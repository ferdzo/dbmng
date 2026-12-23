//! Pure-Rust async Redis & Valkey provider (RESP2/RESP3 over Tokio + rustls).

mod commands;
mod format;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ColumnInfo, ConnectionConfig, ConnectionCredentials, DatabaseCapabilities,
    DatabaseEngine, DatabaseInfo, DatabaseProvider, DatabaseSession, DbError, DbResult,
    NamespaceInfo, ProviderDescriptor, QueryEvent, QueryExecutionHandle, QueryOptions, RoutineInfo,
    SessionInfo, TableDetails, TableInfo, TableKind, TlsMode, TransactionState,
};
use dbmng_sql_engine::check_read_only_sql;
use redis::aio::MultiplexedConnection;
use redis::{
    ClientTlsConfig, ConnectionAddr, ConnectionInfo, ProtocolVersion, RedisConnectionInfo,
    TlsCertificates,
};
use tokio::sync::{Mutex, mpsc};

const NAMESPACE_SCAN_BUDGET: usize = 300;
const KEYS_PER_PREFIX_LIMIT: usize = 50;
const SCAN_MAX_ITERATIONS: usize = 30;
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
        self.engine.descriptor()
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
        let mut conn = open_db_connection(config, credentials, db_index).await?;
        let server_version = fetch_server_version(&mut conn, self.engine).await;

        let mut db_conns = HashMap::new();
        db_conns.insert(db_index, conn);

        Ok(Arc::new(RedisSession {
            engine: self.engine,
            config: config.clone(),
            credentials: credentials.clone(),
            db_conns: Arc::new(Mutex::new(db_conns)),
            current_db: Arc::new(Mutex::new(db_index)),
            server_version,
        }))
    }
}

pub struct RedisSession {
    engine: DatabaseEngine,
    config: ConnectionConfig,
    credentials: ConnectionCredentials,
    /// Dedicated multiplexed connection per logical Redis DB (`db0`, `db1`, ...).
    /// Prevents `SELECT` races between catalog browsing and active query consoles.
    db_conns: Arc<Mutex<HashMap<u16, MultiplexedConnection>>>,
    current_db: Arc<Mutex<u16>>,
    server_version: String,
}

impl RedisSession {
    async fn conn_for_db(&self, db_idx: u16) -> DbResult<MultiplexedConnection> {
        {
            let map = self.db_conns.lock().await;
            if let Some(conn) = map.get(&db_idx) {
                return Ok(conn.clone());
            }
        }
        let conn = open_db_connection(&self.config, &self.credentials, db_idx).await?;
        let mut map = self.db_conns.lock().await;
        Ok(map.entry(db_idx).or_insert(conn).clone())
    }
}

#[async_trait]
impl CatalogProvider for RedisSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let current = *self.current_db.lock().await;
        let mut conn = self.conn_for_db(current).await?;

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
        let mut conn = self.conn_for_db(db_idx).await?;

        let mut prefixes = BTreeSet::new();
        let mut cursor: u64 = 0;
        let mut seen = 0usize;

        for _ in 0..SCAN_MAX_ITERATIONS {
            let (next_cursor, batch): (u64, Vec<String>) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("COUNT")
                .arg(100)
                .query_async(&mut conn)
                .await
                .map_err(|e| DbError::query_message(e.to_string()))?;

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
        let mut conn = self.conn_for_db(db_idx).await?;

        let mut keys = Vec::with_capacity(KEYS_PER_PREFIX_LIMIT);
        let mut cursor: u64 = 0;
        let is_root = namespace.is_empty() || namespace == ROOT_PREFIX_LABEL;
        let pattern = if is_root {
            None
        } else {
            Some(format!("{}:*", escape_redis_glob(namespace)))
        };

        for _ in 0..SCAN_MAX_ITERATIONS {
            let mut cmd = redis::cmd("SCAN");
            cmd.arg(cursor);
            if let Some(pat) = &pattern {
                cmd.arg("MATCH").arg(pat);
            }
            cmd.arg("COUNT").arg(200);

            let (next_cursor, batch): (u64, Vec<String>) = cmd
                .query_async(&mut conn)
                .await
                .map_err(|e| DbError::query_message(e.to_string()))?;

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
        let mut conn = self.conn_for_db(db_idx).await?;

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
                format!(
                    "XRANGE {} - + COUNT 100",
                    self.engine.quote_identifier(table)
                ),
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
        let current = *self.current_db.lock().await;
        let mut conn = self.conn_for_db(current).await?;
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
        if self.config.read_only
            && let Err(reason) = check_read_only_sql(sql, self.engine)
        {
            return Err(DbError::query_message(format!(
                "Read-only connection blocked command: {reason}"
            )));
        }

        let cmd_line = normalize_redis_command(sql, self.engine).map_err(DbError::query_message)?;
        let args = commands::parse_command_args(&cmd_line).map_err(DbError::query_message)?;
        let Some(cmd) = commands::build_cmd(&args) else {
            return Err(DbError::query_message("Empty Redis/Valkey command"));
        };

        let cmd_upper = args[0].to_ascii_uppercase();

        // Handle `SELECT <n>` by switching this session's active DB via its dedicated
        // per-DB connection rather than mutating a shared socket.
        if cmd_upper == "SELECT" {
            let idx = args
                .get(1)
                .and_then(|s| s.parse::<u16>().ok())
                .ok_or_else(|| {
                    DbError::query_message(
                        "SELECT expects a numeric database index (e.g. SELECT 0)",
                    )
                })?;
            let _ = self.conn_for_db(idx).await?;
            *self.current_db.lock().await = idx;

            let (tx, rx) = mpsc::channel(4);
            tokio::spawn(async move {
                let (cols, rows) = format::resp_to_table("SELECT", &args, redis::Value::Okay);
                let _ = tx.send(QueryEvent::Columns(cols)).await;
                let _ = tx.send(QueryEvent::RowsBatch(rows)).await;
                let _ = tx
                    .send(QueryEvent::Complete {
                        rows_affected: None,
                        total_rows_streamed: 1,
                        duration_ms: 0,
                    })
                    .await;
            });
            return Ok(QueryExecutionHandle {
                events: rx,
                canceller: None,
            });
        }

        let active_db = *self.current_db.lock().await;
        let mut conn = self.conn_for_db(active_db).await?;
        let (tx, rx) = mpsc::channel(options.channel_capacity.max(4));

        tokio::spawn(async move {
            let started = Instant::now();
            let result = cmd.query_async::<redis::Value>(&mut conn).await;

            match result {
                Ok(val) => {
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
                        if tx
                            .send(QueryEvent::RowsBatch(chunk.to_vec()))
                            .await
                            .is_err()
                        {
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
                        .send(QueryEvent::Error(DbError::query_message(e.to_string())))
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
        let _ = self.conn_for_db(idx).await?;
        *self.current_db.lock().await = idx;
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        self.db_conns.lock().await.clear();
        Ok(())
    }
}

/// Build structured `redis::ConnectionInfo` (no URL-string injection) honoring `TlsMode`.
fn build_connection_info(
    config: &ConnectionConfig,
    creds: &ConnectionCredentials,
    db_index: u16,
) -> (String, u16, ConnectionInfo) {
    let host = if config.host.trim().is_empty() {
        "127.0.0.1".to_string()
    } else {
        config.host.trim().to_string()
    };
    let port = if config.port == 0 { 6379 } else { config.port };
    let username = (!config.username.trim().is_empty()).then(|| config.username.trim().to_string());
    let password = creds.password.clone().filter(|p| !p.is_empty());

    let addr = match config.tls.mode {
        TlsMode::Disable => ConnectionAddr::Tcp(host.clone(), port),
        TlsMode::Prefer | TlsMode::Require => ConnectionAddr::TcpTls {
            host: host.clone(),
            port,
            insecure: true,
            tls_params: None,
        },
        TlsMode::VerifyCa | TlsMode::VerifyFull => ConnectionAddr::TcpTls {
            host: host.clone(),
            port,
            insecure: false,
            tls_params: None,
        },
    };

    let info = ConnectionInfo {
        addr,
        redis: RedisConnectionInfo {
            db: db_index as i64,
            username,
            password,
            protocol: ProtocolVersion::RESP2,
        },
    };
    (host, port, info)
}

/// Open an isolated `MultiplexedConnection` pinned to `db_index` using structured
/// `ConnectionInfo` (no URL-string injection) and honoring `TlsMode` + custom certs.
async fn open_db_connection(
    config: &ConnectionConfig,
    creds: &ConnectionCredentials,
    db_index: u16,
) -> DbResult<MultiplexedConnection> {
    let (host, port, info) = build_connection_info(config, creds, db_index);

    let has_custom_certs = config.tls.ca_cert_path.is_some()
        || (config.tls.client_cert_path.is_some() && config.tls.client_key_path.is_some());

    let client = if config.tls.mode != TlsMode::Disable && has_custom_certs {
        let root_cert =
            match &config.tls.ca_cert_path {
                Some(path) => Some(std::fs::read(path).map_err(|e| {
                    DbError::TlsError(format!("Failed to read CA cert '{path}': {e}"))
                })?),
                None => None,
            };
        let client_tls = match (&config.tls.client_cert_path, &config.tls.client_key_path) {
            (Some(cert_path), Some(key_path)) => Some(ClientTlsConfig {
                client_cert: std::fs::read(cert_path).map_err(|e| {
                    DbError::TlsError(format!("Failed to read client cert '{cert_path}': {e}"))
                })?,
                client_key: std::fs::read(key_path).map_err(|e| {
                    DbError::TlsError(format!("Failed to read client key '{key_path}': {e}"))
                })?,
            }),
            _ => None,
        };
        redis::Client::build_with_tls(
            info,
            TlsCertificates {
                client_tls,
                root_cert,
            },
        )
        .map_err(|e| DbError::TlsError(e.to_string()))?
    } else {
        redis::Client::open(info).map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    };

    let timeout = Duration::from_secs(config.connect_timeout_secs.max(3));
    tokio::time::timeout(timeout, client.get_multiplexed_async_connection())
        .await
        .map_err(|_| DbError::Timeout(format!("Timed out connecting to {host}:{port}")))?
        .map_err(|e| {
            let msg = e.to_string();
            if msg.contains("WRONGPASS") || msg.contains("NOAUTH") {
                DbError::AuthenticationFailed(msg)
            } else {
                DbError::ConnectionFailed(msg)
            }
        })
}

/// Escape Redis `SCAN MATCH` glob metacharacters (`\`, `*`, `?`, `[`, `]`).
fn escape_redis_glob(prefix: &str) -> String {
    let mut out = String::with_capacity(prefix.len());
    for ch in prefix.chars() {
        if matches!(ch, '\\' | '*' | '?' | '[' | ']') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Extract a clean namespace prefix from a Redis key (everything before the last `:`).
fn extract_key_prefix(key: &str) -> String {
    match key.rfind(':') {
        Some(pos) if pos > 0 => key[..pos].to_string(),
        _ => ROOT_PREFIX_LABEL.to_string(),
    }
}

/// Enrich a `SCAN` result `[cursor, [keys...]]` with pipelined `TYPE` and `TTL`
/// in **one** round-trip so `SCAN` renders as a DataGrip-style key grid (`key | type | ttl | next_cursor`).
async fn enrich_scan_result(
    conn: &mut MultiplexedConnection,
    val: redis::Value,
) -> (
    Vec<dbmng_database::ColumnMeta>,
    Vec<Vec<dbmng_database::DbValue>>,
) {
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

    let mut types: Vec<Option<String>> = vec![None; keys.len()];
    let mut ttls: Vec<Option<i64>> = vec![None; keys.len()];
    if !keys.is_empty() && keys.len() <= 200 {
        let mut pipe = redis::pipe();
        for k in &keys {
            pipe.cmd("TYPE").arg(k).cmd("TTL").arg(k);
        }
        if let Ok(results) = pipe.query_async::<Vec<redis::Value>>(conn).await {
            for (i, pair) in results.as_chunks::<2>().0.iter().enumerate() {
                if i >= keys.len() {
                    break;
                }
                types[i] = match &pair[0] {
                    redis::Value::SimpleString(s) => Some(s.clone()),
                    redis::Value::BulkString(b) => Some(String::from_utf8_lossy(b).into_owned()),
                    _ => None,
                };
                ttls[i] = match &pair[1] {
                    redis::Value::Int(n) => Some(*n),
                    _ => None,
                };
            }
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
            let ty = types[i].clone().unwrap_or_else(|| "—".to_string());
            let ttl = match ttls[i] {
                None => "—".to_string(),
                Some(-1) => "∞".to_string(),
                Some(-2) => "expired".to_string(),
                Some(s) => format!("{s}s"),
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

fn normalize_redis_command(sql: &str, engine: DatabaseEngine) -> Result<String, String> {
    let mut stmts = dbmng_sql_engine::split_statements(sql, engine);
    match stmts.len() {
        0 => Err("Empty Redis/Valkey command".to_string()),
        1 => Ok(stmts.pop().unwrap().sql),
        _ => Err("Multiple Redis/Valkey commands must be executed separately".to_string()),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_comments_and_rejects_multiline_commands() {
        let cmd = normalize_redis_command(
            "# header comment\n\n-- another\nGET user:1\n",
            DatabaseEngine::Redis,
        )
        .unwrap();
        assert_eq!(cmd, "GET user:1");
        let args = commands::parse_command_args(&cmd).unwrap();
        assert_eq!(args, vec!["GET", "user:1"]);

        assert!(normalize_redis_command("# only comments\n  \n", DatabaseEngine::Redis).is_err());
        assert!(normalize_redis_command("GET a\nFLUSHALL", DatabaseEngine::Redis).is_err());
    }

    #[test]
    fn parse_db_index_handles_prefixes_and_invalid_values() {
        assert_eq!(parse_db_index(None), 0);
        assert_eq!(parse_db_index(Some("")), 0);
        assert_eq!(parse_db_index(Some("  ")), 0);
        assert_eq!(parse_db_index(Some("2")), 2);
        assert_eq!(parse_db_index(Some("db5")), 5);
        assert_eq!(parse_db_index(Some("DB11")), 11);
        assert_eq!(parse_db_index(Some("bad")), 0);
    }

    #[test]
    fn build_connection_info_maps_defaults_auth_and_tls() {
        let mut cfg = ConnectionConfig::new("Redis", DatabaseEngine::Redis, "", 0, "  ", None);
        let creds = ConnectionCredentials {
            password: Some(String::new()),
            ..Default::default()
        };

        let (host, port, info) = build_connection_info(&cfg, &creds, 3);
        assert_eq!(host, "127.0.0.1");
        assert_eq!(port, 6379);
        assert_eq!(info.redis.db, 3);
        assert_eq!(info.redis.username, None);
        assert_eq!(info.redis.password, None);
        assert!(matches!(
            info.addr,
            ConnectionAddr::Tcp(ref h, 6379) if h == "127.0.0.1"
        ));

        cfg.host = " redis.internal ".into();
        cfg.port = 6380;
        cfg.username = " app ".into();
        cfg.tls.mode = TlsMode::Require;
        let creds_auth = ConnectionCredentials {
            password: Some("secret".into()),
            ..Default::default()
        };
        let (_, _, tls_insecure) = build_connection_info(&cfg, &creds_auth, 1);
        assert_eq!(tls_insecure.redis.username.as_deref(), Some("app"));
        assert_eq!(tls_insecure.redis.password.as_deref(), Some("secret"));
        assert!(matches!(
            tls_insecure.addr,
            ConnectionAddr::TcpTls {
                ref host,
                port: 6380,
                insecure: true,
                ..
            } if host == "redis.internal"
        ));

        cfg.tls.mode = TlsMode::VerifyFull;
        let (_, _, tls_verified) = build_connection_info(&cfg, &creds_auth, 1);
        assert!(matches!(
            tls_verified.addr,
            ConnectionAddr::TcpTls {
                insecure: false,
                ..
            }
        ));
    }

    #[test]
    fn escape_redis_glob_escapes_metacharacters() {
        assert_eq!(
            escape_redis_glob("user:*?[a]b\\c"),
            "user:\\*\\?\\[a\\]b\\\\c"
        );
        assert_eq!(escape_redis_glob("plain:key"), "plain:key");
    }
}
