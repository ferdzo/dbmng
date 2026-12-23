use std::process::ExitCode;

use super::format::{OutputFormat, print_table};
use super::print_help;
use super::util::{next_arg, resolve_db_and_schema, with_session};

pub fn run(args: &[String]) -> ExitCode {
    let mut connection: Option<String> = None;
    let mut table_arg: Option<String> = None;
    let mut database: Option<String> = None;
    let mut schema: Option<String> = None;
    let mut ddl_only = false;
    let mut format = OutputFormat::Table;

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
            "-s" | "--schema" => {
                let Ok(v) = next_arg(args, i, "--schema") else {
                    return ExitCode::from(2);
                };
                schema = Some(v.to_string());
                i += 2;
            }
            "--ddl" => {
                ddl_only = true;
                i += 1;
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
            other if other.starts_with('-') => {
                eprintln!("error: unknown option '{other}'");
                return ExitCode::from(2);
            }
            positional if table_arg.is_none() => {
                table_arg = Some(positional.to_string());
                i += 1;
            }
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    let Some(conn_target) = connection else {
        eprintln!("error: --connection (-c) is required");
        return ExitCode::from(2);
    };
    let Some(raw_table) = table_arg else {
        eprintln!("error: table name is required (Usage: dbmng describe -c <target> <table>)");
        return ExitCode::from(2);
    };

    let (parsed_schema, table_name) = match raw_table.split_once('.') {
        Some((s, t)) if schema.is_none() => (Some(s.to_string()), t.to_string()),
        _ => (schema.clone(), raw_table),
    };

    let db_arg = database.clone();
    with_session(
        &conn_target,
        db_arg.as_deref(),
        move |core, session_id| async move {
            let engine = core
                .session_handle(session_id)
                .map(|s| s.engine())
                .unwrap_or(dbmng_database::DatabaseEngine::Postgres);
            let (db_name, ns_name) = resolve_db_and_schema(
                &core,
                session_id,
                database.as_deref(),
                parsed_schema.as_deref(),
            )
            .await;

            let details = match core
                .table_details(session_id, &db_name, &ns_name, &table_name, true)
                .await
            {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            };

            if ddl_only {
                let ddl = details
                    .render_ddl(
                        engine,
                        (!ns_name.is_empty()).then_some(ns_name.as_str()),
                        &table_name,
                    )
                    .unwrap_or_else(|| "-- DDL unavailable".to_string());
                println!("{ddl}");
            } else {
                match format {
                    OutputFormat::Json => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&details).unwrap_or_default()
                        );
                    }
                    OutputFormat::Jsonl => {
                        use std::io::{self, BufWriter, Write};
                        let mut out = BufWriter::new(io::stdout().lock());
                        for col in &details.columns {
                            if serde_json::to_writer(&mut out, col).is_err()
                                || out.write_all(b"\n").is_err()
                            {
                                break;
                            }
                        }
                        let _ = out.flush();
                    }
                    OutputFormat::Csv => {
                        let mut wtr = csv::Writer::from_writer(std::io::stdout());
                        if wtr
                            .write_record(["column", "type", "nullable", "pk", "default"])
                            .is_ok()
                        {
                            for c in &details.columns {
                                if wtr
                                    .write_record([
                                        c.name.as_str(),
                                        c.data_type.as_str(),
                                        if c.nullable { "YES" } else { "NO" },
                                        if c.is_primary_key { "PK" } else { "" },
                                        c.default_value.as_deref().unwrap_or(""),
                                    ])
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        }
                        let _ = wtr.flush();
                    }
                    OutputFormat::Table => {
                        let headers = ["column", "type", "nullable", "pk", "default"]
                            .map(str::to_string)
                            .to_vec();
                        let rows: Vec<Vec<String>> = details
                            .columns
                            .iter()
                            .map(|c| {
                                vec![
                                    c.name.clone(),
                                    c.data_type.clone(),
                                    if c.nullable { "YES" } else { "NO" }.to_string(),
                                    if c.is_primary_key { "PK" } else { "" }.to_string(),
                                    c.default_value.clone().unwrap_or_default(),
                                ]
                            })
                            .collect();
                        print_table(&headers, &rows);
                        if !details.triggers.is_empty() {
                            println!("\nTriggers:");
                            let trig_headers = ["trigger", "timing", "events", "status"]
                                .map(str::to_string)
                                .to_vec();
                            let trig_rows: Vec<Vec<String>> = details
                                .triggers
                                .iter()
                                .map(|t| {
                                    vec![
                                        t.name.clone(),
                                        t.timing.clone().unwrap_or_default(),
                                        t.events.join(", "),
                                        if t.enabled { "ENABLED" } else { "DISABLED" }.to_string(),
                                    ]
                                })
                                .collect();
                            print_table(&trig_headers, &trig_rows);
                        }
                        eprintln!(
                            "{} column(s), {} index(es), {} foreign key(s), {} trigger(s)",
                            details.columns.len(),
                            details.indexes.len(),
                            details.foreign_keys.len(),
                            details.triggers.len()
                        );
                    }
                }
            }
            ExitCode::SUCCESS
        },
    )
}
