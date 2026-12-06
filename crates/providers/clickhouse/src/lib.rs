//! Native ClickHouse database provider over ClickHouse's HTTP/HTTPS interface
//! using `FORMAT JSONCompact` for typed results, `system.*` catalog introspection,
//! native `SHOW CREATE TABLE` DDL, and `KILL QUERY` cancellation.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ColumnInfo, ColumnMeta, ConnectionConfig, ConnectionCredentials,
    DatabaseCapabilities, DatabaseEngine, DatabaseInfo, DatabaseProvider, DatabaseSession, DbError,
    DbResult, DbValue, IndexInfo, NamespaceInfo, ProviderDescriptor, QueryCanceller, QueryEvent,
    QueryExecutionHandle, QueryOptions, RoutineInfo, RoutineKind, SessionInfo, StructuredDbError,
    TableDetails, TableInfo, TableKind, TlsMode, TransactionState,
};
use reqwest::Client;
use serde::Deserialize;
use tokio::sync::{mpsc, RwLock};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
struct JsonCompactMeta {
    name: String,
    #[serde(rename = "type")]
    col_type: String,
}

#[derive(Debug, Deserialize)]
struct JsonCompactResponse {
    #[serde(default)]
    meta: Vec<JsonCompactMeta>,
    #[serde(default)]
    data: Vec<Vec<serde_json::Value>>,
    #[serde(default)]
    rows: Option<usize>,
}

struct ClickHouseCanceller {
    client: Client,
    base_url: String,
    username: String,
    password: Option<String>,
    query_id: String,
}

#[async_trait]
impl QueryCanceller for ClickHouseCanceller {
    async fn cancel(&self) -> DbResult<()> {
        let escaped = self.query_id.replace('\'', "''");
        let kill_sql = format!("KILL QUERY WHERE query_id = '{escaped}' SYNC");
        let mut req = self.client.post(&self.base_url).body(kill_sql);
        if !self.username.is_empty() {
            req = req.header("X-ClickHouse-User", &self.username);
        }
        if let Some(ref pwd) = self.password {
            req = req.header("X-ClickHouse-Key", pwd);
        }
        let _ = req.send().await;
        Ok(())
    }
}

/// Persistent ClickHouse HTTP/HTTPS session.
pub struct ClickHouseSession {
    client: Client,
    base_url: String,
    config: ConnectionConfig,
    credentials: ConnectionCredentials,
    current_db: Arc<RwLock<String>>,
}

impl ClickHouseSession {
    async fn run_raw_sql(
        client: &Client,
        base_url: &str,
        username: &str,
        password: Option<&str>,
        database: Option<&str>,
        query_id: Option<&str>,
        sql: &str,
    ) -> DbResult<String> {
        let mut req = client.post(base_url).body(sql.to_string());
        if !username.is_empty() {
            req = req.header("X-ClickHouse-User", username);
        }
        if let Some(pwd) = password
            && !pwd.is_empty()
        {
            req = req.header("X-ClickHouse-Key", pwd);
        }
        if let Some(db) = database
            && !db.is_empty()
        {
            req = req.header("X-ClickHouse-Database", db);
        }
        if let Some(qid) = query_id {
            req = req.header("X-ClickHouse-Query-Id", qid);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| DbError::ConnectionFailed(e.to_string()))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| DbError::ConnectionLost(e.to_string()))?;
        if !status.is_success() {
            let mut err = StructuredDbError::new(text.trim());
            err.code = Some(status.as_u16().to_string());
            return Err(DbError::QueryError(err));
        }
        Ok(text)
    }

    async fn query_json_compact(&self, sql: &str) -> DbResult<JsonCompactResponse> {
        let db = self.current_db.read().await.clone();
        let formatted = format!("{} FORMAT JSONCompact", sql.trim().trim_end_matches(';'));
        let body = Self::run_raw_sql(
            &self.client,
            &self.base_url,
            &self.config.username,
            self.credentials.password.as_deref(),
            Some(&db),
            None,
            &formatted,
        )
        .await?;
        serde_json::from_str::<JsonCompactResponse>(&body).map_err(|e| {
            DbError::QueryError(StructuredDbError::new(format!(
                "Failed to parse ClickHouse JSONCompact response: {e}"
            )))
        })
    }
}

fn should_request_json_compact(sql: &str) -> bool {
    let trimmed = sql.trim().trim_end_matches(';');
    let upper = trimmed.to_ascii_uppercase();
    if upper.contains(" FORMAT ") {
        return false;
    }
    let first = upper
        .split_whitespace()
        .next()
        .unwrap_or("");
    matches!(
        first,
        "SELECT" | "WITH" | "SHOW" | "DESCRIBE" | "DESC" | "EXPLAIN" | "EXISTS"
    )
}

