//! Pure-Rust async MongoDB provider backed by the official `mongodb` Rust driver.

mod catalog;
mod query;
mod types;

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dbmng_database::{
    ColumnMeta, ConnectionConfig, ConnectionCredentials, DatabaseCapabilities, DatabaseEngine,
    DatabaseProvider, DatabaseSession, DbError, DbResult, DbValue, ProviderDescriptor, QueryEvent,
    QueryExecutionHandle, QueryOptions, SessionInfo, TlsMode, TransactionState,
};
use futures::TryStreamExt;
use mongodb::bson::{doc, Bson, Document};
use mongodb::options::{ClientOptions, FindOptions, ServerAddress, Tls, TlsOptions};
use mongodb::Client;
use tokio::sync::{mpsc, RwLock};

use crate::query::{parse_mongo_query, MongoOperation};
use crate::types::{bson_to_db_value, doc_to_row, infer_columns};

/// Official pure-Rust MongoDB provider.
pub struct MongoDbProvider;

impl MongoDbProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for MongoDbProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl DatabaseProvider for MongoDbProvider {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::MongoDb
    }

    fn descriptor(&self) -> ProviderDescriptor {
        DatabaseEngine::MongoDb.descriptor()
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
        let opts = build_client_options(config, credentials).await?;
        let default_db = config
            .database
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| opts.default_database.clone())
            .unwrap_or_else(|| "admin".to_string());

        let client = Client::with_options(opts)
            .map_err(|e| DbError::ConnectionFailed(e.to_string()))?;

        let timeout = Duration::from_secs(config.connect_timeout_secs.max(5));
        let build_info = tokio::time::timeout(
            timeout,
            client.database("admin").run_command(doc! { "buildInfo": 1 }),
        )
        .await
        .map_err(|_| {
            DbError::Timeout(format!(
                "Timed out connecting to MongoDB {}:{}",
                config.host, config.port
            ))
        })?
        .or_else(|_| Ok::<Document, mongodb::error::Error>(doc! {}))
        .unwrap_or_default();

        // Verify connectivity with ping (even if buildInfo requires privileges).
        tokio::time::timeout(
            timeout,
            client.database(&default_db).run_command(doc! { "ping": 1 }),
        )
        .await
        .map_err(|_| {
            DbError::Timeout(format!(
                "Timed out pinging MongoDB {}:{}",
                config.host, config.port
            ))
        })?
        .map_err(map_mongo_connect_error)?;

        let server_version = build_info
            .get_str("version")
            .map(|v| format!("MongoDB {v}"))
            .unwrap_or_else(|_| "MongoDB".to_string());

        Ok(Arc::new(MongoDbSession {
            client,
            current_db: Arc::new(RwLock::new(default_db)),
            server_version,
            read_only: config.read_only,
        }))
    }
}

pub struct MongoDbSession {
    pub(crate) client: Client,
    pub(crate) current_db: Arc<RwLock<String>>,
    server_version: String,
    read_only: bool,
}

impl MongoDbSession {
    pub(crate) async fn resolve_db_name(&self, database: &str) -> String {
        let trimmed = database.trim();
        if !trimmed.is_empty() {
            trimmed.to_string()
        } else {
            self.current_db.read().await.clone()
        }
    }
}

#[async_trait]
impl DatabaseSession for MongoDbSession {
    fn engine(&self) -> DatabaseEngine {
        DatabaseEngine::MongoDb
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseCapabilities::mongodb()
    }

    async fn session_info(&self) -> DbResult<SessionInfo> {
        let db = self.current_db.read().await.clone();
        Ok(SessionInfo {
            server_version: self.server_version.clone(),
            current_database: Some(db.clone()),
            current_namespace: Some(db),
            transaction_state: TransactionState::Idle,
            backend_pid: None,
        })
    }

    async fn ping(&self) -> DbResult<()> {
        let db = self.current_db.read().await.clone();
        self.client
            .database(&db)
            .run_command(doc! { "ping": 1 })
            .await
            .map_err(|e| DbError::ConnectionLost(e.to_string()))?;
        Ok(())
    }

