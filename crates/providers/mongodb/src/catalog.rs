//! MongoDB catalog introspection (`list_databases`, `list_tables`, `get_table_details`).

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ColumnInfo, DatabaseInfo, DbError, DbResult, IndexInfo, NamespaceInfo,
    RoutineInfo, StructuredDbError, TableDetails, TableInfo, TableKind,
};
use futures::TryStreamExt;
use mongodb::bson::{doc, Bson, Document};
use mongodb::options::FindOptions;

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
            .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?;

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
            .map_err(|e| DbError::QueryError(StructuredDbError::new(e.to_string())))?;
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
            let is_nullable = types.contains("null");
            let data_type = types.into_iter().collect::<Vec<_>>().join(" | ");
            columns.push(ColumnInfo {
                name,
                data_type,
                nullable: is_nullable || true,
                default_value: None,
                is_primary_key: false,
                ordinal_position: ordinal,
                comment: None,
            });
            ordinal += 1;
        }

        // 2. List indexes on the collection.
        let mut indexes = Vec::new();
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
            }
        }

        let est_count = coll.estimated_document_count().await.ok();
        let ddl = format!(
            "// Collection: {db_name}.{table}\n// Estimated documents: {}\n// Sampled fields: {}\n\ndb.getCollection(\"{}\").find({{}}).limit(100)",
            est_count
                .map(|n| n.to_string())
                .unwrap_or_else(|| "—".to_string()),
            columns.len(),
            table.replace('"', "\\\""),
        );

        Ok(TableDetails {
            columns,
            indexes,
            ddl: Some(ddl),
            ..Default::default()
        })
    }
}
