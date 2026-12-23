//! Native SQLite database provider backed by bundled `rusqlite`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ColumnInfo, ColumnMeta, ConnectionConfig, ConnectionCredentials,
    DatabaseCapabilities, DatabaseEngine, DatabaseInfo, DatabaseProvider, DatabaseSession, DbError,
    DbResult, DbValue, ForeignKeyInfo, IndexInfo, NamespaceInfo, ProviderDescriptor,
    QueryCanceller, QueryEvent, QueryExecutionHandle, QueryOptions, RoutineInfo, SessionInfo,
    StructuredDbError, TableDetails, TableInfo, TableKind, TransactionState, TriggerInfo,
};
use rusqlite::{Connection, InterruptHandle, OpenFlags, types::ValueRef};
use tokio::sync::{RwLock, mpsc};

fn map_sqlite_err(err: rusqlite::Error) -> DbError {
    if let rusqlite::Error::SqliteFailure(e, _) = &err
        && e.code == rusqlite::ErrorCode::OperationInterrupted
    {
        return DbError::Cancelled;
    }
    let code = match &err {
        rusqlite::Error::SqliteFailure(e, _) => Some(format!("{:?}", e.code)),
        _ => None,
    };
    let mut s = StructuredDbError::new(err.to_string());
    s.code = code;
    DbError::query(s)
}

fn decode_value(val: ValueRef<'_>) -> DbValue {
    match val {
        ValueRef::Null => DbValue::Null,
        ValueRef::Integer(i) => DbValue::Int64(i),
        ValueRef::Real(f) => DbValue::Float64(f),
        ValueRef::Text(bytes) => DbValue::Text(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => DbValue::Bytes(bytes.to_vec()),
    }
}

fn resolve_sqlite_path(config: &ConnectionConfig) -> String {
    config
        .database
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let h = config.host.trim();
            if h.is_empty() || h == "127.0.0.1" || h == "localhost" {
                None
            } else {
                Some(h)
            }
        })
        .unwrap_or(":memory:")
        .to_string()
}

fn open_connection(path: &str, read_only: bool, allow_create: bool) -> DbResult<Connection> {
    if path == ":memory:" {
        return Connection::open_in_memory().map_err(map_sqlite_err);
    }
    if (read_only || !allow_create) && !Path::new(path).exists() {
        return Err(DbError::ConnectionFailed(format!(
            "SQLite database file does not exist: {path}"
        )));
    }
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else if allow_create {
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
    };
    let conn = Connection::open_with_flags(path, flags).map_err(map_sqlite_err)?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
    Ok(conn)
}

/// Cancels an active SQLite query via `rusqlite::InterruptHandle`.
struct SqliteCanceller {
    handle: InterruptHandle,
}

#[async_trait]
impl QueryCanceller for SqliteCanceller {
    async fn cancel(&self) -> DbResult<()> {
        self.handle.interrupt();
        Ok(())
    }
}

/// Persistent SQLite session running blocking `rusqlite` calls off the async executor.
pub struct SqliteSession {
    conn: Arc<Mutex<Connection>>,
    path: String,
    active_db: Arc<RwLock<String>>,
    tx_state: Arc<RwLock<TransactionState>>,
}

