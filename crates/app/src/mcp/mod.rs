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
    pub allowed_connections: Vec<String>,
    pub default_max_rows: usize,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            allow_write: false,
            allowed_connections: Vec::new(),
            default_max_rows: 100,
        }
    }
}

pub fn run(args: &[String]) -> ExitCode {
    let mut cfg = McpConfig::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_mcp_help();
                return ExitCode::SUCCESS;
            }
            "--allow-write" => {
                cfg.allow_write = true;
                i += 1;
            }
            "-c" | "--connection" => {
                let Ok(v) = next_arg(args, i, "--connection") else {
                    return ExitCode::from(2);
                };
                cfg.allowed_connections.push(v.to_string());
                i += 2;
            }
            "--max-rows" => {
                let Ok(v) = next_arg(args, i, "--max-rows") else {
                    return ExitCode::from(2);
                };
                match v.parse::<usize>() {
                    Ok(n) if n > 0 => cfg.default_max_rows = n.min(1000),
                    _ => {
                        eprintln!("error: --max-rows must be a positive integer (1..=1000)");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            other => {
                eprintln!("error: unknown option '{other}'");
                print_mcp_help();
                return ExitCode::from(2);
            }
        }
    }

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
  -c, --connection <NAME>     Restrict exposed connections to <NAME> (repeatable)\n  \
  --max-rows <N>              Default row cap per query (default: 100, max: 1000)\n  \
  -h, --help                  Show this help"
    );
}
