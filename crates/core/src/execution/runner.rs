use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dbmng_database::{DatabaseSession, MutexExt, QueryCanceller, QueryEvent, QueryOptions};
use dbmng_sql_engine::check_read_only_sql;
use dbmng_storage::LocalStore;
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

use super::cancellation::{ExecutionStream, cancel_active_statement};
use super::history::record_statement_history;
use super::{ExecutionEvent, ExecutionOptions};
use crate::{ActiveExecution, CoreError, CoreResult, ExecutionId, ManagedSession, SessionId};

pub(crate) fn spawn_statements_execution(
    managed: Arc<ManagedSession>,
    session_id: Option<SessionId>,
    statements: Vec<String>,
    options: ExecutionOptions,
    store: Arc<Mutex<LocalStore>>,
    active_executions: Arc<Mutex<HashMap<ExecutionId, Arc<ActiveExecution>>>>,
) -> CoreResult<ExecutionStream> {
    let engine = managed.config.engine;

    if statements.is_empty() {
        return Err(CoreError::InvalidInput("SQL input is empty".to_string()));
    }

    if options.read_only {
        for stmt in &statements {
            if let Err(reason) = check_read_only_sql(stmt, engine) {
                return Err(CoreError::ReadOnlyViolation(reason));
            }
        }
    }

    let execution_id = Uuid::new_v4();
    let cap = options.query.channel_capacity.max(8);
    let (tx, rx) = mpsc::channel(cap);

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_notify = Arc::new(Notify::new());
    let canceller_slot = Arc::new(Mutex::new(None));
    let active_entry = Arc::new(ActiveExecution {
        session_id,
        cancel_flag: Arc::clone(&cancel_flag),
        cancel_notify: Arc::clone(&cancel_notify),
        canceller: Arc::clone(&canceller_slot),
    });

    {
        let mut map = active_executions.lock_ignore_poison();
        map.insert(execution_id, Arc::clone(&active_entry));
    }

    let total_statements = statements.len();
    let conn_id = Some(managed.config.id);

    tokio::spawn(async move {
        let script_started = Instant::now();

        for (idx, stmt_sql) in statements.into_iter().enumerate() {
            let ok = run_single_statement(
                managed.session.as_ref(),
                idx,
                &stmt_sql,
                &options.query,
                conn_id,
                &store,
                &cancel_flag,
                &cancel_notify,
                &canceller_slot,
                &tx,
            )
            .await;

            if !ok {
                break;
            }
        }

        let _ = tx
            .send(ExecutionEvent::ScriptCompleted {
                total_statements,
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

pub(crate) fn spawn_transactional_execution(
    managed: Arc<ManagedSession>,
    session_id: Option<SessionId>,
    statements: Vec<String>,
    options: ExecutionOptions,
    store: Arc<Mutex<LocalStore>>,
    active_executions: Arc<Mutex<HashMap<ExecutionId, Arc<ActiveExecution>>>>,
) -> CoreResult<ExecutionStream> {
    let engine = managed.config.engine;

    if statements.is_empty() {
        return Err(CoreError::InvalidInput("SQL input is empty".to_string()));
    }

    if options.read_only {
        for stmt in &statements {
            if let Err(reason) = check_read_only_sql(stmt, engine) {
                return Err(CoreError::ReadOnlyViolation(reason));
            }
        }
    }

    let execution_id = Uuid::new_v4();
    let cap = options.query.channel_capacity.max(8);
    let (tx, rx) = mpsc::channel(cap);

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_notify = Arc::new(Notify::new());
    let canceller_slot = Arc::new(Mutex::new(None));
    let active_entry = Arc::new(ActiveExecution {
        session_id,
        cancel_flag: Arc::clone(&cancel_flag),
        cancel_notify: Arc::clone(&cancel_notify),
        canceller: Arc::clone(&canceller_slot),
    });

    {
        let mut map = active_executions.lock_ignore_poison();
        map.insert(execution_id, Arc::clone(&active_entry));
    }

    let total_statements = statements.len();
    let conn_id = Some(managed.config.id);

    tokio::spawn(async move {
        let script_started = Instant::now();

        if let Err(err) = managed.session.begin_transaction().await {
            let _ = tx.send(ExecutionEvent::Query(QueryEvent::Error(err))).await;
            let _ = tx
                .send(ExecutionEvent::ScriptCompleted {
                    total_statements,
                    duration_ms: script_started.elapsed().as_millis() as u64,
                })
                .await;
            let mut map = active_executions.lock_ignore_poison();
            map.remove(&execution_id);
            return;
        }

        let mut all_ok = true;
        for (idx, stmt_sql) in statements.into_iter().enumerate() {
            let ok = run_single_statement(
                managed.session.as_ref(),
                idx,
                &stmt_sql,
                &options.query,
                conn_id,
                &store,
                &cancel_flag,
                &cancel_notify,
                &canceller_slot,
                &tx,
            )
            .await;

            if !ok {
                all_ok = false;
                break;
            }
        }

        if all_ok && !cancel_flag.load(Ordering::SeqCst) {
            if let Err(err) = managed.session.commit_transaction().await {
                let _ = tx.send(ExecutionEvent::Query(QueryEvent::Error(err))).await;
            }
        } else {
            let _ = managed.session.rollback_transaction().await;
        }

        let _ = tx
            .send(ExecutionEvent::ScriptCompleted {
                total_statements,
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

/// Shared single-statement execution helper used by both `execute_sql` and `execute_file`.
/// Returns `true` if the statement succeeded and the consumer is still alive.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_single_statement(
    session: &dyn DatabaseSession,
    idx: usize,
    stmt_sql: &str,
    options: &QueryOptions,
    conn_id: Option<Uuid>,
    store: &Arc<Mutex<LocalStore>>,
    cancel_flag: &Arc<AtomicBool>,
    cancel_notify: &Arc<Notify>,
    canceller_slot: &Arc<Mutex<Option<Arc<dyn QueryCanceller>>>>,
    tx: &mpsc::Sender<ExecutionEvent>,
) -> bool {
    if cancel_flag.load(Ordering::SeqCst) || tx.is_closed() {
        cancel_flag.store(true, Ordering::SeqCst);
        return false;
    }

    if tx
        .send(ExecutionEvent::StatementStarted {
            index: idx,
            sql: stmt_sql.to_string(),
        })
        .await
        .is_err()
    {
        cancel_flag.store(true, Ordering::SeqCst);
        return false;
    }

    let stmt_started = Instant::now();
    let mut row_count = 0usize;
    let mut rows_affected = None;
    let mut stmt_error: Option<String> = None;

    let exec_result = {
        let notified = cancel_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if cancel_flag.load(Ordering::SeqCst) || tx.is_closed() {
            cancel_active_statement(cancel_flag, None, tx, &mut stmt_error, true).await;
            None
        } else {
            tokio::select! {
                biased;
                _ = &mut notified => {
                    cancel_active_statement(cancel_flag, None, tx, &mut stmt_error, true).await;
                    None
                }
                _ = tx.closed() => {
                    cancel_active_statement(cancel_flag, None, tx, &mut stmt_error, false).await;
                    None
                }
                res = session.execute_query(stmt_sql, options.clone()) => Some(res),
            }
        }
    };

    if let Some(res) = exec_result {
        match res {
            Ok(mut handle) => {
                {
                    let mut slot = canceller_slot.lock_ignore_poison();
                    *slot = handle.canceller.clone();
                }

                if cancel_flag.load(Ordering::SeqCst) || tx.is_closed() {
                    cancel_active_statement(
                        cancel_flag,
                        handle.canceller.as_ref(),
                        tx,
                        &mut stmt_error,
                        true,
                    )
                    .await;
                } else {
                    loop {
                        let notified = cancel_notify.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        if cancel_flag.load(Ordering::SeqCst) || tx.is_closed() {
                            cancel_active_statement(
                                cancel_flag,
                                handle.canceller.as_ref(),
                                tx,
                                &mut stmt_error,
                                true,
                            )
                            .await;
                            break;
                        }

                        let qev = tokio::select! {
                            biased;
                            _ = &mut notified => {
                                cancel_active_statement(
                                    cancel_flag,
                                    handle.canceller.as_ref(),
                                    tx,
                                    &mut stmt_error,
                                    true,
                                )
                                .await;
                                break;
                            }
                            _ = tx.closed() => {
                                cancel_active_statement(
                                    cancel_flag,
                                    handle.canceller.as_ref(),
                                    tx,
                                    &mut stmt_error,
                                    false,
                                )
                                .await;
                                break;
                            }
                            ev = handle.events.recv() => match ev {
                                Some(ev) => ev,
                                None => break,
                            },
                        };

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
                            cancel_active_statement(
                                cancel_flag,
                                handle.canceller.as_ref(),
                                tx,
                                &mut stmt_error,
                                false,
                            )
                            .await;
                            break;
                        }
                    }
                }

                {
                    let mut slot = canceller_slot.lock_ignore_poison();
                    *slot = None;
                }
            }
            Err(err) => {
                stmt_error = Some(err.to_string());
                let _ = tx.send(ExecutionEvent::Query(QueryEvent::Error(err))).await;
            }
        }
    }

    let duration_ms = stmt_started.elapsed().as_millis() as u64;
    let success = stmt_error.is_none() && !cancel_flag.load(Ordering::SeqCst);

    record_statement_history(
        store,
        conn_id,
        stmt_sql,
        duration_ms,
        row_count,
        success,
        stmt_error.as_deref(),
    );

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
        return false;
    }

    success
}
