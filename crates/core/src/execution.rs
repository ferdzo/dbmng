use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dbmng_database::{QueryEvent, QueryOptions};
use dbmng_sql_engine::split_statements;
use dbmng_storage::LocalStore;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{ActiveExecution, CoreError, CoreResult, DbmngCore, ExecutionId, ManagedSession, SessionId};

impl DbmngCore {
    /// Execute one or more SQL statements on `session_id`, streaming events with bounded
    /// backpressure. Automatically cancels the server-side query if the returned
    /// `ExecutionStream` is dropped early.
    pub async fn execute_sql(
        &self,
        session_id: SessionId,
        sql: &str,
        options: QueryOptions,
    ) -> CoreResult<ExecutionStream> {
        let managed = self.managed_session(session_id)?;
        spawn_sql_execution(
            managed,
            sql,
            options,
            Arc::clone(&self.store),
            Arc::clone(&self.active_executions),
        )
    }

    /// Cancel an in-flight execution by ID.
    pub async fn cancel(&self, execution_id: ExecutionId) -> CoreResult<()> {
        let entry = {
            let map = self
                .active_executions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.get(&execution_id).cloned()
        };
        if let Some(entry) = entry {
            entry.cancel_flag.store(true, Ordering::SeqCst);
            let canceller = entry
                .canceller
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(c) = canceller {
                let _ = c.cancel().await;
            }
        }
        Ok(())
    }
}

/// High-level execution events streamed from `DbmngCore::execute_sql`.
#[derive(Debug, Clone)]
pub enum ExecutionEvent {
    StatementStarted {
        index: usize,
        sql: String,
    },
    Query(QueryEvent),
    StatementFinished {
        index: usize,
        duration_ms: u64,
        rows: usize,
        rows_affected: Option<u64>,
        success: bool,
    },
    ScriptCompleted {
        total_statements: usize,
        duration_ms: u64,
    },
}

/// Bounded streaming handle returned by `DbmngCore::execute_sql`.
///
/// Dropping `ExecutionStream` early automatically signals cancellation to the
/// underlying database execution so queries cannot leak or run abandoned.
pub struct ExecutionStream {
    pub execution_id: ExecutionId,
    pub events: mpsc::Receiver<ExecutionEvent>,
}

pub(crate) fn spawn_sql_execution(
    managed: Arc<ManagedSession>,
    sql: &str,
    options: QueryOptions,
    store: Arc<Mutex<LocalStore>>,
    active_executions: Arc<Mutex<HashMap<ExecutionId, Arc<ActiveExecution>>>>,
) -> CoreResult<ExecutionStream> {
    let statements: Vec<String> = split_statements(sql, managed.config.engine)
        .into_iter()
        .map(|s| s.sql.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    if statements.is_empty() {
        return Err(CoreError::InvalidInput("SQL input is empty".to_string()));
    }

    let execution_id = Uuid::new_v4();
    let cap = options.channel_capacity.max(8);
    let (tx, rx) = mpsc::channel(cap);

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let canceller_slot = Arc::new(Mutex::new(None));
    let active_entry = Arc::new(ActiveExecution {
        cancel_flag: Arc::clone(&cancel_flag),
        canceller: Arc::clone(&canceller_slot),
    });

    {
        let mut map = active_executions.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(execution_id, Arc::clone(&active_entry));
    }

    let total_statements = statements.len();
    let conn_id = Some(managed.config.id);

    tokio::spawn(async move {
        let script_started = Instant::now();

        for (idx, stmt_sql) in statements.into_iter().enumerate() {
            if cancel_flag.load(Ordering::SeqCst) {
                break;
            }

            if tx
                .send(ExecutionEvent::StatementStarted {
                    index: idx,
                    sql: stmt_sql.clone(),
                })
                .await
                .is_err()
            {
                cancel_flag.store(true, Ordering::SeqCst);
                break;
            }

            let stmt_started = Instant::now();
            let mut row_count = 0usize;
            let mut rows_affected = None;
            let mut stmt_error: Option<String> = None;

            match managed
                .session
                .execute_query(&stmt_sql, options.clone())
                .await
            {
                Ok(mut handle) => {
                    {
                        let mut slot = canceller_slot.lock().unwrap_or_else(|e| e.into_inner());
                        *slot = handle.canceller.clone();
                    }

                    while let Some(qev) = handle.events.recv().await {
                        if cancel_flag.load(Ordering::SeqCst) {
                            if let Some(c) = handle.canceller.as_ref() {
                                let _ = c.cancel().await;
                            }
                            break;
                        }

                        match &qev {
                            QueryEvent::RowsBatch(batch) => {
                                row_count += batch.len();
                            }
                            QueryEvent::Complete {
                                rows_affected: aff, ..
                            } => {
                                rows_affected = *aff;
                            }
                            QueryEvent::Error(err) => {
                                stmt_error = Some(err.to_string());
                            }
                            QueryEvent::Columns(_) => {}
                        }

                        if tx.send(ExecutionEvent::Query(qev)).await.is_err() {
                            // Consumer dropped early: cancel server-side query immediately.
                            cancel_flag.store(true, Ordering::SeqCst);
                            if let Some(c) = handle.canceller.as_ref() {
                                let _ = c.cancel().await;
                            }
                            break;
                        }
                    }

                    {
                        let mut slot = canceller_slot.lock().unwrap_or_else(|e| e.into_inner());
                        *slot = None;
                    }
                }
                Err(err) => {
                    stmt_error = Some(err.to_string());
                    let _ = tx.send(ExecutionEvent::Query(QueryEvent::Error(err))).await;
                }
            }

            let duration_ms = stmt_started.elapsed().as_millis() as u64;
            let success = stmt_error.is_none() && !cancel_flag.load(Ordering::SeqCst);

            // Record execution in shared query history (never hold mutex across await).
            {
                if let Ok(guard) = store.lock() {
                    let _ = guard.record_history(
                        conn_id,
                        &stmt_sql,
                        duration_ms,
                        Some(row_count),
                        success,
                        stmt_error.as_deref(),
                    );
                }
            }

            if tx
                .send(ExecutionEvent::StatementFinished {
                    index: idx,
                    duration_ms,
                    rows: row_count,
                    rows_affected,
                    success,
                })
                .await
                .is_err()
            {
                break;
            }

            if !success {
                break;
            }
        }

        let _ = tx
            .send(ExecutionEvent::ScriptCompleted {
                total_statements,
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
