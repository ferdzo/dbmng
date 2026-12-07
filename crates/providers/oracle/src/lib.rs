//! Pure-Rust Oracle Database provider backed by Oracle's official `oracledb` thin-mode driver
//! (no Oracle Instant Client / OCI libraries required).

mod catalog;
mod types;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine,
    DatabaseProvider, DatabaseSession, DbError, DbResult, ProviderDescriptor, QueryEvent,
    QueryExecutionHandle, QueryOptions, SessionInfo, StructuredDbError, TlsMode, TransactionState,
};
use oracledb::{Config, Connection};
use tokio::sync::mpsc;

use crate::types::{decode_row, metadata_to_columns};

/// Official pure-Rust Oracle Database provider (thin-mode TNS/TTC).
pub struct OracleProvider;

impl OracleProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for OracleProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl DatabaseProvider for OracleProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::Oracle
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            engine: DatabaseEngine::Oracle,
            display_name: "Oracle",
            description: "Relational database",
            aliases: &["oracle", "oracledb", "ora", "tns"],
            icon_asset: "engines/oracle.svg",
            brand_color_hex: 0xEA1B22,
            default_port: 1521,
            default_username: "system",
            is_file_based: false,
            capabilities: DatabaseCapabilities::oracle(),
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
        let connect_str = build_connect_string(config);
        let user = config.username.trim().to_string();
        let password = credentials.password.clone().unwrap_or_default();
        let timeout_secs = config.connect_timeout_secs.max(5);
        let read_only = config.read_only;

        let catalog_params = OracleConnectParams {
            connect_str: connect_str.clone(),
            user: user.clone(),
            password: password.clone(),
            timeout_secs,
        };

        let (conn, server_version, db_name, current_schema) =
            tokio::task::spawn_blocking(move || -> DbResult<_> {
                let conn = open_oracle_conn(&connect_str, &user, &password, timeout_secs)?;
                if read_only {
                    let _ = conn.execute("SET TRANSACTION READ ONLY", &[]);
                }
                let version = conn
                    .version()
                    .map(|v| format!("Oracle {v}"))
                    .unwrap_or_else(|_| "Oracle".to_string());
                let db_name = conn
                    .service_name()
                    .ok()
                    .filter(|s| !s.is_empty())
                    .or_else(|| conn.db_name().ok().filter(|s| !s.is_empty()))
                    .unwrap_or("ORCL")
                    .to_string();
                let schema = conn
                    .query_row(
                        "SELECT SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA') FROM DUAL",
                        &[],
                    )
                    .ok()
                    .and_then(|r| r.get::<Option<String>>(0).ok().flatten())
                    .unwrap_or_else(|| user.to_ascii_uppercase());

                Ok((conn, version, db_name, schema))
            })
            .await
            .map_err(|e| DbError::ConnectionFailed(e.to_string()))??;

        Ok(Arc::new(OracleSession {
            conn: Arc::new(Mutex::new(conn)),
            catalog_conn: Arc::new(Mutex::new(None)),
            catalog_params,
            server_version,
            db_name,
            current_schema: Arc::new(Mutex::new(current_schema)),
            tx_state: Arc::new(Mutex::new(TransactionState::Idle)),
        }))
    }
}

#[derive(Clone)]
pub(crate) struct OracleConnectParams {
    pub(crate) connect_str: String,
    pub(crate) user: String,
    pub(crate) password: String,
    pub(crate) timeout_secs: u64,
}

pub(crate) fn open_oracle_conn(
    connect_str: &str,
    user: &str,
    password: &str,
    timeout_secs: u64,
) -> DbResult<Connection> {
    let mut ora_cfg = Config::default()
        .set_connect_string(connect_str)
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
        .set_transport_connect_timeout(Some(Duration::from_secs(timeout_secs)));
    if !user.is_empty() {
        ora_cfg = ora_cfg.set_user(user);
    }
    if !password.is_empty() {
        ora_cfg = ora_cfg.set_password(password);
    }
    oracledb::connect(ora_cfg).map_err(map_connect_error)
}

pub struct OracleSession {
    pub(crate) conn: Arc<Mutex<Connection>>,
    /// Dedicated lazy connection for catalog/prefetch queries so background metadata
    /// introspection never blocks user SQL queries on `self.conn`.
    pub(crate) catalog_conn: Arc<Mutex<Option<Connection>>>,
    pub(crate) catalog_params: OracleConnectParams,
    server_version: String,
    pub(crate) db_name: String,
    pub(crate) current_schema: Arc<Mutex<String>>,
    tx_state: Arc<Mutex<TransactionState>>,
}

