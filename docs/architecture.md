# dbmng Architecture

`dbmng` is structured as a Cargo workspace with strict unidirectional dependency boundaries so that database connectivity, SQL intelligence, result management, and persistence can be developed, tested, and benchmarked independently of the GPUI desktop application.

## Crate Dependency Graph

```text
                ┌─────────────────────┐
                │     crates/app      │  GPUI desktop IDE (gpui-kit)
                └──────────┬──────────┘
       ┌───────────┬───────┼───────┬───────────┐
       ▼           ▼       ▼       ▼           ▼
  ┌─────────┐ ┌─────────┐ ┌─────┐ ┌───────┐ ┌─────────┐
  │postgres │ │  mysql  │ │ sql │ │result │ │ storage │
  └────┬────┘ └────┬────┘ │eng. │ │engine │ └────┬────┘
       │           │      └──┬──┘ └───┬───┘      │
       └───────────┴─────────┴────────┴──────────┘
                             ▼
                ┌─────────────────────┐
                │   crates/database   │  Core traits, types, catalog, errors
                └─────────────────────┘
```

### Enforced Boundaries
- `crates/database`: Zero UI or driver dependencies. Defines `DatabaseEngine`, `ConnectionConfig`, `TlsConfig`, `DbValue`, `ColumnMeta`, `DatabaseCapabilities`, `StructuredDbError`, `Catalog` (databases, namespaces, tables, views, columns, keys, indexes, constraints, routines), and async traits (`DatabaseProvider`, `DatabaseSession`, `CatalogProvider`, `QueryStream`).
- `crates/postgres` & `crates/mysql`: Implement `crates/database` traits using native drivers (`tokio-postgres` and `mysql_async`). Never imported by `sql-engine`, `result-engine`, or `storage`.
- `crates/sql-engine`: Depends only on `crates/database` (for `DatabaseEngine` and cached `Catalog` types) + `sqlparser`. Completely decoupled from network/driver I/O.
- `crates/result-engine`: Depends only on `crates/database` (for `DbValue`, `ColumnMeta`). Handles bounded streaming buffers, backpressure, pagination, client-side sorting/filtering, NULL/type-aware formatting, and CSV export.
- `crates/storage`: Depends on `crates/database` (for `ConnectionConfig`). Manages SQLite local persistence and OS keyring credential isolation.
- `crates/app`: Composes the subsystems through a `ProviderRegistry` (returning `Box<dyn DatabaseProvider>` / `Arc<dyn DatabaseSession>`). UI views never branch on PostgreSQL vs MySQL driver internals; behavioral differences are driven by `DatabaseCapabilities` and `NamespaceModel`.

## Namespace Model Unification

PostgreSQL uses a 2-level hierarchy (`database -> schema -> objects`, e.g., `dbmng_dev.public.users`), whereas MySQL treats databases and schemas as a single namespace (`database/schema -> objects`, e.g., `dbmng_dev.users`).

`crates/database` models this cleanly via `NamespaceModel`:
- `DatabaseAndSchema` (PostgreSQL): Explorer shows `Database -> Schema -> Tables / Views / Functions`.
- `DatabaseAsSchema` (MySQL): Explorer shows `Database -> Tables / Views / Functions` (with `schema = database` internally).

Both the explorer tree and the SQL intelligence engine consume the same `Catalog` API without engine-specific conditionals scattered across the UI.
