use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;

use dbmng_core::{ConnectionRef, DbmngCore};
use dbmng_database::{ConnectionConfig, ConnectionCredentials, DatabaseEngine, TlsMode};
use serde_json::Value;

use super::format::{print_table, OutputFormat};
use super::util::{next_arg, run_async};

pub fn run(args: &[String]) -> ExitCode {
    if args.is_empty() {
        return run_list(&[]);
    }

    match args[0].as_str() {
        "-h" | "--help" | "help" => {
            print_connections_help();
            ExitCode::SUCCESS
        }
        "list" | "ls" => run_list(&args[1..]),
        "add" | "create" => run_add(&args[1..]),
        "edit" | "update" => run_edit(&args[1..]),
        "show" | "get" => run_show(&args[1..]),
        "test" => run_test(&args[1..]),
        "delete" | "rm" | "remove" => run_delete(&args[1..]),
        "export" => run_export(&args[1..]),
        "import" => run_import(&args[1..]),
        other if other.starts_with('-') => run_list(args),
        other => {
            eprintln!("error: unknown connections subcommand '{other}'\n");
            print_connections_help();
            ExitCode::from(2)
        }
    }
}

fn print_connections_help() {
    println!(
        "dbmng connections — manage saved database connections\n\n\
USAGE:\n  \
  dbmng connections [list] [-f table|csv|json|jsonl]\n  \
  dbmng connections add [OPTIONS]\n  \
  dbmng connections edit <TARGET> [OPTIONS]\n  \
  dbmng connections show <TARGET> [-f table|json]\n  \
  dbmng connections test <TARGET>\n  \
  dbmng connections delete <TARGET> [--yes]\n  \
  dbmng connections export [--output <FILE>]\n  \
  dbmng connections import <FILE> [--overwrite]\n\n\
ADD / EDIT OPTIONS:\n  \
  --name <NAME>               Connection profile name\n  \
  --engine <ENGINE>           postgres, mysql, mariadb, sqlite, cockroachdb, tidb, clickhouse, mssql, redis, valkey, mongodb, oracle\n  \
  --url <URI>                 Parse engine, host, port, user, password, database from URI (add)\n  \
  --host <HOST>               Server host (default: 127.0.0.1)\n  \
  --port <PORT>               Server port (default: engine default)\n  \
  --user <USER>               Username\n  \
  --database <DB>             Database name or SQLite file path\n  \
  --tls <MODE>                disable, prefer, require, verify-ca, verify-full\n  \
  --ca-cert <PATH>            Custom CA certificate PEM path\n  \
  --read-only                 Mark connection read-only\n  \
  --read-write                Mark connection read-write (edit)\n  \
  --env <ENV>                 Environment tag (dev, staging, prod, etc.)\n  \
  --group <GROUP>             Optional sidebar folder / group name\n  \
  --password <PWD>            Password (stored in OS keyring)\n  \
  --password-stdin            Read password from stdin (recommended for scripts)\n  \
  --clear-password            Remove stored password from OS keyring (edit)\n  \
  --test                      Test connectivity before saving (add)"
    );
}

