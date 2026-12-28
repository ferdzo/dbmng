use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use dbmng_core::{ConnectionRef, DbmngCore, SchemaDiff, SchemaScope};

use super::format::{OutputFormat, print_table};
use super::util::{next_arg, resolve_db_and_schema, run_async};

struct DiffArgs {
    source: String,
    target: String,
    source_db: Option<String>,
    source_schema: Option<String>,
    target_db: Option<String>,
    target_schema: Option<String>,
    sql_only: bool,
    exit_code_on_diff: bool,
    format: OutputFormat,
}

pub fn run(args: &[String]) -> ExitCode {
    let mut source: Option<String> = None;
    let mut target: Option<String> = None;
    let mut source_db: Option<String> = None;
    let mut source_schema: Option<String> = None;
    let mut target_db: Option<String> = None;
    let mut target_schema: Option<String> = None;
    let mut sql_only = false;
    let mut exit_code_on_diff = false;
    let mut format = OutputFormat::Table;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_diff_help();
                return ExitCode::SUCCESS;
            }
            "--source" => {
                let Ok(v) = next_arg(args, i, "--source") else {
                    return ExitCode::from(2);
                };
                source = Some(v.to_string());
                i += 2;
            }
            "--target" => {
                let Ok(v) = next_arg(args, i, "--target") else {
                    return ExitCode::from(2);
                };
                target = Some(v.to_string());
                i += 2;
            }
            "--source-db" => {
                let Ok(v) = next_arg(args, i, "--source-db") else {
                    return ExitCode::from(2);
                };
                source_db = Some(v.to_string());
                i += 2;
            }
            "--source-schema" => {
                let Ok(v) = next_arg(args, i, "--source-schema") else {
                    return ExitCode::from(2);
                };
                source_schema = Some(v.to_string());
                i += 2;
            }
            "--target-db" => {
                let Ok(v) = next_arg(args, i, "--target-db") else {
                    return ExitCode::from(2);
                };
                target_db = Some(v.to_string());
                i += 2;
            }
            "--target-schema" => {
                let Ok(v) = next_arg(args, i, "--target-schema") else {
                    return ExitCode::from(2);
                };
                target_schema = Some(v.to_string());
                i += 2;
            }
            "--sql" => {
                sql_only = true;
                i += 1;
            }
            "--exit-code" => {
                exit_code_on_diff = true;
                i += 1;
            }
            "-f" | "--format" => {
                let Ok(v) = next_arg(args, i, "--format") else {
                    return ExitCode::from(2);
                };
                match OutputFormat::parse(v) {
                    Ok(f @ (OutputFormat::Table | OutputFormat::Json)) => format = f,
                    Ok(_) => {
                        eprintln!("error: diff only supports --format table or --format json");
                        return ExitCode::from(2);
                    }
                    Err(e) => {
                        eprintln!("error: {e}");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            other => {
                eprintln!("error: unknown option '{other}'");
                print_diff_help();
                return ExitCode::from(2);
            }
        }
    }

    let (Some(source_target), Some(target_target)) = (source, target) else {
        eprintln!("error: both --source and --target are required");
        print_diff_help();
        return ExitCode::from(2);
    };

    let opts = DiffArgs {
        source: source_target,
        target: target_target,
        source_db,
        source_schema,
        target_db,
        target_schema,
        sql_only,
        exit_code_on_diff,
        format,
    };

    run_async(async move {
        let core = match DbmngCore::open_default() {
            Ok(c) => Arc::new(c),
            Err(e) => {
                eprintln!("error: failed to open local store: {e}");
                return ExitCode::FAILURE;
            }
        };
        execute_diff(core, opts).await
    })
}

