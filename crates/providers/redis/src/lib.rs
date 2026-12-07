//! Pure-Rust async Redis & Valkey provider (RESP2/RESP3 over Tokio + rustls).

mod commands;
mod format;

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

const SCAN_PAGE_LIMIT: usize = 200;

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
        let client = redis::Client::open(url).map_err(|e| DbError::ConnectionFailed(e.to_string()))?;

        let timeout = Duration::from_secs(config.connect_timeout_secs.max(3));
        let mut conn = tokio::time::timeout(timeout, client.get_multiplexed_async_connection())
            .await
            .map_err(|_| DbError::Timeout(format!("Timed out connecting to {}:{}", config.host, config.port)))?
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
            conn: Arc::new(Mutex::new(conn)),
            current_db: Arc::new(Mutex::new(db_index)),
            server_version,
        }))
    }
}

pub struct RedisSession {
    engine: DatabaseEngine,
    conn: Arc<Mutex<MultiplexedConnection>>,
    current_db: Arc<Mutex<u16>>,
    server_version: String,
}

#[async_trait]
impl CatalogProvider for RedisSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let current = *self.current_db.lock().await;
        let mut conn = self.conn.lock().await;

        let count: u16 = redis::cmd("CONFIG")
            .arg("GET")
            .arg("databases")
            .query_async::<Vec<String>>(&mut *conn)
            .await
            .ok()
            .and_then(|v| v.get(1).and_then(|s| s.parse::<u16>().ok()))
            .unwrap_or(16)
            .clamp(1, 32);

        Ok((0..count)
            .map(|idx| DatabaseInfo {
                name: format!("db{idx}"),
                is_current: idx == current,
            })
            .collect())
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        Ok(vec![NamespaceInfo {
            database: database.to_string(),
            name: database.to_string(),
            is_system: false,
        }])
    }

    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        let db_idx = parse_db_index(Some(database));
        let mut conn = self.conn.lock().await;
        select_db(&mut conn, db_idx).await?;

        let (_cursor, mut keys): (u64, Vec<String>) = redis::cmd("SCAN")
            .arg(0)
            .arg("COUNT")
            .arg(SCAN_PAGE_LIMIT)
            .query_async(&mut *conn)
            .await
            .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?;

        keys.sort();
        keys.truncate(SCAN_PAGE_LIMIT);

        // Pipeline TYPE for all scanned keys in a single round-trip so the UI & CLI know
        // whether each key is a string, hash, list, set, zset, or stream immediately.
        let types: Vec<String> = if keys.is_empty() {
            Vec::new()
        } else {
            let mut pipe = redis::pipe();
            for k in &keys {
                pipe.cmd("TYPE").arg(k);
            }
            pipe.query_async(&mut *conn).await.unwrap_or_default()
        };

        let db_label = format!("db{db_idx}");
        let ns_label = if namespace.is_empty() {
            db_label.clone()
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
        let mut conn = self.conn.lock().await;
        select_db(&mut conn, db_idx).await?;

        let key_type: String = redis::cmd("TYPE")
            .arg(table)
            .query_async(&mut *conn)
            .await
            .unwrap_or_else(|_| "unknown".to_string());
        let ttl: i64 = redis::cmd("TTL")
            .arg(table)
            .query_async(&mut *conn)
            .await
            .unwrap_or(-1);
        let encoding: String = redis::cmd("OBJECT")
            .arg("ENCODING")
            .arg(table)
            .query_async(&mut *conn)
            .await
            .unwrap_or_else(|_| "—".to_string());

        let (len_cmd, read_cmd) = match key_type.as_str() {
            "hash" => (Some("HLEN"), format!("HGETALL {}", self.engine.quote_identifier(table))),
            "list" => (Some("LLEN"), format!("LRANGE {} 0 99", self.engine.quote_identifier(table))),
            "set" => (Some("SCARD"), format!("SMEMBERS {}", self.engine.quote_identifier(table))),
            "zset" => (
                Some("ZCARD"),
                format!("ZRANGE {} 0 99 WITHSCORES", self.engine.quote_identifier(table)),
            ),
            "stream" => (
                Some("XLEN"),
                format!("XRANGE {} - + COUNT 100", self.engine.quote_identifier(table)),
            ),
            _ => (Some("STRLEN"), format!("GET {}", self.engine.quote_identifier(table))),
        };

        let length_val: Option<i64> = match len_cmd {
            Some(c) => redis::cmd(c).arg(table).query_async(&mut *conn).await.ok(),
            None => None,
        };

        let ttl_label = match ttl {
            -1 => "persistent (no expiry)".to_string(),
            -2 => "missing / expired".to_string(),
            s => format!("{s}s"),
        };

        let summary_ddl = format!(
            "-- Key: {table}\n-- Type: {key_type}\n-- Encoding: {encoding}\n-- TTL: {ttl_label}\n-- Length: {}\n\n{read_cmd}",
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
                data_type: encoding,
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
        let mut conn = self.conn.lock().await;
        let _: String = redis::cmd("PING")
            .query_async(&mut *conn)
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
        let conn = Arc::clone(&self.conn);
        let current_db = Arc::clone(&self.current_db);
        let (tx, rx) = mpsc::channel(options.channel_capacity.max(4));

        tokio::spawn(async move {
            let started = Instant::now();
            let result = {
                let mut guard = conn.lock().await;
                cmd.query_async::<redis::Value>(&mut *guard).await
            };

            match result {
                Ok(val) => {
                    if cmd_upper == "SELECT"
                        && let Some(idx) = args.get(1).and_then(|s| s.parse::<u16>().ok())
                    {
                        *current_db.lock().await = idx;
                    }

                    let (cols, mut rows) = format::resp_to_table(&cmd_upper, &args, val);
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
        let mut conn = self.conn.lock().await;
        select_db(&mut conn, idx).await?;
        *self.current_db.lock().await = idx;
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        Ok(())
    }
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
