# Technical Decisions & Library Investigation

This document records the library evaluation and key engineering decisions made before implementing **dbmng**.

## 1. UI Framework: `gpui-kit` 0.12.0 (GPUI + GPUI Component)

- **Investigation**: Upstream `gpui` on crates.io (`0.2.2`) lags Zed's rapid development, and pulling `gpui` directly from Zed's git repository causes frequent breaking changes and version drift with component libraries. Longbridge's `gpui-kit` (`0.12.0`, formerly `gpui-component`) bundles a version-aligned `gpui`, `gpui-base`, `gpui-component`, default Lucide assets, and optional `tree-sitter-sql` support in a single cohesive dependency.
- **Decision**: Use `gpui-kit = "0.12.0"` with `default-features = false` and `features = ["gpui-pre", "component", "assets", "tree-sitter-sql"]` (Wayland is native on Linux; `"x11"` can be enabled when `libxkbcommon-x11-devel` is installed).
- **Tradeoff**: Ties the UI crate to `gpui-kit`'s GPUI snapshot rather than Zed HEAD, which is desirable for stability and reproducible builds.

## 2. Async Runtime & UI Thread Bridge: `tokio` 1.45

- **Decision**: Run all database I/O, catalog introspection, and query streaming on a dedicated multi-threaded Tokio runtime. The GPUI UI thread communicates with Tokio via bounded `tokio::sync::mpsc` channels and `cx.spawn` / async polling so no database I/O ever blocks rendering.

## 3. Native Database Drivers

### PostgreSQL: `tokio-postgres` 0.7.19 + `tokio-postgres-rustls` 0.14.0
- Pure Rust, async-native, supports binary protocol, streaming via `query_raw` (`RowStream`), structured `DbError` (SQLSTATE, severity, position, hint, detail, constraint), and native out-of-band query cancellation via `CancelToken`.
- TLS uses `rustls` with the `ring` crypto backend + `webpki-roots` (plus custom CA cert support via `rustls-pemfile`) to avoid OpenSSL/aws-lc-rs native build friction while supporting `Disable`, `Prefer`, `Require`, `VerifyCa`, and `VerifyFull`.

### MySQL: `mysql_async` 0.37.1
- Pure Rust, Tokio-native, supports streaming result sets via `QueryResult::stream`, TLS via `default-rustls-ring`, `chrono` and `rust_decimal` type decoding, and structured `ServerError` (code, SQLSTATE, message).
- Query cancellation uses `KILL QUERY <connection_id>` executed on a separate control connection using the session's `CONNECTION_ID()`.

## 4. SQL Parsing & Intelligence: `sqlparser` 0.64.0 + Custom Resilient Lexer

- **Investigation**: `sqlparser-rs` (`0.64.0`) has mature `PostgreSqlDialect` and `MySqlDialect` AST parsers, great for full statement parsing and syntax diagnostics. However, users actively typing SQL constantly produce incomplete or temporarily invalid SQL (e.g., `SELECT u. FROM users u`), where a strict parser fails.
- **Decision**: Combine a fast, infallible, dialect-aware SQL lexer/scanner (for syntax highlighting tokens, statement boundary detection with dollar-quoting/backticks/comments, cursor-scoped statement extraction, and context-aware autocomplete + alias resolution) with `sqlparser` for AST-based syntax diagnostics and deep query inspection. Parser failures never block query execution.

## 5. Result Engine & Backpressure

- **Decision**: `crates/result-engine` is completely independent of GPUI and database drivers. Queries stream `Vec<DbValue>` rows through bounded `tokio::sync::mpsc` channels (default capacity: 256 rows/batches) with a configurable in-memory window/buffer limit and explicit pause/cancel backpressure, preventing unbounded memory growth on large result sets.

## 6. Local Persistence & Credentials: `rusqlite` 0.43.0 + `keyring` 4.2.0

- **Local state**: SQLite (`rusqlite` with `bundled` feature) stores connection configs (never passwords), saved queries, query history, application preferences, and workspace state in the XDG data directory (`~/.local/share/dbmng/dbmng.db`).
- **Credentials**: Stored separately via `keyring` (`4.2.0`, using `zbus-secret-service-keyring-store` on Linux Secret Service / GNOME Keyring / KWallet). When a headless environment has no running Secret Service daemon, the credential store surfaces a clear warning and optionally falls back to an owner-only (`0600`) local file store so automated tests and headless sessions remain functional.
