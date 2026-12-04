# dbmng Benchmark Results

All measurements below were collected on **Linux (Fedora 44, x86_64, kernel 7.2.13)** against local Docker Compose **PostgreSQL 17** and **MySQL 8.4** containers using the reproducible benchmark runner (`./scripts/benchmark.sh`, unoptimized `dev` profile build unless noted).

## Desktop Binary Footprint (Debug Build, Wayland)

| Metric | Measured Value |
|---|---|
| Idle Resident Memory (RSS) | **26.4 MB** (`26,392 KB`) |
| Idle CPU | **0.0%** |

## SQL Intelligence Engine (200 Cached Tables, 1,000 Iterations)

| Operation | Latency |
|---|---|
| Lex / Syntax Highlighting | **81.8 µs/op** |
| Statement Boundary Splitting | **93.8 µs/op** |
| Autocomplete + Alias Resolution | **286.5 µs/op** |
| `sqlparser` Syntax Diagnostics | **271.4 µs/op** |

All SQL intelligence operations complete in under **0.3 ms** even in debug builds, ensuring zero UI stutter on keystrokes.

## PostgreSQL 17 (Docker Local)

| Workload | Measured Value |
|---|---|
| Connection establishment | **162.15 ms** |
| `SELECT 1` latency (p50 / p95, 50 iters) | **0.29 ms / 0.84 ms** |
| Stream 50,000 rows (`ResultBuffer` bounded channel) | **746.5 ms (66,979 rows/sec)** |
| Zero-copy indexed sort (50,000 rows) | **2.21 ms** |
| Client-side full-row filter (50,000 rows) | **334.62 ms** |
| CSV export (50,000 rows, 1.47 MB) | **370.97 ms** |

## MySQL 8.4 (Docker Local)

| Workload | Measured Value |
|---|---|
| Connection establishment | **6.06 ms** |
| `SELECT 1` latency (p50 / p95, 50 iters) | **0.19 ms / 0.28 ms** |
| Stream 10,000 rows (`ResultBuffer` bounded channel) | **113.1 ms (88,441 rows/sec)** |

## Reproducing

```bash
docker compose up -d --wait
./scripts/benchmark.sh
```