async fn execute_diff(core: Arc<DbmngCore>, opts: DiffArgs) -> ExitCode {
    let src_sid = match core
        .open_session_with_read_only(
            ConnectionRef::parse(&opts.source),
            opts.source_db.as_deref(),
            true,
        )
        .await
    {
        Ok(id) => id,
        Err(e) => {
            eprintln!("error: failed to open source connection: {e}");
            let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;
            return ExitCode::FAILURE;
        }
    };

    let tgt_sid = match core
        .open_session_with_read_only(
            ConnectionRef::parse(&opts.target),
            opts.target_db.as_deref(),
            true,
        )
        .await
    {
        Ok(id) => id,
        Err(e) => {
            eprintln!("error: failed to open target connection: {e}");
            let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;
            return ExitCode::FAILURE;
        }
    };

    let (src_db, src_ns) = resolve_db_and_schema(
        &core,
        src_sid,
        opts.source_db.as_deref(),
        opts.source_schema.as_deref(),
    )
    .await;
    let (tgt_db, tgt_ns) = resolve_db_and_schema(
        &core,
        tgt_sid,
        opts.target_db.as_deref(),
        opts.target_schema.as_deref(),
    )
    .await;

    let src_scope = SchemaScope {
        database: src_db,
        namespace: src_ns,
    };
    let tgt_scope = SchemaScope {
        database: tgt_db,
        namespace: tgt_ns,
    };

    let res = core
        .diff_schemas(src_sid, &src_scope, tgt_sid, &tgt_scope, true)
        .await;
    let _ = tokio::time::timeout(Duration::from_secs(2), core.shutdown()).await;

    let diff = match res {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    if opts.sql_only {
        let script = diff.render_migration_script();
        print!("{script}");
        if !script.ends_with('\n') {
            println!();
        }
    } else if opts.format == OutputFormat::Json {
        let payload = serde_json::json!({
            "summary": diff.summary(),
            "is_empty": diff.is_empty(),
            "change_count": diff.change_count(),
            "diff": &diff,
        });
        match serde_json::to_string_pretty(&payload) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("error: failed to serialize diff: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print_diff_table(&diff);
    }

    if opts.exit_code_on_diff && !diff.is_empty() {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}

fn print_diff_table(diff: &SchemaDiff) {
    println!("Summary: {}", diff.summary());
    if diff.is_empty() {
        return;
    }

    let mut rows = Vec::new();
    for t in &diff.added_tables {
        rows.push(vec![
            "ADD".into(),
            "table".into(),
            t.name.clone(),
            String::new(),
        ]);
    }
    for t in &diff.removed_tables {
        rows.push(vec![
            "DROP".into(),
            "table".into(),
            t.name.clone(),
            "destructive".into(),
        ]);
    }
    for t in &diff.modified_tables {
        let mut details = Vec::new();
        if !t.added_columns.is_empty() {
            details.push(format!("+{} col", t.added_columns.len()));
        }
        if !t.removed_columns.is_empty() {
            details.push(format!("-{} col", t.removed_columns.len()));
        }
        if !t.modified_columns.is_empty() {
            details.push(format!("~{} col", t.modified_columns.len()));
        }
        if !t.added_indexes.is_empty() || !t.removed_indexes.is_empty() {
            details.push(format!(
                "+{}/-{} idx",
                t.added_indexes.len(),
                t.removed_indexes.len()
            ));
        }
        if !t.added_foreign_keys.is_empty() || !t.removed_foreign_keys.is_empty() {
            details.push(format!(
                "+{}/-{} fk",
                t.added_foreign_keys.len(),
                t.removed_foreign_keys.len()
            ));
        }
        if !t.added_triggers.is_empty() || !t.removed_triggers.is_empty() {
            details.push(format!(
                "+{}/-{} trg",
                t.added_triggers.len(),
                t.removed_triggers.len()
            ));
        }
        rows.push(vec![
            "ALTER".into(),
            "table".into(),
            t.name.clone(),
            details.join(", "),
        ]);
    }
    for v in &diff.added_views {
        rows.push(vec![
            "ADD".into(),
            "view".into(),
            v.name.clone(),
            String::new(),
        ]);
    }
    for v in &diff.removed_views {
        rows.push(vec![
            "DROP".into(),
            "view".into(),
            v.name.clone(),
            "destructive".into(),
        ]);
    }
    for v in &diff.modified_views {
        rows.push(vec![
            "ALTER".into(),
            "view".into(),
            v.name.clone(),
            "definition changed".into(),
        ]);
    }
    let headers = vec![
        "ACTION".to_string(),
        "KIND".to_string(),
        "OBJECT".to_string(),
        "DETAILS".to_string(),
    ];
    print_table(&headers, &rows);

    if !diff.destructive_changes.is_empty() {
        eprintln!("\nDestructive warnings:");
        for d in &diff.destructive_changes {
            eprintln!("  - {}: {}", d.object, d.reason);
        }
    }
}

fn print_diff_help() {
    println!(
        "dbmng diff — compare two database schemas and generate migration SQL\n\n\
USAGE:\n  \
  dbmng diff --source <TARGET> --target <TARGET> [OPTIONS]\n\n\
OPTIONS:\n  \
  --source <TARGET>         Desired schema connection (name, UUID, or SQLite path)\n  \
  --target <TARGET>         Current schema connection to migrate\n  \
  --source-db <NAME>        Override source database\n  \
  --source-schema <NAME>    Override source schema/namespace\n  \
  --target-db <NAME>        Override target database\n  \
  --target-schema <NAME>    Override target schema/namespace\n  \
  --sql                     Output migration SQL script only\n  \
  -f, --format <FMT>        Output format: table (default), json\n  \
  --exit-code               Exit with code 3 if schema drift is detected\n  \
  -h, --help                Show this help"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::QueryOptions;
    use uuid::Uuid;

    async fn create_sqlite_db(sql: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("dbmng-cli-diff-{}.db", Uuid::new_v4()));
        let path_str = path.to_string_lossy().to_string();
        let core = DbmngCore::open_in_memory().unwrap();
        let sid = core
            .open_session(ConnectionRef::SqlitePath(&path_str), None)
            .await
            .unwrap();
        let mut stream = core
            .execute_sql(sid, sql, QueryOptions::default())
            .await
            .unwrap();
        while stream.events.recv().await.is_some() {}
        core.close_session(sid).await.unwrap();
        path
    }

    #[tokio::test]
    async fn execute_diff_handles_sql_json_and_exit_codes() {
        let src =
            create_sqlite_db("CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT);").await;
        let tgt = create_sqlite_db("CREATE TABLE users (id INTEGER PRIMARY KEY);").await;
        let src_s = src.to_string_lossy().to_string();
        let tgt_s = tgt.to_string_lossy().to_string();

        let code_sql = execute_diff(
            Arc::new(DbmngCore::open_in_memory().unwrap()),
            DiffArgs {
                source: src_s.clone(),
                target: tgt_s.clone(),
                source_db: None,
                source_schema: None,
                target_db: None,
                target_schema: None,
                sql_only: true,
                exit_code_on_diff: false,
                format: OutputFormat::Table,
            },
        )
        .await;
        assert_eq!(code_sql, ExitCode::SUCCESS);

        let code_json = execute_diff(
            Arc::new(DbmngCore::open_in_memory().unwrap()),
            DiffArgs {
                source: src_s.clone(),
                target: tgt_s.clone(),
                source_db: None,
                source_schema: None,
                target_db: None,
                target_schema: None,
                sql_only: false,
                exit_code_on_diff: false,
                format: OutputFormat::Json,
            },
        )
        .await;
        assert_eq!(code_json, ExitCode::SUCCESS);

        let code_drift = execute_diff(
            Arc::new(DbmngCore::open_in_memory().unwrap()),
            DiffArgs {
                source: src_s.clone(),
                target: tgt_s,
                source_db: None,
                source_schema: None,
                target_db: None,
                target_schema: None,
                sql_only: false,
                exit_code_on_diff: true,
                format: OutputFormat::Table,
            },
        )
        .await;
        assert_eq!(code_drift, ExitCode::from(3));

        let code_same = execute_diff(
            Arc::new(DbmngCore::open_in_memory().unwrap()),
            DiffArgs {
                source: src_s.clone(),
                target: src_s,
                source_db: None,
                source_schema: None,
                target_db: None,
                target_schema: None,
                sql_only: false,
                exit_code_on_diff: true,
                format: OutputFormat::Table,
            },
        )
        .await;
        assert_eq!(code_same, ExitCode::SUCCESS);

        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&tgt);
    }
}
