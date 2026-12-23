use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("dbmng-cli-e2e-{prefix}-{pid}-{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn dbmng_cmd(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dbmng"));
    cmd.env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("LOCALAPPDATA", home.join("localappdata"));
    cmd
}

fn run_cli(home: &Path, args: &[&str]) -> Output {
    dbmng_cmd(home)
        .args(args)
        .output()
        .expect("execute dbmng binary")
}

fn run_cli_stdin(home: &Path, args: &[&str], stdin_data: &str) -> Output {
    let mut child = dbmng_cmd(home)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn dbmng binary");
    child
        .stdin
        .as_mut()
        .expect("stdin pipe")
        .write_all(stdin_data.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait for dbmng")
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn cli_help_version_and_unknown_command() {
    let tmp = TempDir::new("help");

    let help = run_cli(tmp.path(), &["--help"]);
    assert!(help.status.success(), "stderr: {}", stderr_str(&help));
    let help_out = stdout_str(&help);
    for cmd in ["query", "run", "tables", "describe", "connections"] {
        assert!(help_out.contains(cmd), "help missing '{cmd}': {help_out}");
    }

    let version = run_cli(tmp.path(), &["--version"]);
    assert!(version.status.success());
    assert!(stdout_str(&version).starts_with("dbmng "));

    let unknown = run_cli(tmp.path(), &["no-such-command"]);
    assert_eq!(unknown.status.code(), Some(2));
}

#[test]
fn cli_query_formats_limit_vars_and_stdin() {
    let tmp = TempDir::new("query");
    let db = tmp.path().join("app.db");
    let db_str = db.to_str().unwrap();

    // :memory: smoke test
    let mem = run_cli(
        tmp.path(),
        &["query", "-c", ":memory:", "-f", "json", "SELECT 1 AS n"],
    );
    assert!(mem.status.success(), "stderr: {}", stderr_str(&mem));
    let mem_json: Vec<Value> = serde_json::from_str(&stdout_str(&mem)).unwrap();
    assert_eq!(mem_json, vec![serde_json::json!({ "n": 1 })]);

    // Seed file-backed SQLite DB
    let seed = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT, note TEXT); \
             INSERT INTO items (id, label, note) VALUES (1, 'alpha', NULL), (2, '=SUM(A1:A2)', 'second');",
        ],
    );
    assert!(seed.status.success(), "stderr: {}", stderr_str(&seed));

    // JSON
    let json_out = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "-f",
            "json",
            "SELECT id, label, note FROM items ORDER BY id",
        ],
    );
    assert!(
        json_out.status.success(),
        "stderr: {}",
        stderr_str(&json_out)
    );
    let rows: Vec<Value> = serde_json::from_str(&stdout_str(&json_out)).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], 1);
    assert_eq!(rows[0]["label"], "alpha");
    assert!(rows[0]["note"].is_null());
    assert_eq!(rows[1]["label"], "=SUM(A1:A2)");

    // JSONL
    let jsonl_out = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "-f",
            "jsonl",
            "SELECT id, label FROM items ORDER BY id",
        ],
    );
    assert!(
        jsonl_out.status.success(),
        "stderr: {}",
        stderr_str(&jsonl_out)
    );
    let jsonl_text = stdout_str(&jsonl_out);
    let lines: Vec<&str> = jsonl_text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    assert_eq!(lines.len(), 2);
    let first: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(first["id"], 1);

    // CSV with formula neutralization
    let csv_out = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "-f",
            "csv",
            "SELECT id, label, note FROM items ORDER BY id",
        ],
    );
    assert!(csv_out.status.success(), "stderr: {}", stderr_str(&csv_out));
    let csv_text = stdout_str(&csv_out);
    assert!(csv_text.contains("id,label,note"), "csv: {csv_text}");
    assert!(
        csv_text.contains("'=SUM(A1:A2)"),
        "expected formula neutralization in csv: {csv_text}"
    );

    // Table format renders headers and NULL
    let table_out = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "-f",
            "table",
            "SELECT id, label, note FROM items ORDER BY id",
        ],
    );
    assert!(
        table_out.status.success(),
        "stderr: {}",
        stderr_str(&table_out)
    );
    let table_text = stdout_str(&table_out);
    assert!(table_text.contains("label"));
    assert!(table_text.contains("NULL"));

    // Limit (-n 1)
    let limited = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "-f",
            "json",
            "-n",
            "1",
            "SELECT id FROM items ORDER BY id",
        ],
    );
    assert!(limited.status.success(), "stderr: {}", stderr_str(&limited));
    let limited_rows: Vec<Value> = serde_json::from_str(&stdout_str(&limited)).unwrap();
    assert_eq!(limited_rows.len(), 1);
    assert_eq!(limited_rows[0]["id"], 1);

    // Variable substitution (:param and {{var}})
    let var_ok = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "-f",
            "json",
            "--var",
            "min_id=2",
            "SELECT id FROM items WHERE id >= :min_id",
        ],
    );
    assert!(var_ok.status.success(), "stderr: {}", stderr_str(&var_ok));
    let var_rows: Vec<Value> = serde_json::from_str(&stdout_str(&var_ok)).unwrap();
    assert_eq!(var_rows, vec![serde_json::json!({ "id": 2 })]);

    let var_brace = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "-f",
            "json",
            "--var",
            "min_id=2",
            "SELECT id FROM items WHERE id >= {{min_id}}",
        ],
    );
    assert!(
        var_brace.status.success(),
        "stderr: {}",
        stderr_str(&var_brace)
    );
    let var_brace_rows: Vec<Value> = serde_json::from_str(&stdout_str(&var_brace)).unwrap();
    assert_eq!(var_brace_rows, vec![serde_json::json!({ "id": 2 })]);

    // Missing variable exits with code 2
    let var_missing = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "SELECT id FROM items WHERE id >= :min_id",
        ],
    );
    assert_eq!(var_missing.status.code(), Some(2));

    // Stdin SQL
    let stdin_out = run_cli_stdin(
        tmp.path(),
        &["query", "-c", db_str, "-f", "json"],
        "SELECT COUNT(*) AS cnt FROM items;\n",
    );
    assert!(
        stdin_out.status.success(),
        "stderr: {}",
        stderr_str(&stdin_out)
    );
    let cnt_rows: Vec<Value> = serde_json::from_str(&stdout_str(&stdin_out)).unwrap();
    assert_eq!(cnt_rows, vec![serde_json::json!({ "cnt": 2 })]);
}

