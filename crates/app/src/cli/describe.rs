use std::process::ExitCode;
use std::time::Duration;

use dbmng_core::{ConnectionRef, DbmngCore};

use super::format::{print_table, OutputFormat};
use super::print_help;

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
            "--ddl" => {
                ddl_only = true;
                i += 1;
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
            other if other.starts_with('-') => {
                eprintln!("error: unknown option '{other}'");
                return ExitCode::from(2);
            }
            positional => {
                if table_arg.is_none() {
                    table_arg = Some(positional.to_string());
                    i += 1;
                } else {
                    eprintln!("error: unexpected argument '{positional}'");
                    return ExitCode::from(2);
                }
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

    // Support `schema.table` shorthand in positional argument
    let (parsed_schema, table_name) = match raw_table.split_once('.') {
        Some((s, t)) if schema.is_none() => (Some(s.to_string()), t.to_string()),
        _ => (schema.clone(), raw_table),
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

        let engine = core
            .session_handle(session_id)
            .map(|s| s.engine())
            .unwrap_or(dbmng_database::DatabaseEngine::Postgres);
        let info = core.session_info(session_id).await.ok();
        let db_name = database
            .clone()
            .or_else(|| info.as_ref().and_then(|i| i.current_database.clone()))
            .unwrap_or_default();
        let ns_name = parsed_schema
            .or_else(|| info.as_ref().and_then(|i| i.current_namespace.clone()))
            .unwrap_or_else(|| db_name.clone());

        let details = match core
            .table_details(session_id, &db_name, &ns_name, &table_name, true)
            .await
        {
            Ok(d) => d,
            Err(e) => {
                eprintln!("error: {e}");
                let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;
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
        } else if matches!(format, OutputFormat::Json | OutputFormat::Jsonl) {
            println!(
                "{}",
                serde_json::to_string_pretty(&details).unwrap_or_default()
            );
        } else {
            let headers = vec![
                "column".to_string(),
                "type".to_string(),
                "nullable".to_string(),
                "pk".to_string(),
                "default".to_string(),
            ];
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
            eprintln!(
                "{} column(s), {} index(es), {} foreign key(s)",
                details.columns.len(),
                details.indexes.len(),
                details.foreign_keys.len()
            );
        }

        let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;
        ExitCode::SUCCESS
    })
}
