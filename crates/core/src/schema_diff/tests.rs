use dbmng_database::{
    ColumnInfo, DatabaseEngine, ForeignKeyInfo, IndexInfo, QueryOptions, TableDetails, TableKind,
    TriggerInfo,
};

use super::*;
use crate::{ConnectionRef, DbmngCore};

fn col(name: &str, data_type: &str, nullable: bool, default: Option<&str>, pk: bool) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
        nullable,
        default_value: default.map(str::to_string),
        is_primary_key: pk,
        ordinal_position: 1,
        comment: None,
    }
}

#[test]
fn postgres_diff_detects_added_removed_modified_and_destructive() {
    let src = SchemaSnapshot {
        engine: DatabaseEngine::Postgres,
        scope: SchemaScope {
            database: "app".into(),
            namespace: "public".into(),
        },
        tables: vec![
            SnapshotTable {
                name: "users".into(),
                kind: TableKind::Table,
                details: TableDetails {
                    columns: vec![
                        col("id", "integer", false, None, true),
                        col("email", "varchar(255)", false, None, false),
                        col("bio", "text", true, None, false),
                    ],
                    indexes: vec![IndexInfo {
                        name: "idx_users_email".into(),
                        columns: vec!["email".into()],
                        is_unique: true,
                        is_primary: false,
                        index_type: None,
                    }],
                    ..Default::default()
                },
            },
            SnapshotTable {
                name: "audit".into(),
                kind: TableKind::Table,
                details: TableDetails {
                    columns: vec![col("id", "bigserial", false, None, true)],
                    ..Default::default()
                },
            },
        ],
    };

    let tgt = SchemaSnapshot {
        engine: DatabaseEngine::Postgres,
        scope: SchemaScope {
            database: "app_prod".into(),
            namespace: "public".into(),
        },
        tables: vec![
            SnapshotTable {
                name: "users".into(),
                kind: TableKind::Table,
                details: TableDetails {
                    columns: vec![
                        col("id", "integer", false, None, true),
                        col("email", "text", true, None, false),
                        col("legacy_flag", "boolean", true, Some("false"), false),
                    ],
                    foreign_keys: vec![ForeignKeyInfo {
                        name: "fk_users_org".into(),
                        columns: vec!["org_id".into()],
                        referenced_namespace: "public".into(),
                        referenced_table: "orgs".into(),
                        referenced_columns: vec!["id".into()],
                        on_update: None,
                        on_delete: None,
                    }],
                    ..Default::default()
                },
            },
            SnapshotTable {
                name: "old_temp".into(),
                kind: TableKind::Table,
                details: TableDetails {
                    columns: vec![col("id", "integer", false, None, true)],
                    ..Default::default()
                },
            },
        ],
    };

    let diff = compute_schema_diff(&src, &tgt);
    assert!(!diff.is_empty());
    assert_eq!(diff.added_tables.len(), 1);
    assert_eq!(diff.removed_tables.len(), 1);
    assert_eq!(diff.modified_tables.len(), 1);
    assert!(
        diff.destructive_changes
            .iter()
            .any(|d| d.kind == DestructiveKind::DropTable && d.object == "old_temp")
    );
    assert!(
        diff.destructive_changes
            .iter()
            .any(|d| d.kind == DestructiveKind::DropColumn && d.object == "users.legacy_flag")
    );
    assert!(
        diff.destructive_changes
            .iter()
            .any(|d| d.kind == DestructiveKind::NarrowColumnType && d.object == "users.email")
    );
    assert!(
        diff.destructive_changes
            .iter()
            .any(|d| d.kind == DestructiveKind::SetNotNullWithoutDefault
                && d.object == "users.email")
    );
    assert!(
        diff.destructive_changes
            .iter()
            .any(|d| d.kind == DestructiveKind::DropConstraint && d.object == "users.fk_users_org")
    );

    let script = diff.render_migration_script();
    assert!(script.contains("CREATE TABLE \"public\".\"audit\""));
    assert!(script.contains("ALTER TABLE \"public\".\"users\" ADD COLUMN \"bio\" text;"));
    assert!(
        script
            .contains("ALTER TABLE \"public\".\"users\" ALTER COLUMN \"email\" TYPE varchar(255);")
    );
    assert!(
        script.contains("ALTER TABLE \"public\".\"users\" ALTER COLUMN \"email\" SET NOT NULL;")
    );
    assert!(script.contains("ALTER TABLE \"public\".\"users\" DROP COLUMN \"legacy_flag\";"));
    assert!(
        script.contains(
            "CREATE UNIQUE INDEX \"idx_users_email\" ON \"public\".\"users\" (\"email\");"
        )
    );
    assert!(script.contains("DROP TABLE \"public\".\"old_temp\";"));
}

