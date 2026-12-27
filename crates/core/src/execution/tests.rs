use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use dbmng_database::{
    CatalogCache, CatalogProvider, ConnectionConfig, DatabaseCapabilities, DatabaseEngine,
    DatabaseInfo, DatabaseSession, DbError, DbResult, MutexExt, NamespaceInfo, QueryCanceller,
    QueryEvent, QueryExecutionHandle, QueryOptions, RoutineInfo, RwLockExt, SessionInfo,
    TableDetails, TableInfo,
};
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

use super::ExecutionEvent;
use crate::{DbmngCore, ManagedSession, SessionId};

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
    fn begin_transaction<'life0, 'async_trait>(&'life0 self) -> BoxFut<'async_trait, DbResult<()>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { Ok(()) })
    }
    fn commit_transaction<'life0, 'async_trait>(&'life0 self) -> BoxFut<'async_trait, DbResult<()>>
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
