use std::io;
use std::process::ExitCode;

use serde_json::Value;

use super::format::{OutputFormat, print_table};
use super::print_help;
use super::util::{next_arg, resolve_db_and_schema, with_session};

pub fn run(args: &[String]) -> ExitCode {
    let mut connection: Option<String> = None;
    let mut database: Option<String> = None;
    let mut schema: Option<String> = None;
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

    let db_arg = database.clone();
    with_session(
        &conn_target,
        db_arg.as_deref(),
        move |core, session_id| async move {
            let (db_name, ns_name) =
                resolve_db_and_schema(&core, session_id, database.as_deref(), schema.as_deref())
                    .await;

            let tables = match core.list_tables(session_id, &db_name, &ns_name, true).await {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            };

            match format {
                OutputFormat::Json | OutputFormat::Jsonl => {
                    let items: Vec<Value> = tables
                        .iter()
                        .map(|t| {
                            serde_json::json!({
                                "database": t.database,
                                "schema": t.namespace,
                                "name": t.name,
                                "kind": format!("{:?}", t.kind),
                                "estimated_rows": t.estimated_rows,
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
                    let _ = wtr.write_record(["schema", "name", "kind", "estimated_rows"]);
                    for t in &tables {
                        let _ = wtr.write_record([
                            t.namespace.as_str(),
                            t.name.as_str(),
                            &format!("{:?}", t.kind),
                            &t.estimated_rows.map(|r| r.to_string()).unwrap_or_default(),
                        ]);
                    }
                    let _ = wtr.flush();
                }
                OutputFormat::Table => {
                    let headers = ["schema", "name", "kind", "est_rows"]
                        .map(str::to_string)
                        .to_vec();
                    let rows: Vec<Vec<String>> = tables
                        .iter()
                        .map(|t| {
                            vec![
                                t.namespace.clone(),
                                t.name.clone(),
                                format!("{:?}", t.kind),
                                t.estimated_rows
                                    .map(|r| r.to_string())
                                    .unwrap_or_else(|| "—".to_string()),
                            ]
                        })
                        .collect();
                    print_table(&headers, &rows);
                    eprintln!("{} object(s) in {db_name}.{ns_name}", tables.len());
                }
            }
            ExitCode::SUCCESS
        },
    )
}
