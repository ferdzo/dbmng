use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dbmng_database::{
    DatabaseSession, DbError, MutexExt, QueryCanceller, QueryEvent, QueryOptions,
};
use dbmng_sql_engine::{check_read_only_sql, split_statements};
use dbmng_storage::LocalStore;
use tokio::sync::{mpsc, Notify};
use uuid::Uuid;

use crate::{
    ActiveExecution, CoreError, CoreResult, DbmngCore, ExecutionId, ManagedSession, SessionId,
};

/// Options controlling SQL execution in `DbmngCore`.
#[derive(Debug, Clone, Default)]
pub struct ExecutionOptions {
    pub query: QueryOptions,
    pub read_only: bool,
}

/// High-level execution events streamed from `DbmngCore::execute_sql` and `execute_file`.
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
        self.cancel_handle
            .cancel_flag
            .store(true, Ordering::SeqCst);
        self.cancel_handle.cancel_notify.notify_waiters();
        let canceller = self.cancel_handle.canceller.lock_ignore_poison().clone();
        if let Some(c) = canceller
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(async move {
                let _ = c.cancel().await;
            });
        }
    }
}

impl DbmngCore {
    /// Execute one or more SQL statements on `session_id` with default read/write options.
    pub async fn execute_sql(
        &self,
        session_id: SessionId,
        sql: &str,
        options: QueryOptions,
    ) -> CoreResult<ExecutionStream> {
        self.execute_sql_with_options(
            session_id,
            sql,
            ExecutionOptions {
                query: options,
                read_only: false,
            },
        )
        .await
    }

