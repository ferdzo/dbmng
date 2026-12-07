use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dbmng_database::{DatabaseSession, DbError, QueryEvent, QueryLanguage};
use dbmng_sql_engine::{check_read_only_sql, extract_complete_statements};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    ActiveExecution, CoreError, CoreResult, DbmngCore, ExecutionEvent, ExecutionOptions,
    ExecutionStream, SessionId,
};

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
    pub fn execute_file_on_session(
        &self,
        session: Arc<dyn DatabaseSession>,
        conn_id: Option<Uuid>,
        path: &Path,
        options: ExecutionOptions,
        transactional: bool,
        external_cancel: Option<Arc<AtomicBool>>,
    ) -> CoreResult<ExecutionStream> {
        let file = File::open(path)?;

        let execution_id = Uuid::new_v4();
        let cap = options.query.channel_capacity.max(8);
        let (tx, rx) = mpsc::channel(cap);

        let cancel_flag = external_cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let canceller_slot = Arc::new(Mutex::new(None));
        let active_entry = Arc::new(ActiveExecution {
            cancel_flag: Arc::clone(&cancel_flag),
            canceller: Arc::clone(&canceller_slot),
        });

        {
            let mut map = self
                .active_executions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.insert(execution_id, active_entry);
        }

        let active_executions = Arc::clone(&self.active_executions);
        let store = Arc::clone(&self.store);
        let engine = session.engine();

        tokio::spawn(async move {
            let script_started = Instant::now();
            let mut reader = BufReader::with_capacity(64 * 1024, file);
            let mut buffer = String::new();
            let mut line = Vec::new();
            let mut stmt_index = 0usize;
            let mut failed = false;

            if transactional && let Err(err) = session.begin_transaction().await {
                let _ = tx.send(ExecutionEvent::Query(QueryEvent::Error(err))).await;
                let mut map = active_executions.lock().unwrap_or_else(|e| e.into_inner());
                map.remove(&execution_id);
                return;
            }

            loop {
                if cancel_flag.load(Ordering::SeqCst) {
                    failed = true;
                    break;
                }

                line.clear();
                let bytes_read = match reader.read_until(b'\n', &mut line) {
                    Ok(n) => n,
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
                }
            }

            let _ = tx
                .send(ExecutionEvent::ScriptCompleted {
                    total_statements: stmt_index,
                    duration_ms: script_started.elapsed().as_millis() as u64,
                })
                .await;

            let mut map = active_executions.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&execution_id);
        });

        Ok(ExecutionStream {
            execution_id,
            events: rx,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ConnectionRef;
    use dbmng_database::DbValue;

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
}
