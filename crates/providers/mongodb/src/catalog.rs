//! MongoDB catalog introspection (`list_databases`, `list_tables`, `get_table_details`).

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ColumnInfo, DatabaseInfo, DbError, DbResult, IndexInfo, NamespaceInfo,
    RoutineInfo, TableDetails, TableInfo, TableKind,
};
use futures::TryStreamExt;
use mongodb::bson::{doc, Bson, Document};
use mongodb::options::FindOptions;
use mongodb::results::CollectionSpecification;
use mongodb::IndexModel;

use crate::types::bson_type_name;
use crate::MongoDbSession;

#[async_trait]
impl CatalogProvider for MongoDbSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let current = self.current_db.read().await.clone();
        let names = self
            .client
            .list_database_names()
            .await
            .map_err(|e| DbError::query_message(e.to_string()))?;

        let mut set = BTreeSet::new();
        for n in names {
            set.insert(n);
        }
        if !current.is_empty() {
            set.insert(current.clone());
        }

        Ok(set
            .into_iter()
            .map(|name| DatabaseInfo {
                is_current: name == current,
                name,
            })
            .collect())
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        let db = self.resolve_db_name(database).await;
        Ok(vec![NamespaceInfo {
            database: db.clone(),
            name: db,
            is_system: false,
        }])
    }

    async fn list_tables(&self, database: &str, _namespace: &str) -> DbResult<Vec<TableInfo>> {
        let db_name = self.resolve_db_name(database).await;
        let db = self.client.database(&db_name);
        let mut names = db
            .list_collection_names()
            .await
            .map_err(|e| DbError::query_message(e.to_string()))?;
        names.sort();

        Ok(names
            .into_iter()
            .map(|name| TableInfo {
                database: db_name.clone(),
                namespace: db_name.clone(),
                name,
                kind: TableKind::Collection,
                estimated_rows: None,
                comment: None,
            })
            .collect())
    }

    async fn list_routines(&self, _database: &str, _namespace: &str) -> DbResult<Vec<RoutineInfo>> {
        Ok(Vec::new())
    }

    async fn get_table_details(
        &self,
        database: &str,
        _namespace: &str,
        table: &str,
    ) -> DbResult<TableDetails> {
        let db_name = self.resolve_db_name(database).await;
        let db = self.client.database(&db_name);
        let coll = db.collection::<Document>(table);

        // 1. Sample up to 25 documents to infer field names & types.
        let mut field_types: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
        let find_opts = FindOptions::builder().limit(25).build();
        if let Ok(mut cursor) = coll.find(doc! {}).with_options(find_opts).await {
            while let Ok(Some(doc)) = cursor.try_next().await {
                for (k, v) in doc {
                    field_types.entry(k).or_default().insert(bson_type_name(&v));
                }
            }
        }

        let mut columns = Vec::with_capacity(field_types.len());
        let mut ordinal = 1i32;
        if let Some(id_types) = field_types.remove("_id") {
            columns.push(ColumnInfo {
                name: "_id".to_string(),
                data_type: id_types.into_iter().collect::<Vec<_>>().join(" | "),
                nullable: false,
                default_value: None,
                is_primary_key: true,
                ordinal_position: ordinal,
                comment: None,
            });
            ordinal += 1;
        }
        for (name, types) in field_types {
            let data_type = types.into_iter().collect::<Vec<_>>().join(" | ");
            columns.push(ColumnInfo {
                name,
                data_type,
                nullable: true,
                default_value: None,
                is_primary_key: false,
                ordinal_position: ordinal,
                comment: None,
            });
            ordinal += 1;
        }

        // 2. List indexes on the collection (keep full IndexModels for DDL generation).
        let mut indexes = Vec::new();
        let mut raw_indexes = Vec::new();
        if let Ok(mut idx_cursor) = coll.list_indexes().await {
            while let Ok(Some(idx)) = idx_cursor.try_next().await {
                let name = idx
                    .options
                    .as_ref()
                    .and_then(|o| o.name.clone())
                    .unwrap_or_else(|| "index".to_string());
                let is_unique = idx
                    .options
                    .as_ref()
                    .and_then(|o| o.unique)
                    .unwrap_or(false);
                let is_primary = name == "_id_";
                let cols: Vec<String> = idx
                    .keys
                    .iter()
                    .map(|(k, v)| match v {
                        Bson::Int32(-1) | Bson::Int64(-1) => format!("{k} DESC"),
                        _ => k.clone(),
                    })
                    .collect();
                indexes.push(IndexInfo {
                    name,
                    columns: cols,
                    is_unique: is_unique || is_primary,
                    is_primary,
                    index_type: Some("BTree".to_string()),
                });
                raw_indexes.push(idx);
            }
        }

        // 3. Fetch collection specification for createCollection options.
        let mut spec: Option<CollectionSpecification> = None;
        if let Ok(mut spec_cursor) = db
            .list_collections()
            .filter(doc! { "name": table })
            .await
        {
            spec = spec_cursor.try_next().await.ok().flatten();
        }

        let est_count = coll.estimated_document_count().await.ok();
        let ddl = render_mongodb_ddl(
            &db_name,
            table,
            est_count,
            columns.len(),
            spec.as_ref(),
            &raw_indexes,
        );

        Ok(TableDetails {
            columns,
            indexes,
            ddl: Some(ddl),
            ..Default::default()
        })
    }
}

