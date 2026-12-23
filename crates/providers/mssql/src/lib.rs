//! Native Microsoft SQL Server (MSSQL) provider built on pure-Rust async `tiberius` (TDS 7.3+)
//! with `rustls` TLS, full `sys.*` / `INFORMATION_SCHEMA` catalog introspection, and transactions.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ColumnInfo, ColumnMeta, ConnectionConfig, ConnectionCredentials,
    ConstraintInfo, DatabaseCapabilities, DatabaseEngine, DatabaseInfo, DatabaseProvider,
    DatabaseSession, DbError, DbResult, DbValue, ForeignKeyInfo, IndexInfo, NamespaceInfo,
    ProviderDescriptor, QueryEvent, QueryExecutionHandle, QueryOptions, RoutineInfo, RoutineKind,
    SessionInfo, StructuredDbError, TableDetails, TableInfo, TableKind, TlsMode, TransactionState,
    TriggerInfo,
};
use futures::TryStreamExt;
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel, QueryItem};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, RwLock, mpsc};
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

type MssqlClient = Client<Compat<TcpStream>>;

fn map_tds_err(err: tiberius::error::Error) -> DbError {
    match err {
        tiberius::error::Error::Server(token) => {
            let mut e = StructuredDbError::new(token.message());
            e.code = Some(token.code().to_string());
            DbError::query(e)
        }
        other => DbError::ConnectionFailed(other.to_string()),
    }
}

fn decode_column_data(data: &ColumnData<'_>) -> DbValue {
    match data {
        ColumnData::U8(Some(v)) => DbValue::Int16(*v as i16),
        ColumnData::I16(Some(v)) => DbValue::Int16(*v),
        ColumnData::I32(Some(v)) => DbValue::Int32(*v),
        ColumnData::I64(Some(v)) => DbValue::Int64(*v),
        ColumnData::F32(Some(v)) => DbValue::Float32(*v),
        ColumnData::F64(Some(v)) => DbValue::Float64(*v),
        ColumnData::Bit(Some(v)) => DbValue::Bool(*v),
        ColumnData::String(Some(s)) => DbValue::Text(s.to_string()),
        ColumnData::Guid(Some(g)) => DbValue::Uuid(*g),
        ColumnData::Binary(Some(b)) => DbValue::Bytes(b.to_vec()),
        ColumnData::Numeric(Some(n)) => DbValue::Text(n.to_string()),
        ColumnData::Xml(Some(x)) => DbValue::Text(x.to_string()),
        ColumnData::DateTime(Some(dt)) => DbValue::Text(format!("{dt:?}")),
        ColumnData::SmallDateTime(Some(dt)) => DbValue::Text(format!("{dt:?}")),
        ColumnData::Time(Some(t)) => DbValue::Text(format!("{t:?}")),
        ColumnData::Date(Some(d)) => DbValue::Text(format!("{d:?}")),
        ColumnData::DateTime2(Some(dt)) => DbValue::Text(format!("{dt:?}")),
        ColumnData::DateTimeOffset(Some(dto)) => DbValue::Text(format!("{dto:?}")),
        _ => DbValue::Null,
    }
}

fn clear_catalog_on_transport_err(guard: &mut Option<MssqlClient>, err: &DbError) {
    if !matches!(err, DbError::QueryError(_)) {
        *guard = None;
    }
}

/// Returns `true` when `sql` contains only read-only statements safe for read-only MSSQL sessions.
fn is_mssql_read_only_sql(sql: &str) -> bool {
    let mut has_statement = false;
    for stmt in split_sql_statements(sql) {
        let mut iter = sql_keywords(&stmt);
        let Some(first) = iter.next() else {
            continue;
        };
        has_statement = true;
        match first.as_str() {
            "SELECT" | "EXPLAIN" | "VALUES" => {
                // `SELECT ... INTO <table>` creates a table and mutates the database.
                if first == "SELECT" && iter.any(|kw| kw == "INTO") {
                    return false;
                }
            }
            "WITH" => {
                // Reject writeable CTEs or SELECT ... INTO after CTE definitions.
                for kw in iter {
                    if matches!(
                        kw.as_str(),
                        "INSERT"
                            | "UPDATE"
                            | "DELETE"
                            | "MERGE"
                            | "INTO"
                            | "DROP"
                            | "ALTER"
                            | "CREATE"
                            | "TRUNCATE"
                            | "EXEC"
                            | "EXECUTE"
                    ) {
                        return false;
                    }
                }
            }
            _ => return false,
        }
    }
    has_statement
}

