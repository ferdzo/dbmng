# dbmng

**A native desktop workspace for SQL and databases.**

Connect to a database, explore its schema, write queries, and inspect results in one compact interface. dbmng is built in Rust with GPUI, with a keyboard-driven workflow inspired by DataGrip and Zed.

> **Early development · v0.1.0**
> Build from source using the instructions below. Features and database support are still evolving; see [current limitations](#current-limitations) before relying on a workflow.

![dbmng light-theme workspace with a database explorer, SQL editor, and results panel](docs/images/workspace.png)

*Light-theme workspace from an earlier development build. Newer builds include additional database providers.*

[Install](#install) · [Get started](#get-started) · [Connect a database](#connect-your-first-database) · [Shortcuts](#keyboard-shortcuts) · [Development](#development)

## What you can do

- **Explore databases.** Browse databases, schemas, tables, views, columns, keys, indexes, constraints, and routines through a lazy-loading explorer. Available objects depend on the provider.
- **Work in SQL tabs.** Keep multiple queries open with syntax highlighting, diagnostics, and catalog-backed autocomplete, including table-alias resolution. Run selected SQL, the statement at the cursor, or the entire script.
- **Inspect query results.** Sort and filter fetched rows, paginate, copy cells or rows, and export CSV. The result grid uses virtualization and a configurable row cap, with a default of 50,000 buffered rows.
- **Control your session.** Use transaction controls and cancel active queries where the provider supports them.
- **Keep your workspace.** Store connection profiles, saved queries, query history, preferences, and workspace tabs locally. Switch between light and dark themes, or use the command palette to find connections and actions.

## Database support

| Database | Implementation | Coverage in this repository |
| --- | --- | --- |
| PostgreSQL | Native async driver with TLS | Live integration tests and a seeded PostgreSQL 17 demo |
| MySQL | Native async driver with TLS | Live integration tests and a seeded MySQL 8.4 demo |
| MariaDB | Dedicated provider using the MySQL protocol implementation | Provider metadata/capability unit test; no dedicated live test suite |
| SQLite | Local database files or an in-memory database, using bundled SQLite | Provider tests; no server required |

Provider registration supplies the connection picker's names, logos, defaults, and capabilities. Support for one engine does not imply identical SQL syntax or features across engines.

## Get started

### Install

**Linux & macOS:**

```sh
curl -fsSL https://raw.githubusercontent.com/ferdzo/dbmng/develop/scripts/install.sh | sh
```

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/ferdzo/dbmng/develop/scripts/install.ps1 | iex
```

Or download a prebuilt archive directly from [GitHub Releases](https://github.com/ferdzo/dbmng/releases/latest).

Optional environment variables: `DBMNG_VERSION=v0.1.0` to pin a version, `DBMNG_INSTALL_DIR=/custom/bin` to choose the install directory.

### Requirements

The documented desktop setup targets **Linux with Wayland**. Other desktop platforms have not been verified here.

Install:

- A current stable Rust toolchain with Cargo and Rust edition 2024 support.
- A C/C++ build toolchain and `pkg-config`.
- Development libraries for Wayland, xkbcommon, Fontconfig, FreeType, and D-Bus. Package names vary by distribution.

Docker Compose is optional. You only need it for the bundled PostgreSQL/MySQL demo and live integration tests. You can connect to your own server or open a SQLite file without Docker.

### Build and launch

```bash
git clone https://github.com/ferdzo/dbmng.git
cd dbmng
cargo run --locked --bin dbmng
```

For an optimized build:

```bash
cargo run --locked --release --bin dbmng
```

The first build compiles the native UI and database dependencies and can take several minutes.

### Connect your first database

1. Choose **Database → New Connection**, click the explorer's **+**, or press **Ctrl+N**.
2. Search for and select a database engine.
3. For a server connection, enter the host, port, database, username, and password. Configure TLS as required by your server. For SQLite, enter a local file path or use `:memory:` for a temporary database.
4. Choose **Test Connection**, then **Save & Connect**. **Save Only** stores the profile without connecting.
5. Expand the connection in the explorer and open a table, or create a query tab with **Ctrl+T**.

Try a query supported by all four providers:

```sql
SELECT 1 AS hello;
```

Press **Ctrl+Enter** to run selected SQL, or the statement at the cursor when nothing is selected. A statement can span multiple lines. Use **Ctrl+Shift+Enter** to run a whole script.

### Try the bundled demo

From the repository root:

```bash
docker compose up -d --wait
```

The demo includes sample tables, views, relationships, and data types.

| Setting | PostgreSQL | MySQL |
| --- | --- | --- |
| Host | `127.0.0.1` | `127.0.0.1` |
| Port | `15432` | `13306` |
| Database | `dbmng_dev` | `dbmng_dev` |
| Username | `dbmng` | `dbmng` |
| Password | `dbmng_dev_password` | `dbmng_dev_password` |

Create a connection using those values. The provider's standard default port differs from the demo's mapped port. These credentials are for local development.

For example, run:

```sql
SELECT * FROM users LIMIT 100;
```

Stop the demo containers when finished:

```bash
docker compose stop
```

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+Enter` | Run selected SQL, or the statement at the cursor |
| `Ctrl+Shift+Enter` | Run the entire script |
| `Esc` | Cancel the active query or dismiss an overlay, depending on context |
| `Ctrl+T` | New query tab |
| `Ctrl+W` | Close the active tab |
| `Ctrl+Shift+T` | Reopen a closed tab |
| `Ctrl+S` | Save the current query |
| `Ctrl+N` | New database connection |
| `Ctrl+K` | Open the command palette |
| `Ctrl+B` | Toggle the sidebar |
| `Ctrl+J` | Toggle the results panel |

Switch themes through View or the command palette. Saving a query uses dbmng's local query store; it is not a general SQL file editor workflow.

## Results, exports, and local data

**Filtering and sorting apply to fetched results.** They do not rewrite your query or search the entire server-side table. The default 50,000-row cap limits the rows you can inspect and export; it is a row-count bound, not a fixed memory budget.

**CSV export uses the filtered rows in their current sort order**, across the buffered result rather than just the current page. It does not fetch additional rows from the database. The app writes a timestamped `dbmng_export_*.csv` file to your Downloads folder and reports its path in the status bar. It falls back to your home folder if Downloads is unavailable. CSV represents NULL as an empty field.

On Linux, dbmng keeps application data under `$XDG_DATA_HOME/dbmng`, normally `~/.local/share/dbmng`:

| Item | Storage |
| --- | --- |
| Connections, saved queries, history, preferences, workspace | `dbmng.db` |
| Passwords | OS keyring when available |
| Password fallback when the keyring is unavailable | `.credentials.json`, an unencrypted local file with owner-only permissions on Unix |

Connection profiles exclude passwords. Query text and history remain in the local application database and may contain values you type into SQL.

## Current limitations

- **PostgreSQL database browsing:** Expanding another database can inspect the connected database's catalog. Use a separate connection profile targeting the database you want to browse.
- **Grid editing:** Inline cell updates and a visual table/DDL editor are not available. Use SQL for changes.
- **Large exports:** CSV includes buffered results only. Direct streaming export of an entire query is not implemented.
- **TLS client certificates:** PostgreSQL client-certificate authentication is not wired up. The existing TLS modes do not provide mTLS support.
- **X11:** The default UI configuration enables Wayland. X11 requires the `x11` feature on `gpui-kit` in the root `Cargo.toml`, plus the xkbcommon X11 development library.

## Development

The Cargo workspace keeps database access, SQL intelligence, results, and persistence separate from the native UI.

| Directory | Responsibility |
| --- | --- |
| `crates/app` | GPUI desktop interface and benchmark runner |
| `crates/database` | Shared provider, session, catalog, value, and capability contracts |
| `crates/providers` | PostgreSQL, MySQL, MariaDB, and SQLite implementations |
| `crates/sql-engine` | Tokenization, statement ranges, diagnostics, and autocomplete |
| `crates/result-engine` | Result buffering, sorting, filtering, pagination, and CSV |
| `crates/storage` | Local SQLite persistence and credential storage |
| `design` | Graphite specification, theme tokens, and interactive HTML reference |

Run the core unit tests without database servers:

```bash
cargo test --locked -p dbmng-database -p dbmng-sql-engine -p dbmng-result-engine -p dbmng-storage
```

For the full workspace suite, start the seeded demo databases first. Integration tests expect those fixtures and exercise writes, transactions, and cancellation:

```bash
docker compose up -d --wait
cargo test --locked --workspace
```

Run the benchmark script with the demo databases available:

```bash
./scripts/benchmark.sh
```

See [architecture](docs/architecture.md), [technical decisions](docs/decisions.md), and [recorded benchmark results](docs/benchmarks.md). Recorded measurements describe one environment; they are not performance guarantees. For UI work, start with the [Graphite design specification](design/DESIGN.md). Open `design/reference.html` in a browser to explore the illustrative design.

### Report an issue or contribute

[Open an issue](https://github.com/ferdzo/dbmng/issues) with your operating system, display session (Wayland/X11), database engine/version, reproduction steps, and expected behavior. Include a screenshot for UI problems and remove credentials or private query data from logs.

For a change, describe the user-visible behavior and how you verified it. Keep database-specific behavior in providers and preserve the SQL and result engines' independence from the UI.
