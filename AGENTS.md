# AGENTS.md — Developing `dbmng`

This file documents the architecture, coding conventions, UI rules, and workflow for continuously developing **dbmng** (native Rust + GPUI desktop SQL IDE, headless CLI, and MCP server shipped in one binary).

---

## 1. Architecture & Crate Boundaries

`dbmng` ships as **one executable** (`dbmng`) with three thin interfaces (`ui`, `cli`, `mcp`) calling a shared headless core (`dbmng-core`) in-process. No mandatory daemon or IPC layer.

```
crates/
├── database/       # Pure traits, types, CatalogCache, ProviderRegistry (no drivers, no GPUI)
├── providers/*     # 14 engines across 12 provider crates (postgres, mysql, mariadb, sqlite, cockroachdb, tidb, clickhouse, mssql, redis/valkey, mongodb, oracle, scylla/cassandra)
├── sql-engine/     # Dialect-aware lexer, statement splitting, diagnostics, completion, read-only SQL checks
├── result-engine/  # Bounded ResultBuffer, zero-copy sort/filter/paging, cell formatting, CSV/JSON export
├── storage/        # Local SQLite (WAL + busy_timeout=5000) & OS keyring CredentialStore
├── core/           # Headless DbmngCore (zero GPUI): profiles, credentials, sessions, execution, catalog, shutdown
└── app/            # Single `dbmng` binary: main.rs dispatches cli / mcp BEFORE GPUI init; ui/ is desktop GPUI
```

**Hard boundary rules:**
- `database`, `sql-engine`, `result-engine`, `storage`, `providers/*`, and `core` must **never** depend on `gpui-kit` or any GUI crate.
- `database`, `sql-engine`, `result-engine`, and `storage` must **never** depend on concrete provider crates.
- `main.rs` must parse CLI/MCP arguments **before** calling `gpui_kit::application()` so headless invocations work without `DISPLAY`/`WAYLAND_DISPLAY` and with minimal startup time/RAM.

---

## 2. Idiomatic Rust & File Hygiene

- **Keep `lib.rs` and `mod.rs` thin:** module declarations, `pub use` re-exports, and top-level struct/constructors only.
- **One concern per module (~50–250 lines):** split cohesive domains into small files rather than growing monoliths:
  - `crates/core/src/`: `lib.rs`, `error.rs`, `providers.rs`, `profiles.rs`, `sessions.rs`, `execution.rs`, `catalog.rs`, `file_runner.rs`, etc.
  - `crates/app/src/cli/`: `mod.rs`, `connections.rs`, `query.rs`, `run.rs`, `tables.rs`, `describe.rs`, `format.rs`.
  - `crates/app/src/mcp/`: `mod.rs`, `protocol.rs`, `tools.rs`.
- **Progressively shrink `crates/app/src/workspace.rs`:** do not add new business logic to `workspace.rs`; put orchestration in `dbmng-core` and keep GPUI focused on presentation, focus, and window state.
- **Zero compiler warnings** in `dbmng-core`, `dbmng-storage`, `dbmng-sql-engine`, `dbmng-result-engine`, and `dbmng-app`.

---

## 3. Performance, Concurrency & Safety

- **Streaming & backpressure:** Always stream query rows through bounded `mpsc` channels (`QueryOptions`). Never materialize unbounded result sets in memory.
- **Automatic cancellation:** Dropping an `ExecutionStream` early (CLI piped to `head`, tab closed, MCP disconnect) must cancel the underlying server-side query via `QueryCanceller`.
- **Graceful shutdown:** Always cancel in-flight executions and close live sessions cleanly on exit (`Ctrl+C`, stdin EOF, window close). Never implicitly commit open transactions.
- **Large SQL files:** Keep Safe Preview Mode in desktop (`256 KB` threshold / `64 KB` preview / `16 KB` line cap, `.soft_wrap(false)`) and stream-execute huge dumps from disk in `dbmng-core`.
- **SQLite concurrency:** `LocalStore` uses `PRAGMA journal_mode = WAL`, `PRAGMA busy_timeout = 5000`, and `PRAGMA synchronous = NORMAL` so desktop, CLI, and MCP can safely share `dbmng.db`. Never hold the `LocalStore` mutex across an `.await`.
- **MCP safety:** `dbmng mcp` is **read-only by default** (`--allow-write` to opt in), uses bounded `max_rows` + cell truncation, and never exposes passwords or secrets.

---

## 4. UI & Design System (Graphite v0.4.0 Flat)

- **Pure neutral monochrome grays** in both `design/tokens/graphite-dark.json` and `design/tokens/graphite-light.json` — **no blue accents, focus rings, or blue-slate tints**. Semantic color is reserved strictly for status (`success`, `warning`, `error`), SQL syntax, and official database vendor logos.
- **Flat geometry:** Continuous edge-to-edge surfaces, square panels, 1px separators (`border_default` / `border_strong`), zero panel gaps, zero drop shadows, transparent toolbar controls, flush square tabs with 2px bottom accent, no grid zebra striping.
- **UI Restraint Rules** (see `design/DESIGN.md`):
  - No perpetual normal-state badges (`Connected`, `Shared`).
  - No context-leaking copy (never mention internal storage/threading/architecture in UI text).
  - No redundant explainer sentences beneath self-explanatory buttons.
  - Plain, literal voice; no emojis or decorative gradients.
- **Database logos:** **Never hand-draw SVG logos.** Always use official Devicon / Simple Icons monochrome SVGs or ask the user.

---

## 5. Git, Releases & Verification Workflow

- **Branching:** Never push or merge directly to `develop` or `master`. Always branch from `origin/develop` and open a PR against `develop`.
- **Conventional Commits** (`release-please` runs on `develop`):
  - `feat:`, `fix:`, `perf:` → visible in changelog and trigger a release PR.
  - `refactor:`, `docs:`, `chore:`, `ci:`, `test:` → hidden in `release-please-config.json` (do not trigger releases).
- **Linux binary compatibility:** Release builds run on `ubuntu-22.04` (glibc 2.35) so binaries run across older and newer Linux distros.
- **Before pushing any PR:**
  - Run `cargo test` on modified crates (and `--workspace` when touching shared contracts).
  - Run `cargo check --bin dbmng` and confirm zero new warnings.
  - For CLI/MCP changes, verify headless execution with `DISPLAY= WAYLAND_DISPLAY=`.
  - **Local Cargo parallelism:** Always cap local `cargo` commands (`check`, `test`, `build`, `clippy`) to at most 4 jobs (`-j 4` or `CARGO_BUILD_JOBS=4`) so compilation does not saturate all CPU cores and freeze the workstation.
