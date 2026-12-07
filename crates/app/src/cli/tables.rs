use std::io;
use std::process::ExitCode;
use std::time::Duration;

use dbmng_core::{ConnectionRef, DbmngCore};
use serde_json::Value;

use super::format::{print_table, OutputFormat};
use super::print_help;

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
            "-s" | "--schema" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --schema requires a value");
                    return ExitCode::from(2);
                };
                schema = Some(val.clone());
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
            Ok(c) => c,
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

        let info = core.session_info(session_id).await.ok();
        let db_name = database
            .clone()
            .or_else(|| info.as_ref().and_then(|i| i.current_database.clone()))
            .unwrap_or_default();
        let ns_name = schema
            .clone()
            .or_else(|| info.as_ref().and_then(|i| i.current_namespace.clone()))
            .unwrap_or_else(|| db_name.clone());

        let tables = match core.list_tables(session_id, &db_name, &ns_name, true).await {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: {e}");
                let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;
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
                let headers = vec![
                    "schema".to_string(),
                    "name".to_string(),
                    "kind".to_string(),
                    "est_rows".to_string(),
                ];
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
                eprintln!("{} object(s)", tables.len());
            }
        }

        let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;
        ExitCode::SUCCESS
    })
}
