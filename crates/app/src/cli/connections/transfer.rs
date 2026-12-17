use std::process::ExitCode;

use dbmng_core::DbmngCore;

use super::super::util::next_arg;
use super::print_connections_help;

pub(super) fn run_export(args: &[String]) -> ExitCode {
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


pub(super) fn run_import(args: &[String]) -> ExitCode {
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