fn render_mongodb_ddl(
    db_name: &str,
    table: &str,
    est_count: Option<u64>,
    sampled_fields: usize,
    spec: Option<&CollectionSpecification>,
    indexes: &[IndexModel],
) -> String {
    let safe_db = db_name.replace(['\r', '\n'], " ");
    let safe_table = table.replace(['\r', '\n'], " ");
    let mut lines = vec![
        format!("// Collection: {safe_db}.{safe_table}"),
        format!(
            "// Estimated documents: {}",
            est_count
                .map(|n| n.to_string())
                .unwrap_or_else(|| "—".to_string())
        ),
        format!("// Sampled fields: {sampled_fields}"),
        String::new(),
    ];

    let quoted_table = serde_json::to_string(table).unwrap_or_else(|_| "\"\"".to_string());
    let mut create_opts = serde_json::Map::new();
    if let Some(sp) = spec {
        let opts = &sp.options;
        if opts.capped == Some(true) {
            create_opts.insert("capped".into(), serde_json::Value::Bool(true));
        }
        if let Some(size) = opts.size {
            create_opts.insert("size".into(), serde_json::json!(size));
        }
        if let Some(max) = opts.max {
            create_opts.insert("max".into(), serde_json::json!(max));
        }
        if let Some(ref validator) = opts.validator
            && let Ok(v) = serde_json::to_value(validator) {
                create_opts.insert("validator".into(), v);
            }
        if let Some(ref level) = opts.validation_level
            && let Ok(v) = serde_json::to_value(level) {
                create_opts.insert("validationLevel".into(), v);
            }
        if let Some(ref action) = opts.validation_action
            && let Ok(v) = serde_json::to_value(action) {
                create_opts.insert("validationAction".into(), v);
            }
        if let Some(ref ts) = opts.timeseries
            && let Ok(v) = serde_json::to_value(ts) {
                create_opts.insert("timeseries".into(), v);
            }
        if let Some(ref collation) = opts.collation
            && let Ok(v) = serde_json::to_value(collation) {
                create_opts.insert("collation".into(), v);
            }
    }

    if create_opts.is_empty() {
        lines.push(format!("db.createCollection({quoted_table});"));
    } else {
        let opts_json = serde_json::to_string_pretty(&serde_json::Value::Object(create_opts))
            .unwrap_or_else(|_| "{}".to_string());
        lines.push(format!(
            "db.createCollection({quoted_table}, {opts_json});"
        ));
    }

    for idx in indexes {
        let idx_name = idx.options.as_ref().and_then(|o| o.name.as_deref());
        if idx_name == Some("_id_") {
            continue;
        }
        let keys_json =
            serde_json::to_string(&idx.keys).unwrap_or_else(|_| "{}".to_string());
        let mut idx_opts = serde_json::Map::new();
        if let Some(ref o) = idx.options {
            if let Some(ref n) = o.name {
                idx_opts.insert("name".into(), serde_json::json!(n));
            }
            if o.unique == Some(true) {
                idx_opts.insert("unique".into(), serde_json::Value::Bool(true));
            }
            if o.sparse == Some(true) {
                idx_opts.insert("sparse".into(), serde_json::Value::Bool(true));
            }
            if let Some(ttl) = o.expire_after {
                idx_opts.insert(
                    "expireAfterSeconds".into(),
                    serde_json::json!(ttl.as_secs()),
                );
            }
            if let Some(ref partial) = o.partial_filter_expression
                && let Ok(v) = serde_json::to_value(partial) {
                    idx_opts.insert("partialFilterExpression".into(), v);
                }
        }

        if idx_opts.is_empty() {
            lines.push(format!(
                "db.getCollection({quoted_table}).createIndex({keys_json});"
            ));
        } else {
            let opts_json =
                serde_json::to_string(&serde_json::Value::Object(idx_opts))
                    .unwrap_or_else(|_| "{}".to_string());
            lines.push(format!(
                "db.getCollection({quoted_table}).createIndex({keys_json}, {opts_json});"
            ));
        }
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::options::IndexOptions;
    use std::time::Duration;

    #[test]
    fn renders_create_collection_and_non_id_indexes() {
        let id_idx = IndexModel::builder()
            .keys(doc! { "_id": 1 })
            .options(IndexOptions::builder().name("_id_".to_string()).build())
            .build();
        let email_idx = IndexModel::builder()
            .keys(doc! { "email": 1 })
            .options(
                IndexOptions::builder()
                    .name("uniq_email".to_string())
                    .unique(true)
                    .sparse(true)
                    .build(),
            )
            .build();
        let ttl_idx = IndexModel::builder()
            .keys(doc! { "createdAt": 1 })
            .options(
                IndexOptions::builder()
                    .name("ttl_30d".to_string())
                    .expire_after(Duration::from_secs(3600))
                    .build(),
            )
            .build();

        let ddl = render_mongodb_ddl(
            "app",
            "users",
            Some(42),
            5,
            None,
            &[id_idx, email_idx, ttl_idx],
        );
        assert!(ddl.contains("db.createCollection(\"users\");"));
        assert!(!ddl.contains("\"_id_\""));
        assert!(ddl.contains("db.getCollection(\"users\").createIndex({\"email\":1}"));
        assert!(ddl.contains("\"unique\":true"));
        assert!(ddl.contains("\"expireAfterSeconds\":3600"));
    }

    #[test]
    fn escapes_collection_names_and_comment_newlines_in_ddl() {
        let ddl = render_mongodb_ddl(
            "app\ndb",
            "col\"\\name\ninjected",
            Some(1),
            1,
            None,
            &[],
        );
        let first_line = ddl.lines().next().unwrap();
        assert!(!first_line.contains('\n'));
        assert!(first_line.contains("// Collection: app db.col\"\\name injected"));
        assert!(ddl.contains(r#"db.createCollection("col\"\\name\ninjected");"#));
    }
}
