use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use dbmng_core::{ExecutionEvent, ExecutionOptions};
use dbmng_database::{QueryEvent, QueryOptions};

use super::print_help;
use super::util::{next_arg, with_session_read_only};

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
                let Ok(v) = next_arg(args, i, "--connection") else {
                    return ExitCode::from(2);
                };
                connection = Some(v.to_string());
                i += 2;
            }
            "-d" | "--database" => {
                let Ok(v) = next_arg(args, i, "--database") else {
                    return ExitCode::from(2);
                };
                database = Some(v.to_string());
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
            positional if file_path.is_none() => {
                file_path = Some(PathBuf::from(positional));
                i += 1;
            }
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return ExitCode::from(2);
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

    with_session_read_only(
        &conn_target,
        database.as_deref(),
        read_only,
        move |core, session_id| async move {
            let opts = ExecutionOptions {
                query: QueryOptions::default(),
                read_only,
            };
            let mut stream = match core
                .execute_file(session_id, &path, opts, transactional)
                .await
            {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error: {e}");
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
                    ExecutionEvent::ScriptCompleted { duration_ms, .. }
                        if exit_code == ExitCode::SUCCESS =>
                    {
                        eprintln!(
                            "Executed {completed} statement(s) from {} · {duration_ms} ms",
                            path.display()
                        );
                    }
                    _ => {}
                }
            }

            ctrl_c_task.abort();
            exit_code
        },
    )
}