    /// Execute one or more SQL statements with explicit `ExecutionOptions` (including `read_only`).
    pub async fn execute_sql_with_options(
        &self,
        session_id: SessionId,
        sql: &str,
        options: ExecutionOptions,
    ) -> CoreResult<ExecutionStream> {
        let managed = self.managed_session(session_id)?;
        let statements: Vec<String> = split_statements(sql, managed.config.engine)
            .into_iter()
            .map(|s| s.sql.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        self.execute_statements_on_managed(managed, Some(session_id), statements, options)
    }

    /// Execute pre-split statements sequentially on a managed session through the
    /// unified core policy (read-only enforcement, history recording, and cancellation).
    pub async fn execute_statements(
        &self,
        session_id: SessionId,
        statements: Vec<String>,
        options: ExecutionOptions,
    ) -> CoreResult<ExecutionStream> {
        let managed = self.managed_session(session_id)?;
        let cleaned: Vec<String> = statements
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        self.execute_statements_on_managed(managed, Some(session_id), cleaned, options)
    }

    fn execute_statements_on_managed(
        &self,
        managed: Arc<ManagedSession>,
        session_id: Option<SessionId>,
        statements: Vec<String>,
        options: ExecutionOptions,
    ) -> CoreResult<ExecutionStream> {
        let effective_read_only = options.read_only || managed.config.read_only;
        spawn_statements_execution(
            managed,
            session_id,
            statements,
            ExecutionOptions {
                query: options.query,
                read_only: effective_read_only,
            },
            Arc::clone(&self.store),
            Arc::clone(&self.active_executions),
        )
    }

    /// Cancel an in-flight execution by ID.
    pub async fn cancel(&self, execution_id: ExecutionId) -> CoreResult<()> {
        let entry = {
            let map = self.active_executions.lock_ignore_poison();
            map.get(&execution_id).cloned()
        };
        if let Some(entry) = entry {
            entry.cancel_flag.store(true, Ordering::SeqCst);
            entry.cancel_notify.notify_waiters();
            let canceller = entry.canceller.lock_ignore_poison().clone();
            if let Some(c) = canceller {
                let _ = c.cancel().await;
            }
        }
        Ok(())
    }
}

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
            cancel_flag.store(true, Ordering::SeqCst);
            stmt_error = Some(DbError::Cancelled.to_string());
            if !tx.is_closed() {
                let _ = tx
                    .send(ExecutionEvent::Query(QueryEvent::Error(DbError::Cancelled)))
                    .await;
            }
            None
        } else {
            tokio::select! {
                biased;
                _ = &mut notified => {
                    cancel_flag.store(true, Ordering::SeqCst);
                    stmt_error = Some(DbError::Cancelled.to_string());
                    if !tx.is_closed() {
                        let _ = tx
                            .send(ExecutionEvent::Query(QueryEvent::Error(DbError::Cancelled)))
                            .await;
                    }
                    None
                }
                _ = tx.closed() => {
                    cancel_flag.store(true, Ordering::SeqCst);
                    stmt_error = Some(DbError::Cancelled.to_string());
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
                    cancel_flag.store(true, Ordering::SeqCst);
                    if let Some(c) = handle.canceller.as_ref() {
                        let _ = c.cancel().await;
                    }
                    stmt_error = Some(DbError::Cancelled.to_string());
                    if !tx.is_closed() {
                        let _ = tx
                            .send(ExecutionEvent::Query(QueryEvent::Error(DbError::Cancelled)))
                            .await;
                    }
                } else {
                    loop {
                        let notified = cancel_notify.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        if cancel_flag.load(Ordering::SeqCst) || tx.is_closed() {
                            cancel_flag.store(true, Ordering::SeqCst);
                            if let Some(c) = handle.canceller.as_ref() {
                                let _ = c.cancel().await;
                            }
                            if stmt_error.is_none() {
                                stmt_error = Some(DbError::Cancelled.to_string());
                                if !tx.is_closed() {
                                    let _ = tx
                                        .send(ExecutionEvent::Query(QueryEvent::Error(
                                            DbError::Cancelled,
                                        )))
                                        .await;
                                }
                            }
                            break;
                        }

                        let qev = tokio::select! {
                            biased;
                            _ = &mut notified => {
                                cancel_flag.store(true, Ordering::SeqCst);
                                if let Some(c) = handle.canceller.as_ref() {
                                    let _ = c.cancel().await;
                                }
                                if stmt_error.is_none() {
                                    stmt_error = Some(DbError::Cancelled.to_string());
                                    if !tx.is_closed() {
                                        let _ = tx
                                            .send(ExecutionEvent::Query(QueryEvent::Error(
                                                DbError::Cancelled,
                                            )))
                                            .await;
                                    }
                                }
                                break;
                            }
                            _ = tx.closed() => {
                                cancel_flag.store(true, Ordering::SeqCst);
                                if let Some(c) = handle.canceller.as_ref() {
                                    let _ = c.cancel().await;
                                }
                                if stmt_error.is_none() {
                                    stmt_error = Some(DbError::Cancelled.to_string());
                                }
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
                            cancel_flag.store(true, Ordering::SeqCst);
                            if let Some(c) = handle.canceller.as_ref() {
                                let _ = c.cancel().await;
                            }
                            if stmt_error.is_none() {
                                stmt_error = Some(DbError::Cancelled.to_string());
                            }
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

    {
        let guard = store.lock_ignore_poison();
        let _ = guard.record_history(
            conn_id,
            stmt_sql,
            duration_ms,
            Some(row_count),
            success,
            stmt_error.as_deref(),
        );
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
        return false;
    }

    success
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::{
        CatalogCache, CatalogProvider, ConnectionConfig, DatabaseCapabilities, DatabaseEngine,
        DatabaseInfo, DatabaseSession, DbResult, NamespaceInfo, QueryExecutionHandle, RoutineInfo,
        RwLockExt, SessionInfo, TableDetails, TableInfo,
    };
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::AtomicUsize;
    use std::sync::RwLock;
    use std::time::Duration;

    type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

    struct CountingCanceller {
        count: Arc<AtomicUsize>,
        notify: Arc<Notify>,
    }

    impl QueryCanceller for CountingCanceller {
        fn cancel<'life0, 'async_trait>(&'life0 self) -> BoxFut<'async_trait, DbResult<()>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.count.fetch_add(1, Ordering::SeqCst);
                self.notify.notify_waiters();
                Ok(())
            })
        }
    }

    enum MockMode {
        SilentStream,
        PendingExecuteQuery,
    }

    struct MockSession {
        mode: MockMode,
        cancel_count: Arc<AtomicUsize>,
        cancel_notify: Arc<Notify>,
        entered_notify: Arc<Notify>,
    }

    impl CatalogProvider for MockSession {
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

    impl DatabaseSession for MockSession {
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
            Box::pin(async move {
                match self.mode {
                    MockMode::SilentStream => {
                        let (tx, rx) = mpsc::channel(4);
                        let canceller: Arc<dyn QueryCanceller> = Arc::new(CountingCanceller {
                            count: Arc::clone(&self.cancel_count),
                            notify: Arc::clone(&self.cancel_notify),
                        });
                        // Keep sender alive without emitting events to simulate a silent wait.
                        tokio::spawn(async move {
                            let _keep = tx;
                            std::future::pending::<()>().await;
                        });
                        self.entered_notify.notify_waiters();
                        Ok(QueryExecutionHandle {
                            events: rx,
                            canceller: Some(canceller),
                        })
                    }
                    MockMode::PendingExecuteQuery => {
                        self.entered_notify.notify_waiters();
                        std::future::pending::<DbResult<QueryExecutionHandle>>().await
                    }
                }
            })
        }
        fn begin_transaction<'life0, 'async_trait>(
            &'life0 self,
        ) -> BoxFut<'async_trait, DbResult<()>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(()) })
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

    fn insert_mock_session(core: &DbmngCore, session: Arc<dyn DatabaseSession>) -> SessionId {
        let session_id = Uuid::new_v4();
        let config = ConnectionConfig::new(
            "Mock",
            DatabaseEngine::Sqlite,
            "",
            0,
            "",
            Some(":memory:".into()),
        );
        let namespace_model = session.capabilities().namespace_model;
        let managed = Arc::new(ManagedSession {
            config,
            session,
            catalog: RwLock::new(CatalogCache::new(namespace_model)),
            tunnel: Mutex::new(None),
        });
        let mut map = core.sessions.write_ignore_poison();
        map.insert(session_id, managed);
        session_id
    }

    #[tokio::test]
    async fn dropping_stream_mid_silent_wait_invokes_canceller() {
        let core = DbmngCore::open_in_memory().unwrap();
        let cancel_count = Arc::new(AtomicUsize::new(0));
        let cancel_notify = Arc::new(Notify::new());
        let entered_notify = Arc::new(Notify::new());

        let mock = Arc::new(MockSession {
            mode: MockMode::SilentStream,
            cancel_count: Arc::clone(&cancel_count),
            cancel_notify: Arc::clone(&cancel_notify),
            entered_notify: Arc::clone(&entered_notify),
        });
        let sid = insert_mock_session(&core, mock);

        let entered = entered_notify.notified();
        tokio::pin!(entered);
        entered.as_mut().enable();

        let stream = core
            .execute_sql(sid, "SELECT 1", QueryOptions::default())
            .await
            .unwrap();
        entered.await;
        // Wait briefly until canceller_slot is populated after execute_query returns.
        let exec_entry = core
            .active_executions
            .lock_ignore_poison()
            .get(&stream.execution_id)
            .cloned()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while exec_entry.canceller.lock_ignore_poison().is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("canceller should be registered");

        let cancelled = cancel_notify.notified();
        tokio::pin!(cancelled);
        cancelled.as_mut().enable();

        drop(stream);

        tokio::time::timeout(Duration::from_secs(2), cancelled)
            .await
            .expect("dropping stream must cancel silent query");
        assert!(cancel_count.load(Ordering::SeqCst) >= 1);
    }

    #[tokio::test]
    async fn cancel_while_execute_query_is_pending_completes_promptly() {
        let core = DbmngCore::open_in_memory().unwrap();
        let entered_notify = Arc::new(Notify::new());
        let mock = Arc::new(MockSession {
            mode: MockMode::PendingExecuteQuery,
            cancel_count: Arc::new(AtomicUsize::new(0)),
            cancel_notify: Arc::new(Notify::new()),
            entered_notify: Arc::clone(&entered_notify),
        });
        let sid = insert_mock_session(&core, mock);

        let entered = entered_notify.notified();
        tokio::pin!(entered);
        entered.as_mut().enable();

        let mut stream = core
            .execute_sql(sid, "SELECT pg_sleep(99)", QueryOptions::default())
            .await
            .unwrap();
        let exec_id = stream.execution_id;
        entered.await;

        core.cancel(exec_id).await.unwrap();

        let mut saw_cancelled_error = false;
        let mut saw_script_completed = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = stream.events.recv().await {
                match ev {
                    ExecutionEvent::Query(QueryEvent::Error(DbError::Cancelled)) => {
                        saw_cancelled_error = true;
                    }
                    ExecutionEvent::ScriptCompleted { .. } => {
                        saw_script_completed = true;
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("cancel during pending execute_query must finish promptly");

        assert!(saw_cancelled_error);
        assert!(saw_script_completed);
    }

    #[tokio::test]
    async fn close_session_cancels_active_executions_for_that_session() {
        let core = DbmngCore::open_in_memory().unwrap();
        let cancel_count = Arc::new(AtomicUsize::new(0));
        let cancel_notify = Arc::new(Notify::new());
        let entered_notify = Arc::new(Notify::new());

        let mock = Arc::new(MockSession {
            mode: MockMode::SilentStream,
            cancel_count: Arc::clone(&cancel_count),
            cancel_notify: Arc::clone(&cancel_notify),
            entered_notify: Arc::clone(&entered_notify),
        });
        let sid = insert_mock_session(&core, mock);

        let entered = entered_notify.notified();
        tokio::pin!(entered);
        entered.as_mut().enable();

        let mut stream = core
            .execute_sql(sid, "SELECT 1", QueryOptions::default())
            .await
            .unwrap();
        entered.await;

        let exec_entry = core
            .active_executions
            .lock_ignore_poison()
            .get(&stream.execution_id)
            .cloned()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while exec_entry.canceller.lock_ignore_poison().is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("canceller should be registered");

        let cancelled = cancel_notify.notified();
        tokio::pin!(cancelled);
        cancelled.as_mut().enable();

        core.close_session(sid).await.unwrap();

        tokio::time::timeout(Duration::from_secs(2), cancelled)
            .await
            .expect("close_session must cancel active execution");
        assert!(cancel_count.load(Ordering::SeqCst) >= 1);

        let mut saw_completed = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = stream.events.recv().await {
                if matches!(ev, ExecutionEvent::ScriptCompleted { .. }) {
                    saw_completed = true;
                }
            }
        })
        .await
        .expect("stream should finish after close_session cancels it");
        assert!(saw_completed);
    }
}