#[async_trait]
impl CatalogProvider for SqliteSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let conn = Arc::clone(&self.conn);
        let active = self.active_db.read().await.clone();
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("SQLite connection lock poisoned".into()))?;
            let mut stmt = guard
                .prepare("PRAGMA database_list")
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map([], |row| {
                    let name: String = row.get(1)?;
                    Ok(DatabaseInfo {
                        is_current: name == active,
                        name,
                    })
                })
                .map_err(map_sqlite_err)?;
            let mut dbs = Vec::new();
            for r in rows {
                dbs.push(r.map_err(map_sqlite_err)?);
            }
            Ok(dbs)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        Ok(vec![NamespaceInfo {
            database: database.to_string(),
            name: database.to_string(),
            is_system: false,
        }])
    }

    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        let conn = Arc::clone(&self.conn);
        let db = database.to_string();
        let ns = if namespace.is_empty() {
            database.to_string()
        } else {
            namespace.to_string()
        };
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("SQLite connection lock poisoned".into()))?;
            let quoted_db = DatabaseEngine::Sqlite.quote_identifier(&db);
            let sql = format!(
                "SELECT name, type FROM {quoted_db}.sqlite_master \
                 WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' \
                 ORDER BY name"
            );
            let mut stmt = guard.prepare(&sql).map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map([], |row| {
                    let name: String = row.get(0)?;
                    let ty: String = row.get(1)?;
                    Ok((name, ty))
                })
                .map_err(map_sqlite_err)?;
            let mut tables = Vec::new();
            for item in rows {
                let (name, ty) = item.map_err(map_sqlite_err)?;
                tables.push(TableInfo {
                    database: db.clone(),
                    namespace: ns.clone(),
                    name,
                    kind: if ty == "view" {
                        TableKind::View
                    } else {
                        TableKind::Table
                    },
                    estimated_rows: None,
                    comment: None,
                });
            }
            Ok(tables)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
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
        let conn = Arc::clone(&self.conn);
        let db = if database.is_empty() {
            "main".to_string()
        } else {
            database.to_string()
        };
        let tbl = table.to_string();
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("SQLite connection lock poisoned".into()))?;
            let quoted_db = DatabaseEngine::Sqlite.quote_identifier(&db);
            let quoted_tbl = DatabaseEngine::Sqlite.quote_identifier(&tbl);

            let mut columns = Vec::new();
            {
                let mut stmt = guard
                    .prepare(&format!("PRAGMA {quoted_db}.table_info({quoted_tbl})"))
                    .map_err(map_sqlite_err)?;
                let rows = stmt
                    .query_map([], |row| {
                        let cid: i64 = row.get(0)?;
                        let name: String = row.get(1)?;
                        let data_type: String = row.get(2)?;
                        let notnull: i64 = row.get(3)?;
                        let default_value: Option<String> = row.get(4)?;
                        let pk: i64 = row.get(5)?;
                        Ok(ColumnInfo {
                            name,
                            data_type: if data_type.is_empty() {
                                "ANY".into()
                            } else {
                                data_type
                            },
                            nullable: notnull == 0,
                            default_value,
                            is_primary_key: pk > 0,
                            ordinal_position: (cid + 1) as i32,
                            comment: None,
                        })
                    })
                    .map_err(map_sqlite_err)?;
                for r in rows {
                    columns.push(r.map_err(map_sqlite_err)?);
                }
            }

            let mut indexes = Vec::new();
            {
                let mut stmt = guard
                    .prepare(&format!("PRAGMA {quoted_db}.index_list({quoted_tbl})"))
                    .map_err(map_sqlite_err)?;
                let idx_rows: Vec<(String, bool, String)> = stmt
                    .query_map([], |row| {
                        let name: String = row.get(1)?;
                        let unique: i64 = row.get(2)?;
                        let origin: String = row.get(3)?;
                        Ok((name, unique != 0, origin))
                    })
                    .map_err(map_sqlite_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_err)?;

                for (idx_name, is_unique, origin) in idx_rows {
                    let q_idx = DatabaseEngine::Sqlite.quote_identifier(&idx_name);
                    let mut col_stmt = guard
                        .prepare(&format!("PRAGMA {quoted_db}.index_info({q_idx})"))
                        .map_err(map_sqlite_err)?;
                    let idx_cols: Vec<String> = col_stmt
                        .query_map([], |row| row.get::<_, String>(2))
                        .map_err(map_sqlite_err)?
                        .filter_map(Result::ok)
                        .collect();
                    indexes.push(IndexInfo {
                        name: idx_name,
                        columns: idx_cols,
                        is_unique,
                        is_primary: origin == "pk",
                        index_type: Some("BTREE".into()),
                    });
                }
            }

            let mut foreign_keys = Vec::new();
            {
                let mut stmt = guard
                    .prepare(&format!("PRAGMA {quoted_db}.foreign_key_list({quoted_tbl})"))
                    .map_err(map_sqlite_err)?;
                let mut fk_rows: Vec<(
                    i64,
                    i64,
                    String,
                    String,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                )> = stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, Option<String>>(4)?,
                            row.get::<_, String>(5).ok(),
                            row.get::<_, String>(6).ok(),
                        ))
                    })
                    .map_err(map_sqlite_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_sqlite_err)?;
                fk_rows.sort_by_key(|(id, seq, ..)| (*id, *seq));
                let mut grouped: std::collections::BTreeMap<i64, ForeignKeyInfo> =
                    std::collections::BTreeMap::new();
                for (id, _seq, ref_table, from_col, to_col, on_update, on_delete) in fk_rows {
                    let entry = grouped.entry(id).or_insert_with(|| ForeignKeyInfo {
                        name: format!("fk_{tbl}_{id}"),
                        columns: Vec::new(),
                        referenced_namespace: db.clone(),
                        referenced_table: ref_table,
                        referenced_columns: Vec::new(),
                        on_delete,
                        on_update,
                    });
                    entry.columns.push(from_col);
                    if let Some(tc) = to_col {
                        entry.referenced_columns.push(tc);
                    }
                }
                foreign_keys.extend(grouped.into_values());
            }

            let mut ddl_parts: Vec<String> = Vec::new();
            if let Ok(mut stmt) = guard.prepare(&format!(
                "SELECT sql FROM {quoted_db}.sqlite_master WHERE name = ?1 AND type IN ('table', 'view') AND sql IS NOT NULL"
            ))
                && let Ok(mut rows) = stmt.query([&tbl]) {
                    while let Ok(Some(row)) = rows.next() {
                        if let Ok(sql) = row.get::<_, String>(0) {
                            let trimmed = sql.trim().trim_end_matches(';');
                            if !trimmed.is_empty() {
                                ddl_parts.push(format!("{trimmed};"));
                            }
                        }
                    }
                }
            if let Ok(mut stmt) = guard.prepare(&format!(
                "SELECT sql FROM {quoted_db}.sqlite_master WHERE tbl_name = ?1 AND type = 'index' AND sql IS NOT NULL ORDER BY name"
            ))
                && let Ok(mut rows) = stmt.query([&tbl]) {
                    while let Ok(Some(row)) = rows.next() {
                        if let Ok(sql) = row.get::<_, String>(0) {
                            let trimmed = sql.trim().trim_end_matches(';');
                            if !trimmed.is_empty() {
                                ddl_parts.push(format!("{trimmed};"));
                            }
                        }
                    }
                }
            let ddl = if ddl_parts.is_empty() {
                None
            } else {
                Some(ddl_parts.join("\n\n"))
            };

            let mut triggers = Vec::new();
            if let Ok(mut stmt) = guard.prepare(&format!(
                "SELECT name, sql FROM {quoted_db}.sqlite_master WHERE tbl_name = ?1 AND type = 'trigger' ORDER BY name"
            ))
                && let Ok(mut rows) = stmt.query([&tbl]) {
                    while let Ok(Some(row)) = rows.next() {
                        if let Ok(name) = row.get::<_, String>(0) {
                            let sql = row.get::<_, Option<String>>(1).ok().flatten();
                            let upper = sql.as_deref().unwrap_or("").to_ascii_uppercase();
                            let timing = if upper.contains("INSTEAD OF") {
                                Some("INSTEAD OF".to_string())
                            } else if upper.contains("BEFORE") {
                                Some("BEFORE".to_string())
                            } else if upper.contains("AFTER") {
                                Some("AFTER".to_string())
                            } else {
                                None
                            };
                            let mut events = Vec::new();
                            for ev in ["INSERT", "UPDATE", "DELETE"] {
                                if upper.contains(ev) {
                                    events.push(ev.to_string());
                                }
                            }
                            triggers.push(TriggerInfo {
                                name,
                                timing,
                                events,
                                enabled: true,
                                definition: sql,
                            });
                        }
                    }
                }

            Ok(TableDetails {
                columns,
                indexes,
                foreign_keys,
                constraints: Vec::new(),
                triggers,
                ddl,
            })
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }
}

