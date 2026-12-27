use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dbmng_database::{DbError, MutexExt, QueryCanceller, QueryEvent};
use tokio::sync::mpsc;

use super::ExecutionEvent;
use crate::{ActiveExecution, ExecutionId};

/// Bounded streaming handle returned by `DbmngCore::execute_sql` and `execute_file`.
///
/// Dropping `ExecutionStream` early automatically signals cancellation to the
/// underlying database execution so queries cannot leak or run abandoned.
pub struct ExecutionStream {
    pub execution_id: ExecutionId,
    pub events: mpsc::Receiver<ExecutionEvent>,
    pub(crate) cancel_handle: Arc<ActiveExecution>,
}

impl Drop for ExecutionStream {
    fn drop(&mut self) {
        trigger_cancel_sync(&self.cancel_handle);
    }
}

pub(super) fn trigger_cancel_sync(active: &ActiveExecution) {
    active.cancel_flag.store(true, Ordering::SeqCst);
    active.cancel_notify.notify_waiters();
    let canceller = active.canceller.lock_ignore_poison().clone();
    if let Some(c) = canceller
        && let Ok(handle) = tokio::runtime::Handle::try_current()
    {
        handle.spawn(async move {
            let _ = c.cancel().await;
        });
    }
}

pub(super) async fn trigger_cancel(active: &ActiveExecution) {
    active.cancel_flag.store(true, Ordering::SeqCst);
    active.cancel_notify.notify_waiters();
    let canceller = active.canceller.lock_ignore_poison().clone();
    if let Some(c) = canceller {
        let _ = c.cancel().await;
    }
}

pub(super) async fn cancel_active_statement(
    cancel_flag: &AtomicBool,
    canceller: Option<&Arc<dyn QueryCanceller>>,
    tx: &mpsc::Sender<ExecutionEvent>,
    stmt_error: &mut Option<String>,
    emit_error_event: bool,
) {
    cancel_flag.store(true, Ordering::SeqCst);
    if let Some(c) = canceller {
        let _ = c.cancel().await;
    }
    if stmt_error.is_none() {
        *stmt_error = Some(DbError::Cancelled.to_string());
        if emit_error_event && !tx.is_closed() {
            let _ = tx
                .send(ExecutionEvent::Query(QueryEvent::Error(DbError::Cancelled)))
                .await;
        }
    }
}