#[test]
fn mysql_diff_uses_modify_column_and_drop_foreign_key() {
    let src = SchemaSnapshot {
        engine: DatabaseEngine::MySql,
        scope: SchemaScope {
            database: "shop".into(),
            namespace: "shop".into(),
        },
        tables: vec![SnapshotTable {
            name: "orders".into(),
            kind: TableKind::Table,
            details: TableDetails {
                columns: vec![
                    col("id", "bigint", false, None, true),
                    col("note", "varchar(100)", false, Some("''"), false),
                ],
                triggers: vec![TriggerInfo {
                    name: "trg_orders".into(),
                    timing: Some("AFTER".into()),
                    events: vec!["INSERT".into()],
                    enabled: true,
                    definition: Some(
                        "CREATE TRIGGER trg_orders AFTER INSERT ON orders BEGIN SELECT 1; END"
                            .into(),
                    ),
                }],
                ..Default::default()
            },
        }],
    };
    let tgt = SchemaSnapshot {
        engine: DatabaseEngine::MySql,
        scope: SchemaScope {
            database: "shop".into(),
            namespace: "shop".into(),
        },
        tables: vec![SnapshotTable {
            name: "orders".into(),
            kind: TableKind::Table,
            details: TableDetails {
                columns: vec![
                    col("id", "int", false, None, true),
                    col("note", "text", true, None, false),
                ],
                foreign_keys: vec![ForeignKeyInfo {
                    name: "fk_user".into(),
                    columns: vec!["user_id".into()],
                    referenced_namespace: "shop".into(),
                    referenced_table: "users".into(),
                    referenced_columns: vec!["id".into()],
                    on_update: None,
                    on_delete: None,
                }],
                ..Default::default()
            },
        }],
    };
    let diff = compute_schema_diff(&src, &tgt);
    let script = diff.render_migration_script();
    assert!(script.contains("DROP FOREIGN KEY `fk_user`;"));
    assert!(script.contains("MODIFY COLUMN `note` varchar(100) NOT NULL DEFAULT '';"));
    assert!(script.contains("CREATE TRIGGER trg_orders"));
}

#[tokio::test]
async fn diff_schemas_works_end_to_end_on_two_sqlite_sessions() {
    let core = DbmngCore::open_in_memory().unwrap();
    let src_sid = core
        .open_session(ConnectionRef::parse(":memory:"), None)
        .await
        .unwrap();
    let tgt_sid = core
        .open_session(ConnectionRef::parse(":memory:"), None)
        .await
        .unwrap();

    let mut s = core
        .execute_sql(
            src_sid,
            "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL, role TEXT DEFAULT 'user');
             CREATE INDEX idx_users_email ON users(email);
             CREATE TABLE sessions (id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL);",
            QueryOptions::default(),
        )
        .await
        .unwrap();
    while s.events.recv().await.is_some() {}

    let mut t = core
        .execute_sql(
            tgt_sid,
            "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL);
             CREATE TABLE legacy (id INTEGER PRIMARY KEY);",
            QueryOptions::default(),
        )
        .await
        .unwrap();
    while t.events.recv().await.is_some() {}

    let scope = SchemaScope {
        database: "main".into(),
        namespace: "main".into(),
    };
    let diff = core
        .diff_schemas(src_sid, &scope, tgt_sid, &scope, true)
        .await
        .unwrap();

    assert_eq!(diff.added_tables.len(), 1);
    assert_eq!(diff.added_tables[0].name, "sessions");
    assert_eq!(diff.removed_tables.len(), 1);
    assert_eq!(diff.removed_tables[0].name, "legacy");
    assert_eq!(diff.modified_tables.len(), 1);
    assert_eq!(diff.modified_tables[0].added_columns.len(), 1);
    assert_eq!(diff.modified_tables[0].added_columns[0].name, "role");
    assert_eq!(diff.modified_tables[0].added_indexes.len(), 1);

    let script = diff.render_migration_script();
    assert!(
        script.contains("CREATE TABLE \"sessions\"") || script.contains("CREATE TABLE sessions"),
        "unexpected script:\n{script}"
    );
    assert!(
        script.contains("ADD COLUMN \"role\""),
        "unexpected script:\n{script}"
    );
    assert!(
        script.contains("CREATE INDEX \"idx_users_email\""),
        "unexpected script:\n{script}"
    );
    assert!(
        script.contains("DROP TABLE \"legacy\";"),
        "unexpected script:\n{script}"
    );

    core.shutdown().await;
}
