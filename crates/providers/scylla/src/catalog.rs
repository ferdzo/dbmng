//! ScyllaDB & Apache Cassandra catalog introspection via `system_schema.*`.

use std::collections::HashMap;

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ColumnInfo, ConstraintInfo, DatabaseEngine, DatabaseInfo, DbResult, IndexInfo,
    NamespaceInfo, RoutineInfo, TableDetails, TableInfo, TableKind,
};

use crate::{ScyllaSession, map_scylla_err};

fn is_system_keyspace(name: &str) -> bool {
    matches!(
        name,
        "system"
            | "system_auth"
            | "system_distributed"
            | "system_distributed_everywhere"
            | "system_schema"
            | "system_traces"
            | "system_views"
            | "system_virtual_schema"
    )
}

#[async_trait]
impl CatalogProvider for ScyllaSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let active = self.active_keyspace.read().await.clone();
        let res = self
            .session
            .query_unpaged("SELECT keyspace_name FROM system_schema.keyspaces", &[])
            .await
            .map_err(map_scylla_err)?;

        let mut dbs = Vec::new();
        if let Ok(rows_res) = res.into_rows_result()
            && let Ok(rows) = rows_res.rows::<(String,)>()
        {
            for (name,) in rows.flatten() {
                dbs.push(DatabaseInfo {
                    is_current: active.as_deref() == Some(name.as_str()),
                    name,
                });
            }
        }
        dbs.sort_by(|a, b| {
            is_system_keyspace(&a.name)
                .cmp(&is_system_keyspace(&b.name))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(dbs)
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        Ok(vec![NamespaceInfo {
            database: database.to_string(),
            name: database.to_string(),
            is_system: is_system_keyspace(database),
        }])
    }

    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        let ks = if database.is_empty() {
            namespace
        } else {
            database
        };
        let mut tables = Vec::new();

        if let Ok(res) = self
            .session
            .query_unpaged(
                "SELECT table_name, comment FROM system_schema.tables WHERE keyspace_name = ?",
                (ks,),
            )
            .await
            && let Ok(rows_res) = res.into_rows_result()
            && let Ok(rows) = rows_res.rows::<(String, Option<String>)>()
        {
            for (name, comment) in rows.flatten() {
                tables.push(TableInfo {
                    database: ks.to_string(),
                    namespace: ks.to_string(),
                    name,
                    kind: TableKind::Table,
                    estimated_rows: None,
                    comment: comment.filter(|c| !c.is_empty()),
                });
            }
        }

        if let Ok(res) = self
            .session
            .query_unpaged(
                "SELECT view_name, comment FROM system_schema.views WHERE keyspace_name = ?",
                (ks,),
            )
            .await
            && let Ok(rows_res) = res.into_rows_result()
            && let Ok(rows) = rows_res.rows::<(String, Option<String>)>()
        {
            for (name, comment) in rows.flatten() {
                tables.push(TableInfo {
                    database: ks.to_string(),
                    namespace: ks.to_string(),
                    name,
                    kind: TableKind::MaterializedView,
                    estimated_rows: None,
                    comment: comment.filter(|c| !c.is_empty()),
                });
            }
        }

        tables.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(tables)
    }

    async fn list_routines(&self, _database: &str, _namespace: &str) -> DbResult<Vec<RoutineInfo>> {
        Ok(Vec::new())
    }

    async fn get_table_details(
        &self,
        database: &str,
        namespace: &str,
        table: &str,
    ) -> DbResult<TableDetails> {
        let ks = if database.is_empty() {
            namespace
        } else {
            database
        };

        let res = self
            .session
            .query_unpaged(
                "SELECT column_name, type, kind, position, clustering_order \
                 FROM system_schema.columns \
                 WHERE keyspace_name = ? AND table_name = ?",
                (ks, table),
            )
            .await
            .map_err(map_scylla_err)?;

        let mut raw_cols: Vec<(String, String, String, i32, String)> = Vec::new();
        if let Ok(rows_res) = res.into_rows_result()
            && let Ok(rows) = rows_res.rows::<(String, String, String, i32, Option<String>)>()
        {
            for (name, ty, kind, pos, order) in rows.flatten() {
                raw_cols.push((name, ty, kind, pos, order.unwrap_or_default()));
            }
        }

        // Order: partition_key (by position), clustering (by position), static, regular (by name)
        raw_cols.sort_by(|a, b| {
            let rank = |k: &str| match k {
                "partition_key" => 0,
                "clustering" => 1,
                "static" => 2,
                _ => 3,
            };
            rank(&a.2)
                .cmp(&rank(&b.2))
                .then_with(|| a.3.cmp(&b.3))
                .then_with(|| a.0.cmp(&b.0))
        });

        let mut pk_cols = Vec::new();
        let mut ck_cols = Vec::new();
        let mut columns = Vec::with_capacity(raw_cols.len());

        for (ix, (name, data_type, kind, _pos, order)) in raw_cols.iter().enumerate() {
            let is_pk = kind == "partition_key" || kind == "clustering";
            if kind == "partition_key" {
                pk_cols.push(name.clone());
            } else if kind == "clustering" {
                ck_cols.push((name.clone(), order.clone()));
            }
            let comment = match kind.as_str() {
                "partition_key" => Some("partition key".to_string()),
                "clustering" => Some(format!(
                    "clustering key ({})",
                    if order.is_empty() {
                        "asc"
                    } else {
                        order.as_str()
                    }
                )),
                "static" => Some("static".to_string()),
                _ => None,
            };
            columns.push(ColumnInfo {
                name: name.clone(),
                data_type: data_type.clone(),
                nullable: !is_pk,
                default_value: None,
                is_primary_key: is_pk,
                ordinal_position: (ix + 1) as i32,
                comment,
            });
        }

        let mut constraints = Vec::new();
        let mut indexes = Vec::new();

        if !pk_cols.is_empty() {
            let pk_expr = format_primary_key(&pk_cols, &ck_cols);
            constraints.push(ConstraintInfo {
                name: format!("{table}_pkey"),
                kind: "PRIMARY KEY".into(),
                definition: Some(pk_expr),
            });
            let mut all_key_cols = pk_cols.clone();
            all_key_cols.extend(ck_cols.iter().map(|(c, _)| c.clone()));
            indexes.push(IndexInfo {
                name: format!("{table}_pkey"),
                columns: all_key_cols,
                is_unique: true,
                is_primary: true,
                index_type: Some("PRIMARY".into()),
            });
        }

        // Secondary indexes from system_schema.indexes
        if let Ok(idx_res) = self
            .session
            .query_unpaged(
                "SELECT index_name, kind, options FROM system_schema.indexes \
                 WHERE keyspace_name = ? AND table_name = ?",
                (ks, table),
            )
            .await
            && let Ok(rows_res) = idx_res.into_rows_result()
            && let Ok(rows) =
                rows_res.rows::<(String, Option<String>, Option<HashMap<String, String>>)>()
        {
            for (name, kind, options) in rows.flatten() {
                let target = options
                    .and_then(|m| m.get("target").cloned())
                    .map(|t| vec![t])
                    .unwrap_or_default();
                indexes.push(IndexInfo {
                    name,
                    columns: target,
                    is_unique: false,
                    is_primary: false,
                    index_type: kind,
                });
            }
        }

        // Synthesize CQL CREATE TABLE DDL from columns + primary key
        let ddl = if columns.is_empty() {
            None
        } else {
            Some(synthesize_cql_ddl(ks, table, &raw_cols, &pk_cols, &ck_cols))
        };

        Ok(TableDetails {
            columns,
            indexes,
            foreign_keys: Vec::new(),
            constraints,
            triggers: Vec::new(),
            ddl,
        })
    }
}