#[test]
fn cli_query_read_only_and_safe_mode() {
    let tmp = TempDir::new("safety");
    let db = tmp.path().join("safety.db");
    let db_str = db.to_str().unwrap();

    let seed = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "CREATE TABLE items (id INTEGER PRIMARY KEY); INSERT INTO items VALUES (1), (2);",
        ],
    );
    assert!(seed.status.success(), "stderr: {}", stderr_str(&seed));

    // --read-only allows SELECT and blocks writes/DDL
    let ro_select = run_cli(
        tmp.path(),
        &["query", "-c", db_str, "--read-only", "SELECT id FROM items"],
    );
    assert!(
        ro_select.status.success(),
        "stderr: {}",
        stderr_str(&ro_select)
    );

    let ro_insert = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "--read-only",
            "INSERT INTO items VALUES (3)",
        ],
    );
    assert!(!ro_insert.status.success());

    let ro_ddl = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "--read-only",
            "CREATE TABLE extra (id INT)",
        ],
    );
    assert!(!ro_ddl.status.success());

    // --safe blocks unfiltered DELETE and DROP TABLE with exit code 2
    let safe_delete = run_cli(
        tmp.path(),
        &["query", "-c", db_str, "--safe", "DELETE FROM items"],
    );
    assert_eq!(safe_delete.status.code(), Some(2));

    let safe_drop = run_cli(
        tmp.path(),
        &["query", "-c", db_str, "--safe", "DROP TABLE items"],
    );
    assert_eq!(safe_drop.status.code(), Some(2));

    // --safe --yes permits destructive statements
    let safe_yes_delete = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "--safe",
            "--yes",
            "DELETE FROM items",
        ],
    );
    assert!(
        safe_yes_delete.status.success(),
        "stderr: {}",
        stderr_str(&safe_yes_delete)
    );

    let safe_yes_drop = run_cli(
        tmp.path(),
        &["query", "-c", db_str, "--safe", "--yes", "DROP TABLE items"],
    );
    assert!(
        safe_yes_drop.status.success(),
        "stderr: {}",
        stderr_str(&safe_yes_drop)
    );
}