#[async_trait]
impl DatabaseSession for OracleSession {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::Oracle
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::oracle()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        let schema = self
            .current_schema
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let tx = self
            .tx_state
            .lock()
            .map(|g| *g)
            .unwrap_or(TransactionState::Idle);
        Ok(SessionInfo {
            server_version: self.server_version.clone(),
            current_database: Some(self.db_name.clone()),
            current_namespace: Some(schema),
            transaction_state: tx,
            backend_pid: None,
        })
    }

    async fn ping(&self) -> DbResult<()> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionLost("Oracle session lock poisoned".into()))?;
            guard
                .ping()
                .map_err(|e| DbError::ConnectionLost(e.to_string()))
        })
        .await
        .map_err(|e| DbError::ConnectionLost(e.to_string()))?
    }

    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle> {
        let sql_trimmed = sql.trim().trim_end_matches(';').trim().to_string();
        if sql_trimmed.is_empty() {
            return Err(DbError::QueryError(StructuredDbError::new(
                "Empty SQL statement",
            )));
        }

        let conn = self.conn.clone();
        let tx_state = self.tx_state.clone();
        let (tx, rx) = mpsc::channel(options.channel_capacity.max(4));
        let batch_size = options.batch_size.max(1);
        let max_rows = options.max_rows.unwrap_or(usize::MAX);

        tokio::task::spawn_blocking(move || {
            let guard = match conn.lock() {
                Ok(g) => g,
                Err(_) => {
                    let _ = tx.blocking_send(QueryEvent::Error(DbError::ConnectionLost(
                        "Oracle session lock poisoned".into(),
                    )));
                    return;
                }
            };
            let started = Instant::now();

            let is_query = is_row_producing_oracle_sql(&sql_trimmed);
            if is_query {
                match guard.query(&sql_trimmed, &[]) {
                    Ok(cursor) => {
                        let meta = cursor.columns().to_vec();
                        let cols = metadata_to_columns(&meta);
                        if tx.blocking_send(QueryEvent::Columns(cols)).is_err() {
                            return;
                        }
                        let mut total = 0usize;
                        let mut batch = Vec::with_capacity(batch_size);
                        for row_res in cursor {
                            if total >= max_rows {
                                break;
                            }
                            match row_res {
                                Ok(row) => {
                                    batch.push(decode_row(&row, &meta));
                                    total += 1;
                                    if batch.len() >= batch_size {
                                        let chunk = std::mem::take(&mut batch);
                                        if tx.blocking_send(QueryEvent::RowsBatch(chunk)).is_err() {
                                            return;
                                        }
                                    }
                                }
                                Err(e) => {
                                    let _ = tx.blocking_send(QueryEvent::Error(
                                        DbError::QueryError(StructuredDbError::new(e.to_string())),
                                    ));
                                    return;
                                }
                            }
                        }
                        if !batch.is_empty()
                            && tx.blocking_send(QueryEvent::RowsBatch(batch)).is_err()
                        {
                            return;
                        }
                        let _ = tx.blocking_send(QueryEvent::Complete {
                            rows_affected: None,
                            total_rows_streamed: total,
                            duration_ms: started.elapsed().as_millis() as u64,
                        });
                    }
                    Err(e) => {
                        let _ = tx.blocking_send(QueryEvent::Error(DbError::QueryError(
                            StructuredDbError::new(e.to_string()),
                        )));
                    }
                }
            } else {
                match guard.execute(&sql_trimmed, &[]) {
                    Ok(res) => {
                        let affected = res.rows_affected();
                        if let Ok(mut st) = tx_state.lock() {
                            let upper = sql_trimmed.to_ascii_uppercase();
                            if upper.starts_with("COMMIT") || upper.starts_with("ROLLBACK") {
                                *st = TransactionState::Idle;
                            } else if upper.starts_with("INSERT")
                                || upper.starts_with("UPDATE")
                                || upper.starts_with("DELETE")
                                || upper.starts_with("MERGE")
                            {
                                *st = TransactionState::InTransaction;
                            }
                        }
                        let _ = tx.blocking_send(QueryEvent::Complete {
                            rows_affected: Some(affected),
                            total_rows_streamed: 0,
                            duration_ms: started.elapsed().as_millis() as u64,
                        });
                    }
                    Err(e) => {
                        let _ = tx.blocking_send(QueryEvent::Error(DbError::QueryError(
                            StructuredDbError::new(e.to_string()),
                        )));
                    }
                }
            }
        });

        Ok(QueryExecutionHandle {
            events: rx,
            canceller: None,
        })
    }

    async fn begin_transaction(&self) -> DbResult<()> {
        if let Ok(mut st) = self.tx_state.lock() {
            *st = TransactionState::InTransaction;
        }
        Ok(())
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        let conn = self.conn.clone();
        let tx_state = self.tx_state.clone();
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionLost("Oracle session lock poisoned".into()))?;
            guard
                .commit()
                .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?;
            if let Ok(mut st) = tx_state.lock() {
                *st = TransactionState::Idle;
            }
            Ok(())
        })
        .await
        .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        let conn = self.conn.clone();
        let tx_state = self.tx_state.clone();
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionLost("Oracle session lock poisoned".into()))?;
            guard
                .rollback()
                .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?;
            if let Ok(mut st) = tx_state.lock() {
                *st = TransactionState::Idle;
            }
            Ok(())
        })
        .await
        .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        let schema = namespace.trim().to_string();
        if schema.is_empty() {
            return Ok(());
        }
        let conn = self.conn.clone();
        let current_schema = self.current_schema.clone();
        let quoted = DatabaseEngine::Oracle.quote_identifier(&schema);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionLost("Oracle session lock poisoned".into()))?;
            guard
                .execute(&format!("ALTER SESSION SET CURRENT_SCHEMA = {quoted}"), &[])
                .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?;
            if let Ok(mut cur) = current_schema.lock() {
                *cur = schema;
            }
            Ok(())
        })
        .await
        .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?
    }

    async fn close(&self) -> DbResult<()> {
        let conn = self.conn.clone();
        let cat = self.catalog_conn.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(mut guard) = conn.lock() {
                let _ = guard.close();
            }
            if let Ok(mut cguard) = cat.lock()
                && let Some(mut c) = cguard.take()
            {
                let _ = c.close();
            }
        })
        .await;
        Ok(())
    }
}

