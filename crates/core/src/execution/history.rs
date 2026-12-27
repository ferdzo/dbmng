use std::sync::{Arc, Mutex};

use dbmng_database::MutexExt;
use dbmng_storage::LocalStore;
use uuid::Uuid;

pub(super) fn record_statement_history(
    store: &Arc<Mutex<LocalStore>>,
    conn_id: Option<Uuid>,
    stmt_sql: &str,
    duration_ms: u64,
    row_count: usize,
    success: bool,
    stmt_error: Option<&str>,
) {
    let guard = store.lock_ignore_poison();
    let _ = guard.record_history(
        conn_id,
        stmt_sql,
        duration_ms,
        Some(row_count),
        success,
        stmt_error,
    );
}
