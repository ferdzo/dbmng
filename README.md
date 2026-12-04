# dbmng

A native, lightweight desktop database IDE written in Rust with **GPUI** (`gpui-kit`), inspired by DataGrip's database workflow and Zed's speed and responsiveness.

No Electron, no browser runtime, no JVM, and no external backend service.

## Features

- **Native PostgreSQL & MySQL providers**: Pure-Rust async drivers (`tokio-postgres` + `rustls`, `mysql_async` + `rustls`) behind clean, engine-agnostic internal traits.
- **Persistent sessions & transactions**: Explicit `BEGIN`, `COMMIT`, `ROLLBACK` controls with live transaction state tracking and out-of-band query cancellation (`CancelToken` for PostgreSQL, `KILL QUERY` for MySQL).
- **Unified database & schema explorer**: Lazily loads databases, schemas/namespaces, tables, views, columns, primary/foreign keys, indexes, constraints, and functions/procedures — seamlessly adapting to PostgreSQL's `Database -> Schema -> Objects` model and MySQL's `Database -> Objects` model.
- **Tabbed SQL editor**: Powered by GPUI's `Editor` with `tree-sitter-sql` syntax highlighting, line numbers, cursor-scoped statement execution (`Ctrl+Enter`), non-blocking `sqlparser` syntax diagnostics, and catalog-backed autocomplete with table alias resolution.
- **Virtualized, bounded result grid**: Streams query results incrementally through bounded Tokio channels with backpressure, renders O(visible rows) via GPUI `uniform_list`, supports zero-copy indexed column sorting, live filtering, pagination, cell/row selection, clipboard copy (cell & TSV row), NULL/type-aware formatting, and CSV export.
- **Local persistence & isolated credentials**: SQLite (`rusqlite`) stores connections, saved queries, query history, theme/preferences, and workspace tabs; passwords are stored separately via the OS keyring (`keyring` / Linux Secret Service) with an owner-only (`0600`) fallback for headless environments.
- **Dark & Light themes** + essential keyboard shortcuts.

## Workspace Architecture

See [docs/architecture.md](docs/architecture.md) and [docs/decisions.md](docs/decisions.md) for full details.

```text
crates/
  database/           # Core traits, ProviderDescriptor, DbValue, capabilities, NamespaceModel, CatalogCache
  providers/
    postgres/         # Native PostgreSQL provider (tokio-postgres + rustls)
    mysql/            # Native MySQL provider (mysql_async + rustls)
  sql-engine/         # Dialect-aware lexer, statement splitter, diagnostics, alias-aware autocomplete
  result-engine/      # Bounded streaming buffer, indexed sort/filter, pagination, CSV export
  storage/            # Local SQLite persistence + OS keyring credential store
  app/                # Native GPUI desktop application (gpui-kit) + benchmark runner
```

## Quick Start

### 1. Prerequisites (Linux)

- Rust toolchain (`rustup`, Rust 1.88+ / Edition 2024)
- Docker & Docker Compose (for local PostgreSQL 17 & MySQL 8.4 dev/test instances)
- Linux Wayland/graphics dev libs (`wayland`, `xkbcommon`, `fontconfig`, `freetype`, `dbus`).
  - Note: By default `dbmng` builds with GPUI's native **Wayland** backend. If you run on X11, install `libxkbcommon-x11-devel` (Fedora) / `libxkbcommon-x11-dev` (Ubuntu) and enable the `"x11"` feature on `gpui-kit` in `Cargo.toml`.

### 2. Start Reproducible Dev Databases

```bash
docker compose up -d --wait
```

This starts:
- **PostgreSQL 17** on `127.0.0.1:15432` (`dbmng` / `dbmng_dev_password` / `dbmng_dev`)
- **MySQL 8.4** on `127.0.0.1:13306` (`dbmng` / `dbmng_dev_password` / `dbmng_dev`)

Both are pre-seeded with schemas, tables, views, foreign keys, indexes, constraints, functions, and diverse data types (`docker/postgres/init.sql`, `docker/mysql/init.sql`).

### 3. Build & Run

```bash
cargo run --bin dbmng
# Or optimized release build:
cargo run --release --bin dbmng
```

On first launch, `dbmng` pre-populates the two local Docker connections in the sidebar so you can immediately connect, browse schemas, run queries, and test autocomplete.

### 4. Run Tests

```bash
# All unit tests + live PostgreSQL & MySQL integration tests:
cargo test --workspace
```

### 5. Run Benchmarks

```bash
./scripts/benchmark.sh
```

See [docs/benchmarks.md](docs/benchmarks.md) for measured results.

## Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+Enter` / `Cmd+Enter` | Execute SQL statement at cursor |
| `Ctrl+Shift+Enter` | Execute all statements in tab |
| `Esc` | Cancel running query / close modal |
| `Ctrl+T` | New SQL editor tab |
| `Ctrl+W` | Close active tab |
| `Ctrl+S` | Save current query |
| `Ctrl+N` | New database connection |
| `Ctrl+Shift+T` | Toggle Dark / Light theme |

## Documented Limitations & Unresolved Technical Decisions

1. **PostgreSQL cross-database schema browsing**: PostgreSQL restricts catalog queries (`pg_namespace`, `pg_class`) to the currently connected database. Expanding a *different* database in the explorer currently inspects the active connection's catalog unless a dedicated per-database session is opened. Planned improvement: lazy per-database pooled sessions when expanding non-current PostgreSQL databases.
2. **Wayland vs X11 feature selection**: `gpui-kit` is configured for native Wayland on Linux by default to avoid requiring `libxkbcommon-x11-devel` on Wayland-only systems; X11 users should enable the `x11` feature in `Cargo.toml`.
3. **Inline cell editing & DDL generation**: The initial release focuses on fast read/write SQL execution, table browsing, sorting/filtering, and CSV export. Direct inline result-grid cell editing (generating `UPDATE` statements with primary-key tracking) and visual table DDL editors are deferred to a follow-up milestone.
4. **TLS client certificates (mTLS)**: `TlsConfig` already models `client_cert_path` and `client_key_path`, and server CA verification (`VerifyCa` / `VerifyFull`) is wired up; client-certificate authentication (`with_client_auth_cert`) is not yet wired in `crates/providers/postgres/src/tls.rs`.
5. **Result buffer cap**: `ResultBuffer` enforces a default 50,000-row in-memory cap (`max_buffered_rows`) to guarantee bounded memory. Streaming CSV export directly from the database cursor without buffering into memory is a natural next enhancement for multi-million-row exports.
