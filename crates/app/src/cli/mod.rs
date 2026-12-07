mod connections;
mod format;
mod query;

use std::process::ExitCode;

/// Dispatch CLI subcommands headlessly without initializing GPUI.
/// Returns `Some(ExitCode)` if a CLI command/flag was handled, or `None` to launch desktop GUI.
pub fn try_run_cli(args: &[String]) -> Option<ExitCode> {
    if args.is_empty() {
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
  dbmng                               Launch desktop application\n  \
  dbmng connections [--format ...]    List saved database connections\n  \
  dbmng query [OPTIONS] [SQL]         Execute SQL headlessly\n\n\
QUERY OPTIONS:\n  \
  -c, --connection <TARGET>   Saved connection name, UUID, or SQLite path (:memory:, ./app.db)\n  \
  -s, --sql <SQL>             SQL string to execute (or pass as positional arg / stdin)\n  \
  -d, --database <NAME>       Override target database for this session\n  \
  -f, --format <FMT>          Output format: table (default), csv, json, jsonl\n  \
  -n, --limit <N>             Maximum rows to stream per statement\n  \
  -h, --help                  Show this help",
        env!("CARGO_PKG_VERSION")
    );
}