    async fn execute_query(
        &self,
        sql: &str,
        options: QueryOptions,
    ) -> DbResult<QueryExecutionHandle> {
        let op = parse_mongo_query(sql).map_err(DbError::query_message)?;

        if self.read_only && is_write_op(&op) {
            return Err(DbError::query_message(
                "Write operation blocked: connection is read-only",
            ));
        }

        let client = self.client.clone();
        let db_name = self.current_db.read().await.clone();
        let (tx, rx) = mpsc::channel(options.channel_capacity.max(4));

        tokio::spawn(async move {
            let started = Instant::now();
            let db = client.database(&db_name);
            let res = run_mongo_op(&db, op, &options, &tx, started).await;
            if let Err(err) = res {
                let _ = tx.send(QueryEvent::Error(err)).await;
            }
        });

        Ok(QueryExecutionHandle {
            events: rx,
            canceller: None,
        })
    }

    async fn begin_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "Explicit SQL transactions are not supported on MongoDB".into(),
        ))
    }

    async fn commit_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "Explicit SQL transactions are not supported on MongoDB".into(),
        ))
    }

    async fn rollback_transaction(&self) -> DbResult<()> {
        Err(DbError::Unsupported(
            "Explicit SQL transactions are not supported on MongoDB".into(),
        ))
    }

    async fn switch_namespace(&self, namespace: &str) -> DbResult<()> {
        let trimmed = namespace.trim();
        if !trimmed.is_empty() {
            *self.current_db.write().await = trimmed.to_string();
        }
        Ok(())
    }

    async fn close(&self) -> DbResult<()> {
        Ok(())
    }
}

fn is_write_op(op: &MongoOperation) -> bool {
    match op {
        MongoOperation::Find { .. }
        | MongoOperation::Count { .. }
        | MongoOperation::Distinct { .. } => false,
        MongoOperation::Aggregate { pipeline, .. } => {
            pipeline.iter().any(doc_contains_forbidden_stage)
        }
        MongoOperation::InsertOne { .. }
        | MongoOperation::InsertMany { .. }
        | MongoOperation::Update { .. }
        | MongoOperation::Delete { .. }
        | MongoOperation::Drop { .. } => true,
        MongoOperation::RawCommand { command } => is_write_command_doc(command),
    }
}

fn is_write_command_doc(command: &Document) -> bool {
    if doc_contains_forbidden_stage(command) {
        return true;
    }
    let Some((first_key, first_val)) = command.iter().next() else {
        return true;
    };
    match first_key.to_ascii_lowercase().as_str() {
        "find"
        | "count"
        | "distinct"
        | "ping"
        | "buildinfo"
        | "serverstatus"
        | "listcollections"
        | "listdatabases"
        | "listindexes"
        | "collstats"
        | "dbstats"
        | "aggregate" => false,
        "explain" => match first_val.as_document() {
            Some(inner) => is_write_command_doc(inner),
            None => true,
        },
        _ => true,
    }
}

fn doc_contains_forbidden_stage(doc: &Document) -> bool {
    doc.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("$out")
            || k.eq_ignore_ascii_case("$merge")
            || bson_contains_forbidden_stage(v)
    })
}

fn bson_contains_forbidden_stage(val: &Bson) -> bool {
    match val {
        Bson::Document(d) => doc_contains_forbidden_stage(d),
        Bson::Array(items) => items.iter().any(bson_contains_forbidden_stage),
        _ => false,
    }
}

