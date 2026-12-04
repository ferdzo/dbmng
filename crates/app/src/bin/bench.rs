use std::time::Instant;

use dbmng_database::{
    CatalogCache, ColumnInfo, ConnectionConfig, ConnectionCredentials, DatabaseEngine,
    DatabaseProvider, NamespaceModel, QueryEvent, QueryOptions, TableDetails, TableInfo, TableKind,
};
use dbmng_mysql::MySqlProvider;
use dbmng_postgres::PostgresProvider;
use dbmng_result_engine::ResultBuffer;
use dbmng_sql_engine::{complete, diagnose, highlight, split_statements};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    println!("=== dbmng Reproducible Benchmarks ===\n");

    bench_sql_engine();
    bench_postgres().await?;
    bench_mysql().await?;

    Ok(())
}

fn bench_sql_engine() {
    let mut catalog = CatalogCache::new(NamespaceModel::DatabaseAndSchema);
    let mut tables = Vec::new();
    for i in 0..200 {
        let tname = format!("table_{i}");
        tables.push(TableInfo {
            database: "bench".into(),
            namespace: "public".into(),
            name: tname.clone(),
            kind: TableKind::Table,
            estimated_rows: Some(1000),
            comment: None,
        });
        catalog.set_table_details(
            "bench",
            "public",
            tname,
            TableDetails {
                columns: vec![
                    ColumnInfo {
                        name: "id".into(),
                        data_type: "int8".into(),
                        nullable: false,
                        default_value: None,
                        is_primary_key: true,
                        ordinal_position: 1,
                        comment: None,
                    },
                    ColumnInfo {
                        name: "email".into(),
                        data_type: "varchar".into(),
                        nullable: false,
                        default_value: None,
                        is_primary_key: false,
                        ordinal_position: 2,
                        comment: None,
                    },
                    ColumnInfo {
                        name: "created_at".into(),
                        data_type: "timestamptz".into(),
                        nullable: false,
                        default_value: None,
                        is_primary_key: false,
                        ordinal_position: 3,
                        comment: None,
                    },
                ],
                ..Default::default()
            },
        );
    }
    catalog.set_tables("bench", "public", tables);

    let sql = "SELECT t.em, t.created_at FROM public.table_42 t JOIN public.table_7 o ON o.id = t.id WHERE t.id > 100;\nSELECT 1;";
    let cursor = "SELECT t.em".len();
    let iters = 1_000;

    let t0 = Instant::now();
    for _ in 0..iters {
        let _ = highlight(sql, DatabaseEngine::Postgres);
    }
    let hl_us = t0.elapsed().as_secs_f64() * 1_000_000.0 / iters as f64;

    let t0 = Instant::now();
    for _ in 0..iters {
        let _ = split_statements(sql, DatabaseEngine::Postgres);
    }
    let split_us = t0.elapsed().as_secs_f64() * 1_000_000.0 / iters as f64;

    let t0 = Instant::now();
    for _ in 0..iters {
        let _ = complete(sql, cursor, DatabaseEngine::Postgres, Some(&catalog));
    }
    let comp_us = t0.elapsed().as_secs_f64() * 1_000_000.0 / iters as f64;

    let t0 = Instant::now();
    for _ in 0..iters {
        let _ = diagnose(sql, DatabaseEngine::Postgres);
    }
    let diag_us = t0.elapsed().as_secs_f64() * 1_000_000.0 / iters as f64;

    println!("[SQL Engine (200 cached tables, 1,000 iters)]");
    println!("  Highlight / Lex:    {hl_us:.1} µs/op");
    println!("  Statement Split:    {split_us:.1} µs/op");
    println!("  Autocomplete:       {comp_us:.1} µs/op");
    println!("  Syntax Diagnostics: {diag_us:.1} µs/op\n");
}