#[test]
fn cli_run_script_transactions_and_read_only() {
    let tmp = TempDir::new("run");
    let db = tmp.path().join("script.db");
    let db_str = db.to_str().unwrap();

    // Multi-statement script
    let seed_sql = tmp.path().join("seed.sql");
    fs::write(
        &seed_sql,
        "CREATE TABLE logs (id INTEGER PRIMARY KEY, msg TEXT);\n\
         INSERT INTO logs (id, msg) VALUES (1, 'one');\n\
         INSERT INTO logs (id, msg) VALUES (2, 'two');\n",
    )
    .unwrap();

    let run_ok = run_cli(
        tmp.path(),
        &["run", seed_sql.to_str().unwrap(), "-c", db_str],
    );
    assert!(run_ok.status.success(), "stderr: {}", stderr_str(&run_ok));

    let check = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "-f",
            "json",
            "SELECT COUNT(*) AS cnt FROM logs",
        ],
    );
    assert!(check.status.success());
    let rows: Vec<Value> = serde_json::from_str(&stdout_str(&check)).unwrap();
    assert_eq!(rows, vec![serde_json::json!({ "cnt": 2 })]);

    // Transactional rollback on error
    let fail_sql = tmp.path().join("fail_tx.sql");
    fs::write(
        &fail_sql,
        "INSERT INTO logs (id, msg) VALUES (3, 'should_rollback');\n\
         INSERT INTO missing_table (id) VALUES (99);\n",
    )
    .unwrap();

    let run_tx = run_cli(
        tmp.path(),
        &[
            "run",
            fail_sql.to_str().unwrap(),
            "-c",
            db_str,
            "--transaction",
        ],
    );
    assert!(!run_tx.status.success());

    let after_tx = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "-f",
            "json",
            "SELECT COUNT(*) AS cnt FROM logs",
        ],
    );
    assert!(after_tx.status.success());
    let after_rows: Vec<Value> = serde_json::from_str(&stdout_str(&after_tx)).unwrap();
    assert_eq!(
        after_rows,
        vec![serde_json::json!({ "cnt": 2 })],
        "expected transactional rollback to discard row 3"
    );

    // Read-only script blocked without mutating
    let mutate_sql = tmp.path().join("mutate.sql");
    fs::write(
        &mutate_sql,
        "INSERT INTO logs (id, msg) VALUES (4, 'blocked');\n",
    )
    .unwrap();

    let run_ro = run_cli(
        tmp.path(),
        &[
            "run",
            mutate_sql.to_str().unwrap(),
            "-c",
            db_str,
            "--read-only",
        ],
    );
    assert!(!run_ro.status.success());

    let after_ro = run_cli(
        tmp.path(),
        &[
            "query",
            "-c",
            db_str,
            "-f",
            "json",
            "SELECT COUNT(*) AS cnt FROM logs",
        ],
    );
    assert!(after_ro.status.success());
    let after_ro_rows: Vec<Value> = serde_json::from_str(&stdout_str(&after_ro)).unwrap();
    assert_eq!(after_ro_rows, vec![serde_json::json!({ "cnt": 2 })]);
}