async fn run_mongo_op(
    db: &mongodb::Database,
    op: MongoOperation,
    options: &QueryOptions,
    tx: &mpsc::Sender<QueryEvent>,
    started: Instant,
) -> DbResult<()> {
    match op {
        MongoOperation::Find {
            collection,
            filter,
            projection,
            sort,
            limit,
            skip,
        } => {
            let coll = db.collection::<Document>(&collection);
            let effective_limit = match (limit, options.max_rows) {
                (Some(a), Some(b)) => Some(a.min(b as i64)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b as i64),
                (None, None) => None,
            };
            let mut opts = FindOptions::default();
            opts.projection = projection;
            opts.sort = sort;
            opts.limit = effective_limit;
            opts.skip = skip;

            let cursor = coll
                .find(filter)
                .with_options(opts)
                .await
                .map_err(map_mongo_query_error)?;
            stream_cursor(cursor, options, tx, started).await
        }
        MongoOperation::Aggregate {
            collection,
            pipeline,
        } => {
            let coll = db.collection::<Document>(&collection);
            let cursor = coll
                .aggregate(pipeline)
                .await
                .map_err(map_mongo_query_error)?;
            stream_cursor(cursor, options, tx, started).await
        }
        MongoOperation::Count { collection, filter } => {
            let coll = db.collection::<Document>(&collection);
            let count = coll
                .count_documents(filter)
                .await
                .map_err(map_mongo_query_error)?;
            emit_single_table(
                tx,
                vec![ColumnMeta {
                    ordinal: 0,
                    name: "count".into(),
                    native_type: "int64".into(),
                    nullable: Some(false),
                }],
                vec![vec![DbValue::Int64(count as i64)]],
                None,
                started,
            )
            .await
        }
        MongoOperation::Distinct {
            collection,
            field,
            filter,
        } => {
            let coll = db.collection::<Document>(&collection);
            let vals = coll
                .distinct(&field, filter)
                .await
                .map_err(map_mongo_query_error)?;
            let mut rows: Vec<Vec<DbValue>> = vals
                .iter()
                .map(|v| vec![bson_to_db_value(v)])
                .collect();
            if let Some(max) = options.max_rows {
                rows.truncate(max);
            }
            emit_single_table(
                tx,
                vec![ColumnMeta {
                    ordinal: 0,
                    name: field,
                    native_type: "bson".into(),
                    nullable: Some(true),
                }],
                rows,
                None,
                started,
            )
            .await
        }
        MongoOperation::InsertOne {
            collection,
            document,
        } => {
            let res = db
                .collection::<Document>(&collection)
                .insert_one(document)
                .await
                .map_err(map_mongo_query_error)?;
            emit_single_table(
                tx,
                vec![ColumnMeta {
                    ordinal: 0,
                    name: "inserted_id".into(),
                    native_type: "bson".into(),
                    nullable: Some(false),
                }],
                vec![vec![bson_to_db_value(&res.inserted_id)]],
                Some(1),
                started,
            )
            .await
        }
        MongoOperation::InsertMany {
            collection,
            documents,
        } => {
            let res = db
                .collection::<Document>(&collection)
                .insert_many(documents)
                .await
                .map_err(map_mongo_query_error)?;
            let count = res.inserted_ids.len() as u64;
            emit_single_table(
                tx,
                vec![ColumnMeta {
                    ordinal: 0,
                    name: "inserted_count".into(),
                    native_type: "int64".into(),
                    nullable: Some(false),
                }],
                vec![vec![DbValue::Int64(count as i64)]],
                Some(count),
                started,
            )
            .await
        }
        MongoOperation::Update {
            collection,
            filter,
            update,
            many,
        } => {
            let coll = db.collection::<Document>(&collection);
            let res = if many {
                coll.update_many(filter, update).await
            } else {
                coll.update_one(filter, update).await
            }
            .map_err(map_mongo_query_error)?;
            emit_single_table(
                tx,
                vec![
                    ColumnMeta {
                        ordinal: 0,
                        name: "matched_count".into(),
                        native_type: "int64".into(),
                        nullable: Some(false),
                    },
                    ColumnMeta {
                        ordinal: 1,
                        name: "modified_count".into(),
                        native_type: "int64".into(),
                        nullable: Some(false),
                    },
                ],
                vec![vec![
                    DbValue::Int64(res.matched_count as i64),
                    DbValue::Int64(res.modified_count as i64),
                ]],
                Some(res.modified_count),
                started,
            )
            .await
        }
        MongoOperation::Delete {
            collection,
            filter,
            many,
        } => {
            let coll = db.collection::<Document>(&collection);
            let res = if many {
                coll.delete_many(filter).await
            } else {
                coll.delete_one(filter).await
            }
            .map_err(map_mongo_query_error)?;
            emit_single_table(
                tx,
                vec![ColumnMeta {
                    ordinal: 0,
                    name: "deleted_count".into(),
                    native_type: "int64".into(),
                    nullable: Some(false),
                }],
                vec![vec![DbValue::Int64(res.deleted_count as i64)]],
                Some(res.deleted_count),
                started,
            )
            .await
        }
        MongoOperation::Drop { collection } => {
            db.collection::<Document>(&collection)
                .drop()
                .await
                .map_err(map_mongo_query_error)?;
            emit_single_table(
                tx,
                vec![ColumnMeta {
                    ordinal: 0,
                    name: "status".into(),
                    native_type: "string".into(),
                    nullable: Some(false),
                }],
                vec![vec![DbValue::Text(format!("Dropped {collection}"))]],
                None,
                started,
            )
            .await
        }
        MongoOperation::RawCommand { command } => {
            let resp = db
                .run_command(command)
                .await
                .map_err(map_mongo_query_error)?;
            let cols = infer_columns(std::slice::from_ref(&resp));
            let row = doc_to_row(&resp, &cols);
            emit_single_table(tx, cols, vec![row], None, started).await
        }
    }
}

