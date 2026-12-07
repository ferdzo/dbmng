use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use dbmng_core::{ConnectionRef, DbmngCore, ExecutionEvent, ExecutionOptions};
use dbmng_database::{QueryEvent, QueryOptions};

use super::print_help;

pub fn run(args: &[String]) -> ExitCode {
    let mut connection: Option<String> = None;
    let mut file_path: Option<PathBuf> = None;
    let mut database: Option<String> = None;
    let mut transactional = false;
    let mut read_only = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                return ExitCode::SUCCESS;
            }
            "-c" | "--connection" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --connection requires a value");
                    return ExitCode::from(2);
                };
                connection = Some(val.clone());
                i += 2;
            }
            "-d" | "--database" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --database requires a value");
                    return ExitCode::from(2);
                };
                database = Some(val.clone());
                i += 2;
            }
            "--transaction" | "--tx" => {
                transactional = true;
                i += 1;
            }
            "--read-only" => {
                read_only = true;
                i += 1;
            }
            other if other.starts_with('-') => {
                eprintln!("error: unknown option '{other}'");
                return ExitCode::from(2);
            }
            positional => {
                if file_path.is_none() {
                    file_path = Some(PathBuf::from(positional));
                    i += 1;
                } else {
                    eprintln!("error: unexpected argument '{positional}'");
                    return ExitCode::from(2);
                }
            }
        }
    }

    let Some(path) = file_path else {
        eprintln!("error: SQL file path is required (Usage: dbmng run <file.sql> -c <target>)");
        return ExitCode::from(2);
    };
    let Some(conn_target) = connection else {
        eprintln!("error: --connection (-c) is required");
        return ExitCode::from(2);
    };

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("dbmng-cli")
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: failed to initialize async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };

    rt.block_on(async move {
        let core = match DbmngCore::open_default() {
            Ok(c) => Arc::new(c),
            Err(e) => {
                eprintln!("error: failed to open local store: {e}");
                return ExitCode::FAILURE;
            }
        };

        let session_id = match core
            .open_session(ConnectionRef::parse(&conn_target), database.as_deref())
            .await
        {
            Ok(id) => id,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        };

        let opts = ExecutionOptions {
            query: QueryOptions::default(),
            read_only,
        };

        let mut stream = match core.execute_file(session_id, &path, opts, transactional).await {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: {e}");
                core.shutdown().await;
                return ExitCode::FAILURE;
            }
        };

        let exec_id = stream.execution_id;
        let core_ctrlc = Arc::clone(&core);
        let ctrl_c_task = tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                let _ = core_ctrlc.cancel(exec_id).await;
            }
        });

        let mut exit_code = ExitCode::SUCCESS;
        let mut completed = 0usize;

        while let Some(ev) = stream.events.recv().await {
            match ev {
                ExecutionEvent::Query(QueryEvent::Error(err)) => {
                    eprintln!("error (statement #{}): {err}", completed + 1);
                    exit_code = ExitCode::FAILURE;
                }
                ExecutionEvent::StatementFinished { success, .. } => {
                    if success {
                        completed += 1;
                    } else {
                        exit_code = ExitCode::FAILURE;
                    }
                }
                ExecutionEvent::ScriptCompleted { duration_ms, .. } => {
                    if exit_code == ExitCode::SUCCESS {
                        eprintln!(
                            "Executed {completed} statement(s) from {} · {duration_ms} ms",
                            path.display()
                        );
                    }
                }
                _ => {}
            }
        }

        ctrl_c_task.abort();
        let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;
        exit_code
    })
}
