use std::time::Duration;

use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseEngine, DatabaseProvider, DbError, DbValue,
    QueryEvent, QueryOptions, TableKind, TransactionState,
};
use dbmng_postgres::PostgresProvider;

fn pg_config() -> (ConnectionConfig, ConnectionCredentials) {
    let host = std::env::var("DBMNG_PG_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("DBMNG_PG_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15432);
    let cfg = ConnectionConfig::new(
        "Test PG",
        DatabaseEngine::Postgres,
        host,
        port,
        "dbmng",
        Some("dbmng_dev".into()),
    );
    let creds = ConnectionCredentials::with_password("dbmng_dev_password");
    (cfg, creds)
}

#[tokio::test]
async fn postgres_connection_lifecycle_and_errors() {
    let provider = PostgresProvider::new();
    let (cfg, creds) = pg_config();

    let version = provider
        .test_connection(&cfg, &creds)
        .await
        .expect("should connect to docker postgres");
    assert!(version.contains("PostgreSQL"), "got version: {version}");

    // Bad password should return AuthenticationFailed
    let bad_creds = ConnectionCredentials::with_password("wrong_password");
    let err = provider
        .test_connection(&cfg, &bad_creds)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DbError::AuthenticationFailed(_)),
        "expected AuthenticationFailed, got {err:?}"
    );

    // Bad port should return ConnectionFailed
    let mut bad_cfg = cfg.clone();
    bad_cfg.port = 19999;
    bad_cfg.connect_timeout_secs = 1;
    let err = provider
        .test_connection(&bad_cfg, &creds)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DbError::ConnectionFailed(_)),
        "expected ConnectionFailed, got {err:?}"
    );
}

#[tokio::test]
async fn postgres_catalog_introspection() {
    let provider = PostgresProvider::new();
    let (cfg, creds) = pg_config();
    let session = provider.connect(&cfg, &creds).await.unwrap();

    let dbs = session.list_databases().await.unwrap();
    assert!(dbs.iter().any(|d| d.name == "dbmng_dev" && d.is_current));

    let schemas = session.list_namespaces("dbmng_dev").await.unwrap();
    assert!(schemas.iter().any(|s| s.name == "public" && !s.is_system));
    assert!(
        schemas
            .iter()
            .any(|s| s.name == "analytics" && !s.is_system)
    );

    let tables = session.list_tables("dbmng_dev", "public").await.unwrap();
    assert!(
        tables
            .iter()
            .any(|t| t.name == "users" && t.kind == TableKind::Table)
    );
    assert!(
        tables
            .iter()
            .any(|t| t.name == "active_user_orders" && t.kind == TableKind::View)
    );

    let routines = session.list_routines("dbmng_dev", "public").await.unwrap();
    assert!(
        routines
            .iter()
            .any(|r| r.name == "calculate_user_lifetime_value")
    );

    let details = session
        .get_table_details("dbmng_dev", "public", "orders")
        .await
        .unwrap();
    assert!(
        details
            .columns
            .iter()
            .any(|c| c.name == "id" && c.is_primary_key)
    );
    assert!(
        details
            .foreign_keys
            .iter()
            .any(|fk| fk.referenced_table == "users")
    );
    assert!(
        details
            .indexes
            .iter()
            .any(|idx| idx.name == "idx_orders_user_status")
    );
    assert!(details.constraints.iter().any(|c| c.kind == "CHECK"));
    let ddl = details
        .render_ddl(DatabaseEngine::Postgres, Some("public"), "orders")
        .expect("PostgreSQL DDL should be synthesized");
    assert!(ddl.contains("CREATE TABLE \"public\".\"orders\""));
    assert!(ddl.contains("idx_orders_user_status"));
}