fn format_primary_key(pk_cols: &[String], ck_cols: &[(String, String)]) -> String {
    let q = |c: &str| DatabaseEngine::ScyllaDb.quote_identifier(c);
    let pk_part = if pk_cols.len() == 1 {
        q(&pk_cols[0])
    } else {
        let joined: Vec<String> = pk_cols.iter().map(|c| q(c)).collect();
        format!("({})", joined.join(", "))
    };
    if ck_cols.is_empty() {
        format!("PRIMARY KEY ({pk_part})")
    } else {
        let ck_joined: Vec<String> = ck_cols.iter().map(|(c, _)| q(c)).collect();
        format!("PRIMARY KEY ({pk_part}, {})", ck_joined.join(", "))
    }
}

fn synthesize_cql_ddl(
    ks: &str,
    table: &str,
    raw_cols: &[(String, String, String, i32, String)],
    pk_cols: &[String],
    ck_cols: &[(String, String)],
) -> String {
    let q = |c: &str| DatabaseEngine::ScyllaDb.quote_identifier(c);
    let mut lines = Vec::new();
    for (name, ty, kind, _, _) in raw_cols {
        if kind == "static" {
            lines.push(format!("    {} {} static", q(name), ty));
        } else {
            lines.push(format!("    {} {}", q(name), ty));
        }
    }
    if !pk_cols.is_empty() {
        lines.push(format!("    {}", format_primary_key(pk_cols, ck_cols)));
    }
    let mut ddl = format!(
        "CREATE TABLE {}.{} (\n{}\n)",
        q(ks),
        q(table),
        lines.join(",\n")
    );
    let desc_orders: Vec<String> = ck_cols
        .iter()
        .filter(|(_, o)| !o.is_empty() && !o.eq_ignore_ascii_case("none"))
        .map(|(c, o)| format!("{} {}", q(c), o.to_ascii_uppercase()))
        .collect();
    if !desc_orders.is_empty() {
        ddl.push_str(&format!(
            "\nWITH CLUSTERING ORDER BY ({})",
            desc_orders.join(", ")
        ));
    }
    ddl.push(';');
    ddl
}
