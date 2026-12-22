# dbmng Architecture

`dbmng` ships as a single executable (`dbmng`) with three thin interfaces (`ui`, `cli`, `mcp`) in `crates/app` calling a shared headless composition root (`crates/core`) in-process. Strict unidirectional dependency boundaries keep database connectivity, SQL intelligence, result management, and persistence independent of the GPUI desktop application.

## Crate Dependency Graph

```text
                ┌─────────────────────┐
                │     crates/app      │  ui (gpui-kit) · cli · mcp
                └──────────┬──────────┘
       ┌───────────────────┼───────────────────┐
       ▼                   ▼                   ▼
┌─────────────┐     ┌──────────────┐     ┌───────────────┐
│ crates/core │     │result-engine │     │  sql-engine   │
└──────┬──────┘     └──────┬───────┘     └───────┬───────┘
       ├─────────┬─────────┼──────────┐          │
       ▼         ▼         ▼          ▼          │
┌────────────┐ ┌───┐ ┌──────────┐ ┌────────┐     │
│providers/* │ │   │ │ storage  │ │  sql-  │◄────┘
│(12 crates, │ │   │ └────┬─────┘ │ engine │
│14 engines) │ │   │      │       └────────┘
└─────┬──────┘ │   │      │
      └────────┴───┴──────┘
                 ▼
       ┌─────────────────────┐
       │   crates/database   │  Core traits, types, catalog, errors
       └─────────────────────┘
```

### Enforced Boundaries
- `crates/database`: Zero UI or driver dependencies. Defines `DatabaseEngine`, `ProviderDescriptor`, `ConnectionConfig`, `TlsConfig`, `DbValue`, `ColumnMeta`, `DatabaseCapabilities`, `StructuredDbError`, `Catalog` (databases, namespaces, tables, views, columns, keys, indexes, constraints, routines), and async traits (`DatabaseProvider`, `DatabaseSession`, `CatalogProvider`, `QueryCanceller`, `ProviderRegistry`).
- `crates/providers/*` (12 crates covering 14 engines: `postgres`, `mysql`, `mariadb`, `sqlite`, `cockroachdb`, `tidb`, `clickhouse`, `mssql`, `redis`/`valkey`, `mongodb`, `oracle`, `scylla`/`cassandra`): Pluggable database provider crates implementing `DatabaseProvider` and `DatabaseSession` using native drivers. Each provider self-describes its display name, description, search aliases, icon asset, brand color, default port/username, capabilities, and namespace-switching logic via `ProviderDescriptor` and `DatabaseSession::switch_namespace`. Never imported by `database`, `sql-engine`, `result-engine`, or `storage`.
- `crates/sql-engine`: Depends only on `crates/database` (for `DatabaseEngine` and cached `Catalog` types) + `sqlparser`. Completely decoupled from network/driver I/O.
- `crates/result-engine`: Depends only on `crates/database` (for `DbValue`, `ColumnMeta`). Handles bounded streaming buffers, backpressure, pagination, client-side sorting/filtering, NULL/type-aware formatting, and CSV, JSON, JSONL, and SQL INSERT exports.
- `crates/storage`: Depends on `crates/database` (for `ConnectionConfig`). Manages SQLite local persistence and OS keyring credential isolation.
- `crates/core`: Headless composition root (`DbmngCore`) with zero UI/GPUI dependencies. Registers all 14 database engines via `ProviderRegistry` in `crates/core/src/providers.rs`, and owns profiles, credentials, sessions, streaming execution, cancellation, catalog access, and disk-streamed SQL file execution. Adding a new database engine only requires adding a crate under `crates/providers/<engine>` and registering it in `crates/core/src/providers.rs` — UI views read provider metadata from `ProviderRegistry` and behavioral differences from `DatabaseCapabilities` and `NamespaceModel`.
- `crates/app`: Single `dbmng` binary dispatching headless `cli` and `mcp` commands before initializing GPUI for the desktop `ui`.

## Namespace Model Unification

PostgreSQL uses a 2-level hierarchy (`database -> schema -> objects`, e.g., `dbmng_dev.public.users`), whereas MySQL treats databases and schemas as a single namespace (`database/schema -> objects`, e.g., `dbmng_dev.users`).

`crates/database` models this cleanly via `NamespaceModel`:
- `DatabaseAndSchema` (PostgreSQL): Explorer shows `Database -> Schema -> Tables / Views / Functions`.
- `DatabaseAsSchema` (MySQL): Explorer shows `Database -> Tables / Views / Functions` (with `schema = database` internally).

Both the explorer tree and the SQL intelligence engine consume the same `Catalog` API without engine-specific conditionals scattered across the UI.