/// Split SQL text on `;` outside comments (`--`, `/* */`), string literals (`'...'`),
/// and quoted identifiers (`"..."`, `[...]`).
fn split_sql_statements(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let mut stmts = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            cur.push(' ');
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            cur.push(' ');
        } else if b == b'\'' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            cur.push(' ');
        } else if b == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    if bytes.get(i + 1) == Some(&b'"') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            cur.push(' ');
        } else if b == b'[' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b']' {
                    if bytes.get(i + 1) == Some(&b']') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            cur.push(' ');
        } else if b == b';' {
            stmts.push(std::mem::take(&mut cur));
            i += 1;
        } else {
            let ch = sql[i..].chars().next().unwrap();
            cur.push(ch);
            i += ch.len_utf8();
        }
    }
    if !cur.trim().is_empty() {
        stmts.push(cur);
    }
    stmts
}

fn sql_keywords(stripped_stmt: &str) -> impl Iterator<Item = String> + '_ {
    stripped_stmt
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase())
}

/// Persistent SQL Server session.
pub struct MssqlSession {
    client: Arc<Mutex<MssqlClient>>,
    /// Dedicated lazy connection for catalog/prefetch queries so background metadata
    /// introspection never blocks user SQL queries on `self.client`.
    catalog_client: Arc<Mutex<Option<MssqlClient>>>,
    config: ConnectionConfig,
    credentials: ConnectionCredentials,
    active_schema: Arc<RwLock<String>>,
    read_only: bool,
    tx_state: Arc<RwLock<TransactionState>>,
}

impl MssqlSession {
    async fn lock_catalog_client(
        &self,
    ) -> DbResult<tokio::sync::MutexGuard<'_, Option<MssqlClient>>> {
        let mut guard = self.catalog_client.lock().await;
        if guard.is_none() {
            let c = MssqlProvider::open_client(&self.config, &self.credentials).await?;
            *guard = Some(c);
        }
        Ok(guard)
    }
}

