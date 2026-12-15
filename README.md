# dbmng

**A fast, native database IDE, headless CLI, and MCP server in one Rust binary.**

No Electron. No JVM. No browser runtime. Connect to PostgreSQL, MySQL, MariaDB, SQLite, DuckDB, CockroachDB, TiDB, ClickHouse, SQL Server, Oracle, MongoDB, Redis, and Valkey from the desktop, your terminal, or AI coding agents (Claude, Antigravity, Codex) using one shared set of saved profiles and OS-keyring credentials.

![dbmng workspace](docs/images/workspace.png)

[Install](#install) · [Features](#features) · [Databases](#databases) · [CLI](#cli) · [MCP Server](#mcp-server) · [Shortcuts](#keyboard-shortcuts) · [Build from source](#build-from-source)

---

## Install

**Linux & macOS:**

```sh
curl -fsSL https://raw.githubusercontent.com/ferdzo/dbmng/develop/scripts/install.sh | sh
```

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/ferdzo/dbmng/develop/scripts/install.ps1 | iex
```

Prebuilt binaries for **Linux (`x86_64`)**, **macOS (Apple Silicon & Intel)**, and **Windows (`x86_64`)** are available on [GitHub Releases](https://github.com/ferdzo/dbmng/releases/latest).

> Re-run the same command to update. Pin a specific release with `DBMNG_VERSION=v0.2.5` or choose a custom path with `DBMNG_INSTALL_DIR=/path/to/bin`.

---

## Features

- **One binary, three interfaces** — Launch `dbmng` for the native GPUI desktop IDE, run `dbmng query` / `run` / `tables` / `describe` headlessly from any terminal (no `DISPLAY`/`WAYLAND_DISPLAY` required), or expose your saved connections to AI agents via `dbmng mcp`.
- **Native desktop performance** — GPUI rendering, virtualized result grids, bounded row buffers, 0% idle CPU, and disk-streamed execution for multi-GB SQL dumps.
- **Multi-database explorer** — Lazy-loading tree for databases, schemas, tables, views, columns, keys, indexes, constraints, and routines, with per-database introspection and privilege-aware filtering.
- **Table Structure Inspector, DDL & ER Diagrams** — Inspect Columns, Keys & Constraints, Indexes, Triggers, and syntax-highlighted DDL (`CREATE TABLE` / `CREATE VIEW` / indexes) with one-click **Copy DDL** and **Open in Tab**, or open an interactive **ER Diagram** schema viewer with pan/zoom, FK relationship edges, and Mermaid/SVG export.
- **SSH Tunnels, Environment Tags & Session Monitor** — Connect through pure-Rust SSH tunnels (`russh`, agent / key file / password), organize connections with environment tags (`dev` / `staging` / `prod`), sidebar grouping, and secret-free JSON export/import, and inspect or terminate running server queries with the Active Sessions monitor (**Kill Query**).
- **Smart query editor** — Tree-sitter SQL highlighting, catalog-backed autocomplete with table-alias resolution and FK-aware `JOIN` suggestions, SQL formatting (`⌘⇧F` / `Ctrl+Shift+F`), live syntax diagnostics, `:param` / `{{var}}` parameter substitution, dialect-aware `EXPLAIN` / `EXPLAIN ANALYZE`, and safe-mode warnings for destructive statements (`UPDATE`/`DELETE` without `WHERE`, `DROP`, `TRUNCATE`, `FLUSHALL`).
- **Multi-statement scripts & multi-result sets** — Run selected SQL, the statement at the cursor, or an entire script with per-statement result tabs, structured execution logs, and stop-on-error.
- **Real SQL files & huge dump streaming** — Open and save `.sql` files with external-change detection and unsaved recovery. Files over 256 KB open instantly in Safe Preview Mode and stream-execute directly from disk with live progress and `Esc` cancellation.
- **Explicit per-tab sessions** — Share a connection across tabs or isolate any tab into its own independent session and database/schema context with explicit transaction controls (`Begin`, `Commit`, `Rollback`).
- **Fast result grid, Value Viewer & export** — Sort, filter, paginate, jump across foreign-key references, inspect cells or full multi-row `QUERY PLAN` columns in a resizable Value Viewer (with Pretty JSON & whitespace trimming), copy cells or full rows (`⌘C` / `⌘⇧C`, JSON, SQL `INSERT`, TSV, CSV), and export results to CSV, JSON, JSONL, or SQL `INSERT`.
- **Graphite Flat light & dark themes** — Pure neutral monochrome gray surfaces with 1px separators, Command Palette (`⌘K` / `Ctrl+K`), Saved Queries, Query History, and OS-keyring password storage.

---

## Databases

| Engine | Support |
| --- | --- |
| **PostgreSQL** | Native async driver, TLS, multi-database catalog & per-tab DB/schema switching, native view & table DDL |
| **MySQL** | Native async driver, TLS, `SHOW CREATE TABLE` DDL, transactions & query cancellation |
| **MariaDB** | Dedicated provider with MariaDB capabilities (`RETURNING`), TLS, and native DDL |
| **SQLite** | Bundled SQLite (zero server required), native OS file picker, `:memory:` support, `sqlite_master` DDL |
| **DuckDB** | Bundled DuckDB (`parquet` + `json` extensions built in, zero server required), native OS file picker, `.duckdb` / `:memory:` support, `duckdb_*()` catalog & DDL, read-only mode, `EXPLAIN (FORMAT JSON)`, transactions & query interruption |
| **CockroachDB** | Distributed SQL via PostgreSQL wire protocol (default port `26257`), TLS, transactions & DDL |
| **TiDB** | Distributed HTAP SQL via MySQL wire protocol (default port `4000`), TLS, transactions & DDL |
| **ClickHouse** | Official `clickhouse-rs` streaming client (`JSONCompactEachRowWithNamesAndTypes` + LZ4), `system.*` catalog, `SHOW CREATE TABLE` DDL, `KILL QUERY` cancel |
| **SQL Server (MSSQL)** | Pure-Rust async TDS (`tiberius` + `rustls`), `sys.*` / `INFORMATION_SCHEMA` catalog, triggers, T-SQL pagination & transactions |
| **Oracle** | Official pure-Rust thin-mode `oracledb` driver (zero Instant Client required), Easy Connect / TCPS / TNS, `ALL_*` catalog, triggers, `EXPLAIN PLAN FOR` & transactions |
| **MongoDB** | Official pure-Rust async `mongodb` driver (`rustls` + `mongodb+srv://`), `db.<collection>.<op>(...)` shell syntax & JSON commands, cursor streaming, BSON→table flattening, real `createCollection` + `createIndex` DDL & index introspection |
| **Redis** | Pure-Rust async RESP (`redis-rs` + `rustls`), prefix-grouped `SCAN` key explorer, key inspector (`TYPE`/`TTL`/encoding/length), tabular command console & read-only guard |
| **Valkey** | Dedicated Valkey provider over RESP + `rustls` TLS with full key inspection, tabular command output, CLI & MCP support |

---

## CLI

`dbmng` dispatches CLI subcommands headlessly before initializing GPUI, sharing your saved profiles, OS keyring credentials, and query history (`dbmng.db` in WAL mode). Data goes to `stdout`; timing stats and errors go to `stderr` so output pipes cleanly to `jq`, `awk`, or `csv` tools.

```sh
# Manage saved connections (list, add, edit, show, test, delete, export, import)
dbmng connections
dbmng connections add --name "Analytics" --engine duckdb --database ./analytics.duckdb
dbmng connections test "Analytics"

# Inspect tables and DDL
dbmng tables -c "Local PostgreSQL" -d dbmng_dev
dbmng describe -c "Local PostgreSQL" -d dbmng_dev orders --ddl

# Run queries (table, csv, json, jsonl; supports --read-only, --limit, --var, or stdin SQL)
dbmng query -c "Local PostgreSQL" -d dbmng_dev --read-only "SELECT * FROM orders LIMIT 10"
dbmng query -c "Local PostgreSQL" -d dbmng_dev --var status=paid "SELECT * FROM orders WHERE status = :status"
dbmng query -c ./app.db -f json "SELECT count(*) AS total FROM events"
dbmng query -c ./analytics.duckdb -f json "SELECT * FROM read_parquet('events.parquet') LIMIT 10"
echo "SELECT 1" | dbmng query -c :memory: -f csv

# Stream-execute a SQL file from disk (optional --tx for BEGIN/COMMIT with rollback on error)
dbmng run migration.sql -c "Local PostgreSQL" -d dbmng_dev --tx
```

Connection targets (`-c` / `--connection`) accept a saved profile name, UUID, or an ad-hoc SQLite / DuckDB file path (`.db`, `.sqlite`, `.duckdb`, `.ddb`) or `:memory:`.

---

## MCP Server

Configure your connections once in the `dbmng` desktop app and expose them to **Claude**, **Antigravity (`agy`)**, **Codex**, or any stdio MCP client with zero passwords in JSON config:

```json
{
  "mcpServers": {
    "dbmng": {
      "command": "dbmng",
      "args": ["mcp"]
    }
  }
}
```

### Tools

`dbmng mcp` exposes **2 tools** designed to minimize LLM round-trips:

- **`inspect`** — Omit `connection` to list saved profiles (local SQLite only; never connects to remote servers). Pass `connection` to get databases and tables in one call (automatically skips empty maintenance DBs like Postgres `postgres` and includes inline column types for `<= 15` tables). Pass `tables: [...]` to fetch full `CREATE TABLE` DDL for one or more tables in one call.
- **`query`** — Execute queries (SQL, Redis commands, MongoDB queries) over lazy reusable sessions with bounded `max_rows` (default `100`, max `1000`), `4 KB` per-cell truncation, `truncated` indicator, and `duration_ms`.

### Safety flags

- **Read-only by default:** Blocks DML, DDL, mutating CTEs, `SELECT INTO`, and `PRAGMA` writes via a dialect-aware AST check. Pass `--allow-write` to opt in.
- **Connection allowlist:** Pass `-c <name>` (repeatable) to expose only specific connections (e.g. `["mcp", "-c", "Local PostgreSQL"]`).
- **Row cap:** Pass `--max-rows <N>` (default `100`, max `1000`).

---

## Keyboard shortcuts

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| `⌘⏎` | `Ctrl+Enter` | Run selected SQL or statement at cursor |
| `⌘⇧⏎` | `Ctrl+Shift+Enter` | Run entire script (or stream large file from disk) |
| `⌘⇧L` | `Ctrl+Shift+L` | Select current SQL statement |
| `⌘⇧F` | `Ctrl+Shift+F` | Format SQL |
| `Esc` | `Esc` | Cancel running query / stream or close overlay |
| `⌘K` / `⌘⇧P` | `Ctrl+K` / `Ctrl+Shift+P` | Open Command Palette |
| `⌘N` | `Ctrl+N` | New database connection |
| `⌘T` | `Ctrl+T` | New query tab |
| `⌘W` | `Ctrl+W` | Close tab or modal |
| `⌘⇧T` | `Ctrl+Shift+T` | Reopen closed tab |
| `⌘O` | `Ctrl+O` | Open `.sql` file |
| `⌘S` / `⌘⇧S` | `Ctrl+S` / `Ctrl+Shift+S` | Save / Save As `.sql` file |
| `⌘B` | `Ctrl+B` | Toggle Database Explorer |
| `⌘J` | `Ctrl+J` | Toggle Results / Inspector panel |
| `⌘C` / `⌘⇧C` | `Ctrl+C` / `Ctrl+Shift+C` | Copy selected cell / full row (TSV) in result grid |

---

## Build from source

Requires stable Rust (edition 2024) and platform GUI libraries (on Linux: Wayland, `xkbcommon`, `vulkan`, `fontconfig`, `alsa`, `dbus`, `pkg-config`, `cmake`).

```sh
git clone https://github.com/ferdzo/dbmng.git
cd dbmng
cargo run --release --bin dbmng
```

<details>
<summary>Development & testing</summary>

```sh
# Start local Postgres 17 & MySQL 8.4 fixtures (optional — only needed for integration tests)
docker compose up -d --wait

# Run all workspace unit & integration tests
cargo test --workspace
```

See [AGENTS.md](AGENTS.md), [docs/architecture.md](docs/architecture.md), [docs/decisions.md](docs/decisions.md), and [design/DESIGN.md](design/DESIGN.md) for architecture, coding conventions, and design details.

</details>

---

## License

Licensed under the [MIT License](LICENSE).
