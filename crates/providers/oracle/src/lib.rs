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
    QueryExecutionHandle, QueryOptions, SessionInfo, TlsMode, TransactionState,
};
use oracledb::{Config, Connection};
use tokio::sync::mpsc;

use crate::types::{decode_row, metadata_to_columns};

fn has_non_empty(opt: &Option<String>) -> bool {
    opt.as_deref().is_some_and(|s| !s.trim().is_empty())
}

fn validate_oracle_tls(tls: &dbmng_database::TlsConfig) -> DbResult<()> {
    if has_non_empty(&tls.ca_cert_path)
        || has_non_empty(&tls.client_cert_path)
        || has_non_empty(&tls.client_key_path)
    {
        return Err(DbError::TlsError(
            "Oracle provider does not support custom CA or client TLS certificate paths".into(),
        ));
    }
    Ok(())
}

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
        DatabaseEngine::Oracle.descriptor()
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
        validate_oracle_tls(&config.tls)?;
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
                    conn.execute("SET TRANSACTION READ ONLY", &[])
                        .map_err(|e| {
                            DbError::ConnectionFailed(format!(
                                "Failed to enable read-only mode: {e}"
                            ))
                        })?;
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
            read_only,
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
    read_only: bool,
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
        let sql_trimmed = normalize_oracle_sql(sql);
        if sql_trimmed.is_empty() {
            return Err(DbError::query_message("Empty SQL statement"));
        }
        if self.read_only && !is_oracle_read_only_sql(&sql_trimmed) {
            return Err(DbError::query_message(
                "Connection is in read-only mode; write SQL statements are blocked.",
            ));
        }

        let conn = self.conn.clone();
        let tx_state = self.tx_state.clone();
        let read_only = self.read_only;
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
                        let mut iter = cursor.into_iter();
                        while total < max_rows {
                            let Some(row_res) = iter.next() else {
                                break;
                            };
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
                                        DbError::query_message(e.to_string()),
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
                        let _ = tx.blocking_send(QueryEvent::Error(DbError::query_message(
                            e.to_string(),
                        )));
                    }
                }
            } else {
                match guard.execute(&sql_trimmed, &[]) {
                    Ok(res) => {
                        let affected = res.rows_affected();
                        let first_kw = first_oracle_keyword(&sql_trimmed);
                        let ended_tx = matches!(first_kw.as_deref(), Some("COMMIT" | "ROLLBACK"));
                        if let Ok(mut st) = tx_state.lock() {
                            if ended_tx {
                                *st = TransactionState::Idle;
                            } else if matches!(
                                first_kw.as_deref(),
                                Some("INSERT" | "UPDATE" | "DELETE" | "MERGE")
                            ) {
                                *st = TransactionState::InTransaction;
                            }
                        }
                        if read_only
                            && ended_tx
                            && let Err(e) = guard.execute("SET TRANSACTION READ ONLY", &[])
                        {
                            let _ = tx.blocking_send(QueryEvent::Error(DbError::query_message(
                                format!("Failed to re-apply read-only transaction: {e}"),
                            )));
                            return;
                        }
                        let _ = tx.blocking_send(QueryEvent::Complete {
                            rows_affected: Some(affected),
                            total_rows_streamed: 0,
                            duration_ms: started.elapsed().as_millis() as u64,
                        });
                    }
                    Err(e) => {
                        let _ = tx.blocking_send(QueryEvent::Error(DbError::query_message(
                            e.to_string(),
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
        let read_only = self.read_only;
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionLost("Oracle session lock poisoned".into()))?;
            guard
                .commit()
                .map_err(|e| DbError::query_message(e.to_string()))?;
            if let Ok(mut st) = tx_state.lock() {
                *st = TransactionState::Idle;
            }
            if read_only {
                guard
                    .execute("SET TRANSACTION READ ONLY", &[])
                    .map_err(|e| {
                        DbError::query_message(format!(
                            "Failed to re-apply read-only transaction: {e}"
                        ))
                    })?;
            }
            Ok(())
        })
        .await
        .map_err(|e| DbError::query_message(e.to_string()))?
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        let conn = self.conn.clone();
        let tx_state = self.tx_state.clone();
        let read_only = self.read_only;
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionLost("Oracle session lock poisoned".into()))?;
            guard
                .rollback()
                .map_err(|e| DbError::query_message(e.to_string()))?;
            if let Ok(mut st) = tx_state.lock() {
                *st = TransactionState::Idle;
            }
            if read_only {
                guard
                    .execute("SET TRANSACTION READ ONLY", &[])
                    .map_err(|e| {
                        DbError::query_message(format!(
                            "Failed to re-apply read-only transaction: {e}"
                        ))
                    })?;
            }
            Ok(())
        })
        .await
        .map_err(|e| DbError::query_message(e.to_string()))?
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
                .map_err(|e| DbError::query_message(e.to_string()))?;
            if let Ok(mut cur) = current_schema.lock() {
                *cur = schema;
            }
            Ok(())
        })
        .await
        .map_err(|e| DbError::query_message(e.to_string()))?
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
    let host_formatted = if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    format!("{scheme}{host_formatted}:{port}/{service}")
}

fn skip_leading_ws_and_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("--") {
            s = rest.split_once('\n').map(|(_, r)| r).unwrap_or("");
        } else if let Some(rest) = s.strip_prefix("/*") {
            match rest.split_once("*/") {
                Some((_, r)) => s = r,
                None => return "",
            }
        } else {
            return s;
        }
    }
}

