use std::process::ExitCode;

use dbmng_core::DbmngCore;
use dbmng_database::{ConnectionConfig, ConnectionCredentials, DatabaseEngine, TlsMode};

use super::super::util::{next_arg, run_async};
use super::parse::{parse_connection_url, parse_engine, parse_tls_mode, read_password_stdin};
use super::print_connections_help;

pub(super) fn run_add(args: &[String]) -> ExitCode {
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
            name.clone()
                .unwrap_or_else(|| eng.display_name().to_string()),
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
        if dbmng_database::config::has_uri_userinfo(&h) {
            eprintln!(
                "error: --host must not contain embedded credentials (user:pass@); pass credentials via --url or --user/--password-stdin instead"
            );
            return ExitCode::from(2);
        }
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