async fn stream_cursor(
    mut cursor: mongodb::Cursor<Document>,
    options: &QueryOptions,
    tx: &mpsc::Sender<QueryEvent>,
    started: Instant,
) -> DbResult<()> {
    let batch_size = options.batch_size.max(1);
    let max_rows = options.max_rows.unwrap_or(usize::MAX);
    let mut first_batch = Vec::with_capacity(batch_size.min(64));

    while first_batch.len() < batch_size.min(64) && first_batch.len() < max_rows {
        match cursor.try_next().await.map_err(map_mongo_query_error)? {
            Some(doc) => first_batch.push(doc),
            None => break,
        }
    }

    if first_batch.is_empty() {
        let _ = tx.send(QueryEvent::Columns(Vec::new())).await;
        let _ = tx
            .send(QueryEvent::Complete {
                rows_affected: None,
                total_rows_streamed: 0,
                duration_ms: started.elapsed().as_millis() as u64,
            })
            .await;
        return Ok(());
    }

    let cols = infer_columns(&first_batch);
    if tx.send(QueryEvent::Columns(cols.clone())).await.is_err() {
        return Ok(());
    }

    let mut total = first_batch.len();
    let initial_rows: Vec<Vec<DbValue>> = first_batch
        .iter()
        .map(|d| doc_to_row(d, &cols))
        .collect();
    if tx.send(QueryEvent::RowsBatch(initial_rows)).await.is_err() {
        return Ok(());
    }

    let mut pending = Vec::with_capacity(batch_size);
    while total < max_rows {
        match cursor.try_next().await.map_err(map_mongo_query_error)? {
            Some(doc) => {
                pending.push(doc_to_row(&doc, &cols));
                total += 1;
                if pending.len() >= batch_size {
                    let chunk = std::mem::take(&mut pending);
                    if tx.send(QueryEvent::RowsBatch(chunk)).await.is_err() {
                        return Ok(());
                    }
                }
            }
            None => break,
        }
    }
    if !pending.is_empty() && tx.send(QueryEvent::RowsBatch(pending)).await.is_err() {
        return Ok(());
    }

    let _ = tx
        .send(QueryEvent::Complete {
            rows_affected: None,
            total_rows_streamed: total,
            duration_ms: started.elapsed().as_millis() as u64,
        })
        .await;
    Ok(())
}

async fn emit_single_table(
    tx: &mpsc::Sender<QueryEvent>,
    cols: Vec<ColumnMeta>,
    rows: Vec<Vec<DbValue>>,
    rows_affected: Option<u64>,
    started: Instant,
) -> DbResult<()> {
    let total = rows.len();
    if tx.send(QueryEvent::Columns(cols)).await.is_err() {
        return Ok(());
    }
    if !rows.is_empty() && tx.send(QueryEvent::RowsBatch(rows)).await.is_err() {
        return Ok(());
    }
    let _ = tx
        .send(QueryEvent::Complete {
            rows_affected,
            total_rows_streamed: total,
            duration_ms: started.elapsed().as_millis() as u64,
        })
        .await;
    Ok(())
}

