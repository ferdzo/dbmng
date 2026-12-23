use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use dbmng_core::{ConnectionRef, DbmngCore};
use serde_json::Value;

use super::super::format::{OutputFormat, print_table};
use super::super::util::{next_arg, run_async};
use super::print_connections_help;

pub(super) fn run_list(args: &[String]) -> ExitCode {
    let mut format = OutputFormat::Table;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_connections_help();
                return ExitCode::SUCCESS;
            }
            "-f" | "--format" => {
                let Ok(val) = next_arg(args, i, "--format") else {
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
                        "environment": c.environment,
                        "group": c.group,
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
            let headers = ["name", "engine", "target", "id"]
                .map(str::to_string)
                .to_vec();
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

pub(super) fn run_show(args: &[String]) -> ExitCode {
    let mut target: Option<String> = None;
    let mut format = OutputFormat::Table;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_connections_help();
                return ExitCode::SUCCESS;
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
            positional if target.is_none() => {
                target = Some(positional.to_string());
                i += 1;
            }
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    let Some(target) = target else {
        eprintln!("error: connection name or UUID is required");
        return ExitCode::from(2);
    };

    let core = match DbmngCore::open_default() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: failed to open local store: {e}");
            return ExitCode::FAILURE;
        }
    };
    let cfg = match core.resolve_connection(ConnectionRef::parse(&target)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let has_password = core.resolve_credentials(&cfg).password.is_some();

    if matches!(format, OutputFormat::Json | OutputFormat::Jsonl) {
        let obj = serde_json::json!({
            "id": cfg.id,
            "name": cfg.name,
            "engine": cfg.engine,
            "host": cfg.host,
            "port": cfg.port,
            "username": cfg.username,
            "database": cfg.database,
            "tls_mode": cfg.tls.mode,
            "ca_cert_path": cfg.tls.ca_cert_path,
            "environment": cfg.environment,
            "group": cfg.group,
            "read_only": cfg.read_only,
            "has_password": has_password,
        });
        println!("{}", serde_json::to_string_pretty(&obj).unwrap_or_default());
    } else {
        let headers = ["field", "value"].map(str::to_string).to_vec();
        let rows = vec![
            vec!["id".into(), cfg.id.to_string()],
            vec!["name".into(), cfg.name],
            vec!["engine".into(), cfg.engine.display_name().to_string()],
            vec!["host".into(), cfg.host],
            vec!["port".into(), cfg.port.to_string()],
            vec!["username".into(), cfg.username],
            vec!["database".into(), cfg.database.unwrap_or_default()],
            vec!["environment".into(), cfg.environment.unwrap_or_default()],
            vec!["group".into(), cfg.group.unwrap_or_default()],
            vec!["tls".into(), cfg.tls.mode.display_name().to_string()],
            vec!["read_only".into(), cfg.read_only.to_string()],
            vec!["password_stored".into(), has_password.to_string()],
        ];
        print_table(&headers, &rows);
    }

    ExitCode::SUCCESS
}

pub(super) fn run_test(args: &[String]) -> ExitCode {
    let Some(target) = args.first().filter(|a| !a.starts_with('-')) else {
        eprintln!("error: connection name or UUID is required");
        return ExitCode::from(2);
    };

    let core = match DbmngCore::open_default() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: failed to open local store: {e}");
            return ExitCode::FAILURE;
        }
    };
    let cfg = match core.resolve_connection(ConnectionRef::parse(target)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let creds = core.resolve_credentials(&cfg);

    run_async(async move {
        match core.test_connection(&cfg, &creds).await {
            Ok((version, dbs)) => {
                println!("OK: {} ({version}) — {} database(s)", cfg.name, dbs.len());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: connection test failed for '{}': {e}", cfg.name);
                ExitCode::FAILURE
            }
        }
    })
}

pub(super) fn run_delete(args: &[String]) -> ExitCode {
    let mut target: Option<String> = None;
    let mut assume_yes = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                print_connections_help();
                return ExitCode::SUCCESS;
            }
            "-y" | "--yes" => assume_yes = true,
            other if other.starts_with('-') => {
                eprintln!("error: unknown option '{other}'");
                return ExitCode::from(2);
            }
            positional if target.is_none() => target = Some(positional.to_string()),
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    let Some(target) = target else {
        eprintln!("error: connection name or UUID is required");
        return ExitCode::from(2);
    };

    let core = match DbmngCore::open_default() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: failed to open local store: {e}");
            return ExitCode::FAILURE;
        }
    };
    let cfg = match core.resolve_connection(ConnectionRef::parse(&target)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    if !assume_yes {
        if !io::stdin().is_terminal() {
            eprintln!(
                "error: pass --yes to delete connection '{}' non-interactively",
                cfg.name
            );
            return ExitCode::from(2);
        }
        eprint!("Delete connection '{}' ({})? [y/N]: ", cfg.name, cfg.id);
        let _ = io::stderr().flush();
        let mut line = String::new();
        if io::stdin().read_line(&mut line).is_err() {
            return ExitCode::FAILURE;
        }
        if !matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            eprintln!("Cancelled.");
            return ExitCode::SUCCESS;
        }
    }

    if let Err(e) = core.delete_connection(cfg.id) {
        eprintln!("error: failed to delete connection: {e}");
        return ExitCode::FAILURE;
    }

    println!("Deleted connection '{}' ({})", cfg.name, cfg.id);
    ExitCode::SUCCESS
}