#[test]
fn cli_tables_and_describe_all_formats_and_ddl() {
    let tmp = TempDir::new("catalog");
    let db = tmp.path().join("catalog.db");
    let db_str = db.to_str().unwrap();

    let schema_sql = "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL);\n\
        CREATE TABLE orders (\n\
            id INTEGER PRIMARY KEY,\n\
            user_id INTEGER NOT NULL REFERENCES users(id),\n\
            amount REAL NOT NULL DEFAULT 0\n\
        );\n\
        CREATE INDEX idx_orders_user_id ON orders(user_id);\n\
        CREATE VIEW active_orders AS SELECT id, user_id, amount FROM orders WHERE amount > 0;";

    let seed = run_cli(tmp.path(), &["query", "-c", db_str, schema_sql]);
    assert!(seed.status.success(), "stderr: {}", stderr_str(&seed));

    // tables across formats
    let tbl_json = run_cli(tmp.path(), &["tables", "-c", db_str, "-f", "json"]);
    assert!(
        tbl_json.status.success(),
        "stderr: {}",
        stderr_str(&tbl_json)
    );
    let tables: Vec<Value> = serde_json::from_str(&stdout_str(&tbl_json)).unwrap();
    let names: Vec<&str> = tables.iter().filter_map(|v| v["name"].as_str()).collect();
    for expected in ["users", "orders", "active_orders"] {
        assert!(
            names.contains(&expected),
            "expected '{expected}' in tables: {names:?}"
        );
    }

    let tbl_jsonl = run_cli(tmp.path(), &["tables", "-c", db_str, "-f", "jsonl"]);
    assert!(tbl_jsonl.status.success());
    assert!(stdout_str(&tbl_jsonl).lines().count() >= 3);

    let tbl_csv = run_cli(tmp.path(), &["tables", "-c", db_str, "-f", "csv"]);
    assert!(tbl_csv.status.success());
    let tbl_csv_text = stdout_str(&tbl_csv);
    assert!(tbl_csv_text.contains("schema,name,kind,estimated_rows"));
    assert!(tbl_csv_text.contains("orders"));

    let tbl_table = run_cli(tmp.path(), &["tables", "-c", db_str, "-f", "table"]);
    assert!(tbl_table.status.success());
    let tbl_table_text = stdout_str(&tbl_table);
    assert!(tbl_table_text.contains("users"));
    assert!(tbl_table_text.contains("active_orders"));

    // describe across formats and --ddl
    let desc_json = run_cli(
        tmp.path(),
        &["describe", "-c", db_str, "orders", "-f", "json"],
    );
    assert!(
        desc_json.status.success(),
        "stderr: {}",
        stderr_str(&desc_json)
    );
    let details: Value = serde_json::from_str(&stdout_str(&desc_json)).unwrap();
    assert_eq!(details["columns"].as_array().unwrap().len(), 3);
    assert!(
        details["columns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "id" && c["is_primary_key"] == true)
    );
    assert!(!details["foreign_keys"].as_array().unwrap().is_empty());
    assert!(
        details["indexes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["name"] == "idx_orders_user_id")
    );

    let desc_jsonl = run_cli(
        tmp.path(),
        &["describe", "-c", db_str, "orders", "-f", "jsonl"],
    );
    assert!(desc_jsonl.status.success());
    assert_eq!(stdout_str(&desc_jsonl).lines().count(), 3);

    let desc_csv = run_cli(
        tmp.path(),
        &["describe", "-c", db_str, "orders", "-f", "csv"],
    );
    assert!(desc_csv.status.success());
    let desc_csv_text = stdout_str(&desc_csv);
    assert!(desc_csv_text.contains("column,type,nullable,pk,default"));
    assert!(desc_csv_text.contains("user_id"));

    let desc_table = run_cli(
        tmp.path(),
        &["describe", "-c", db_str, "orders", "-f", "table"],
    );
    assert!(desc_table.status.success());
    let desc_table_text = stdout_str(&desc_table);
    assert!(desc_table_text.contains("user_id"));

    let desc_ddl = run_cli(tmp.path(), &["describe", "-c", db_str, "orders", "--ddl"]);
    assert!(
        desc_ddl.status.success(),
        "stderr: {}",
        stderr_str(&desc_ddl)
    );
    let ddl = stdout_str(&desc_ddl);
    assert!(
        ddl.to_ascii_uppercase().contains("CREATE TABLE"),
        "expected CREATE TABLE DDL, got: {ddl}"
    );
}

#[test]
fn cli_connections_crud_and_transfer_roundtrip() {
    let tmp = TempDir::new("connections");
    let db = tmp.path().join("profile.db");
    let db_str = db.to_str().unwrap();
    let export_path = tmp.path().join("exported_connections.json");
    let export_str = export_path.to_str().unwrap();

    // Seed the SQLite file so `connections test` succeeds without creating a missing file
    let seed = run_cli(tmp.path(), &["query", "-c", db_str, "SELECT 1"]);
    assert!(seed.status.success(), "stderr: {}", stderr_str(&seed));

    let add = run_cli(
        tmp.path(),
        &[
            "connections",
            "add",
            "--name",
            "local_test",
            "--engine",
            "sqlite",
            "--database",
            db_str,
            "--env",
            "dev",
            "--group",
            "qa",
            "--read-only",
        ],
    );
    assert!(add.status.success(), "stderr: {}", stderr_str(&add));

    let list = run_cli(tmp.path(), &["connections", "list", "-f", "json"]);
    assert!(list.status.success(), "stderr: {}", stderr_str(&list));
    let profiles: Vec<Value> = serde_json::from_str(&stdout_str(&list)).unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0]["name"], "local_test");
    assert_eq!(profiles[0]["environment"], "dev");
    assert_eq!(profiles[0]["group"], "qa");
    assert_eq!(profiles[0]["read_only"], true);

    let show = run_cli(
        tmp.path(),
        &["connections", "show", "local_test", "-f", "json"],
    );
    assert!(show.status.success(), "stderr: {}", stderr_str(&show));
    let shown: Value = serde_json::from_str(&stdout_str(&show)).unwrap();
    assert_eq!(shown["name"], "local_test");

    let edit = run_cli(
        tmp.path(),
        &[
            "connections",
            "edit",
            "local_test",
            "--read-write",
            "--env",
            "staging",
        ],
    );
    assert!(edit.status.success(), "stderr: {}", stderr_str(&edit));

    let show_edited = run_cli(
        tmp.path(),
        &["connections", "show", "local_test", "-f", "json"],
    );
    assert!(show_edited.status.success());
    let edited: Value = serde_json::from_str(&stdout_str(&show_edited)).unwrap();
    assert_eq!(edited["environment"], "staging");
    assert_eq!(edited["read_only"], false);

    let test_conn = run_cli(tmp.path(), &["connections", "test", "local_test"]);
    assert!(
        test_conn.status.success(),
        "stderr: {}",
        stderr_str(&test_conn)
    );

    let export = run_cli(
        tmp.path(),
        &["connections", "export", "--output", export_str],
    );
    assert!(export.status.success(), "stderr: {}", stderr_str(&export));
    assert!(export_path.exists());

    let delete = run_cli(
        tmp.path(),
        &["connections", "delete", "local_test", "--yes"],
    );
    assert!(delete.status.success(), "stderr: {}", stderr_str(&delete));

    let list_empty = run_cli(tmp.path(), &["connections", "list", "-f", "json"]);
    assert!(list_empty.status.success());
    let empty: Vec<Value> = serde_json::from_str(&stdout_str(&list_empty)).unwrap();
    assert!(empty.is_empty());

    let import = run_cli(tmp.path(), &["connections", "import", export_str]);
    assert!(import.status.success(), "stderr: {}", stderr_str(&import));

    let list_restored = run_cli(tmp.path(), &["connections", "list", "-f", "json"]);
    assert!(list_restored.status.success());
    let restored: Vec<Value> = serde_json::from_str(&stdout_str(&list_restored)).unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0]["name"], "local_test");
    assert_eq!(restored[0]["environment"], "staging");
    assert_eq!(restored[0]["read_only"], false);
}