async fn build_client_options(
    config: &ConnectionConfig,
    creds: &ConnectionCredentials,
) -> DbResult<ClientOptions> {
    let host_raw = config.host.trim();
    let mut opts = if host_raw.starts_with("mongodb://") || host_raw.starts_with("mongodb+srv://") {
        ClientOptions::parse(host_raw)
            .await
            .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    } else {
        let host = if host_raw.is_empty() {
            "127.0.0.1".to_string()
        } else {
            host_raw.to_string()
        };
        let port = if config.port == 0 { 27017 } else { config.port };
        let mut o = ClientOptions::default();
        o.hosts = vec![ServerAddress::Tcp {
            host,
            port: Some(port),
        }];
        o
    };

    opts.connect_timeout = Some(Duration::from_secs(config.connect_timeout_secs.max(5)));
    opts.server_selection_timeout = Some(Duration::from_secs(config.connect_timeout_secs.max(5)));
    opts.app_name = Some("dbmng".to_string());

    let user = config.username.trim();
    let pass = creds.password.as_deref().filter(|s| !s.is_empty());
    if !user.is_empty() || pass.is_some() {
        let mut cred = opts.credential.unwrap_or_default();
        if !user.is_empty() {
            cred.username = Some(user.to_string());
        }
        if let Some(p) = pass {
            cred.password = Some(p.to_string());
        }
        opts.credential = Some(cred);
    }

    match config.tls.mode {
        TlsMode::Disable => {}
        TlsMode::Prefer | TlsMode::Require => {
            let mut tls_opts = TlsOptions::default();
            tls_opts.allow_invalid_certificates = Some(true);
            opts.tls = Some(Tls::Enabled(tls_opts));
        }
        TlsMode::VerifyCa | TlsMode::VerifyFull => {
            let mut tls_opts = TlsOptions::default();
            if let Some(ref ca) = config.tls.ca_cert_path
                && !ca.trim().is_empty()
            {
                tls_opts.ca_file_path = Some(ca.into());
            }
            if let Some(ref cert) = config.tls.client_cert_path
                && !cert.trim().is_empty()
            {
                tls_opts.cert_key_file_path = Some(cert.into());
            }
            opts.tls = Some(Tls::Enabled(tls_opts));
        }
    }

    Ok(opts)
}

fn map_mongo_connect_error(e: mongodb::error::Error) -> DbError {
    let msg = e.to_string();
    if msg.contains("Authentication failed") || msg.contains("AuthenticationFailed") {
        DbError::AuthenticationFailed(msg)
    } else {
        DbError::ConnectionFailed(msg)
    }
}

fn map_mongo_query_error(e: mongodb::error::Error) -> DbError {
    DbError::query_message(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mongodb_descriptor_and_capabilities() {
        let provider = MongoDbProvider::new();
        let desc = provider.descriptor();
        assert_eq!(desc.engine, DatabaseEngine::MongoDb);
        assert_eq!(desc.default_port, 27017);
        assert_eq!(desc.icon_asset, "engines/mongodb.svg");
        assert!(!desc.capabilities.is_sql());
    }

    #[test]
    fn is_write_op_blocks_explain_write_and_nested_out_merge() {
        let explain_find = parse_mongo_query(r#"{"explain": {"find": "users"}}"#).unwrap();
        assert!(!is_write_op(&explain_find));

        let explain_delete =
            parse_mongo_query(r#"{"explain": {"delete": "users", "deletes": []}}"#).unwrap();
        assert!(is_write_op(&explain_delete));

        let explain_invalid = parse_mongo_query(r#"{"explain": 1}"#).unwrap();
        assert!(is_write_op(&explain_invalid));

        let nested_out = parse_mongo_query(
            r#"{"aggregate": "users", "pipeline": [{"$facet": {"a": [{"$out": "dump"}]}}]}"#,
        )
        .unwrap();
        assert!(is_write_op(&nested_out));

        let agg_merge = parse_mongo_query(
            r#"db.users.aggregate([{"$facet": {"a": [{"$merge": {"into": "dump"}}]}}])"#,
        )
        .unwrap();
        assert!(is_write_op(&agg_merge));

        let safe_find = parse_mongo_query(r#"{"find": "users", "filter": {}}"#).unwrap();
        assert!(!is_write_op(&safe_find));
    }

    #[tokio::test]
    async fn build_client_options_preserves_uri_credential_metadata() {
        let cfg = ConnectionConfig::new(
            "test-mongo",
            DatabaseEngine::MongoDb,
            "mongodb://orig:old@127.0.0.1:27017/mydb?authSource=custom_auth&authMechanism=SCRAM-SHA-256",
            27017,
            "alice",
            Some("mydb".to_string()),
        );
        let creds = ConnectionCredentials {
            password: Some("secret".to_string()),
            ..Default::default()
        };
        let opts = build_client_options(&cfg, &creds).await.unwrap();
        let cred = opts.credential.expect("credential should be set");
        assert_eq!(cred.username.as_deref(), Some("alice"));
        assert_eq!(cred.password.as_deref(), Some("secret"));
        assert_eq!(cred.source.as_deref(), Some("custom_auth"));
        assert_eq!(
            cred.mechanism,
            Some(mongodb::options::AuthMechanism::ScramSha256)
        );
    }
}