fn decode_ch_value(val: serde_json::Value, ch_type: &str) -> DbValue {
    match val {
        serde_json::Value::Null => DbValue::Null,
        serde_json::Value::Bool(b) => DbValue::Bool(b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                DbValue::Int64(i)
            } else if let Some(u) = n.as_u64() {
                DbValue::UInt64(u)
            } else if let Some(f) = n.as_f64() {
                DbValue::Float64(f)
            } else {
                DbValue::Text(n.to_string())
            }
        }
        serde_json::Value::String(s) => {
            let lower = ch_type.to_ascii_lowercase();
            if lower.contains("bool") {
                if s == "true" || s == "1" {
                    return DbValue::Bool(true);
                } else if s == "false" || s == "0" {
                    return DbValue::Bool(false);
                }
            }
            if lower.contains("uint64")
                && let Ok(u) = s.parse::<u64>()
            {
                return DbValue::UInt64(u);
            }
            if (lower.contains("int64") || lower.contains("int32") || lower.contains("int16") || lower.contains("int8"))
                && !lower.contains("uint64")
                && let Ok(i) = s.parse::<i64>()
            {
                return DbValue::Int64(i);
            }
            DbValue::Text(s)
        }
        other => DbValue::Json(other),
    }
}

fn ch_quote_str(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

#[async_trait]
impl CatalogProvider for ClickHouseSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let current = self.current_db.read().await.clone();
        let resp = self
            .query_json_compact("SELECT name FROM system.databases ORDER BY name")
            .await?;
        Ok(resp
            .data
            .into_iter()
            .filter_map(|row| {
                let name = row.first()?.as_str()?.to_string();
                let is_current = name == current;
                Some(DatabaseInfo { name, is_current })
            })
            .collect())
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        let is_system = matches!(
            database,
            "system" | "INFORMATION_SCHEMA" | "information_schema"
        );
        Ok(vec![NamespaceInfo {
            database: database.to_string(),
            name: database.to_string(),
            is_system,
        }])
    }

    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        let db = if namespace.is_empty() { database } else { namespace };
        let resp = self
            .query_json_compact(&format!(
                "SELECT name, engine, total_rows FROM system.tables WHERE database = {} ORDER BY name",
                ch_quote_str(db)
            ))
            .await?;
        Ok(resp
            .data
            .into_iter()
            .filter_map(|row| {
                let name = row.first()?.as_str()?.to_string();
                let eng = row.get(1).and_then(|v| v.as_str()).unwrap_or("");
                let kind = if eng == "MaterializedView" {
                    TableKind::MaterializedView
                } else if eng == "View" || eng == "LiveView" {
                    TableKind::View
                } else {
                    TableKind::Table
                };
                let row_count = row.get(2).and_then(|v| match v {
                    serde_json::Value::Number(n) => n.as_i64(),
                    serde_json::Value::String(s) => s.parse::<i64>().ok(),
                    _ => None,
                });
                Some(TableInfo {
                    database: db.to_string(),
                    namespace: db.to_string(),
                    name,
                    kind,
                    estimated_rows: row_count,
                    comment: None,
                })
            })
            .collect())
    }

    async fn list_routines(&self, database: &str, namespace: &str) -> DbResult<Vec<RoutineInfo>> {
        let db = if namespace.is_empty() { database } else { namespace };
        let resp = self
            .query_json_compact("SELECT name FROM system.functions WHERE origin = 'SQLUserDefined' ORDER BY name")
            .await
            .unwrap_or(JsonCompactResponse {
                meta: Vec::new(),
                data: Vec::new(),
                rows: None,
            });
        Ok(resp
            .data
            .into_iter()
            .filter_map(|row| {
                let name = row.first()?.as_str()?.to_string();
                Some(RoutineInfo {
                    database: db.to_string(),
                    namespace: db.to_string(),
                    name,
                    kind: RoutineKind::Function,
                    return_type: None,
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
        let db = if namespace.is_empty() { database } else { namespace };
        let resp = self
            .query_json_compact(&format!(
                "SELECT name, type, default_expression, is_in_primary_key, comment
                 FROM system.columns
                 WHERE database = {} AND table = {}
                 ORDER BY position",
                ch_quote_str(db),
                ch_quote_str(table)
            ))
            .await?;

        let mut pk_cols = Vec::new();
        let columns: Vec<ColumnInfo> = resp
            .data
            .into_iter()
            .enumerate()
            .filter_map(|(ix, row)| {
                let name = row.first()?.as_str()?.to_string();
                let data_type = row.get(1)?.as_str()?.to_string();
                let nullable = data_type.starts_with("Nullable(");
                let default_value = row
                    .get(2)
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let is_primary_key = row
                    .get(3)
                    .map(|v| v.as_u64() == Some(1) || v.as_bool() == Some(true))
                    .unwrap_or(false);
                if is_primary_key {
                    pk_cols.push(name.clone());
                }
                let comment = row
                    .get(4)
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                Some(ColumnInfo {
                    name,
                    data_type,
                    nullable,
                    default_value,
                    is_primary_key,
                    ordinal_position: (ix + 1) as i32,
                    comment,
                })
            })
            .collect();

        let mut indexes = Vec::new();
        if !pk_cols.is_empty() {
            indexes.push(IndexInfo {
                name: "PRIMARY KEY".to_string(),
                columns: pk_cols,
                is_unique: false,
                is_primary: true,
                index_type: Some("MergeTree".to_string()),
            });
        }

        let q_db = DatabaseEngine::ClickHouse.quote_identifier(db);
        let q_tbl = DatabaseEngine::ClickHouse.quote_identifier(table);
        let ddl = self
            .query_json_compact(&format!("SHOW CREATE TABLE {q_db}.{q_tbl}"))
            .await
            .ok()
            .and_then(|r| {
                r.data
                    .first()
                    .and_then(|row| row.first())
                    .and_then(|v| v.as_str())
                    .map(|s| {
                        let t = s.trim();
                        if t.ends_with(';') {
                            t.to_string()
                        } else {
                            format!("{t};")
                        }
                    })
            });

        Ok(TableDetails {
            columns,
            foreign_keys: Vec::new(),
            indexes,
            constraints: Vec::new(),
            ddl,
        })
    }
}

#[async_trait]
impl DatabaseSession for ClickHouseSession {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::ClickHouse
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::clickhouse()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        let resp = self
            .query_json_compact("SELECT version(), currentDatabase(), currentUser()")
            .await?;
        let row = resp.data.first();
        let version = row
            .and_then(|r| r.first())
            .and_then(|v| v.as_str())
            .unwrap_or("ClickHouse")
            .to_string();
        let db = row
            .and_then(|r| r.get(1))
            .and_then(|v| v.as_str())
            .map(String::from);
        let _user = row
            .and_then(|r| r.get(2))
            .and_then(|v| v.as_str())
            .map(String::from);
        Ok(SessionInfo {
            server_version: format!("ClickHouse {version}"),
            current_database: db.clone(),
            current_namespace: db,
            backend_pid: None,
            transaction_state: TransactionState::Idle,
        })
    }

    async fn ping(&self) -> DbResult<()> {
        let _ = self.query_json_compact("SELECT 1").await?;
        Ok(())
    }

    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle> {
        let (tx, rx) = mpsc::channel(32);
        let client = self.client.clone();
        let base_url = self.base_url.clone();
        let username = self.config.username.clone();
        let password = self.credentials.password.clone();
        let db = self.current_db.read().await.clone();
        let sql_owned = sql.to_string();
        let query_id = Uuid::new_v4().to_string();
        let batch_size = options.batch_size.max(1);

        let canceller = Arc::new(ClickHouseCanceller {
            client: client.clone(),
            base_url: base_url.clone(),
            username: username.clone(),
            password: password.clone(),
            query_id: query_id.clone(),
        });

        tokio::spawn(async move {
            let started = Instant::now();
            let wants_json = should_request_json_compact(&sql_owned);
            let exec_sql = if wants_json {
                format!(
                    "{} FORMAT JSONCompact",
                    sql_owned.trim().trim_end_matches(';')
                )
            } else {
                sql_owned
            };

            match Self::run_raw_sql(
                &client,
                &base_url,
                &username,
                password.as_deref(),
                Some(&db),
                Some(&query_id),
                &exec_sql,
            )
            .await
            {
                Ok(body) => {
                    if wants_json {
                        match serde_json::from_str::<JsonCompactResponse>(&body) {
                            Ok(parsed) => {
                                let cols: Vec<ColumnMeta> = parsed
                                    .meta
                                    .iter()
                                    .enumerate()
                                    .map(|(ix, m)| ColumnMeta {
                                        name: m.name.clone(),
                                        native_type: m.col_type.clone(),
                                        nullable: Some(m.col_type.starts_with("Nullable(")),
                                        ordinal: ix,
                                    })
                                    .collect();
                                let col_types: Vec<String> =
                                    parsed.meta.iter().map(|m| m.col_type.clone()).collect();
                                if tx.send(QueryEvent::Columns(cols)).await.is_err() {
                                    return;
                                }

                                let total = parsed.rows.unwrap_or(parsed.data.len());
                                let mut batch = Vec::with_capacity(batch_size.min(1024));
                                for raw_row in parsed.data {
                                    let row: Vec<DbValue> = raw_row
                                        .into_iter()
                                        .enumerate()
                                        .map(|(i, v)| {
                                            let ty = col_types
                                                .get(i)
                                                .map(String::as_str)
                                                .unwrap_or("");
                                            decode_ch_value(v, ty)
                                        })
                                        .collect();
                                    batch.push(row);
                                    if batch.len() >= batch_size {
                                        let to_send = std::mem::replace(
                                            &mut batch,
                                            Vec::with_capacity(batch_size.min(1024)),
                                        );
                                        if tx.send(QueryEvent::RowsBatch(to_send)).await.is_err() {
                                            return;
                                        }
                                    }
                                }
                                if !batch.is_empty()
                                    && tx.send(QueryEvent::RowsBatch(batch)).await.is_err()
                                {
                                    return;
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
                                        StructuredDbError::new(format!(
                                            "Invalid ClickHouse response: {e}"
                                        )),
                                    )))
                                    .await;
                            }
                        }
                    } else {
                        let _ = tx
                            .send(QueryEvent::Complete {
                                rows_affected: None,
                                total_rows_streamed: 0,
                                duration_ms: started.elapsed().as_millis() as u64,
                            })
                            .await;
                    }
                }
                Err(e) => {
                    let _ = tx.send(QueryEvent::Error(e)).await;
                }
            }
        });

        Ok(QueryExecutionHandle {
            events: rx,
            canceller: Some(canceller),
        })
    }

    async fn begin_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "ClickHouse does not support multi-statement interactive transactions over HTTP."
                .into(),
        ))
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "ClickHouse does not support interactive transactions.".into(),
        ))
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "ClickHouse does not support interactive transactions.".into(),
        ))
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        *self.current_db.write().await = namespace.to_string();
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        Ok(())
    }
}

