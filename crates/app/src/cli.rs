use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use dbmng_core::{ConnectionRef, DbmngCore, ExecutionEvent};
use dbmng_database::{ColumnMeta, DbValue, QueryEvent, QueryOptions};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Table,
    Csv,
    Json,
    Jsonl,
}

impl OutputFormat {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "table" => Ok(Self::Table),
            "csv" => Ok(Self::Csv),
            "json" => Ok(Self::Json),
            "jsonl" | "ndjson" => Ok(Self::Jsonl),
            other => Err(format!(
                "Unknown format '{other}'. Expected one of: table, csv, json, jsonl"
            )),
        }
    }
}

/// Dispatch CLI subcommands headlessly without initializing GPUI.
/// Returns `Some(ExitCode)` if a CLI command/flag was handled, or `None` to launch desktop GUI.
pub fn try_run_cli(args: &[String]) -> Option<ExitCode> {
    if args.is_empty() {
        return None;
    }

    match args[0].as_str() {
        "-h" | "--help" | "help" => {
            print_help();
            Some(ExitCode::SUCCESS)
        }
        "-V" | "--version" | "version" => {
            println!("dbmng {}", env!("CARGO_PKG_VERSION"));
            Some(ExitCode::SUCCESS)
        }
        "connections" => Some(run_connections(&args[1..])),
        "query" => Some(run_query(&args[1..])),
        other => {
            eprintln!("error: unknown command '{other}'\n");
            print_help();
            Some(ExitCode::from(2))
        }
    }
}

fn print_help() {
    println!(
        "dbmng {} — native database IDE & CLI\n\n\
USAGE:\n  \
  dbmng                               Launch desktop application\n  \
  dbmng connections [--format ...]    List saved database connections\n  \
  dbmng query [OPTIONS] [SQL]         Execute SQL headlessly\n\n\
QUERY OPTIONS:\n  \
  -c, --connection <TARGET>   Saved connection name, UUID, or SQLite path (:memory:, ./app.db)\n  \
  -s, --sql <SQL>             SQL string to execute (or pass as positional arg / stdin)\n  \
  -d, --database <NAME>       Override target database for this session\n  \
  -f, --format <FMT>          Output format: table (default), csv, json, jsonl\n  \
  -n, --limit <N>             Maximum rows to stream per statement\n  \
  -h, --help                  Show this help",
        env!("CARGO_PKG_VERSION")
    );
}

fn run_connections(args: &[String]) -> ExitCode {
    let mut format = OutputFormat::Table;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("Usage: dbmng connections [--format table|json]");
                return ExitCode::SUCCESS;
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
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    let core = match DbmngCore::open_default() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: failed to open local store: {e}");
            return ExitCode::FAILURE;
        }
    };

    let connections = match core.list_connections() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: failed to list connections: {e}");
            return ExitCode::FAILURE;
        }
    };

    match format {
        OutputFormat::Json | OutputFormat::Jsonl => {
            let items: Vec<Value> = connections
                .iter()
                .map(|c| {
                    serde_json::json!({
                        "id": c.id,
                        "name": c.name,
                        "engine": c.engine,
                        "summary": c.summary(),
                        "read_only": c.read_only,
                    })
                })
                .collect();
            if format == OutputFormat::Jsonl {
                for item in items {
                    println!("{}", serde_json::to_string(&item).unwrap_or_default());
                }
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&items).unwrap_or_default()
                );
            }
        }
        OutputFormat::Csv => {
            let mut wtr = csv::Writer::from_writer(io::stdout());
            let _ = wtr.write_record(["name", "engine", "target", "id"]);
            for c in &connections {
                let _ = wtr.write_record([
                    c.name.as_str(),
                    c.engine.display_name(),
                    &c.summary(),
                    &c.id.to_string(),
                ]);
            }
            let _ = wtr.flush();
        }
        OutputFormat::Table => {
            if connections.is_empty() {
                eprintln!("No saved connections.");
                return ExitCode::SUCCESS;
            }
            let headers = vec![
                "name".to_string(),
                "engine".to_string(),
                "target".to_string(),
                "id".to_string(),
            ];
            let rows: Vec<Vec<String>> = connections
                .iter()
                .map(|c| {
                    vec![
                        c.name.clone(),
                        c.engine.display_name().to_string(),
                        c.summary(),
                        c.id.to_string(),
                    ]
                })
                .collect();
            print_table(&headers, &rows);
        }
    }

    ExitCode::SUCCESS
}

fn run_query(args: &[String]) -> ExitCode {
    let mut connection: Option<String> = None;
    let mut sql: Option<String> = None;
    let mut database: Option<String> = None;
    let mut format = OutputFormat::Table;
    let mut limit: Option<usize> = None;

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

        let opts = QueryOptions {
            max_rows: limit,
            ..QueryOptions::default()
        };

        let mut stream = match core.execute_sql(session_id, &sql_text, opts).await {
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

fn format_cli_value(val: &DbValue) -> String {
    if val.is_null() {
        "NULL".to_string()
    } else {
        val.to_display_string()
    }
}

fn format_csv_value(val: &DbValue) -> String {
    if val.is_null() {
        String::new()
    } else {
        val.to_display_string()
    }
}

fn db_value_to_json(val: &DbValue) -> Value {
    match val {
        DbValue::Null => Value::Null,
        DbValue::Bool(b) => Value::Bool(*b),
        DbValue::Int16(i) => Value::from(*i),
        DbValue::Int32(i) => Value::from(*i),
        DbValue::Int64(i) => Value::from(*i),
        DbValue::UInt64(u) => Value::from(*u),
        DbValue::Float32(f) => serde_json::Number::from_f64(*f as f64)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(f.to_string())),
        DbValue::Float64(f) => serde_json::Number::from_f64(*f)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(f.to_string())),
        DbValue::Json(v) => v.clone(),
        DbValue::Array(items) => Value::Array(items.iter().map(db_value_to_json).collect()),
        other => Value::String(other.to_display_string()),
    }
}

fn row_to_json(columns: &[ColumnMeta], row: &[DbValue]) -> Value {
    let mut map = Map::with_capacity(columns.len());
    for (idx, col) in columns.iter().enumerate() {
        let val = row.get(idx).map(db_value_to_json).unwrap_or(Value::Null);
        map.insert(col.name.clone(), val);
    }
    Value::Object(map)
}

fn print_table(headers: &[String], rows: &[Vec<String>]) {
    if headers.is_empty() {
        return;
    }
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(cell.chars().count().min(80));
            }
        }
    }

    let mut stdout = io::stdout().lock();
    let format_row = |cells: &[String]| -> String {
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let w = widths.get(i).copied().unwrap_or(0);
                let clipped = if c.chars().count() > 80 {
                    let s: String = c.chars().take(79).collect();
                    format!("{s}…")
                } else {
                    c.clone()
                };
                format!("{clipped:<w$}")
            })
            .collect::<Vec<_>>()
            .join(" | ")
    };

    let _ = writeln!(stdout, "{}", format_row(headers));
    let sep: String = widths
        .iter()
        .map(|w| "-".repeat(*w))
        .collect::<Vec<_>>()
        .join("-+-");
    let _ = writeln!(stdout, "{sep}");
    for row in rows {
        let _ = writeln!(stdout, "{}", format_row(row));
    }
}