#[async_trait]
impl CatalogProvider for MssqlSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let mut guard = self.lock_catalog_client().await?;
        let res = {
            let client = guard.as_mut().expect("catalog client initialized");
            async {
                client
                    .simple_query(
                        "SELECT name, CASE WHEN name = DB_NAME() THEN 1 ELSE 0 END AS is_curr
                         FROM sys.databases
                         WHERE state = 0 AND HAS_DBACCESS(name) = 1
                         ORDER BY is_curr DESC, name",
                    )
                    .await
                    .map_err(map_tds_err)?
                    .into_first_result()
                    .await
                    .map_err(map_tds_err)
            }
            .await
        };
        let rows = match res {
            Ok(r) => r,
            Err(e) => {
                clear_catalog_on_transport_err(&mut guard, &e);
                return Err(e);
            }
        };

        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let name = r.get::<&str, usize>(0)?.to_string();
                let is_current = r.get::<i32, usize>(1).unwrap_or(0) == 1;
                Some(DatabaseInfo { name, is_current })
            })
            .collect())
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        let mut guard = self.lock_catalog_client().await?;
        let q_db = DatabaseEngine::Mssql.quote_identifier(database);
        let sql = format!(
            "SELECT SCHEMA_NAME FROM {q_db}.INFORMATION_SCHEMA.SCHEMATA
             ORDER BY CASE WHEN SCHEMA_NAME = 'dbo' THEN 0 ELSE 1 END, SCHEMA_NAME"
        );
        let res = {
            let client = guard.as_mut().expect("catalog client initialized");
            async {
                client
                    .simple_query(sql)
                    .await
                    .map_err(map_tds_err)?
                    .into_first_result()
                    .await
                    .map_err(map_tds_err)
            }
            .await
        };
        let rows = match res {
            Ok(r) => r,
            Err(e) => {
                clear_catalog_on_transport_err(&mut guard, &e);
                return Err(e);
            }
        };

        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let name = r.get::<&str, usize>(0)?.to_string();
                let is_system = matches!(name.as_str(), "sys" | "INFORMATION_SCHEMA" | "guest")
                    || name.starts_with("db_");
                Some(NamespaceInfo {
                    database: database.to_string(),
                    name,
                    is_system,
                })
            })
            .collect())
    }

    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        let mut guard = self.lock_catalog_client().await?;
        let q_db = DatabaseEngine::Mssql.quote_identifier(database);
        let sql = format!(
            "SELECT TABLE_NAME, TABLE_TYPE
             FROM {q_db}.INFORMATION_SCHEMA.TABLES
             WHERE TABLE_SCHEMA = @P1
             ORDER BY TABLE_TYPE, TABLE_NAME"
        );
        let res = {
            let client = guard.as_mut().expect("catalog client initialized");
            async {
                client
                    .query(sql, &[&namespace])
                    .await
                    .map_err(map_tds_err)?
                    .into_first_result()
                    .await
                    .map_err(map_tds_err)
            }
            .await
        };
        let rows = match res {
            Ok(r) => r,
            Err(e) => {
                clear_catalog_on_transport_err(&mut guard, &e);
                return Err(e);
            }
        };

        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let name = r.get::<&str, usize>(0)?.to_string();
                let ty = r.get::<&str, usize>(1).unwrap_or("BASE TABLE");
                let kind = if ty.eq_ignore_ascii_case("VIEW") {
                    TableKind::View
                } else {
                    TableKind::Table
                };
                Some(TableInfo {
                    database: database.to_string(),
                    namespace: namespace.to_string(),
                    name,
                    kind,
                    estimated_rows: None,
                    comment: None,
                })
            })
            .collect())
    }

    async fn list_routines(&self, database: &str, namespace: &str) -> DbResult<Vec<RoutineInfo>> {
        let mut guard = self.lock_catalog_client().await?;
        let q_db = DatabaseEngine::Mssql.quote_identifier(database);
        let sql = format!(
            "SELECT ROUTINE_NAME, ROUTINE_TYPE, DATA_TYPE
             FROM {q_db}.INFORMATION_SCHEMA.ROUTINES
             WHERE ROUTINE_SCHEMA = @P1
             ORDER BY ROUTINE_NAME"
        );
        let res = {
            let client = guard.as_mut().expect("catalog client initialized");
            async {
                client
                    .query(sql, &[&namespace])
                    .await
                    .map_err(map_tds_err)?
                    .into_first_result()
                    .await
                    .map_err(map_tds_err)
            }
            .await
        };
        let rows = match res {
            Ok(r) => r,
            Err(e) => {
                clear_catalog_on_transport_err(&mut guard, &e);
                return Err(e);
            }
        };

        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let name = r.get::<&str, usize>(0)?.to_string();
                let rtype = r.get::<&str, usize>(1).unwrap_or("PROCEDURE");
                let kind = if rtype.eq_ignore_ascii_case("FUNCTION") {
                    RoutineKind::Function
                } else {
                    RoutineKind::Procedure
                };
                let return_type = r.get::<&str, usize>(2).map(String::from);
                Some(RoutineInfo {
                    database: database.to_string(),
                    namespace: namespace.to_string(),
                    name,
                    kind,
                    return_type,
                    arguments: None,
                })
            })
            .collect())
    }

    async fn get_table_details(
        &self,
        database: &str,
        namespace: &str,
        table: &str,
    ) -> DbResult<TableDetails> {
        let mut guard = self.lock_catalog_client().await?;
        let q_db = DatabaseEngine::Mssql.quote_identifier(database);

        let col_sql = format!(
            "SELECT
                c.COLUMN_NAME,
                c.DATA_TYPE +
                    CASE
                        WHEN c.CHARACTER_MAXIMUM_LENGTH IS NOT NULL THEN
                            '(' + CASE WHEN c.CHARACTER_MAXIMUM_LENGTH = -1 THEN 'MAX' ELSE CAST(c.CHARACTER_MAXIMUM_LENGTH AS VARCHAR(16)) END + ')'
                        WHEN c.NUMERIC_PRECISION IS NOT NULL AND c.DATA_TYPE IN ('decimal','numeric') THEN
                            '(' + CAST(c.NUMERIC_PRECISION AS VARCHAR(16)) + ',' + CAST(ISNULL(c.NUMERIC_SCALE, 0) AS VARCHAR(16)) + ')'
                        ELSE ''
                    END AS full_type,
                c.IS_NULLABLE,
                c.COLUMN_DEFAULT,
                CASE WHEN pk.COLUMN_NAME IS NOT NULL THEN 1 ELSE 0 END AS is_pk
             FROM {q_db}.INFORMATION_SCHEMA.COLUMNS c
             LEFT JOIN (
                SELECT ku.TABLE_SCHEMA, ku.TABLE_NAME, ku.COLUMN_NAME
                FROM {q_db}.INFORMATION_SCHEMA.TABLE_CONSTRAINTS tc
                JOIN {q_db}.INFORMATION_SCHEMA.KEY_COLUMN_USAGE ku
                  ON tc.CONSTRAINT_NAME = ku.CONSTRAINT_NAME AND tc.TABLE_SCHEMA = ku.TABLE_SCHEMA
                WHERE tc.CONSTRAINT_TYPE = 'PRIMARY KEY'
             ) pk ON pk.TABLE_SCHEMA = c.TABLE_SCHEMA AND pk.TABLE_NAME = c.TABLE_NAME AND pk.COLUMN_NAME = c.COLUMN_NAME
             WHERE c.TABLE_SCHEMA = @P1 AND c.TABLE_NAME = @P2
             ORDER BY c.ORDINAL_POSITION"
        );
        let col_res = {
            let client = guard.as_mut().expect("catalog client initialized");
            async {
                client
                    .query(col_sql, &[&namespace, &table])
                    .await
                    .map_err(map_tds_err)?
                    .into_first_result()
                    .await
                    .map_err(map_tds_err)
            }
            .await
        };
        let col_rows = match col_res {
            Ok(r) => r,
            Err(e) => {
                clear_catalog_on_transport_err(&mut guard, &e);
                return Err(e);
            }
        };
        let client = guard.as_mut().expect("catalog client initialized");

        let columns: Vec<ColumnInfo> = col_rows
            .into_iter()
            .enumerate()
            .filter_map(|(ix, r)| {
                let name = r.get::<&str, usize>(0)?.to_string();
                let data_type = r.get::<&str, usize>(1).unwrap_or("unknown").to_string();
                let nullable = r
                    .get::<&str, usize>(2)
                    .map(|s| s.eq_ignore_ascii_case("YES"))
                    .unwrap_or(true);
                let default_value = r.get::<&str, usize>(3).map(String::from);
                let is_primary_key = r.get::<i32, usize>(4).unwrap_or(0) == 1;
                Some(ColumnInfo {
                    name,
                    data_type,
                    nullable,
                    default_value,
                    is_primary_key,
                    ordinal_position: (ix + 1) as i32,
                    comment: None,
                })
            })
            .collect();

        // Indexes
        let idx_sql = format!(
            "SELECT i.name, c.name, i.is_unique, i.is_primary_key, i.type_desc
             FROM {q_db}.sys.indexes i
             JOIN {q_db}.sys.index_columns ic ON i.object_id = ic.object_id AND i.index_id = ic.index_id
             JOIN {q_db}.sys.columns c ON ic.object_id = c.object_id AND ic.column_id = c.column_id
             JOIN {q_db}.sys.tables t ON i.object_id = t.object_id
             JOIN {q_db}.sys.schemas s ON t.schema_id = s.schema_id
             WHERE s.name = @P1 AND t.name = @P2 AND i.name IS NOT NULL
             ORDER BY i.is_primary_key DESC, i.name, ic.key_ordinal"
        );
        let mut idx_map: BTreeMap<String, IndexInfo> = BTreeMap::new();
        if let Ok(stream) = client.query(idx_sql, &[&namespace, &table]).await
            && let Ok(rows) = stream.into_first_result().await
        {
            for r in rows {
                if let (Some(name), Some(col)) = (r.get::<&str, usize>(0), r.get::<&str, usize>(1))
                {
                    let is_unique = r.get::<bool, usize>(2).unwrap_or(false);
                    let is_primary = r.get::<bool, usize>(3).unwrap_or(false);
                    let idx_type = r.get::<&str, usize>(4).map(String::from);
                    let entry = idx_map
                        .entry(name.to_string())
                        .or_insert_with(|| IndexInfo {
                            name: name.to_string(),
                            columns: Vec::new(),
                            is_unique,
                            is_primary,
                            index_type: idx_type,
                        });
                    entry.columns.push(col.to_string());
                }
            }
        }
        let indexes: Vec<IndexInfo> = idx_map.into_values().collect();

        // Foreign keys
        let fk_sql = format!(
            "SELECT fk.name, pc.name, rs.name, rt.name, rc.name,
                    fk.delete_referential_action_desc, fk.update_referential_action_desc
             FROM {q_db}.sys.foreign_keys fk
             JOIN {q_db}.sys.foreign_key_columns fkc ON fk.object_id = fkc.constraint_object_id
             JOIN {q_db}.sys.tables pt ON fkc.parent_object_id = pt.object_id
             JOIN {q_db}.sys.schemas ps ON pt.schema_id = ps.schema_id
             JOIN {q_db}.sys.columns pc ON fkc.parent_object_id = pc.object_id AND fkc.parent_column_id = pc.column_id
             JOIN {q_db}.sys.tables rt ON fkc.referenced_object_id = rt.object_id
             JOIN {q_db}.sys.schemas rs ON rt.schema_id = rs.schema_id
             JOIN {q_db}.sys.columns rc ON fkc.referenced_object_id = rc.object_id AND fkc.referenced_column_id = rc.column_id
             WHERE ps.name = @P1 AND pt.name = @P2
             ORDER BY fk.name, fkc.constraint_column_id"
        );
        let mut fk_map: BTreeMap<String, ForeignKeyInfo> = BTreeMap::new();
        if let Ok(stream) = client.query(fk_sql, &[&namespace, &table]).await
            && let Ok(rows) = stream.into_first_result().await
        {
            for r in rows {
                if let (Some(name), Some(pcol), Some(rschema), Some(rtbl), Some(rcol)) = (
                    r.get::<&str, usize>(0),
                    r.get::<&str, usize>(1),
                    r.get::<&str, usize>(2),
                    r.get::<&str, usize>(3),
                    r.get::<&str, usize>(4),
                ) {
                    let on_delete = r.get::<&str, usize>(5).map(|s| s.replace('_', " "));
                    let on_update = r.get::<&str, usize>(6).map(|s| s.replace('_', " "));
                    let entry = fk_map
                        .entry(name.to_string())
                        .or_insert_with(|| ForeignKeyInfo {
                            name: name.to_string(),
                            columns: Vec::new(),
                            referenced_namespace: rschema.to_string(),
                            referenced_table: rtbl.to_string(),
                            referenced_columns: Vec::new(),
                            on_delete,
                            on_update,
                        });
                    entry.columns.push(pcol.to_string());
                    entry.referenced_columns.push(rcol.to_string());
                }
            }
        }
        let foreign_keys: Vec<ForeignKeyInfo> = fk_map.into_values().collect();

        // Constraints
        let con_sql = format!(
            "SELECT CONSTRAINT_NAME, CONSTRAINT_TYPE
             FROM {q_db}.INFORMATION_SCHEMA.TABLE_CONSTRAINTS
             WHERE TABLE_SCHEMA = @P1 AND TABLE_NAME = @P2
             ORDER BY CONSTRAINT_TYPE, CONSTRAINT_NAME"
        );
        let mut constraints = Vec::new();
        if let Ok(stream) = client.query(con_sql, &[&namespace, &table]).await
            && let Ok(rows) = stream.into_first_result().await
        {
            for r in rows {
                if let (Some(name), Some(kind)) = (r.get::<&str, usize>(0), r.get::<&str, usize>(1))
                {
                    constraints.push(ConstraintInfo {
                        name: name.to_string(),
                        kind: kind.to_string(),
                        definition: None,
                    });
                }
            }
        }

        let trig_sql = format!(
            "SELECT t.name, t.is_disabled, OBJECT_DEFINITION(t.object_id)
             FROM {q_db}.sys.triggers t
             JOIN {q_db}.sys.tables tb ON tb.object_id = t.parent_id
             JOIN {q_db}.sys.schemas s ON s.schema_id = tb.schema_id
             WHERE s.name = @P1 AND tb.name = @P2
             ORDER BY t.name"
        );
        let mut triggers = Vec::new();
        if let Ok(stream) = client.query(trig_sql, &[&namespace, &table]).await
            && let Ok(rows) = stream.into_first_result().await
        {
            for r in rows {
                if let Some(name) = r.get::<&str, usize>(0) {
                    let disabled = r.get::<bool, usize>(1).unwrap_or(false);
                    let def = r.get::<&str, usize>(2).map(String::from);
                    triggers.push(TriggerInfo {
                        name: name.to_string(),
                        timing: None,
                        events: Vec::new(),
                        enabled: !disabled,
                        definition: def,
                    });
                }
            }
        }

        // Regular table DDL is synthesized automatically by `TableDetails::render_ddl`.
        Ok(TableDetails {
            columns,
            foreign_keys,
            indexes,
            constraints,
            triggers,
            ddl: None,
        })
    }
}

