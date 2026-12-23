use std::io::{self, BufWriter, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::sync::Arc;

use dbmng_core::{ExecutionEvent, ExecutionOptions};
use dbmng_database::{ColumnMeta, QueryEvent, QueryOptions};

use super::format::{
    OutputFormat, format_cli_value, format_csv_header, format_csv_value, print_table, row_to_json,
};
use super::print_help;
use super::util::{next_arg, with_session_read_only};

const MAX_TABLE_ROWS: usize = 100_000;

pub fn run(args: &[String]) -> ExitCode {
    let mut connection: Option<String> = None;
    let mut sql: Option<String> = None;
    let mut database: Option<String> = None;
    let mut format = OutputFormat::Table;
    let mut limit: Option<usize> = None;
    let mut read_only = false;
    let mut safe_mode = false;
    let mut assume_yes = false;
    let mut vars: std::collections::HashMap<String, String> = std::collections::HashMap::new();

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
            "-s" | "--sql" => {
                let Ok(v) = next_arg(args, i, "--sql") else {
                    return ExitCode::from(2);
                };
                sql = Some(v.to_string());
                i += 2;
            }
            "-d" | "--database" => {
                let Ok(v) = next_arg(args, i, "--database") else {
                    return ExitCode::from(2);
                };
                database = Some(v.to_string());
                i += 2;
            }
            "-f" | "--format" => {
                let Ok(v) = next_arg(args, i, "--format") else {
                    return ExitCode::from(2);
                };
                match OutputFormat::parse(v) {
                    Ok(f) => format = f,
                    Err(e) => {
                        eprintln!("error: {e}");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            "-n" | "--limit" => {
                let Ok(v) = next_arg(args, i, "--limit") else {
                    return ExitCode::from(2);
                };
                match v.parse::<usize>() {
                    Ok(n) => limit = Some(n),
                    Err(_) => {
                        eprintln!("error: invalid --limit '{v}'");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            "--read-only" => {
                read_only = true;
                i += 1;
            }
            "--safe" => {
                safe_mode = true;
                i += 1;
            }
            "-y" | "--yes" => {
                assume_yes = true;
                i += 1;
            }
            "--var" => {
                let Ok(v) = next_arg(args, i, "--var") else {
                    return ExitCode::from(2);
                };
                match v.split_once('=') {
                    Some((k, val)) if !k.trim().is_empty() => {
                        vars.insert(k.trim().to_string(), val.to_string());
                    }
                    _ => {
                        eprintln!("error: --var expects KEY=VALUE (got '{v}')");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            other if other.starts_with('-') => {
                eprintln!("error: unknown option '{other}'");
                return ExitCode::from(2);
            }
            positional if sql.is_none() => {
                sql = Some(positional.to_string());
                i += 1;
            }
            other => {
                eprintln!("error: unexpected positional argument '{other}'");
                return ExitCode::from(2);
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

    with_session_read_only(
        &conn_target,
        database.as_deref(),
        read_only,
        move |core, session_id| async move {
            let engine = core
                .session_handle(session_id)
                .map(|s| s.engine())
                .unwrap_or(dbmng_database::DatabaseEngine::Postgres);

            let sql_text = match dbmng_sql_engine::substitute_variables(&sql_text, &vars, engine) {
                Ok(rendered) => rendered,
                Err(missing) => {
                    eprintln!(
                        "error: missing value(s) for SQL variable(s): {} (pass --var name=value)",
                        missing.join(", ")
                    );
                    return ExitCode::from(2);
                }
            };

            if safe_mode && !assume_yes {
                let stmts: Vec<String> = dbmng_sql_engine::split_statements(&sql_text, engine)
                    .into_iter()
                    .map(|s| s.sql)
                    .collect();
                let warnings = dbmng_sql_engine::detect_destructive_statements(&stmts, engine);
                if !warnings.is_empty() {
                    eprintln!(
                        "error: blocked destructive statement(s) in --safe mode (re-run with --yes to confirm):"
                    );
                    for w in &warnings {
                        eprintln!("  - {}: {}", w.summary, w.preview);
                    }
                    return ExitCode::from(2);
                }
            }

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
            let mut csv_writer: Option<csv::Writer<io::Stdout>> = None;
            let mut stmt_has_columns = false;
            let mut json_started = false;
            let mut json_has_row = false;
            let mut broken_pipe = false;
            let mut table_truncated = false;

            'events: while let Some(ev) = stream.events.recv().await {
                match ev {
                    ExecutionEvent::StatementStarted { .. } => {
                        columns.clear();
                        table_rows.clear();
                        csv_writer = None;
                        stmt_has_columns = false;
                        json_started = false;
                        json_has_row = false;
                        table_truncated = false;
                    }
                    ExecutionEvent::Query(QueryEvent::Columns(cols)) => {
                        stmt_has_columns = !cols.is_empty();
                        columns = cols;
                        if format == OutputFormat::Csv && stmt_has_columns {
                            let mut wtr = csv::Writer::from_writer(io::stdout());
                            let header: Vec<String> =
                                columns.iter().map(|c| format_csv_header(&c.name)).collect();
                            if wtr.write_record(&header).is_err() || wtr.flush().is_err() {
                                broken_pipe = true;
                                break 'events;
                            }
                            csv_writer = Some(wtr);
                        } else if format == OutputFormat::Json && stmt_has_columns {
                            let mut out = io::stdout().lock();
                            if out.write_all(b"[").is_err() || out.flush().is_err() {
                                broken_pipe = true;
                                break 'events;
                            }
                            json_started = true;
                            json_has_row = false;
                        }
                    }
                    ExecutionEvent::Query(QueryEvent::RowsBatch(batch)) => match format {
                        OutputFormat::Table => {
                            for row in batch {
                                if table_rows.len() >= MAX_TABLE_ROWS {
                                    table_truncated = true;
                                    break 'events;
                                }
                                table_rows.push(row.iter().map(format_cli_value).collect());
                            }
                        }
                        OutputFormat::Csv => {
                            if let Some(wtr) = csv_writer.as_mut() {
                                for row in batch {
                                    let cells: Vec<String> =
                                        row.iter().map(format_csv_value).collect();
                                    if wtr.write_record(&cells).is_err() {
                                        broken_pipe = true;
                                        break 'events;
                                    }
                                }
                                if wtr.flush().is_err() {
                                    broken_pipe = true;
                                    break 'events;
                                }
                            }
                        }
                        OutputFormat::Jsonl => {
                            let mut out = BufWriter::new(io::stdout().lock());
                            for row in batch {
                                let obj = row_to_json(&columns, &row);
                                if serde_json::to_writer(&mut out, &obj).is_err()
                                    || out.write_all(b"\n").is_err()
                                {
                                    broken_pipe = true;
                                    break 'events;
                                }
                            }
                            if out.flush().is_err() {
                                broken_pipe = true;
                                break 'events;
                            }
                        }
                        OutputFormat::Json => {
                            if json_started {
                                let mut out = BufWriter::new(io::stdout().lock());
                                for row in batch {
                                    let obj = row_to_json(&columns, &row);
                                    let sep = if json_has_row {
                                        b",\n  ".as_slice()
                                    } else {
                                        b"\n  ".as_slice()
                                    };
                                    if out.write_all(sep).is_err()
                                        || serde_json::to_writer(&mut out, &obj).is_err()
                                    {
                                        broken_pipe = true;
                                        break 'events;
                                    }
                                    json_has_row = true;
                                }
                                if out.flush().is_err() {
                                    broken_pipe = true;
                                    break 'events;
                                }
                            }
                        }
                    },
                    ExecutionEvent::Query(QueryEvent::Error(err)) => {
                        eprintln!("error: {err}");
                        exit_code = ExitCode::FAILURE;
                    }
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
                                    if let Some(mut wtr) = csv_writer.take()
                                        && wtr.flush().is_err()
                                    {
                                        broken_pipe = true;
                                        break 'events;
                                    }
                                }
                                OutputFormat::Json if json_started => {
                                    let mut out = io::stdout().lock();
                                    let trailer = if json_has_row { "\n]\n" } else { "]\n" };
                                    if out.write_all(trailer.as_bytes()).is_err()
                                        || out.flush().is_err()
                                    {
                                        broken_pipe = true;
                                        break 'events;
                                    }
                                    json_started = false;
                                    json_has_row = false;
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
                    _ => {}
                }
            }

            // Drop stream early to trigger ExecutionStream::Drop cancellation and
            // cancel server-side execution cleanly on broken pipe or table cap.
            if broken_pipe || table_truncated {
                drop(stream);
                let _ = core.cancel(exec_id).await;
            }
            if table_truncated && stmt_has_columns {
                let headers: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
                print_table(&headers, &table_rows);
                eprintln!(
                    "warning: table output capped at {MAX_TABLE_ROWS} rows; use --limit or -f csv / -f jsonl to stream all rows"
                );
            }

            ctrl_c_task.abort();
            exit_code
        },
    )
}
