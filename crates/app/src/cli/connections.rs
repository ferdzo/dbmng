use std::io;
use std::process::ExitCode;

use dbmng_core::DbmngCore;
use serde_json::Value;

use super::format::{print_table, OutputFormat};

pub fn run(args: &[String]) -> ExitCode {
    let mut format = OutputFormat::Table;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("Usage: dbmng connections [--format table|csv|json|jsonl]");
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
