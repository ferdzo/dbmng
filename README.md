# dbmng

**A fast, native desktop SQL IDE built in Rust.**

No Electron. No JVM. No browser runtime. Connect to PostgreSQL, MySQL, MariaDB, SQLite, CockroachDB, TiDB, ClickHouse, and SQL Server, explore schemas, inspect table structure & DDL, and run queries or multi-GB SQL dumps in one lightweight, keyboard-driven workspace.

![dbmng workspace](docs/images/workspace.png)

[Install](#install) · [Features](#features) · [Databases](#databases) · [Shortcuts](#keyboard-shortcuts) · [Build from source](#build-from-source)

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

Prebuilt binaries for **Linux (`x86_64`)**, **macOS (Apple Silicon & Intel)**, and **Windows (`x86_64`)** are also available on [GitHub Releases](https://github.com/ferdzo/dbmng/releases/latest).

> To update later, re-run the same install command. Pin a specific release with `DBMNG_VERSION=v0.1.4` or choose a custom path with `DBMNG_INSTALL_DIR=/path/to/bin`.

---

## Features

- **Native desktop performance** — GPUI UI, virtualized result grids, bounded row buffers, and disk-streamed execution for large SQL dumps.
- **Multi-database explorer** — Lazy-loading tree for databases, schemas, tables, views, columns, keys, indexes, constraints, and routines, with per-database introspection and privilege-aware filtering.
- **Table Structure Inspector & DDL** — Inspect Columns, Keys & Constraints, Indexes, and syntax-highlighted native DDL (`CREATE TABLE` / `CREATE VIEW` / indexes) with one-click **Copy DDL** and **Open in Tab**.
- **Smart SQL editor** — Tree-sitter SQL highlighting, catalog-backed autocomplete with table-alias resolution, live syntax diagnostics, and automatic multi-line active statement highlighting.
- **Multi-statement scripts & multi-result sets** — Run selected SQL, the statement at the cursor, or an entire script with per-statement result tabs, structured execution logs, and stop-on-error.
- **Real SQL files & huge dump streaming** — Open and save `.sql` files with external-change detection and unsaved recovery. Files over 256 KB open instantly in Safe Preview Mode and stream-execute directly from disk with live progress and `Esc` cancellation.
- **Explicit per-tab sessions** — Share a connection across tabs or isolate any tab into its own independent session and database/schema context with explicit transaction controls (`Begin`, `Commit`, `Rollback`).
- **Fast result grid, Value Viewer & rich copy** — Sort, filter, paginate, double-click any cell for a resizable Value Viewer with auto JSON pretty-printing, copy cells or full rows (`⌘C` / `⌘⇧C`, JSON, SQL `INSERT`, TSV, CSV), and export filtered results to CSV.
- **Light & dark Graphite themes** — Plus a keyboard-first Command Palette (`⌘K` / `Ctrl+K`), Saved Queries, Query History, and OS-keyring password storage.

---

## Databases

| Engine | Support |
| --- | --- |
| **PostgreSQL** | Native async driver, TLS, multi-database catalog & per-tab DB/schema switching, native view & table DDL |
| **MySQL** | Native async driver, TLS, `SHOW CREATE TABLE` DDL, transactions & query cancellation |
| **MariaDB** | Dedicated provider with MariaDB capabilities (`RETURNING`), TLS, and native DDL |
| **SQLite** | Bundled SQLite (zero server required), native OS file picker, `:memory:` support, `sqlite_master` DDL |
| **CockroachDB** | Distributed SQL via PostgreSQL wire protocol (default port `26257`), TLS, transactions & DDL |
| **TiDB** | Distributed HTAP SQL via MySQL wire protocol (default port `4000`), TLS, transactions & DDL |
| **ClickHouse** | Pure-Rust HTTP/HTTPS (`FORMAT JSONCompact`), `system.*` catalog, `SHOW CREATE TABLE` DDL, `KILL QUERY` cancel |
| **SQL Server (MSSQL)** | Pure-Rust async TDS (`tiberius` + `rustls`), `sys.*` / `INFORMATION_SCHEMA` catalog, T-SQL pagination & transactions |

---

## CLI & MCP

The same `dbmng` binary runs headlessly without a graphical session, sharing your saved profiles and OS keyring credentials:

```sh
dbmng connections
dbmng tables -c "Local PostgreSQL" -d dbmng_dev
dbmng describe -c "Local PostgreSQL" -d dbmng_dev orders --ddl
dbmng query -c "Local PostgreSQL" -d dbmng_dev --read-only "SELECT * FROM orders LIMIT 10"
dbmng run migration.sql -c "Local PostgreSQL" -d dbmng_dev --tx
```

To expose your saved databases to Claude, Antigravity, Codex, or any MCP client (read-only by default; pass `--allow-write` to opt in, or `-c <name>` to scope to specific profiles):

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

---

## Keyboard shortcuts

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| `⌘⏎` | `Ctrl+Enter` | Run selected SQL or statement at cursor |
| `⌘⇧⏎` | `Ctrl+Shift+Enter` | Run entire script (or stream large file from disk) |
| `⌘⇧L` | `Ctrl+Shift+L` | Select current SQL statement |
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

See [docs/architecture.md](docs/architecture.md), [docs/decisions.md](docs/decisions.md), and [design/DESIGN.md](design/DESIGN.md) for architecture and design details.

</details>

---

## License

Licensed under the [MIT License](LICENSE).
