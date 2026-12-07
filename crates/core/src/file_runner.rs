use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dbmng_database::QueryEvent;
use dbmng_sql_engine::{check_read_only_sql, split_statements};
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
        // Verify file can be opened synchronously so callers get immediate error feedback.
        let file = File::open(path)?;

        let execution_id = Uuid::new_v4();
        let cap = options.query.channel_capacity.max(8);
        let (tx, rx) = mpsc::channel(cap);

        let cancel_flag = Arc::new(AtomicBool::new(false));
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
        let engine = managed.config.engine;
        let conn_id = Some(managed.config.id);

        tokio::spawn(async move {
            let script_started = Instant::now();
            let mut reader = BufReader::with_capacity(64 * 1024, file);
            let mut buffer = String::new();
            let mut line = String::new();
            let mut stmt_index = 0usize;
            let mut failed = false;

            if transactional && let Err(err) = managed.session.begin_transaction().await {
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
                let bytes_read = match reader.read_line(&mut line) {
                    Ok(n) => n,
                    Err(e) => {
                        let _ = tx
                            .send(ExecutionEvent::Query(QueryEvent::Error(
                                dbmng_database::DbError::Internal(format!("File read error: {e}")),
                            )))
                            .await;
                        failed = true;
                        break;
                    }
                };

                let eof = bytes_read == 0;
                if !eof {
                    buffer.push_str(&line);
                }

                // Only split when we see a semicolon, reach EOF, or buffer grows large.
                if !eof && !line.contains(';') && buffer.len() < 128 * 1024 {
                    continue;
                }

                let spans = split_statements(&buffer, engine);
                // If not EOF, hold back the last span unless the buffer ends with a semicolon
                // (it may be an incomplete multi-line statement).
                let trimmed_buf = buffer.trim_end();
                let complete_count = if eof || trimmed_buf.ends_with(';') {
                    spans.len()
                } else {
                    spans.len().saturating_sub(1)
                };

                let mut consumed_end = 0usize;
                for span in spans.iter().take(complete_count) {
                    consumed_end = span.range.end;
                    let stmt_sql = span.sql.trim();
                    if stmt_sql.is_empty() {
                        continue;
                    }

                    if options.read_only
                        && let Err(reason) = check_read_only_sql(stmt_sql, engine)
                    {
                        let _ = tx
                            .send(ExecutionEvent::Query(QueryEvent::Error(
                                dbmng_database::DbError::Internal(
                                    CoreError::ReadOnlyViolation(reason).to_string(),
                                ),
                            )))
                            .await;
                        failed = true;
                        break;
                    }

                    let ok = crate::execution::run_single_statement(
                        &managed,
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
                    let _ = managed.session.rollback_transaction().await;
                } else if let Err(err) = managed.session.commit_transaction().await {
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