async fn bench_postgres() -> anyhow::Result<()> {
    let provider = PostgresProvider::new();
    let cfg = ConnectionConfig::new(
        "Bench PG",
        DatabaseEngine::Postgres,
        "127.0.0.1",
        15432,
        "dbmng",
        Some("dbmng_dev".into()),
    );
    let creds = ConnectionCredentials::with_password("dbmng_dev_password");

    let t_conn = Instant::now();
    let session = provider.connect(&cfg, &creds).await?;
    let conn_ms = t_conn.elapsed().as_secs_f64() * 1000.0;

    // Point query latency (50 iterations)
    let mut latencies_ms = Vec::with_capacity(50);
    for _ in 0..50 {
        let t = Instant::now();
        let mut h = session
            .execute_query("SELECT 1", QueryOptions::default())
            .await?;
        while let Some(ev) = h.events.recv().await {
            if matches!(ev, QueryEvent::Complete { .. } | QueryEvent::Error(_)) {
                break;
            }
        }
        latencies_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    latencies_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = latencies_ms[latencies_ms.len() / 2];
    let p95 = latencies_ms[(latencies_ms.len() * 95) / 100];

    // Large result set streaming: 50,000 rows -> ResultBuffer
    let t_stream = Instant::now();
    let mut h = session
        .execute_query(
            "SELECT g AS id, 'user_' || g AS name, (g * 1.25)::numeric(12,2) AS amount, (g % 2 = 0) AS active
             FROM generate_series(1, 50000) AS g",
            QueryOptions {
                channel_capacity: 32,
                batch_size: 512,
                max_rows: Some(50_000),
            },
        )
        .await?;
    let mut buf = ResultBuffer::new(50_000, 100);
    buf.begin_execution();
    while let Some(ev) = h.events.recv().await {
        if !buf.consume_event(ev) {
            break;
        }
    }
    let stream_ms = t_stream.elapsed().as_secs_f64() * 1000.0;
    let rows_per_sec = buf.buffered_row_count() as f64 / (stream_ms / 1000.0);

    // Client-side sort on 50,000 rows
    let t_sort = Instant::now();
    buf.toggle_sort(2);
    let sort_ms = t_sort.elapsed().as_secs_f64() * 1000.0;

    // Client-side filter on 50,000 rows
    let t_filter = Instant::now();
    buf.set_filter("user_499");
    let filter_ms = t_filter.elapsed().as_secs_f64() * 1000.0;
    let filtered_rows = buf.visible_row_count();

    // CSV export of filtered view
    buf.set_filter("");
    let t_csv = Instant::now();
    let mut sink = Vec::new();
    buf.export_csv(&mut sink)?;
    let csv_ms = t_csv.elapsed().as_secs_f64() * 1000.0;

    println!("[PostgreSQL 17 (Docker local)]");
    println!("  Connect:            {conn_ms:.2} ms");
    println!("  SELECT 1 p50 / p95: {p50:.2} ms / {p95:.2} ms");
    println!(
        "  Stream 50k rows:    {stream_ms:.1} ms ({rows_per_sec:.0} rows/sec)"
    );
    println!("  Sort 50k rows:      {sort_ms:.2} ms");
    println!("  Filter 50k rows:    {filter_ms:.2} ms ({filtered_rows} matches)");
    println!(
        "  Export 50k CSV:     {csv_ms:.2} ms ({:.2} MB)\n",
        sink.len() as f64 / (1024.0 * 1024.0)
    );

    Ok(())
}

async fn bench_mysql() -> anyhow::Result<()> {
    let provider = MySqlProvider::new();
    let cfg = ConnectionConfig::new(
        "Bench MySQL",
        DatabaseEngine::MySql,
        "127.0.0.1",
        13306,
        "dbmng",
        Some("dbmng_dev".into()),
    );
    let creds = ConnectionCredentials::with_password("dbmng_dev_password");

    let t_conn = Instant::now();
    let session = provider.connect(&cfg, &creds).await?;
    let conn_ms = t_conn.elapsed().as_secs_f64() * 1000.0;

    let mut latencies_ms = Vec::with_capacity(50);
    for _ in 0..50 {
        let t = Instant::now();
        let mut h = session
            .execute_query("SELECT 1", QueryOptions::default())
            .await?;
        while let Some(ev) = h.events.recv().await {
            if matches!(ev, QueryEvent::Complete { .. } | QueryEvent::Error(_)) {
                break;
            }
        }
        latencies_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    latencies_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = latencies_ms[latencies_ms.len() / 2];
    let p95 = latencies_ms[(latencies_ms.len() * 95) / 100];

    let t_stream = Instant::now();
    let mut h = session
        .execute_query(
            "WITH d AS (
                SELECT 0 AS n UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4
                UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9
             )
             SELECT (a.n * 1000 + b.n * 100 + c.n * 10 + d.n + 1) AS id,
                    CONCAT('user_', (a.n * 1000 + b.n * 100 + c.n * 10 + d.n + 1)) AS name
             FROM d a CROSS JOIN d b CROSS JOIN d c CROSS JOIN d d",
            QueryOptions {
                channel_capacity: 32,
                batch_size: 512,
                max_rows: Some(10_000),
            },
        )
        .await?;
    let mut buf = ResultBuffer::new(50_000, 100);
    buf.begin_execution();
    while let Some(ev) = h.events.recv().await {
        if !buf.consume_event(ev) {
            break;
        }
    }
    let stream_ms = t_stream.elapsed().as_secs_f64() * 1000.0;
    let rows_per_sec = buf.buffered_row_count() as f64 / (stream_ms / 1000.0);

    println!("[MySQL 8.4 (Docker local)]");
    println!("  Connect:            {conn_ms:.2} ms");
    println!("  SELECT 1 p50 / p95: {p50:.2} ms / {p95:.2} ms");
    println!(
        "  Stream 10k rows:    {stream_ms:.1} ms ({rows_per_sec:.0} rows/sec)\n"
    );

    Ok(())
}