fn next_keyword(s: &str) -> Option<(String, &str)> {
    let s = skip_leading_ws_and_comments(s);
    let end = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    Some((s[..end].to_ascii_uppercase(), &s[end..]))
}

fn first_oracle_keyword(sql: &str) -> Option<String> {
    next_keyword(sql).map(|(kw, _)| kw)
}

/// Returns `true` when `sql` is a PL/SQL anonymous block or stored program unit
/// whose trailing semicolon must be preserved for Oracle execution.
pub(crate) fn is_plsql_block(sql: &str) -> bool {
    let Some((first, mut rest)) = next_keyword(sql) else {
        return false;
    };
    if matches!(first.as_str(), "BEGIN" | "DECLARE") {
        return true;
    }
    if first != "CREATE" {
        return false;
    }
    while let Some((kw, next)) = next_keyword(rest) {
        rest = next;
        match kw.as_str() {
            "OR" => {
                if let Some((rep, after)) = next_keyword(rest)
                    && rep == "REPLACE"
                {
                    rest = after;
                } else {
                    return false;
                }
            }
            "EDITIONABLE" | "NONEDITIONABLE" | "FORCE" => {}
            "PROCEDURE" | "FUNCTION" | "TRIGGER" | "PACKAGE" | "TYPE" => return true,
            _ => return false,
        }
    }
    false
}

/// Strip trailing `;` from plain SQL statements while preserving it on PL/SQL blocks.
pub(crate) fn normalize_oracle_sql(sql: &str) -> String {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if is_plsql_block(trimmed) {
        trimmed.to_string()
    } else {
        trimmed.trim_end_matches(';').trim().to_string()
    }
}

fn is_oracle_read_only_sql(sql: &str) -> bool {
    matches!(
        first_oracle_keyword(sql).as_deref(),
        Some("SELECT" | "WITH" | "EXPLAIN" | "COMMIT" | "ROLLBACK")
    )
}

fn is_row_producing_oracle_sql(sql: &str) -> bool {
    let s = skip_leading_ws_and_comments(sql);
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

        let mut ipv6_cfg = ConnectionConfig::new(
            "Local IPv6 Oracle",
            DatabaseEngine::Oracle,
            "::1",
            1521,
            "system",
            Some("FREEPDB1".into()),
        );
        assert_eq!(build_connect_string(&ipv6_cfg), "[::1]:1521/FREEPDB1");
        ipv6_cfg.tls.mode = TlsMode::VerifyFull;
        assert_eq!(
            build_connect_string(&ipv6_cfg),
            "tcps://[::1]:1521/FREEPDB1"
        );
    }

    #[test]
    fn oracle_plsql_semicolon_preservation() {
        assert_eq!(
            normalize_oracle_sql("  SELECT * FROM dual;  "),
            "SELECT * FROM dual"
        );
        assert_eq!(normalize_oracle_sql("BEGIN NULL; END;"), "BEGIN NULL; END;");
        assert_eq!(
            normalize_oracle_sql("-- header\nDECLARE x NUMBER := 1; BEGIN NULL; END;"),
            "-- header\nDECLARE x NUMBER := 1; BEGIN NULL; END;"
        );
        let proc_sql = "CREATE OR REPLACE PROCEDURE p AS BEGIN NULL; END;";
        assert_eq!(normalize_oracle_sql(proc_sql), proc_sql);
        let fn_sql = "CREATE FUNCTION f RETURN NUMBER IS BEGIN RETURN 1; END;";
        assert_eq!(normalize_oracle_sql(fn_sql), fn_sql);
        let trg_sql = "CREATE OR REPLACE TRIGGER t BEFORE INSERT ON tbl BEGIN NULL; END;";
        assert_eq!(normalize_oracle_sql(trg_sql), trg_sql);
        let pkg_sql = "CREATE OR REPLACE PACKAGE pkg AS PROCEDURE p; END pkg;";
        assert_eq!(normalize_oracle_sql(pkg_sql), pkg_sql);
        let typ_sql = "CREATE OR REPLACE TYPE my_t AS OBJECT (id NUMBER);";
        assert_eq!(normalize_oracle_sql(typ_sql), typ_sql);

        assert!(is_oracle_read_only_sql("SELECT 1 FROM dual"));
        assert!(is_oracle_read_only_sql("COMMIT"));
        assert!(!is_oracle_read_only_sql("DELETE FROM users"));
        assert!(!is_oracle_read_only_sql("BEGIN DELETE FROM users; END;"));
    }

    #[tokio::test]
    async fn rejects_unsupported_tls_cert_paths() {
        let provider = OracleProvider::new();
        for (ca, cert, key) in [
            (Some("/tmp/ca.pem"), None, None),
            (None, Some("/tmp/client.pem"), None),
            (None, None, Some("/tmp/client.key")),
        ] {
            let mut cfg = ConnectionConfig::new(
                "Oracle TLS",
                DatabaseEngine::Oracle,
                "127.0.0.1",
                1521,
                "system",
                Some("FREEPDB1".into()),
            );
            cfg.tls.mode = TlsMode::VerifyFull;
            cfg.tls.ca_cert_path = ca.map(str::to_string);
            cfg.tls.client_cert_path = cert.map(str::to_string);
            cfg.tls.client_key_path = key.map(str::to_string);
            let err = match provider
                .connect(&cfg, &ConnectionCredentials::default())
                .await
            {
                Ok(_) => panic!("expected DbError::TlsError"),
                Err(e) => e,
            };
            assert!(matches!(err, DbError::TlsError(_)), "got {err:?}");
        }
    }
}
