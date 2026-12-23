use std::time::Duration;

use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseEngine, DatabaseProvider, DbError, DbValue,
    QueryEvent, QueryOptions, TableKind, TransactionState,
};
use dbmng_mysql::MySqlProvider;

fn mysql_config() -> (ConnectionConfig, ConnectionCredentials) {
    let host = std::env::var("DBMNG_MYSQL_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("DBMNG_MYSQL_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(13306);
    let cfg = ConnectionConfig::new(
        "Test MySQL",
        DatabaseEngine::MySql,
        host,
        port,
        "dbmng",
        Some("dbmng_dev".into()),
    );
    let creds = ConnectionCredentials::with_password("dbmng_dev_password");
    (cfg, creds)
}

#[tokio::test]
async fn mysql_connection_lifecycle_and_errors() {
    let provider = MySqlProvider::new();
    let (cfg, creds) = mysql_config();

    let version = provider
        .test_connection(&cfg, &creds)
        .await
        .expect("should connect to docker mysql");
    assert!(!version.is_empty());

    // Bad password
    let bad_creds = ConnectionCredentials::with_password("wrong_password");
    let err = provider
        .test_connection(&cfg, &bad_creds)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DbError::AuthenticationFailed(_)),
        "expected AuthenticationFailed, got {err:?}"
    );

    // Bad port
    let mut bad_cfg = cfg.clone();
    bad_cfg.port = 19998;
    let err = provider
        .test_connection(&bad_cfg, &creds)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            DbError::ConnectionFailed(_) | DbError::ConnectionLost(_)
        ),
        "expected connection error, got {err:?}"
    );
}

#[tokio::test]
async fn mysql_catalog_introspection() {
    let provider = MySqlProvider::new();
    let (cfg, creds) = mysql_config();
    let session = provider.connect(&cfg, &creds).await.unwrap();

    let dbs = session.list_databases().await.unwrap();
    assert!(dbs.iter().any(|d| d.name == "dbmng_dev" && d.is_current));
    assert!(dbs.iter().any(|d| d.name == "dbmng_analytics"));

    let namespaces = session.list_namespaces("dbmng_dev").await.unwrap();
    assert_eq!(namespaces.len(), 1);
    assert_eq!(namespaces[0].name, "dbmng_dev");

    let tables = session.list_tables("dbmng_dev", "dbmng_dev").await.unwrap();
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

    let routines = session
        .list_routines("dbmng_dev", "dbmng_dev")
        .await
        .unwrap();
    assert!(
        routines
            .iter()
            .any(|r| r.name == "calculate_user_lifetime_value")
    );

    let details = session
        .get_table_details("dbmng_dev", "dbmng_dev", "orders")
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
    let ddl = details.ddl.as_deref().expect("MySQL DDL should be present");
    assert!(ddl.contains("CREATE TABLE `orders`"));
}

#[tokio::test]
async fn mysql_types_and_streaming() {
    let provider = MySqlProvider::new();
    let (cfg, creds) = mysql_config();
    let session = provider.connect(&cfg, &creds).await.unwrap();

    let mut handle = session
        .execute_query(
            "SELECT id, email, is_active, balance, metadata, avatar_hash, created_at
             FROM users ORDER BY id",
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

    assert_eq!(columns.len(), 7);
    assert_eq!(rows.len(), 4);

    let alice = &rows[0];
    assert!(matches!(alice[0], DbValue::Int32(1)));
    assert_eq!(alice[1], DbValue::Text("alice@example.com".into()));
    assert_eq!(alice[2], DbValue::Bool(true));
    assert!(matches!(alice[3], DbValue::Decimal(_)));
    assert!(matches!(alice[4], DbValue::Json(_)));
    assert_eq!(alice[5], DbValue::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]));
    assert!(matches!(alice[6], DbValue::DateTime(_)));

    // Carol has NULL metadata
    assert!(rows[2][4].is_null());
}

#[tokio::test]
async fn mysql_large_result_set_streaming() {
    let provider = MySqlProvider::new();
    let (cfg, creds) = mysql_config();
    let session = provider.connect(&cfg, &creds).await.unwrap();

    let opts = QueryOptions {
        channel_capacity: 4,
        batch_size: 500,
        max_rows: None,
    };
    let mut handle = session
        .execute_query(
            "WITH d AS (
                SELECT 0 AS n UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4
                UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9
             )
             SELECT (a.n * 1000 + b.n * 100 + c.n * 10 + d.n + 1) AS id,
                    CONCAT('row_', (a.n * 1000 + b.n * 100 + c.n * 10 + d.n + 1)) AS label
             FROM d a CROSS JOIN d b CROSS JOIN d c CROSS JOIN d d",
            opts,
        )
        .await
        .unwrap();

    let mut total = 0usize;
    while let Some(ev) = handle.events.recv().await {
        match ev {
            QueryEvent::RowsBatch(b) => total += b.len(),
            QueryEvent::Complete {
                total_rows_streamed,
                ..
            } => {
                assert_eq!(total_rows_streamed, 10_000);
                break;
            }
            QueryEvent::Error(e) => panic!("stream failed: {e}"),
            QueryEvent::Columns(_) => {}
        }
    }
    assert_eq!(total, 10_000);
}

#[tokio::test]
async fn mysql_transactions_and_cancellation() {
    let provider = MySqlProvider::new();
    let (cfg, creds) = mysql_config();
    let session = provider.connect(&cfg, &creds).await.unwrap();

    // Transaction rollback test
    session.begin_transaction().await.unwrap();
    assert_eq!(
        session.session_info().await.unwrap().transaction_state,
        TransactionState::InTransaction
    );

    let mut h = session
        .execute_query(
            "INSERT INTO users (email, full_name) VALUES ('temp_tx@example.com', 'Temp Tx')",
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

    let mut h = session
        .execute_query(
            "SELECT COUNT(*) FROM users WHERE email = 'temp_tx@example.com'",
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

    // Query cancellation test via KILL QUERY
    let mut h = session
        .execute_query("SELECT SLEEP(10)", QueryOptions::default())
        .await
        .unwrap();
    let canceller = h.canceller.clone().expect("MySQL must support cancel");
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = canceller.cancel().await;
    });

    // Note: MySQL SLEEP(10) returns 1 when interrupted by KILL QUERY rather than raising 1317,
    // or raises 1317 on non-SLEEP queries — either way it finishes in < 2s instead of 10s!
    let start = std::time::Instant::now();
    while let Some(ev) = h.events.recv().await {
        match ev {
            QueryEvent::Complete { .. } | QueryEvent::Error(DbError::Cancelled) => break,
            QueryEvent::Error(e) => panic!("unexpected error during cancel: {e}"),
            _ => {}
        }
    }
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "cancellation took too long: {:?}",
        start.elapsed()
    );
}