#[async_trait]
impl DatabaseSession for SqliteSession {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::Sqlite
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::sqlite()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        let conn = Arc::clone(&self.conn);
        let active_db = self.active_db.read().await.clone();
        let tx_state = *self.tx_state.read().await;
        let path_hint = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("SQLite connection lock poisoned".into()))?;
            let version: String = guard
                .query_row("SELECT sqlite_version()", [], |r| r.get(0))
                .unwrap_or_else(|_| "3".into());
            Ok(SessionInfo {
                server_version: format!("SQLite {version} ({path_hint})"),
                current_database: Some(active_db.clone()),
                current_namespace: Some(active_db),
                transaction_state: tx_state,
                backend_pid: None,
            })
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }

    async fn ping(&self) -> DbResult<()> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("SQLite connection lock poisoned".into()))?;
            guard
                .query_row("SELECT 1", [], |_| Ok(()))
                .map_err(map_sqlite_err)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }

    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle> {
        let (tx, rx) = mpsc::channel(options.channel_capacity.max(1));
        let conn_arc = Arc::clone(&self.conn);
        let sql_owned = sql.to_string();
        let tx_state = Arc::clone(&self.tx_state);

        let canceller: Option<Arc<dyn QueryCanceller>> = conn_arc.lock().ok().map(|c| {
            Arc::new(SqliteCanceller {
                handle: c.get_interrupt_handle(),
            }) as Arc<dyn QueryCanceller>
        });

        tokio::task::spawn_blocking(move || {
            let started = Instant::now();
            let batch_size = options.batch_size.max(1);
            let guard = match conn_arc.lock() {
                Ok(g) => g,
                Err(_) => {
                    let _ = tx.blocking_send(QueryEvent::Error(DbError::ConnectionFailed(
                        "SQLite connection lock poisoned".into(),
                    )));
                    return;
                }
            };

            match guard.prepare(&sql_owned) {
                Ok(mut stmt) => {
                    let col_count = stmt.column_count();
                    if col_count == 0 {
                        match stmt.execute([]) {
                            Ok(affected) => {
                                let mut ts = tx_state.blocking_write();
                                ts.update_for_sql(&sql_owned);
                                let _ = tx.blocking_send(QueryEvent::Complete {
                                    rows_affected: Some(affected as u64),
                                    total_rows_streamed: 0,
                                    duration_ms: started.elapsed().as_millis() as u64,
                                });
                            }
                            Err(e) => {
                                let _ = tx.blocking_send(QueryEvent::Error(map_sqlite_err(e)));
                            }
                        }
                    } else {
                        let col_names: Vec<String> = (0..col_count)
                            .map(|i| stmt.column_name(i).unwrap_or("column").to_string())
                            .collect();

                        match stmt.query([]) {
                            Ok(mut rows) => {
                                let mut batch = Vec::with_capacity(batch_size);
                                let mut total_rows = 0usize;
                                let mut cols_emitted = false;

                                if options.max_rows == Some(0) {
                                    let cols: Vec<ColumnMeta> = (0..col_count)
                                        .map(|i| ColumnMeta {
                                            name: col_names[i].clone(),
                                            native_type: "TEXT".into(),
                                            nullable: Some(true),
                                            ordinal: i,
                                        })
                                        .collect();
                                    if tx.blocking_send(QueryEvent::Columns(cols)).is_err() {
                                        return;
                                    }
                                    cols_emitted = true;
                                }

                                if options.max_rows != Some(0) {
                                    loop {
                                        match rows.next() {
                                            Ok(Some(row)) => {
                                                let mut decoded = Vec::with_capacity(col_count);
                                                let mut inferred_types = if !cols_emitted {
                                                    Some(Vec::with_capacity(col_count))
                                                } else {
                                                    None
                                                };
                                                for i in 0..col_count {
                                                    let val = match row.get_ref(i) {
                                                        Ok(vref) => {
                                                            if let Some(ref mut types) =
                                                                inferred_types
                                                            {
                                                                types.push(match vref {
                                                                    ValueRef::Integer(_) => {
                                                                        "INTEGER"
                                                                    }
                                                                    ValueRef::Real(_) => "REAL",
                                                                    ValueRef::Blob(_) => "BLOB",
                                                                    ValueRef::Text(_)
                                                                    | ValueRef::Null => "TEXT",
                                                                });
                                                            }
                                                            decode_value(vref)
                                                        }
                                                        Err(_) => {
                                                            if let Some(ref mut types) =
                                                                inferred_types
                                                            {
                                                                types.push("TEXT");
                                                            }
                                                            DbValue::Null
                                                        }
                                                    };
                                                    decoded.push(val);
                                                }
                                                if let Some(types) = inferred_types {
                                                    let cols: Vec<ColumnMeta> = (0..col_count)
                                                        .map(|i| ColumnMeta {
                                                            name: col_names[i].clone(),
                                                            native_type: types[i].to_string(),
                                                            nullable: Some(true),
                                                            ordinal: i,
                                                        })
                                                        .collect();
                                                    if tx
                                                        .blocking_send(QueryEvent::Columns(cols))
                                                        .is_err()
                                                    {
                                                        return;
                                                    }
                                                    cols_emitted = true;
                                                }
                                                batch.push(decoded);
                                                total_rows += 1;

                                                if batch.len() >= batch_size {
                                                    let to_send = std::mem::replace(
                                                        &mut batch,
                                                        Vec::with_capacity(batch_size),
                                                    );
                                                    if tx
                                                        .blocking_send(QueryEvent::RowsBatch(
                                                            to_send,
                                                        ))
                                                        .is_err()
                                                    {
                                                        return;
                                                    }
                                                }

                                                if let Some(limit) = options.max_rows
                                                    && total_rows >= limit
                                                {
                                                    break;
                                                }
                                            }
                                            Ok(None) => break,
                                            Err(e) => {
                                                let _ = tx.blocking_send(QueryEvent::Error(
                                                    map_sqlite_err(e),
                                                ));
                                                return;
                                            }
                                        }
                                    }
                                }

                                if !cols_emitted {
                                    let cols: Vec<ColumnMeta> = (0..col_count)
                                        .map(|i| ColumnMeta {
                                            name: col_names[i].clone(),
                                            native_type: "TEXT".into(),
                                            nullable: Some(true),
                                            ordinal: i,
                                        })
                                        .collect();
                                    if tx.blocking_send(QueryEvent::Columns(cols)).is_err() {
                                        return;
                                    }
                                }

                                if !batch.is_empty()
                                    && tx.blocking_send(QueryEvent::RowsBatch(batch)).is_err()
                                {
                                    return;
                                }

                                let _ = tx.blocking_send(QueryEvent::Complete {
                                    rows_affected: None,
                                    total_rows_streamed: total_rows,
                                    duration_ms: started.elapsed().as_millis() as u64,
                                });
                            }
                            Err(e) => {
                                let _ = tx.blocking_send(QueryEvent::Error(map_sqlite_err(e)));
                            }
                        }
                    }
                }
                Err(_) => {
                    // Fallback to execute_batch for multi-statement scripts
                    match guard.execute_batch(&sql_owned) {
                        Ok(()) => {
                            let mut ts = tx_state.blocking_write();
                            ts.update_for_sql(&sql_owned);
                            let _ = tx.blocking_send(QueryEvent::Complete {
                                rows_affected: None,
                                total_rows_streamed: 0,
                                duration_ms: started.elapsed().as_millis() as u64,
                            });
                        }
                        Err(e) => {
                            let _ = tx.blocking_send(QueryEvent::Error(map_sqlite_err(e)));
                        }
                    }
                }
            }
        });

        Ok(QueryExecutionHandle {
            events: rx,
            canceller,
        })
    }

    async fn begin_transaction(&self) -> DbResult<()> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("SQLite connection lock poisoned".into()))?;
            guard.execute_batch("BEGIN").map_err(map_sqlite_err)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))??;
        *self.tx_state.write().await = TransactionState::InTransaction;
        Ok(())
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("SQLite connection lock poisoned".into()))?;
            guard.execute_batch("COMMIT").map_err(map_sqlite_err)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))??;
        *self.tx_state.write().await = TransactionState::Idle;
        Ok(())
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("SQLite connection lock poisoned".into()))?;
            guard.execute_batch("ROLLBACK").map_err(map_sqlite_err)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))??;
        *self.tx_state.write().await = TransactionState::Idle;
        Ok(())
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        *self.active_db.write().await = namespace.to_string();
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        Ok(())
    }
}

