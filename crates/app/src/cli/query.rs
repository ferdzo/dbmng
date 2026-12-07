use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use dbmng_core::{ConnectionRef, DbmngCore, ExecutionEvent, ExecutionOptions};
use dbmng_database::{ColumnMeta, QueryEvent, QueryOptions};
use serde_json::Value;

use super::format::{format_cli_value, format_csv_value, print_table, row_to_json, OutputFormat};
use super::print_help;

pub fn run(args: &[String]) -> ExitCode {
    let mut connection: Option<String> = None;
    let mut sql: Option<String> = None;
    let mut database: Option<String> = None;
    let mut format = OutputFormat::Table;
    let mut limit: Option<usize> = None;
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
            "-s" | "--sql" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --sql requires a value");
                    return ExitCode::from(2);
                };
                sql = Some(val.clone());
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
            "-f" | "--format" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --format requires a value");
                    return ExitCode::from(2);
                };
                match OutputFormat::parse(val) {
                    Ok(f) => format = f,
                    Err(e) => {
                        eprintln!("error: {e}");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            "-n" | "--limit" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --limit requires a number");
                    return ExitCode::from(2);
                };
                match val.parse::<usize>() {
                    Ok(n) => limit = Some(n),
                    Err(_) => {
                        eprintln!("error: invalid --limit '{val}'");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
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
                if sql.is_none() {
                    sql = Some(positional.to_string());
                    i += 1;
                } else {
                    eprintln!("error: unexpected positional argument '{positional}'");
                    return ExitCode::from(2);
                }
            }
        }
    }

    let Some(conn_target) = connection else {
        eprintln!("error: --connection (-c) is required");
        return ExitCode::from(2);
    };

    let sql_text = match sql {
        Some(s) => s,
        None => {
            if io::stdin().is_terminal() {
                eprintln!("error: provide SQL via --sql, positional argument, or stdin");
                return ExitCode::from(2);
            }
            let mut buf = String::new();
            if let Err(e) = io::stdin().read_to_string(&mut buf) {
                eprintln!("error: failed to read SQL from stdin: {e}");
                return ExitCode::FAILURE;
            }
            buf
        }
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
            query: QueryOptions {
                max_rows: limit,
                ..QueryOptions::default()
            },
            read_only,
        };

        let mut stream = match core
            .execute_sql_with_options(session_id, &sql_text, opts)
            .await
        {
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
        let mut columns: Vec<ColumnMeta> = Vec::new();
        let mut table_rows: Vec<Vec<String>> = Vec::new();
        let mut json_rows: Vec<Value> = Vec::new();
        let mut csv_writer: Option<csv::Writer<io::Stdout>> = None;
        let mut stmt_has_columns = false;

        while let Some(ev) = stream.events.recv().await {
            match ev {
                ExecutionEvent::StatementStarted { .. } => {
                    columns.clear();
                    table_rows.clear();
                    json_rows.clear();
                    csv_writer = None;
                    stmt_has_columns = false;
                }
                ExecutionEvent::Query(QueryEvent::Columns(cols)) => {
                    stmt_has_columns = !cols.is_empty();
                    columns = cols;
                    if format == OutputFormat::Csv && stmt_has_columns {
                        let mut wtr = csv::Writer::from_writer(io::stdout());
                        let header: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
                        let _ = wtr.write_record(&header);
                        csv_writer = Some(wtr);
                    }
                }
                ExecutionEvent::Query(QueryEvent::RowsBatch(batch)) => match format {
                    OutputFormat::Table => {
                        for row in batch {
                            table_rows.push(row.iter().map(format_cli_value).collect());
                        }
                    }
                    OutputFormat::Csv => {
                        if let Some(wtr) = csv_writer.as_mut() {
                            for row in batch {
                                let cells: Vec<String> =
                                    row.iter().map(format_csv_value).collect();
                                if wtr.write_record(&cells).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    OutputFormat::Jsonl => {
                        let mut stdout = io::stdout().lock();
                        for row in batch {
                            let obj = row_to_json(&columns, &row);
                            if writeln!(
                                stdout,
                                "{}",
                                serde_json::to_string(&obj).unwrap_or_default()
                            )
                            .is_err()
                            {
                                break;
                            }
                        }
                    }
                    OutputFormat::Json => {
                        for row in batch {
                            json_rows.push(row_to_json(&columns, &row));
                        }
                    }
                },
                ExecutionEvent::Query(QueryEvent::Error(err)) => {
                    eprintln!("error: {err}");
                    exit_code = ExitCode::FAILURE;
                }
                ExecutionEvent::Query(QueryEvent::Complete { .. }) => {}
                ExecutionEvent::StatementFinished {
                    duration_ms,
                    rows,
                    rows_affected,
                    success,
                    ..
                } => {
                    if success {
                        match format {
                            OutputFormat::Table if stmt_has_columns => {
                                let headers: Vec<String> =
                                    columns.iter().map(|c| c.name.clone()).collect();
                                print_table(&headers, &table_rows);
                            }
                            OutputFormat::Csv => {
                                if let Some(mut wtr) = csv_writer.take() {
                                    let _ = wtr.flush();
                                }
                            }
                            OutputFormat::Json if stmt_has_columns => {
                                println!(
                                    "{}",
                                    serde_json::to_string_pretty(&json_rows).unwrap_or_default()
                                );
                            }
                            _ => {}
                        }
                        if stmt_has_columns {
                            eprintln!("{rows} rows · {duration_ms} ms");
                        } else if let Some(aff) = rows_affected {
                            eprintln!("{aff} rows affected · {duration_ms} ms");
                        } else {
                            eprintln!("OK · {duration_ms} ms");
                        }
                    } else {
                        exit_code = ExitCode::FAILURE;
                    }
                }
                ExecutionEvent::ScriptCompleted { .. } => {}
            }
        }

        ctrl_c_task.abort();
        let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;
        exit_code
    })
}
