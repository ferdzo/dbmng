mod connections;
mod describe;
mod diff;
mod format;
mod query;
mod run;
mod tables;
pub(crate) mod util;

use std::process::ExitCode;

/// Dispatch CLI subcommands headlessly without initializing GPUI.
/// Returns `Some(ExitCode)` if a CLI command/flag was handled, or `None` to launch desktop GUI.
pub fn try_run_cli(args: &[String]) -> Option<ExitCode> {
    if args.is_empty() || (args.len() == 1 && matches!(args[0].as_str(), "--foreground" | "-f")) {
        return None;
    }

    match args[0].as_str() {
        "-h" | "--help" | "help" => {
            print_help();
            Some(ExitCode::SUCCESS)
        }
        "-V" | "--version" | "version" => {
            println!("dbmng {}", env!("CARGO_PKG_VERSION"));
            Some(ExitCode::SUCCESS)
        }
        "connections" => Some(connections::run(&args[1..])),
        "query" => Some(query::run(&args[1..])),
        "run" => Some(run::run(&args[1..])),
        "tables" => Some(tables::run(&args[1..])),
        "describe" => Some(describe::run(&args[1..])),
        "diff" => Some(diff::run(&args[1..])),
        "mcp" => Some(crate::mcp::run(&args[1..])),
        other => {
            eprintln!("error: unknown command '{other}'\n");
            print_help();
            Some(ExitCode::from(2))
        }
    }
}

pub(crate) fn print_help() {
    println!(
        "dbmng {} — native database IDE & CLI\n\n\
USAGE:\n  \
  dbmng [--foreground]                    Launch desktop application (detaches by default)\n  \
  dbmng connections [SUBCOMMAND]          Manage saved connections (list, add, edit, show, test, delete)\n  \
  dbmng query -c TARGET [OPTIONS] [SQL]   Execute SQL headlessly\n  \
  dbmng run <FILE> -c TARGET [OPTIONS]    Stream-execute a SQL file from disk\n  \
  dbmng tables -c TARGET [OPTIONS]        List tables and views\n  \
  dbmng describe -c TARGET <TABLE>        Inspect columns/keys/indexes or --ddl\n  \
  dbmng diff --source A --target B        Compare two schemas and emit migration SQL\n  \
  dbmng mcp [OPTIONS]                     Start headless MCP server (read-only by default)\n\n\
COMMON OPTIONS:\n  \
  -c, --connection <TARGET>   Saved connection name, UUID, or SQLite path (:memory:, ./app.db)\n  \
  -d, --database <NAME>       Override target database for this session\n  \
  -s, --schema <NAME>         Target schema/namespace (tables, describe)\n  \
  -f, --format <FMT>          Output format: table (default), csv, json, jsonl\n  \
  -n, --limit <N>             Maximum rows to stream per statement (query)\n  \
  --read-only                 Block write/DDL statements (query, run)\n  \
  --safe                      Block destructive SQL (UPDATE/DELETE without WHERE, DROP, TRUNCATE) unless --yes\n  \
  -y, --yes                   Confirm destructive SQL when --safe is enabled\n  \
  --var KEY=VALUE             Substitute :param or {{var}} placeholders (repeatable, query)\n  \
  --transaction               Wrap file execution in BEGIN/COMMIT with rollback on error (run)\n  \
  --ddl                       Output CREATE TABLE DDL (describe)\n  \
  -h, --help                  Show this help",
        env!("CARGO_PKG_VERSION")
    );
}