#[async_trait]
impl DatabaseSession for MssqlSession {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::Mssql
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::mssql()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        let mut client = self.client.lock().await;
        let row = client
            .simple_query("SELECT @@VERSION, DB_NAME(), SCHEMA_NAME()")
            .await
            .map_err(map_tds_err)?
            .into_row()
            .await
            .map_err(map_tds_err)?;

        let version = row
            .as_ref()
            .and_then(|r| r.get::<&str, usize>(0))
            .map(|v| v.lines().next().unwrap_or(v).trim().to_string())
            .unwrap_or_else(|| "Microsoft SQL Server".to_string());
        let db = row
            .as_ref()
            .and_then(|r| r.get::<&str, usize>(1))
            .map(String::from);
        let schema = self.active_schema.read().await.clone();

        Ok(SessionInfo {
            server_version: version,
            current_database: db,
            current_namespace: Some(schema),
            backend_pid: None,
            transaction_state: *self.tx_state.read().await,
        })
    }

    async fn ping(&self) -> DbResult<()> {
        let mut client = self.client.lock().await;
        let _ = client
            .simple_query("SELECT 1")
            .await
            .map_err(map_tds_err)?
            .into_first_result()
            .await
            .map_err(map_tds_err)?;
        Ok(())
    }

    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle> {
        if self.read_only && !sql.trim().is_empty() && !is_mssql_read_only_sql(sql) {
            return Err(DbError::query_message(
                "Connection is in read-only mode; write SQL statements are blocked.",
            ));
        }
        let (tx, rx) = mpsc::channel(options.channel_capacity.max(4));
        let client_arc = Arc::clone(&self.client);
        let sql_owned = sql.to_string();
        let batch_size = options.batch_size.max(1);
        let max_rows = options.max_rows;

        tokio::spawn(async move {
            let started = Instant::now();
            let mut client = client_arc.lock().await;
            let stream_res = client.simple_query(&sql_owned).await;
            let mut stream = match stream_res {
                Ok(s) => s,
                Err(e) => {
                    let _ = tx.send(QueryEvent::Error(map_tds_err(e))).await;
                    return;
                }
            };

            let mut total_rows = 0usize;
            let mut batch: Vec<Vec<DbValue>> = Vec::with_capacity(batch_size.min(1024));

            loop {
                match stream.try_next().await {
                    Ok(Some(QueryItem::Metadata(meta))) => {
                        if !meta.columns().is_empty() {
                            let cols: Vec<ColumnMeta> = meta
                                .columns()
                                .iter()
                                .enumerate()
                                .map(|(ix, c)| ColumnMeta {
                                    name: c.name().to_string(),
                                    native_type: format!("{:?}", c.column_type()),
                                    nullable: None,
                                    ordinal: ix,
                                })
                                .collect();
                            if tx.send(QueryEvent::Columns(cols)).await.is_err() {
                                return;
                            }
                            if max_rows == Some(0) {
                                break;
                            }
                        }
                    }
                    Ok(Some(QueryItem::Row(row))) => {
                        if let Some(limit) = max_rows
                            && total_rows >= limit
                        {
                            break;
                        }
                        let values: Vec<DbValue> =
                            row.into_iter().map(|d| decode_column_data(&d)).collect();
                        batch.push(values);
                        total_rows += 1;
                        if batch.len() >= batch_size {
                            let to_send = std::mem::replace(
                                &mut batch,
                                Vec::with_capacity(batch_size.min(1024)),
                            );
                            if tx.send(QueryEvent::RowsBatch(to_send)).await.is_err() {
                                return;
                            }
                        }
                        if let Some(limit) = max_rows
                            && total_rows >= limit
                        {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = tx.send(QueryEvent::Error(map_tds_err(e))).await;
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
        });

        Ok(QueryExecutionHandle {
            events: rx,
            canceller: None,
        })
    }

    async fn begin_transaction(&self) -> DbResult<()> {
        let mut client = self.client.lock().await;
        client
            .simple_query("BEGIN TRANSACTION")
            .await
            .map_err(map_tds_err)?
            .into_results()
            .await
            .map_err(map_tds_err)?;
        *self.tx_state.write().await = TransactionState::InTransaction;
        Ok(())
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        let mut client = self.client.lock().await;
        client
            .simple_query("COMMIT TRANSACTION")
            .await
            .map_err(map_tds_err)?
            .into_results()
            .await
            .map_err(map_tds_err)?;
        *self.tx_state.write().await = TransactionState::Idle;
        Ok(())
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        let mut client = self.client.lock().await;
        client
            .simple_query("ROLLBACK TRANSACTION")
            .await
            .map_err(map_tds_err)?
            .into_results()
            .await
            .map_err(map_tds_err)?;
        *self.tx_state.write().await = TransactionState::Idle;
        Ok(())
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        let schema = namespace.trim();
        if schema.is_empty() {
            return Ok(());
        }
        *self.active_schema.write().await = schema.to_string();
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        if let Some(c) = self.catalog_client.lock().await.take() {
            let _ = c.close().await;
        }
        Ok(())
    }
}

fn validate_mssql_tls(tls: &dbmng_database::TlsConfig) -> DbResult<Option<&str>> {
    let has_client_cert = tls
        .client_cert_path
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let has_client_key = tls
        .client_key_path
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if has_client_cert || has_client_key {
        return Err(DbError::TlsError(
            "MSSQL provider does not support client TLS certificate or key paths".into(),
        ));
    }
    let ca_cert = tls
        .ca_cert_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if ca_cert.is_some() && !matches!(tls.mode, TlsMode::VerifyCa | TlsMode::VerifyFull) {
        return Err(DbError::TlsError(
            "Custom CA certificate path for MSSQL requires TLS mode verify_ca or verify_full"
                .into(),
        ));
    }
    Ok(ca_cert)
}

/// Microsoft SQL Server (MSSQL) database provider.
#[derive(Debug, Default)]
pub struct MssqlProvider;

impl MssqlProvider {
    pub fn new() -> Self {
        Self
    }

    fn build_config(
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Config> {
        let ca_cert = validate_mssql_tls(&config.tls)?;
        let mut tds = Config::new();
        tds.host(&config.host);
        tds.port(config.port);
        if let Some(ref db) = config.database
            && !db.trim().is_empty()
        {
            tds.database(db.trim());
        }
        tds.authentication(AuthMethod::sql_server(
            &config.username,
            credentials.password.as_deref().unwrap_or(""),
        ));
        match config.tls.mode {
            TlsMode::Disable => {
                tds.encryption(EncryptionLevel::NotSupported);
            }
            TlsMode::Prefer | TlsMode::Require => {
                tds.encryption(EncryptionLevel::Required);
                tds.trust_cert();
            }
            TlsMode::VerifyCa | TlsMode::VerifyFull => {
                tds.encryption(EncryptionLevel::Required);
                if let Some(ca) = ca_cert {
                    tds.trust_cert_ca(ca);
                }
            }
        }
        if config.read_only {
            tds.readonly(true);
        }
        tds.application_name("dbmng");
        Ok(tds)
    }
    async fn open_client(
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<MssqlClient> {
        let tds_cfg = Self::build_config(config, credentials)?;
        let addr = tds_cfg.get_addr();
        let tcp = tokio::time::timeout(
            Duration::from_secs(config.connect_timeout_secs.max(1)),
            TcpStream::connect(&addr),
        )
        .await
        .map_err(|_| DbError::Timeout(format!("Timed out connecting to SQL Server at {addr}")))?
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?;
        let _ = tcp.set_nodelay(true);

        Client::connect(tds_cfg, tcp.compat_write())
            .await
            .map_err(map_tds_err)
    }
}

#[async_trait]
impl DatabaseProvider for MssqlProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::Mssql
    }

    fn descriptor(&self) -> ProviderDescriptor {
        DatabaseEngine::Mssql.descriptor()
    }

    async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<String> {
        let session = self.connect(config, credentials).await?;
        let info = session.session_info().await?;
        Ok(info.server_version)
    }

    async fn connect(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<Arc<dyn DatabaseSession>> {
        let mut client = Self::open_client(config, credentials).await?;
        let initial_schema = match client.simple_query("SELECT SCHEMA_NAME()").await {
            Ok(s) => s
                .into_row()
                .await
                .ok()
                .flatten()
                .and_then(|r| r.get::<&str, usize>(0).map(String::from))
                .unwrap_or_else(|| "dbo".to_string()),
            Err(_) => "dbo".to_string(),
        };
        Ok(Arc::new(MssqlSession {
            client: Arc::new(Mutex::new(client)),
            catalog_client: Arc::new(Mutex::new(None)),
            config: config.clone(),
            credentials: credentials.clone(),
            active_schema: Arc::new(RwLock::new(initial_schema)),
            read_only: config.read_only,
            tx_state: Arc::new(RwLock::new(TransactionState::Idle)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mssql_descriptor_and_capabilities() {
        let provider = MssqlProvider::new();
        assert_eq!(provider.engine(), DatabaseEngine::Mssql);
        let desc = provider.descriptor();
        assert_eq!(desc.display_name, "SQL Server");
        assert_eq!(desc.default_port, 1433);
        assert_eq!(desc.default_username, "sa");
        assert!(!desc.is_file_based);
        assert!(desc.capabilities.supports_transactions);
        assert_eq!(desc.capabilities.identifier_quote, '[');
    }

    #[test]
    fn mssql_read_only_guard() {
        assert!(is_mssql_read_only_sql("SELECT 1"));
        assert!(is_mssql_read_only_sql(
            "-- comment\n/* block */ SELECT id, updated_at FROM dbo.users"
        ));
        assert!(is_mssql_read_only_sql(
            "WITH cte AS (SELECT 1 AS x) SELECT * FROM cte"
        ));
        assert!(is_mssql_read_only_sql("SELECT 'DELETE FROM users' AS note"));

        assert!(!is_mssql_read_only_sql("INSERT INTO users VALUES (1)"));
        assert!(!is_mssql_read_only_sql("UPDATE users SET name = 'a'"));
        assert!(!is_mssql_read_only_sql("DELETE FROM users"));
        assert!(!is_mssql_read_only_sql("DROP TABLE users"));
        assert!(!is_mssql_read_only_sql("EXEC sp_who2"));
        assert!(!is_mssql_read_only_sql(
            "SELECT * INTO backup_users FROM users"
        ));
        assert!(!is_mssql_read_only_sql("SELECT 1; DROP TABLE users;"));
        assert!(!is_mssql_read_only_sql(
            "WITH cte AS (SELECT 1 AS x) DELETE FROM users"
        ));
    }

    #[tokio::test]
    async fn tls_validation_and_ca_wiring() {
        let provider = MssqlProvider::new();

        // Reject client cert / key paths
        for (cert, key) in [
            (Some("/tmp/client.pem"), None),
            (None, Some("/tmp/client.key")),
        ] {
            let mut cfg = ConnectionConfig::new(
                "MSSQL mTLS",
                DatabaseEngine::Mssql,
                "127.0.0.1",
                1433,
                "sa",
                Some("master".into()),
            );
            cfg.tls.mode = TlsMode::VerifyFull;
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

        // Reject CA cert when mode is not VerifyCa/VerifyFull
        for mode in [TlsMode::Disable, TlsMode::Prefer, TlsMode::Require] {
            let mut cfg = ConnectionConfig::new(
                "MSSQL CA",
                DatabaseEngine::Mssql,
                "127.0.0.1",
                1433,
                "sa",
                Some("master".into()),
            );
            cfg.tls.mode = mode;
            cfg.tls.ca_cert_path = Some("/tmp/ca.pem".into());
            let err = match provider
                .connect(&cfg, &ConnectionCredentials::default())
                .await
            {
                Ok(_) => panic!("expected DbError::TlsError for {mode:?}"),
                Err(e) => e,
            };
            assert!(matches!(err, DbError::TlsError(_)), "got {err:?}");
        }

        // Accept CA cert under VerifyCa and VerifyFull (wires into tiberius::Config::trust_cert_ca without panic).
        for mode in [TlsMode::VerifyCa, TlsMode::VerifyFull] {
            let mut cfg = ConnectionConfig::new(
                "MSSQL CA",
                DatabaseEngine::Mssql,
                "127.0.0.1",
                1433,
                "sa",
                Some("master".into()),
            );
            cfg.tls.mode = mode;
            cfg.tls.ca_cert_path = Some("/tmp/ca.pem".into());
            assert!(
                MssqlProvider::build_config(&cfg, &ConnectionCredentials::default()).is_ok(),
                "expected CA cert to be accepted for {mode:?}"
            );
        }
    }
}
