use dbmng_database::TableKind;

use super::layout::layout_er_nodes;
use super::{ER_NODE_WIDTH, ErColumn, ErDiagramData, ErEdge, ErTableNode};
use crate::{ConnectionRef, DbmngCore};

#[test]
fn er_diagram_layout_separates_connected_components_without_overlap() {
    let mut nodes = vec![
        ErTableNode {
            database: "db".into(),
            namespace: "public".into(),
            name: "users".into(),
            kind: TableKind::Table,
            columns: vec![ErColumn {
                name: "id".into(),
                data_type: "integer".into(),
                nullable: false,
                is_primary_key: true,
                is_foreign_key: false,
            }],
            x: 0.0,
            y: 0.0,
            width: ER_NODE_WIDTH,
            height: 62.0,
        },
        ErTableNode {
            database: "db".into(),
            namespace: "public".into(),
            name: "orders".into(),
            kind: TableKind::Table,
            columns: vec![
                ErColumn {
                    name: "id".into(),
                    data_type: "integer".into(),
                    nullable: false,
                    is_primary_key: true,
                    is_foreign_key: false,
                },
                ErColumn {
                    name: "user_id".into(),
                    data_type: "integer".into(),
                    nullable: false,
                    is_primary_key: false,
                    is_foreign_key: true,
                },
            ],
            x: 0.0,
            y: 0.0,
            width: ER_NODE_WIDTH,
            height: 82.0,
        },
        ErTableNode {
            database: "db".into(),
            namespace: "public".into(),
            name: "audit_log".into(),
            kind: TableKind::Table,
            columns: vec![],
            x: 0.0,
            y: 0.0,
            width: ER_NODE_WIDTH,
            height: 62.0,
        },
    ];
    let edges = vec![ErEdge {
        name: "orders_user_id_fkey".into(),
        from_idx: 1,
        from_columns: vec!["user_id".into()],
        to_idx: 0,
        to_columns: vec!["id".into()],
        on_update: None,
        on_delete: None,
    }];

    layout_er_nodes(&mut nodes, &edges);
    assert!(
        nodes[1].x > nodes[0].x,
        "child table should sit to the right of parent"
    );
    assert!(
        nodes[2].y > nodes[0].y + nodes[0].height,
        "isolated table sits below component"
    );
}

#[test]
fn er_diagram_mermaid_and_svg_export_include_tables_and_edges() {
    let mut data = ErDiagramData {
        database: "app".into(),
        namespace: Some("public".into()),
        tables: vec![
            ErTableNode {
                database: "app".into(),
                namespace: "public".into(),
                name: "users".into(),
                kind: TableKind::Table,
                columns: vec![ErColumn {
                    name: "id".into(),
                    data_type: "int".into(),
                    nullable: false,
                    is_primary_key: true,
                    is_foreign_key: false,
                }],
                x: 40.0,
                y: 40.0,
                width: ER_NODE_WIDTH,
                height: 62.0,
            },
            ErTableNode {
                database: "app".into(),
                namespace: "public".into(),
                name: "orders".into(),
                kind: TableKind::Table,
                columns: vec![ErColumn {
                    name: "user_id".into(),
                    data_type: "int".into(),
                    nullable: false,
                    is_primary_key: false,
                    is_foreign_key: true,
                }],
                x: 376.0,
                y: 40.0,
                width: ER_NODE_WIDTH,
                height: 62.0,
            },
        ],
        edges: vec![ErEdge {
            name: "orders_user_id_fkey".into(),
            from_idx: 1,
            from_columns: vec!["user_id".into()],
            to_idx: 0,
            to_columns: vec!["id".into()],
            on_update: None,
            on_delete: None,
        }],
        total_tables_in_scope: 2,
        truncated: false,
    };
    data.relayout();
    let mermaid = data.to_mermaid();
    assert!(mermaid.starts_with("erDiagram\n"));
    assert!(mermaid.contains("orders }o--|| users : \"orders_user_id_fkey\""));
    assert!(mermaid.contains("int id PK"));

    let svg = data.to_svg();
    assert!(svg.starts_with("<svg "));
    assert!(svg.contains("<path "));
    assert!(svg.contains("public.users"));
}

#[tokio::test]
async fn build_er_diagram_works_on_sqlite_foreign_keys() {
    let core = DbmngCore::open_in_memory().unwrap();
    let sid = core
        .open_session(ConnectionRef::parse(":memory:"), None)
        .await
        .unwrap();

    let mut s1 = core
        .execute_sql(
            sid,
            "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL)",
            Default::default(),
        )
        .await
        .unwrap();
    while s1.events.recv().await.is_some() {}

    let mut s2 = core
        .execute_sql(
            sid,
            "CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id))",
            Default::default(),
        )
        .await
        .unwrap();
    while s2.events.recv().await.is_some() {}

    let er = core
        .build_er_diagram(sid, "main", Some("main"), None)
        .await
        .unwrap();
    assert_eq!(er.tables.len(), 2);
    assert_eq!(er.edges.len(), 1);
    assert_eq!(er.tables[er.edges[0].from_idx].name, "orders");
    assert_eq!(er.tables[er.edges[0].to_idx].name, "users");
    let _ = core.close_session(sid).await;
}