/// Build an Oracle Easy Connect string (or pass through a raw TNS descriptor / `tcps://` string).
pub(crate) fn build_connect_string(config: &ConnectionConfig) -> String {
    let raw_host = config.host.trim();
    if raw_host.starts_with('(') || raw_host.contains("://") {
        return raw_host.to_string();
    }
    let host = if raw_host.is_empty() {
        "127.0.0.1"
    } else {
        raw_host
    };
    let port = if config.port == 0 { 1521 } else { config.port };
    let service = config
        .database
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("FREEPDB1");

    let scheme = match config.tls.mode {
        TlsMode::Disable => "",
        _ => "tcps://",
    };
    format!("{scheme}{host}:{port}/{service}")
}

fn is_row_producing_oracle_sql(sql: &str) -> bool {
    let mut s = sql.trim();
    loop {
        if let Some(rest) = s.strip_prefix("--") {
            s = rest.split_once('\n').map(|(_, r)| r).unwrap_or("").trim();
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map(|(_, r)| r).unwrap_or("").trim();
        } else {
            break;
        }
    }
    let first = s
        .trim_start_matches('(')
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(first.as_str(), "SELECT" | "WITH")
}

fn map_connect_error(e: oracledb::Error) -> DbError {
    let msg = e.to_string();
    if msg.contains("ORA-01017") || msg.contains("invalid username/password") {
        DbError::AuthenticationFailed(msg)
    } else {
        DbError::ConnectionFailed(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oracle_descriptor_and_connect_string() {
        let provider = OracleProvider::new();
        let desc = provider.descriptor();
        assert_eq!(desc.engine, DatabaseEngine::Oracle);
        assert_eq!(desc.default_port, 1521);
        assert_eq!(desc.icon_asset, "engines/oracle.svg");
        assert!(desc.capabilities.is_sql());

        let mut cfg = ConnectionConfig::new(
            "Prod Oracle",
            DatabaseEngine::Oracle,
            "db.example.com",
            1521,
            "system",
            Some("ORCLPDB1".into()),
        );
        assert_eq!(build_connect_string(&cfg), "db.example.com:1521/ORCLPDB1");

        cfg.tls.mode = TlsMode::Require;
        assert_eq!(
            build_connect_string(&cfg),
            "tcps://db.example.com:1521/ORCLPDB1"
        );
    }
}