/// ClickHouse database provider.
#[derive(Debug, Default)]
pub struct ClickHouseProvider;

impl ClickHouseProvider {
    pub fn new() -> Self {
        Self
    }

    fn build_client(config: &ConnectionConfig) -> DbResult<(Client, String)> {
        let scheme = match config.tls.mode {
            TlsMode::Disable => "http",
            _ => "https",
        };
        let mut builder = Client::builder()
            .connect_timeout(Duration::from_secs(config.connect_timeout_secs.max(1)));
        if matches!(config.tls.mode, TlsMode::Prefer | TlsMode::Require) {
            builder = builder.danger_accept_invalid_certs(true);
        }
        let client = builder
            .build()
            .map_err(|e| DbError::ConnectionFailed(e.to_string()))?;
        let base_url = format!("{scheme}://{}:{}/", config.host.trim(), config.port);
        Ok((client, base_url))
    }
}

#[async_trait]
impl DatabaseProvider for ClickHouseProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::ClickHouse
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            engine: DatabaseEngine::ClickHouse,
            display_name: "ClickHouse",
            description: "Columnar OLAP analytics database",
            aliases: &["clickhouse", "ch", "olap"],
            icon_asset: "engines/clickhouse.svg",
            brand_color_hex: 0xFFCC00,
            default_port: 8123,
            default_username: "default",
            is_file_based: false,
            capabilities: DatabaseCapabilities::clickhouse(),
        }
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
        let (client, base_url) = Self::build_client(config)?;
        let initial_db = config
            .database
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string();

        let session = ClickHouseSession {
            client,
            base_url,
            config: config.clone(),
            credentials: credentials.clone(),
            current_db: Arc::new(RwLock::new(initial_db)),
        };
        session.ping().await?;
        Ok(Arc::new(session))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clickhouse_descriptor_and_json_compact_decoding() {
        let provider = ClickHouseProvider::new();
        assert_eq!(provider.engine(), DatabaseEngine::ClickHouse);
        let desc = provider.descriptor();
        assert_eq!(desc.display_name, "ClickHouse");
        assert_eq!(desc.default_port, 8123);
        assert_eq!(desc.default_username, "default");
        assert!(should_request_json_compact("SELECT 1;"));
        assert!(!should_request_json_compact("SELECT 1 FORMAT TabSeparated"));
        assert!(!should_request_json_compact("INSERT INTO t VALUES (1)"));

        let sample = r#"{"meta":[{"name":"id","type":"Int64"},{"name":"name","type":"String"}],"data":[["42","alice"]]}"#;
        let parsed: JsonCompactResponse = serde_json::from_str(sample).unwrap();
        assert_eq!(parsed.meta.len(), 2);
        assert_eq!(
            decode_ch_value(parsed.data[0][0].clone(), "Int64"),
            DbValue::Int64(42)
        );
        assert_eq!(
            decode_ch_value(parsed.data[0][1].clone(), "String"),
            DbValue::Text("alice".into())
        );
    }
}