fn run_list(args: &[String]) -> ExitCode {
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

fn run_add(args: &[String]) -> ExitCode {
    let mut name: Option<String> = None;
    let mut engine: Option<DatabaseEngine> = None;
    let mut url: Option<String> = None;
    let mut host: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut user: Option<String> = None;
    let mut database: Option<String> = None;
    let mut tls: Option<TlsMode> = None;
    let mut ca_cert: Option<String> = None;
    let mut environment: Option<String> = None;
    let mut group: Option<String> = None;
    let mut read_only = false;
    let mut password: Option<String> = None;
    let mut password_stdin = false;
    let mut test_first = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_connections_help();
                return ExitCode::SUCCESS;
            }
            "--name" => {
                let Ok(v) = next_arg(args, i, "--name") else {
                    return ExitCode::from(2);
                };
                name = Some(v.to_string());
                i += 2;
            }
            "--engine" => {
                let Ok(v) = next_arg(args, i, "--engine") else {
                    return ExitCode::from(2);
                };
                match parse_engine(v) {
                    Ok(e) => engine = Some(e),
                    Err(e) => {
                        eprintln!("error: {e}");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            "--url" => {
                let Ok(v) = next_arg(args, i, "--url") else {
                    return ExitCode::from(2);
                };
                url = Some(v.to_string());
                i += 2;
            }
            "--host" => {
                let Ok(v) = next_arg(args, i, "--host") else {
                    return ExitCode::from(2);
                };
                host = Some(v.to_string());
                i += 2;
            }
            "--port" => {
                let Ok(v) = next_arg(args, i, "--port") else {
                    return ExitCode::from(2);
                };
                match v.parse::<u16>() {
                    Ok(p) => port = Some(p),
                    Err(_) => {
                        eprintln!("error: invalid --port '{v}'");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            "--user" | "--username" => {
                let Ok(v) = next_arg(args, i, "--user") else {
                    return ExitCode::from(2);
                };
                user = Some(v.to_string());
                i += 2;
            }
            "-d" | "--database" => {
                let Ok(v) = next_arg(args, i, "--database") else {
                    return ExitCode::from(2);
                };
                database = Some(v.to_string());
                i += 2;
            }
            "--tls" => {
                let Ok(v) = next_arg(args, i, "--tls") else {
                    return ExitCode::from(2);
                };
                match parse_tls_mode(v) {
                    Ok(m) => tls = Some(m),
                    Err(e) => {
                        eprintln!("error: {e}");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            "--ca-cert" => {
                let Ok(v) = next_arg(args, i, "--ca-cert") else {
                    return ExitCode::from(2);
                };
                ca_cert = Some(v.to_string());
                i += 2;
            }
            "--read-only" => {
                read_only = true;
                i += 1;
            }
            "--env" | "--environment" => {
                let Ok(v) = next_arg(args, i, "--env") else {
                    return ExitCode::from(2);
                };
                environment = Some(v.to_string());
                i += 2;
            }
            "--group" => {
                let Ok(v) = next_arg(args, i, "--group") else {
                    return ExitCode::from(2);
                };
                group = Some(v.to_string());
                i += 2;
            }
            "--password" => {
                let Ok(v) = next_arg(args, i, "--password") else {
                    return ExitCode::from(2);
                };
                password = Some(v.to_string());
                i += 2;
            }
            "--password-stdin" => {
                password_stdin = true;
                i += 1;
            }
            "--test" => {
                test_first = true;
                i += 1;
            }
            other => {
                eprintln!("error: unknown option '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    if password_stdin {
        match read_password_stdin() {
            Ok(p) => password = Some(p),
            Err(e) => {
                eprintln!("error: failed to read password from stdin: {e}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut cfg = if let Some(uri) = url.as_deref() {
        match parse_connection_url(uri, &mut password) {
            Ok(parsed) => parsed,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        }
    } else {
        let Some(eng) = engine else {
            eprintln!("error: --engine or --url is required");
            return ExitCode::from(2);
        };
        let default_host = if eng.is_file_based() { "" } else { "127.0.0.1" };
        ConnectionConfig::new(
            name.clone().unwrap_or_else(|| eng.display_name().to_string()),
            eng,
            default_host,
            eng.default_port(),
            "",
            None,
        )
    };

    if let Some(n) = name {
        cfg.name = n;
    }
    if let Some(e) = engine {
        cfg.engine = e;
    }
    if let Some(h) = host {
        cfg.host = h;
    }
    if let Some(p) = port {
        cfg.port = p;
    }
    if let Some(u) = user {
        cfg.username = u;
    }
    if let Some(db) = database {
        cfg.database = Some(db);
    }
    if let Some(mode) = tls {
        cfg.tls.mode = mode;
    }
    if let Some(ca) = ca_cert {
        cfg.tls.ca_cert_path = Some(ca);
    }
    cfg.read_only = read_only;
    if let Some(env) = environment {
        cfg.environment = (!env.trim().is_empty()).then(|| env.trim().to_string());
    }
    if let Some(grp) = group {
        cfg.group = (!grp.trim().is_empty()).then(|| grp.trim().to_string());
    }

    if cfg.name.trim().is_empty() {
        eprintln!("error: connection name cannot be empty");
        return ExitCode::from(2);
    }

    let core = match DbmngCore::open_default() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: failed to open local store: {e}");
            return ExitCode::FAILURE;
        }
    };

    if test_first {
        let creds = ConnectionCredentials {
            password: password.clone(),
            ssh_secret: None,
        };
        let cfg_test = cfg.clone();
        let pwd_owned = password.clone();
        return run_async(async move {
            match core.test_connection(&cfg_test, &creds).await {
                Ok((ver, _)) => eprintln!("Connection test OK: {ver}"),
                Err(e) => {
                    eprintln!("error: connection test failed: {e}");
                    return ExitCode::FAILURE;
                }
            }
            if let Err(e) = core.save_connection(&cfg, pwd_owned.as_deref()) {
                eprintln!("error: failed to save connection: {e}");
                return ExitCode::FAILURE;
            }
            println!("Saved connection '{}' ({})", cfg.name, cfg.id);
            ExitCode::SUCCESS
        });
    } else if let Err(e) = core.save_connection(&cfg, password.as_deref()) {
        eprintln!("error: failed to save connection: {e}");
        return ExitCode::FAILURE;
    }

    println!("Saved connection '{}' ({})", cfg.name, cfg.id);
    ExitCode::SUCCESS
}

fn run_edit(args: &[String]) -> ExitCode {
    let mut target: Option<String> = None;
    let mut new_name: Option<String> = None;
    let mut host: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut user: Option<String> = None;
    let mut database: Option<String> = None;
    let mut tls: Option<TlsMode> = None;
    let mut ca_cert: Option<String> = None;
    let mut environment: Option<String> = None;
    let mut group: Option<String> = None;
    let mut read_only: Option<bool> = None;
    let mut password: Option<String> = None;
    let mut password_stdin = false;
    let mut clear_password = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_connections_help();
                return ExitCode::SUCCESS;
            }
            "--name" => {
                let Ok(v) = next_arg(args, i, "--name") else {
                    return ExitCode::from(2);
                };
                new_name = Some(v.to_string());
                i += 2;
            }
            "--host" => {
                let Ok(v) = next_arg(args, i, "--host") else {
                    return ExitCode::from(2);
                };
                host = Some(v.to_string());
                i += 2;
            }
            "--port" => {
                let Ok(v) = next_arg(args, i, "--port") else {
                    return ExitCode::from(2);
                };
                match v.parse::<u16>() {
                    Ok(p) => port = Some(p),
                    Err(_) => {
                        eprintln!("error: invalid --port '{v}'");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            "--user" | "--username" => {
                let Ok(v) = next_arg(args, i, "--user") else {
                    return ExitCode::from(2);
                };
                user = Some(v.to_string());
                i += 2;
            }
            "-d" | "--database" => {
                let Ok(v) = next_arg(args, i, "--database") else {
                    return ExitCode::from(2);
                };
                database = Some(v.to_string());
                i += 2;
            }
            "--tls" => {
                let Ok(v) = next_arg(args, i, "--tls") else {
                    return ExitCode::from(2);
                };
                match parse_tls_mode(v) {
                    Ok(m) => tls = Some(m),
                    Err(e) => {
                        eprintln!("error: {e}");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            "--ca-cert" => {
                let Ok(v) = next_arg(args, i, "--ca-cert") else {
                    return ExitCode::from(2);
                };
                ca_cert = Some(v.to_string());
                i += 2;
            }
            "--read-only" => {
                read_only = Some(true);
                i += 1;
            }
            "--read-write" => {
                read_only = Some(false);
                i += 1;
            }
            "--env" | "--environment" => {
                let Ok(v) = next_arg(args, i, "--env") else {
                    return ExitCode::from(2);
                };
                environment = Some(v.to_string());
                i += 2;
            }
            "--group" => {
                let Ok(v) = next_arg(args, i, "--group") else {
                    return ExitCode::from(2);
                };
                group = Some(v.to_string());
                i += 2;
            }
            "--password" => {
                let Ok(v) = next_arg(args, i, "--password") else {
                    return ExitCode::from(2);
                };
                password = Some(v.to_string());
                i += 2;
            }
            "--password-stdin" => {
                password_stdin = true;
                i += 1;
            }
            "--clear-password" => {
                clear_password = true;
                i += 1;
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

    if password_stdin {
        match read_password_stdin() {
            Ok(p) => password = Some(p),
            Err(e) => {
                eprintln!("error: failed to read password from stdin: {e}");
                return ExitCode::FAILURE;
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
    let mut cfg = match core.resolve_connection(ConnectionRef::parse(&target)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    if let Some(n) = new_name {
        cfg.name = n;
    }
    if let Some(h) = host {
        cfg.host = h;
    }
    if let Some(p) = port {
        cfg.port = p;
    }
    if let Some(u) = user {
        cfg.username = u;
    }
    if let Some(db) = database {
        cfg.database = if db.is_empty() { None } else { Some(db) };
    }
    if let Some(mode) = tls {
        cfg.tls.mode = mode;
    }
    if let Some(ca) = ca_cert {
        cfg.tls.ca_cert_path = if ca.is_empty() { None } else { Some(ca) };
    }
    if let Some(ro) = read_only {
        cfg.read_only = ro;
    }
    if let Some(env) = environment {
        cfg.environment = (!env.trim().is_empty()).then(|| env.trim().to_string());
    }
    if let Some(grp) = group {
        cfg.group = (!grp.trim().is_empty()).then(|| grp.trim().to_string());
    }

    if clear_password {
        let _ = core.credentials().delete_password(&cfg.credential_key());
    }
    if let Err(e) = core.save_connection(&cfg, password.as_deref()) {
        eprintln!("error: failed to update connection: {e}");
        return ExitCode::FAILURE;
    }

    println!("Updated connection '{}' ({})", cfg.name, cfg.id);
    ExitCode::SUCCESS
}

fn run_show(args: &[String]) -> ExitCode {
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

fn run_test(args: &[String]) -> ExitCode {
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

fn run_delete(args: &[String]) -> ExitCode {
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
            eprintln!("error: pass --yes to delete connection '{}' non-interactively", cfg.name);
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

fn run_export(args: &[String]) -> ExitCode {
    let mut output: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_connections_help();
                return ExitCode::SUCCESS;
            }
            "-o" | "--output" => {
                let Ok(v) = next_arg(args, i, "--output") else {
                    return ExitCode::from(2);
                };
                output = Some(v.to_string());
                i += 2;
            }
            other => {
                eprintln!("error: unknown option '{other}'");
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
    let json = match core.export_connections_json() {
        Ok(j) => j,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    if let Some(path) = output {
        if let Err(e) = std::fs::write(&path, format!("{json}\n")) {
            eprintln!("error: failed to write '{path}': {e}");
            return ExitCode::FAILURE;
        }
        eprintln!("Exported connections (secret-free) to {path}");
    } else {
        println!("{json}");
    }
    ExitCode::SUCCESS
}

fn run_import(args: &[String]) -> ExitCode {
    let mut file_path: Option<String> = None;
    let mut overwrite = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                print_connections_help();
                return ExitCode::SUCCESS;
            }
            "--overwrite" => overwrite = true,
            other if other.starts_with('-') => {
                eprintln!("error: unknown option '{other}'");
                return ExitCode::from(2);
            }
            positional if file_path.is_none() => file_path = Some(positional.to_string()),
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    let Some(path) = file_path else {
        eprintln!("error: import JSON file path is required");
        return ExitCode::from(2);
    };
    let json = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: failed to read '{path}': {e}");
            return ExitCode::FAILURE;
        }
    };

    let core = match DbmngCore::open_default() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: failed to open local store: {e}");
            return ExitCode::FAILURE;
        }
    };
    match core.import_connections_json(&json, overwrite) {
        Ok(count) => {
            println!("Imported {count} connection profile(s) from {path}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn read_password_stdin() -> io::Result<String> {
    let mut buf = String::new();
    io::stdin().read_to_string(&mut buf)?;
    Ok(buf.trim_end_matches(['\r', '\n']).to_string())
}

pub(crate) fn parse_engine(raw: &str) -> Result<DatabaseEngine, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" | "pg" => Ok(DatabaseEngine::Postgres),
        "mysql" => Ok(DatabaseEngine::MySql),
        "mariadb" => Ok(DatabaseEngine::MariaDb),
        "sqlite" | "sqlite3" => Ok(DatabaseEngine::Sqlite),
        "cockroach" | "cockroachdb" | "crdb" => Ok(DatabaseEngine::CockroachDb),
        "tidb" => Ok(DatabaseEngine::TiDb),
        "clickhouse" | "ch" => Ok(DatabaseEngine::ClickHouse),
        "mssql" | "sqlserver" | "sql-server" => Ok(DatabaseEngine::Mssql),
        "redis" => Ok(DatabaseEngine::Redis),
        "valkey" => Ok(DatabaseEngine::Valkey),
        "mongo" | "mongodb" => Ok(DatabaseEngine::MongoDb),
        "oracle" | "oracledb" => Ok(DatabaseEngine::Oracle),
        "scylla" | "scylladb" => Ok(DatabaseEngine::ScyllaDb),
        "cassandra" | "cql" | "apache-cassandra" => Ok(DatabaseEngine::Cassandra),
        other => Err(format!("unsupported engine '{other}'")),
    }
}

pub(crate) fn parse_tls_mode(raw: &str) -> Result<TlsMode, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "disable" | "none" | "off" => Ok(TlsMode::Disable),
        "prefer" => Ok(TlsMode::Prefer),
        "require" => Ok(TlsMode::Require),
        "verify-ca" | "verify_ca" => Ok(TlsMode::VerifyCa),
        "verify-full" | "verify_full" => Ok(TlsMode::VerifyFull),
        other => Err(format!("unsupported TLS mode '{other}'")),
    }
}

pub(crate) fn parse_connection_url(
    raw: &str,
    password_out: &mut Option<String>,
) -> Result<ConnectionConfig, String> {
    let (scheme, rest) = raw
        .trim()
        .split_once("://")
        .ok_or_else(|| format!("invalid connection URL '{raw}' (expected scheme://...)"))?;

    let engine = match scheme.to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" => DatabaseEngine::Postgres,
        "mysql" => DatabaseEngine::MySql,
        "mariadb" => DatabaseEngine::MariaDb,
        "sqlite" => DatabaseEngine::Sqlite,
        "cockroachdb" => DatabaseEngine::CockroachDb,
        "tidb" => DatabaseEngine::TiDb,
        "clickhouse" | "http" | "https" => DatabaseEngine::ClickHouse,
        "mssql" | "sqlserver" => DatabaseEngine::Mssql,
        "redis" | "rediss" => DatabaseEngine::Redis,
        "valkey" | "valkeys" => DatabaseEngine::Valkey,
        "mongodb" | "mongodb+srv" => DatabaseEngine::MongoDb,
        "oracle" => DatabaseEngine::Oracle,
        "scylla" | "scylladb" => DatabaseEngine::ScyllaDb,
        "cassandra" | "cql" => DatabaseEngine::Cassandra,
        other => return Err(format!("unsupported URL scheme '{other}'")),
    };

    if engine == DatabaseEngine::Sqlite {
        return Ok(ConnectionConfig::new(
            "SQLite",
            engine,
            "",
            0,
            "",
            Some(rest.to_string()),
        ));
    }

    let (authority_and_path, _query) = rest.split_once('?').unwrap_or((rest, ""));
    let (authority, path) = authority_and_path
        .split_once('/')
        .unwrap_or((authority_and_path, ""));

    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((u, hp)) => (Some(u), hp),
        None => (None, authority),
    };

    let mut username = String::new();
    if let Some(ui) = userinfo {
        match ui.split_once(':') {
            Some((u, p)) => {
                username = u.to_string();
                if password_out.is_none() && !p.is_empty() {
                    *password_out = Some(p.to_string());
                }
            }
            None => username = ui.to_string(),
        }
    }

    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() => (
            h.to_string(),
            p.parse::<u16>()
                .map_err(|_| format!("invalid port '{p}' in URL"))?,
        ),
        _ => (
            if hostport.is_empty() {
                "127.0.0.1".to_string()
            } else {
                hostport.to_string()
            },
            engine.default_port(),
        ),
    };

    let database = (!path.is_empty()).then(|| path.to_string());
    let mut cfg = ConnectionConfig::new(
        format!("{} ({host})", engine.display_name()),
        engine,
        host,
        port,
        username,
        database,
    );
    if matches!(scheme.to_ascii_lowercase().as_str(), "rediss" | "valkeys" | "https") {
        cfg.tls.mode = TlsMode::Require;
    }
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_engines_tls_and_connection_urls() {
        assert_eq!(parse_engine("pg").unwrap(), DatabaseEngine::Postgres);
        assert_eq!(parse_engine("mongo").unwrap(), DatabaseEngine::MongoDb);
        assert_eq!(parse_tls_mode("verify-full").unwrap(), TlsMode::VerifyFull);

        let mut pwd = None;
        let cfg = parse_connection_url("postgres://alice:secret@db.local:5433/app", &mut pwd)
            .unwrap();
        assert_eq!(cfg.engine, DatabaseEngine::Postgres);
        assert_eq!(cfg.host, "db.local");
        assert_eq!(cfg.port, 5433);
        assert_eq!(cfg.username, "alice");
        assert_eq!(cfg.database.as_deref(), Some("app"));
        assert_eq!(pwd.as_deref(), Some("secret"));
    }
}