/// SQLite database provider.
#[derive(Debug, Default)]
pub struct SqliteProvider;

impl SqliteProvider {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl DatabaseProvider for SqliteProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::Sqlite
    }

    fn descriptor(&self) -> ProviderDescriptor {
        DatabaseEngine::Sqlite.descriptor()
    }

    async fn test_connection(
        &self,
        config: &ConnectionConfig,
        _credentials: &ConnectionCredentials,
    ) -> DbResult<String> {
        let path = resolve_sqlite_path(config);
        let read_only = config.read_only;
        tokio::task::spawn_blocking(move || {
            let conn = open_connection(&path, read_only, false)?;
            let version: String = conn
                .query_row("SELECT sqlite_version()", [], |r| r.get(0))
                .map_err(map_sqlite_err)?;
            Ok(format!("SQLite {version}"))
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }

    async fn connect(
        &self,
        config: &ConnectionConfig,
        _credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        let path = resolve_sqlite_path(config);
        let read_only = config.read_only;
        let path_clone = path.clone();
        let conn =
            tokio::task::spawn_blocking(move || open_connection(&path_clone, read_only, true))
                .await
                .map_err(|e| DbError::ConnectionFailed(e.to_string()))??;
        Ok(Arc::new(SqliteSession {
            conn: Arc::new(Mutex::new(conn)),
            path,
            active_db: Arc::new(RwLock::new("main".into())),
            tx_state: Arc::new(RwLock::new(TransactionState::Idle)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_config() -> ConnectionConfig {
        ConnectionConfig::new(
            "In-Memory SQLite",
            DatabaseEngine::Sqlite,
            "",
            0,
            "",
            Some(":memory:".into()),
        )
    }

    #[tokio::test]
    async fn sqlite_test_connection_and_session_info() {
        let provider = SqliteProvider::new();
        let version = provider
            .test_connection(&mem_config(), &ConnectionCredentials::default())
            .await
            .unwrap();
        assert!(version.starts_with("SQLite 3"));

        let session = provider
            .connect(&mem_config(), &ConnectionCredentials::default())
            .await
            .unwrap();
        session.ping().await.unwrap();
        let info = session.session_info().await.unwrap();
        assert_eq!(info.current_database.as_deref(), Some("main"));
        assert_eq!(info.transaction_state, TransactionState::Idle);
    }

    #[tokio::test]
    async fn sqlite_streaming_types_and_catalog_introspection() {
        let provider = SqliteProvider::new();
        let session = provider
            .connect(&mem_config(), &ConnectionCredentials::default())
            .await
            .unwrap();

        let ddl = "CREATE TABLE accounts (id INTEGER PRIMARY KEY, name TEXT NOT NULL, balance REAL, raw BLOB); \
                   INSERT INTO accounts (name, balance, raw) VALUES ('Alice', 42.5, X'DEADBEEF'), ('Bob', NULL, NULL);";
        let mut h = session
            .execute_query(ddl, QueryOptions::default())
            .await
            .unwrap();
        while let Some(ev) = h.events.recv().await {
            if let QueryEvent::Error(e) = ev {
                panic!("DDL failed: {e}");
            }
        }

        let dbs = session.list_databases().await.unwrap();
        assert!(dbs.iter().any(|d| d.name == "main"));

        let tables = session.list_tables("main", "main").await.unwrap();
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].name, "accounts");

        let details = session
            .get_table_details("main", "main", "accounts")
            .await
            .unwrap();
        assert_eq!(details.columns.len(), 4);
        assert!(details.columns[0].is_primary_key);
        assert_eq!(details.columns[1].name, "name");
        let fetched_ddl = details
            .ddl
            .as_deref()
            .expect("SQLite DDL should be present");
        assert!(fetched_ddl.contains("CREATE TABLE accounts"));

        let mut h = session
            .execute_query(
                "SELECT id, name, balance, raw FROM accounts ORDER BY id",
                QueryOptions {
                    batch_size: 1,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let mut cols = Vec::new();
        let mut rows = Vec::new();
        while let Some(ev) = h.events.recv().await {
            match ev {
                QueryEvent::Columns(c) => cols = c,
                QueryEvent::RowsBatch(b) => rows.extend(b),
                QueryEvent::Error(e) => panic!("SELECT failed: {e}"),
                QueryEvent::Complete { .. } => break,
            }
        }
        assert_eq!(cols.len(), 4);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][1], DbValue::Text("Alice".into()));
        assert_eq!(rows[0][2], DbValue::Float64(42.5));
        assert_eq!(rows[0][3], DbValue::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]));
        assert_eq!(rows[1][2], DbValue::Null);
    }

    #[tokio::test]
    async fn sqlite_transactions_commit_and_rollback() {
        let provider = SqliteProvider::new();
        let session = provider
            .connect(&mem_config(), &ConnectionCredentials::default())
            .await
            .unwrap();

        let mut h = session
            .execute_query(
                "CREATE TABLE items (id INTEGER PRIMARY KEY)",
                QueryOptions::default(),
            )
            .await
            .unwrap();
        while h.events.recv().await.is_some() {}

        session.begin_transaction().await.unwrap();
        assert_eq!(
            session.session_info().await.unwrap().transaction_state,
            TransactionState::InTransaction
        );
        let mut h = session
            .execute_query("INSERT INTO items VALUES (1)", QueryOptions::default())
            .await
            .unwrap();
        while h.events.recv().await.is_some() {}
        session.rollback_transaction().await.unwrap();
        assert_eq!(
            session.session_info().await.unwrap().transaction_state,
            TransactionState::Idle
        );

        let mut h = session
            .execute_query("SELECT COUNT(*) FROM items", QueryOptions::default())
            .await
            .unwrap();
        let mut count = None;
        while let Some(ev) = h.events.recv().await {
            if let QueryEvent::RowsBatch(b) = ev {
                count = Some(b[0][0].clone());
            }
        }
        assert_eq!(count, Some(DbValue::Int64(0)));
    }

    #[tokio::test]
    async fn sqlite_test_connection_does_not_create_missing_file() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let missing = std::env::temp_dir().join(format!(
            "dbmng_nonexistent_test_{}_{}.sqlite",
            std::process::id(),
            nanos
        ));
        assert!(!missing.exists());
        let cfg = ConnectionConfig::new(
            "Missing",
            DatabaseEngine::Sqlite,
            "",
            0,
            "",
            Some(missing.to_string_lossy().into_owned()),
        );
        let provider = SqliteProvider::new();
        let res = provider
            .test_connection(&cfg, &ConnectionCredentials::default())
            .await;
        assert!(res.is_err());
        assert!(
            !missing.exists(),
            "test_connection must not create missing SQLite files"
        );
    }

    #[tokio::test]
    async fn sqlite_composite_fk_grouping_and_declared_column_types() {
        let provider = SqliteProvider::new();
        let session = provider
            .connect(&mem_config(), &ConnectionCredentials::default())
            .await
            .unwrap();

        let ddl = "CREATE TABLE parent (a INTEGER NOT NULL, b TEXT NOT NULL, PRIMARY KEY (a, b)); \
                   CREATE TABLE child (id INTEGER PRIMARY KEY, pa INTEGER, pb TEXT, amount REAL, payload BLOB, \
                       FOREIGN KEY (pa, pb) REFERENCES parent (a, b) ON DELETE CASCADE); \
                   INSERT INTO parent VALUES (1, 'x'); \
                   INSERT INTO child VALUES (10, 1, 'x', 9.5, X'CAFE');";
        let mut h = session
            .execute_query(ddl, QueryOptions::default())
            .await
            .unwrap();
        while let Some(ev) = h.events.recv().await {
            if let QueryEvent::Error(e) = ev {
                panic!("DDL failed: {e}");
            }
        }

        let details = session
            .get_table_details("main", "main", "child")
            .await
            .unwrap();
        assert_eq!(
            details.foreign_keys.len(),
            1,
            "composite FK must be grouped into a single ForeignKeyInfo"
        );
        let fk = &details.foreign_keys[0];
        assert_eq!(fk.columns, vec!["pa", "pb"]);
        assert_eq!(fk.referenced_table, "parent");
        assert_eq!(fk.referenced_columns, vec!["a", "b"]);
        assert_eq!(fk.on_delete.as_deref(), Some("CASCADE"));

        // Declared column types on table query
        let mut h = session
            .execute_query(
                "SELECT id, pb, amount, payload FROM child",
                QueryOptions::default(),
            )
            .await
            .unwrap();
        let mut cols = Vec::new();
        while let Some(ev) = h.events.recv().await {
            if let QueryEvent::Columns(c) = ev {
                cols = c;
            }
        }
        assert_eq!(cols.len(), 4);
        assert_eq!(cols[0].native_type, "INTEGER");
        assert_eq!(cols[1].native_type, "TEXT");
        assert_eq!(cols[2].native_type, "REAL");
        assert_eq!(cols[3].native_type, "BLOB");

        // Runtime fallback types on computed expressions
        let mut h = session
            .execute_query(
                "SELECT 42 AS n, 3.14 AS r, 'hi' AS s, X'AA' AS b",
                QueryOptions::default(),
            )
            .await
            .unwrap();
        let mut expr_cols = Vec::new();
        while let Some(ev) = h.events.recv().await {
            if let QueryEvent::Columns(c) = ev {
                expr_cols = c;
            }
        }
        assert_eq!(expr_cols[0].native_type, "INTEGER");
        assert_eq!(expr_cols[1].native_type, "REAL");
        assert_eq!(expr_cols[2].native_type, "TEXT");
        assert_eq!(expr_cols[3].native_type, "BLOB");
    }
}
