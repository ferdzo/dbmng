mod add;
mod edit;
mod list_show;
mod parse;
mod transfer;

use std::process::ExitCode;

use add::run_add;
use edit::run_edit;
use list_show::{run_delete, run_list, run_show, run_test};
use transfer::{run_export, run_import};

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

pub(super) fn print_connections_help() {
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

