mod protocol;
mod tools;

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use dbmng_core::DbmngCore;

use crate::cli::util::{next_arg, run_async};
use tools::McpContext;

#[derive(Debug, Clone)]
pub struct McpConfig {
    pub allow_write: bool,
    pub allow_sqlite_paths: bool,
    pub allowed_connections: Vec<String>,
    pub default_max_rows: usize,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            allow_write: false,
            allow_sqlite_paths: false,
            allowed_connections: Vec::new(),
            default_max_rows: 100,
        }
    }
}

fn parse_args(args: &[String]) -> Result<Option<McpConfig>, u8> {
    let mut cfg = McpConfig::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_mcp_help();
                return Ok(None);
            }
            "--allow-write" => {
                cfg.allow_write = true;
                i += 1;
            }
            "--allow-sqlite-paths" => {
                cfg.allow_sqlite_paths = true;
                i += 1;
            }
            "-c" | "--connection" => {
                let Ok(v) = next_arg(args, i, "--connection") else {
                    return Err(2);
                };
                cfg.allowed_connections.push(v.to_string());
                i += 2;
            }
            "--max-rows" => {
                let Ok(v) = next_arg(args, i, "--max-rows") else {
                    return Err(2);
                };
                match v.parse::<usize>() {
                    Ok(n) if (1..=1000).contains(&n) => cfg.default_max_rows = n,
                    _ => {
                        eprintln!("error: --max-rows must be a positive integer (1..=1000)");
                        return Err(2);
                    }
                }
                i += 2;
            }
            other => {
                eprintln!("error: unknown option '{other}'");
                print_mcp_help();
                return Err(2);
            }
        }
    }
    Ok(Some(cfg))
}

pub fn run(args: &[String]) -> ExitCode {
    let cfg = match parse_args(args) {
        Ok(Some(cfg)) => cfg,
        Ok(None) => return ExitCode::SUCCESS,
        Err(code) => return ExitCode::from(code),
    };

    run_async(async move {
        let core = match DbmngCore::open_default() {
            Ok(c) => Arc::new(c),
            Err(e) => {
                eprintln!("error: failed to open local store: {e}");
                return ExitCode::FAILURE;
            }
        };

        let ctx = Arc::new(McpContext::new(Arc::clone(&core), cfg));
        let code = protocol::serve_stdio(ctx).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;
        code
    })
}

fn print_mcp_help() {
    println!(
        "dbmng mcp — Model Context Protocol (MCP) stdio server\n\n\
USAGE:\n  \
  dbmng mcp [OPTIONS]\n\n\
OPTIONS:\n  \
  --allow-write               Allow write/mutating queries and commands (read-only by default)\n  \
  --allow-sqlite-paths        Allow ad-hoc SQLite file paths and :memory:\n  \
  -c, --connection <NAME>     Restrict exposed connections to <NAME> (repeatable)\n  \
  --max-rows <N>              Default row cap per query (default: 100, max: 1000)\n  \
  -h, --help                  Show this help"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn parse_args_rejects_max_rows_out_of_range() {
        assert_eq!(parse_args(&s(&["--max-rows", "1001"])).unwrap_err(), 2);
        assert_eq!(parse_args(&s(&["--max-rows", "0"])).unwrap_err(), 2);
        assert_eq!(parse_args(&s(&["--max-rows", "-5"])).unwrap_err(), 2);
        assert_eq!(parse_args(&s(&["--max-rows", "abc"])).unwrap_err(), 2);
        let cfg = parse_args(&s(&["--max-rows", "1000"])).unwrap().unwrap();
        assert_eq!(cfg.default_max_rows, 1000);
    }

    #[test]
    fn parse_args_defaults_and_allow_sqlite_paths_flag() {
        let default_cfg = parse_args(&s(&[])).unwrap().unwrap();
        assert!(!default_cfg.allow_write);
        assert!(!default_cfg.allow_sqlite_paths);
        assert_eq!(default_cfg.default_max_rows, 100);

        let enabled = parse_args(&s(&["--allow-sqlite-paths", "--allow-write"]))
            .unwrap()
            .unwrap();
        assert!(enabled.allow_sqlite_paths);
        assert!(enabled.allow_write);
    }
}
