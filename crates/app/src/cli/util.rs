use std::future::Future;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use dbmng_core::{ConnectionRef, DbmngCore, SessionId};

/// Extract the value following a CLI flag, printing a uniform error if missing.
pub fn next_arg<'a>(args: &'a [String], i: usize, flag: &str) -> Result<&'a str, ExitCode> {
    args.get(i + 1).map(String::as_str).ok_or_else(|| {
        eprintln!("error: {flag} requires a value");
        ExitCode::from(2)
    })
}

/// Run an async CLI command on a single-threaded Tokio runtime (zero extra worker threads).
pub fn run_async<F>(fut: F) -> ExitCode
where
    F: Future<Output = ExitCode>,
{
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt.block_on(fut),
        Err(e) => {
            eprintln!("error: failed to initialize async runtime: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Open `DbmngCore` and a live session, run `f`, then cleanly shut down with a 2s timeout.
pub fn with_session<F, Fut>(conn_target: &str, database: Option<&str>, f: F) -> ExitCode
where
    F: FnOnce(Arc<DbmngCore>, SessionId) -> Fut,
    Fut: Future<Output = ExitCode>,
{
    with_session_read_only(conn_target, database, false, f)
}

/// Open `DbmngCore` and a live session (optionally forcing database-level read-only mode),
/// run `f`, then cleanly shut down with a 2s timeout.
pub fn with_session_read_only<F, Fut>(
    conn_target: &str,
    database: Option<&str>,
    read_only: bool,
    f: F,
) -> ExitCode
where
    F: FnOnce(Arc<DbmngCore>, SessionId) -> Fut,
    Fut: Future<Output = ExitCode>,
{
    let conn_target = conn_target.to_string();
    let database = database.map(str::to_string);
    run_async(async move {
        let core = match DbmngCore::open_default() {
            Ok(c) => Arc::new(c),
            Err(e) => {
                eprintln!("error: failed to open local store: {e}");
                return ExitCode::FAILURE;
            }
        };

        let session_id = match core
            .open_session_with_read_only(
                ConnectionRef::parse(&conn_target),
                database.as_deref(),
                read_only,
            )
            .await
        {
            Ok(id) => id,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        };

        let code = f(Arc::clone(&core), session_id).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;
        code
    })
}

/// Resolve effective `(database, namespace)` for catalog CLI commands.
pub async fn resolve_db_and_schema(
    core: &DbmngCore,
    session_id: SessionId,
    database: Option<&str>,
    schema: Option<&str>,
) -> (String, String) {
    let info = core.session_info(session_id).await.ok();
    let db = database
        .map(str::to_string)
        .or_else(|| info.as_ref().and_then(|i| i.current_database.clone()))
        .unwrap_or_default();
    let ns = schema
        .map(str::to_string)
        .or_else(|| info.as_ref().and_then(|i| i.current_namespace.clone()))
        .unwrap_or_else(|| db.clone());
    (db, ns)
}
