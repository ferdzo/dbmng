use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dbmng_database::{DatabaseSession, DbError, MutexExt, QueryEvent, QueryLanguage};
use dbmng_sql_engine::{check_read_only_sql, extract_complete_statements};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

use crate::{
    ActiveExecution, CoreError, CoreResult, DbmngCore, ExecutionEvent, ExecutionOptions,
    ExecutionStream, SessionId,
};

const MAX_STATEMENT_BYTES: usize = 16 * 1024 * 1024;

async fn read_bounded_bytes_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<Option<usize>> {
    out.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(Some(out.len()));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let chunk_len = pos + 1;
            if out.len() + chunk_len > max_bytes {
                reader.consume(chunk_len);
                out.clear();
                return Ok(None);
            }
            out.extend_from_slice(&available[..chunk_len]);
            reader.consume(chunk_len);
            return Ok(Some(out.len()));
        } else {
            let chunk_len = available.len();
            if out.len() + chunk_len > max_bytes {
                reader.consume(chunk_len);
                out.clear();
                return Ok(None);
            }
            out.extend_from_slice(available);
            reader.consume(chunk_len);
        }
    }
}

impl DbmngCore {
    /// Stream-execute a SQL file from disk in bounded chunks (safe for multi-GB dumps).
    ///
    /// When `transactional` is true, wraps execution in `BEGIN` / `COMMIT` and
    /// automatically rolls back on error or cancellation.
    pub async fn execute_file(
        &self,
        session_id: SessionId,
        path: &Path,
        options: ExecutionOptions,
        transactional: bool,
    ) -> CoreResult<ExecutionStream> {
        let managed = self.managed_session(session_id)?;
        let effective_read_only = options.read_only || managed.config.read_only;
        self.execute_file_on_session(
            Arc::clone(&managed.session),
            Some(session_id),
            Some(managed.config.id),
            path,
            ExecutionOptions {
                query: options.query,
                read_only: effective_read_only,
            },
            transactional,
            None,
        )
    }