#[tokio::test]
async fn postgres_types_and_streaming() {
    let provider = PostgresProvider::new();
    let (cfg, creds) = pg_config();
    let session = provider.connect(&cfg, &creds).await.unwrap();

    let mut handle = session
        .execute_query(
            "SELECT id, external_id, email, is_active, balance, metadata, avatar_hash, tags, created_at
             FROM public.users ORDER BY id",
            QueryOptions::default(),
        )
        .await
        .unwrap();

    let mut columns = Vec::new();
    let mut rows = Vec::new();
    while let Some(ev) = handle.events.recv().await {
        match ev {
            QueryEvent::Columns(c) => columns = c,
            QueryEvent::RowsBatch(b) => rows.extend(b),
            QueryEvent::Complete { .. } => break,
            QueryEvent::Error(e) => panic!("unexpected error: {e}"),
        }
    }

    assert_eq!(columns.len(), 9);
    assert_eq!(rows.len(), 4);

    let alice = &rows[0];
    assert!(matches!(alice[0], DbValue::Int32(1)));
    assert!(matches!(alice[1], DbValue::Uuid(_)));
    assert_eq!(alice[2], DbValue::Text("alice@example.com".into()));
    assert_eq!(alice[3], DbValue::Bool(true));
    assert!(matches!(alice[4], DbValue::Decimal(_)));
    assert!(matches!(alice[5], DbValue::Json(_)));
    assert_eq!(alice[6], DbValue::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]));
    assert!(matches!(alice[7], DbValue::Array(_)));
    assert!(matches!(alice[8], DbValue::DateTimeTz(_)));

    // Carol has NULL metadata
    assert!(rows[2][5].is_null());
}

#[tokio::test]
async fn postgres_large_result_set_streaming_with_backpressure() {
    let provider = PostgresProvider::new();
    let (cfg, creds) = pg_config();
    let session = provider.connect(&cfg, &creds).await.unwrap();

    let opts = QueryOptions {
        channel_capacity: 4,
        batch_size: 500,
        max_rows: None,
    };
    let mut handle = session
        .execute_query(
            "SELECT g AS id, 'row_' || g AS label FROM generate_series(1, 20000) AS g",
            opts,
        )
        .await
        .unwrap();

    let mut total = 0usize;
    let mut batches = 0usize;
    while let Some(ev) = handle.events.recv().await {
        match ev {
            QueryEvent::RowsBatch(b) => {
                batches += 1;
                total += b.len();
            }
            QueryEvent::Complete {
                total_rows_streamed,
                ..
            } => {
                assert_eq!(total_rows_streamed, 20_000);
                break;
            }
            QueryEvent::Error(e) => panic!("stream failed: {e}"),
            QueryEvent::Columns(_) => {}
        }
    }
    assert_eq!(total, 20_000);
    assert_eq!(batches, 40);
}

#[tokio::test]
async fn postgres_transactions_and_cancellation() {
    let provider = PostgresProvider::new();
    let (cfg, creds) = pg_config();
    let session = provider.connect(&cfg, &creds).await.unwrap();

    // Transaction rollback test
    session.begin_transaction().await.unwrap();
    assert_eq!(
        session.session_info().await.unwrap().transaction_state,
        TransactionState::InTransaction
    );

    let mut h = session
        .execute_query(
            "INSERT INTO public.users (email, full_name) VALUES ('temp_tx@example.com', 'Temp Tx')",
            QueryOptions::default(),
        )
        .await
        .unwrap();
    while let Some(ev) = h.events.recv().await {
        if let QueryEvent::Error(e) = ev {
            panic!("insert failed: {e}");
        }
    }

    session.rollback_transaction().await.unwrap();
    assert_eq!(
        session.session_info().await.unwrap().transaction_state,
        TransactionState::Idle
    );

    // Verify rolled back
    let mut h = session
        .execute_query(
            "SELECT COUNT(*) FROM public.users WHERE email = 'temp_tx@example.com'",
            QueryOptions::default(),
        )
        .await
        .unwrap();
    let mut count = -1i64;
    while let Some(ev) = h.events.recv().await {
        if let QueryEvent::RowsBatch(rows) = ev
            && let DbValue::Int64(c) = rows[0][0]
        {
            count = c;
        }
    }
    assert_eq!(count, 0);

    // Query cancellation test
    let mut h = session
        .execute_query("SELECT pg_sleep(10)", QueryOptions::default())
        .await
        .unwrap();
    let canceller = h.canceller.clone().expect("PG must support cancel");
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let _ = canceller.cancel().await;
    });

    let mut got_cancelled = false;
    while let Some(ev) = h.events.recv().await {
        if let QueryEvent::Error(DbError::Cancelled) = ev {
            got_cancelled = true;
            break;
        }
    }
    assert!(got_cancelled, "expected DbError::Cancelled");
}