    /// Stream-execute a SQL file directly on an existing `DatabaseSession` handle
    /// (shared by both `execute_file` and the desktop workspace's large-file runner).
    #[allow(clippy::too_many_arguments)]
    pub fn execute_file_on_session(
        &self,
        session: Arc<dyn DatabaseSession>,
        session_id: Option<SessionId>,
        conn_id: Option<Uuid>,
        path: &Path,
        options: ExecutionOptions,
        transactional: bool,
        external_cancel: Option<Arc<AtomicBool>>,
    ) -> CoreResult<ExecutionStream> {
        self.execute_file_on_session_with_limit(
            session,
            session_id,
            conn_id,
            path,
            options,
            transactional,
            external_cancel,
            MAX_STATEMENT_BYTES,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn execute_file_on_session_with_limit(
        &self,
        session: Arc<dyn DatabaseSession>,
        session_id: Option<SessionId>,
        conn_id: Option<Uuid>,
        path: &Path,
        options: ExecutionOptions,
        transactional: bool,
        external_cancel: Option<Arc<AtomicBool>>,
        max_statement_bytes: usize,
    ) -> CoreResult<ExecutionStream> {
        let std_file = std::fs::File::open(path)?;

        let execution_id = Uuid::new_v4();
        let cap = options.query.channel_capacity.max(8);
        let (tx, rx) = mpsc::channel(cap);

        let cancel_flag = external_cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let cancel_notify = Arc::new(Notify::new());
        let canceller_slot = Arc::new(Mutex::new(None));
        let active_entry = Arc::new(ActiveExecution {
            session_id,
            cancel_flag: Arc::clone(&cancel_flag),
            cancel_notify: Arc::clone(&cancel_notify),
            canceller: Arc::clone(&canceller_slot),
        });

        {
            let mut map = self.active_executions.lock_ignore_poison();
            map.insert(execution_id, Arc::clone(&active_entry));
        }

        let active_executions = Arc::clone(&self.active_executions);
        let store = Arc::clone(&self.store);
        let engine = session.engine();

        tokio::spawn(async move {
            let script_started = Instant::now();
            let file = tokio::fs::File::from_std(std_file);
            let mut reader = BufReader::with_capacity(64 * 1024, file);
            let mut buffer = String::new();
            let mut line = Vec::new();
            let mut stmt_index = 0usize;
            let mut failed = false;

            if transactional && let Err(err) = session.begin_transaction().await {
                let _ = tx.send(ExecutionEvent::Query(QueryEvent::Error(err))).await;
                let _ = tx
                    .send(ExecutionEvent::ScriptCompleted {
                        total_statements: 0,
                        duration_ms: script_started.elapsed().as_millis() as u64,
                    })
                    .await;
                let mut map = active_executions.lock_ignore_poison();
                map.remove(&execution_id);
                return;
            }

            loop {
                if cancel_flag.load(Ordering::SeqCst) || tx.is_closed() {
                    failed = true;
                    break;
                }

                let bytes_read = match read_bounded_bytes_line(
                    &mut reader,
                    &mut line,
                    max_statement_bytes,
                )
                .await
                {
                    Ok(Some(n)) => n,
                    Ok(None) => {
                        let _ = tx
                            .send(ExecutionEvent::Query(QueryEvent::Error(DbError::Internal(
                                format!(
                                    "Statement exceeds maximum allowed size ({max_statement_bytes} bytes)"
                                ),
                            ))))
                            .await;
                        failed = true;
                        break;
                    }
                    Err(e) => {
                        let _ = tx
                            .send(ExecutionEvent::Query(QueryEvent::Error(DbError::Internal(
                                format!("File read error: {e}"),
                            ))))
                            .await;
                        failed = true;
                        break;
                    }
                };

                let eof = bytes_read == 0;
                let text = String::from_utf8_lossy(&line);
                if !eof {
                    if buffer.len().saturating_add(text.len()) > max_statement_bytes {
                        let _ = tx
                            .send(ExecutionEvent::Query(QueryEvent::Error(DbError::Internal(
                                format!(
                                    "Statement exceeds maximum allowed size ({max_statement_bytes} bytes)"
                                ),
                            ))))
                            .await;
                        failed = true;
                        break;
                    }
                    buffer.push_str(&text);
                }

                if !eof
                    && engine.query_language() != QueryLanguage::RedisCommand
                    && !text.contains(';')
                {
                    continue;
                }

                let split = extract_complete_statements(&buffer, engine, eof);
                let consumed_end = split.consumed_bytes;
                for span in &split.statements {
                    let stmt_sql = span.sql.trim();
                    if stmt_sql.is_empty() {
                        continue;
                    }

                    if options.read_only
                        && let Err(reason) = check_read_only_sql(stmt_sql, engine)
                    {
                        let _ = tx
                            .send(ExecutionEvent::Query(QueryEvent::Error(DbError::Internal(
                                CoreError::ReadOnlyViolation(reason).to_string(),
                            ))))
                            .await;
                        failed = true;
                        break;
                    }

                    let ok = crate::execution::run_single_statement(
                        session.as_ref(),
                        stmt_index,
                        stmt_sql,
                        &options.query,
                        conn_id,
                        &store,
                        &cancel_flag,
                        &cancel_notify,
                        &canceller_slot,
                        &tx,
                    )
                    .await;
                    stmt_index += 1;

                    if !ok {
                        failed = true;
                        break;
                    }
                }

                if failed {
                    break;
                }

                if consumed_end > 0 {
                    buffer.drain(..consumed_end.min(buffer.len()));
                }

                if eof {
                    break;
                }
            }

            if transactional {
                if failed || cancel_flag.load(Ordering::SeqCst) {
                    let _ = session.rollback_transaction().await;
                } else if let Err(err) = session.commit_transaction().await {
                    let _ = tx.send(ExecutionEvent::Query(QueryEvent::Error(err))).await;
                    let _ = session.rollback_transaction().await;
                }
            }

            let _ = tx
                .send(ExecutionEvent::ScriptCompleted {
                    total_statements: stmt_index,
                    duration_ms: script_started.elapsed().as_millis() as u64,
                })
                .await;

            let mut map = active_executions.lock_ignore_poison();
            map.remove(&execution_id);
        });

        Ok(ExecutionStream {
            execution_id,
            events: rx,
            cancel_handle: active_entry,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ConnectionRef;
    use dbmng_database::{
        CatalogProvider, DatabaseCapabilities, DatabaseEngine, DatabaseInfo, DbResult, DbValue,
        NamespaceInfo, QueryExecutionHandle, QueryOptions, RoutineInfo, SessionInfo, TableDetails,
        TableInfo,
    };
    use std::future::Future;
    use std::pin::Pin;

    type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

    struct FailingBeginSession;

    impl CatalogProvider for FailingBeginSession {
        fn list_databases<'life0, 'async_trait>(
            &'life0 self,
        ) -> BoxFut<'async_trait, DbResult<Vec<DatabaseInfo>>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(vec![]) })
        }
        fn list_namespaces<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _database: &'life1 str,
        ) -> BoxFut<'async_trait, DbResult<Vec<NamespaceInfo>>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(vec![]) })
        }
        fn list_tables<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            _database: &'life1 str,
            _namespace: &'life2 str,
        ) -> BoxFut<'async_trait, DbResult<Vec<TableInfo>>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(vec![]) })
        }
        fn list_routines<'life0, 'life1, 'life2, 'async_trait>(
            &'life0 self,
            _database: &'life1 str,
            _namespace: &'life2 str,
        ) -> BoxFut<'async_trait, DbResult<Vec<RoutineInfo>>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(vec![]) })
        }
        fn get_table_details<'life0, 'life1, 'life2, 'life3, 'async_trait>(
            &'life0 self,
            _database: &'life1 str,
            _namespace: &'life2 str,
            _table: &'life3 str,
        ) -> BoxFut<'async_trait, DbResult<TableDetails>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            'life2: 'async_trait,
            'life3: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Err(DbError::Unsupported("mock".into())) })
        }
    }

    impl DatabaseSession for FailingBeginSession {
        fn engine(&self) -> DatabaseEngine {
            DatabaseEngine::Sqlite
        }
        fn capabilities(&self) -> DatabaseCapabilities {
            DatabaseCapabilities::sqlite()
        }
        fn session_info<'life0, 'async_trait>(
            &'life0 self,
        ) -> BoxFut<'async_trait, DbResult<SessionInfo>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Err(DbError::Unsupported("mock".into())) })
        }
        fn ping<'life0, 'async_trait>(&'life0 self) -> BoxFut<'async_trait, DbResult<()>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(()) })
        }
        fn execute_query<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _sql: &'life1 str,
            _options: QueryOptions,
        ) -> BoxFut<'async_trait, DbResult<QueryExecutionHandle>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Err(DbError::Unsupported("mock".into())) })
        }
        fn begin_transaction<'life0, 'async_trait>(
            &'life0 self,
        ) -> BoxFut<'async_trait, DbResult<()>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Err(DbError::Internal("begin failed".into())) })
        }
        fn commit_transaction<'life0, 'async_trait>(
            &'life0 self,
        ) -> BoxFut<'async_trait, DbResult<()>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(()) })
        }
        fn rollback_transaction<'life0, 'async_trait>(
            &'life0 self,
        ) -> BoxFut<'async_trait, DbResult<()>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(()) })
        }
        fn switch_namespace<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _namespace: &'life1 str,
        ) -> BoxFut<'async_trait, DbResult<()>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(()) })
        }
        fn close<'life0, 'async_trait>(&'life0 self) -> BoxFut<'async_trait, DbResult<()>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(()) })
        }
    }

    #[tokio::test]
    async fn execute_file_handles_multiline_string_with_semicolon() {
        let core = DbmngCore::open_in_memory().unwrap();
        let sid = core
            .open_session(ConnectionRef::parse(":memory:"), None)
            .await
            .unwrap();

        let sql_path = std::env::temp_dir().join(format!("dbmng_test_{}.sql", Uuid::new_v4()));
        std::fs::write(
            &sql_path,
            "CREATE TABLE t (v TEXT);\nINSERT INTO t VALUES ('first;\nsecond');\nSELECT v FROM t;\n",
        )
        .unwrap();

        let mut stream = core
            .execute_file(sid, &sql_path, ExecutionOptions::default(), true)
            .await
            .unwrap();

        let mut rows: Vec<Vec<DbValue>> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        while let Some(ev) = stream.events.recv().await {
            match ev {
                ExecutionEvent::Query(QueryEvent::RowsBatch(batch)) => rows.extend(batch),
                ExecutionEvent::Query(QueryEvent::Error(e)) => errors.push(e.to_string()),
                _ => {}
            }
        }
        let _ = std::fs::remove_file(&sql_path);

        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], DbValue::Text("first;\nsecond".to_string()));
    }

    #[tokio::test]
    async fn execute_file_emits_script_completed_when_begin_transaction_fails() {
        let core = DbmngCore::open_in_memory().unwrap();
        let sql_path =
            std::env::temp_dir().join(format!("dbmng_begin_fail_{}.sql", Uuid::new_v4()));
        std::fs::write(&sql_path, "SELECT 1;\n").unwrap();

        let mut stream = core
            .execute_file_on_session(
                Arc::new(FailingBeginSession),
                None,
                None,
                &sql_path,
                ExecutionOptions::default(),
                true,
                None,
            )
            .unwrap();

        let mut saw_error = false;
        let mut saw_completed = false;
        while let Some(ev) = stream.events.recv().await {
            match ev {
                ExecutionEvent::Query(QueryEvent::Error(_)) => saw_error = true,
                ExecutionEvent::ScriptCompleted {
                    total_statements, ..
                } => {
                    assert_eq!(total_statements, 0);
                    saw_completed = true;
                }
                _ => {}
            }
        }
        let _ = std::fs::remove_file(&sql_path);

        assert!(saw_error);
        assert!(saw_completed);
    }

    #[tokio::test]
    async fn execute_file_drop_stops_execution_without_semicolons() {
        let core = DbmngCore::open_in_memory().unwrap();
        let sid = core
            .open_session(ConnectionRef::parse(":memory:"), None)
            .await
            .unwrap();

        let sql_path = std::env::temp_dir().join(format!("dbmng_drop_scan_{}.sql", Uuid::new_v4()));
        let mut content = String::new();
        for i in 0..500 {
            content.push_str(&format!("-- comment line {i}\n"));
        }
        content.push_str("CREATE TABLE should_not_exist (id INTEGER)\n");
        std::fs::write(&sql_path, content).unwrap();

        let stream = core
            .execute_file(sid, &sql_path, ExecutionOptions::default(), false)
            .await
            .unwrap();
        let exec_id = stream.execution_id;
        drop(stream);

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if !core
                    .active_executions
                    .lock_ignore_poison()
                    .contains_key(&exec_id)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("file runner should abort promptly after stream drop");

        let tables = core.list_tables(sid, "main", "main", true).await.unwrap();
        let _ = std::fs::remove_file(&sql_path);
        assert!(!tables.iter().any(|t| t.name == "should_not_exist"));
    }

    #[tokio::test]
    async fn execute_file_rejects_oversized_statement_and_rolls_back() {
        let core = DbmngCore::open_in_memory().unwrap();
        let sid = core
            .open_session(ConnectionRef::parse(":memory:"), None)
            .await
            .unwrap();
        let session = core.session_handle(sid).unwrap();

        let sql_path = std::env::temp_dir().join(format!("dbmng_oversized_{}.sql", Uuid::new_v4()));
        let huge_val = "x".repeat(600);
        std::fs::write(
            &sql_path,
            format!("CREATE TABLE rolled_back (v TEXT);\nINSERT INTO rolled_back VALUES ('{huge_val}');\n"),
        )
        .unwrap();

        let mut stream = core
            .execute_file_on_session_with_limit(
                session,
                Some(sid),
                None,
                &sql_path,
                ExecutionOptions::default(),
                true,
                None,
                512,
            )
            .unwrap();

        let mut saw_size_error = false;
        let mut saw_completed = false;
        while let Some(ev) = stream.events.recv().await {
            match ev {
                ExecutionEvent::Query(QueryEvent::Error(e)) => {
                    if e.to_string().contains("maximum allowed size") {
                        saw_size_error = true;
                    }
                }
                ExecutionEvent::ScriptCompleted { .. } => {
                    saw_completed = true;
                }
                _ => {}
            }
        }
        let tables = core.list_tables(sid, "main", "main", true).await.unwrap();
        let _ = std::fs::remove_file(&sql_path);

        assert!(saw_size_error, "expected oversized statement error");
        assert!(saw_completed, "expected ScriptCompleted event");
        assert!(!tables.iter().any(|t| t.name == "rolled_back"));
    }
}
