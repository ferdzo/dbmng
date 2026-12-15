//! DuckDB catalog introspection via built-in `duckdb_*()` table functions.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ColumnInfo, ConstraintInfo, DatabaseInfo, DbError, DbResult, ForeignKeyInfo,
    IndexInfo, NamespaceInfo, RoutineInfo, RoutineKind, TableDetails, TableInfo, TableKind,
};

use crate::{DuckDbSession, map_duckdb_err};

#[async_trait]
impl CatalogProvider for DuckDbSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let conn = Arc::clone(&self.conn);
        let active = self.active_db.read().await.clone();
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("DuckDB connection lock poisoned".into()))?;
            let mut stmt = guard
                .prepare(
                    "SELECT database_name FROM duckdb_databases() \
                     WHERE NOT internal \
                     ORDER BY database_name",
                )
                .map_err(map_duckdb_err)?;
            let rows = stmt
                .query_map([], |row| {
                    let name: String = row.get(0)?;
                    Ok(DatabaseInfo {
                        is_current: name == active,
                        name,
                    })
                })
                .map_err(map_duckdb_err)?;
            let mut dbs = Vec::new();
            for r in rows {
                dbs.push(r.map_err(map_duckdb_err)?);
            }
            Ok(dbs)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }

    async fn list_namespaces(&self, database: &str) -> DbResult<Vec<NamespaceInfo>> {
        let conn = Arc::clone(&self.conn);
        let db = database.to_string();
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("DuckDB connection lock poisoned".into()))?;
            let mut stmt = guard
                .prepare(
                    "SELECT schema_name, internal FROM duckdb_schemas() \
                     WHERE database_name = ?1 \
                     ORDER BY internal, schema_name",
                )
                .map_err(map_duckdb_err)?;
            let rows = stmt
                .query_map([&db], |row| {
                    let name: String = row.get(0)?;
                    let internal: bool = row.get(1)?;
                    let is_system =
                        (internal && name != "main") || name == "information_schema" || name == "pg_catalog";
                    Ok(NamespaceInfo {
                        database: db.clone(),
                        name,
                        is_system,
                    })
                })
                .map_err(map_duckdb_err)?;
            let mut namespaces = Vec::new();
            for r in rows {
                namespaces.push(r.map_err(map_duckdb_err)?);
            }
            Ok(namespaces)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }

    async fn list_tables(&self, database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        let conn = Arc::clone(&self.conn);
        let db = database.to_string();
        let ns = if namespace.is_empty() {
            "main".to_string()
        } else {
            namespace.to_string()
        };
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("DuckDB connection lock poisoned".into()))?;

            let mut tables = Vec::new();

            {
                let mut stmt = guard
                    .prepare(
                        "SELECT table_name, estimated_size, comment FROM duckdb_tables() \
                         WHERE database_name = ?1 AND schema_name = ?2 AND NOT internal \
                         ORDER BY table_name",
                    )
                    .map_err(map_duckdb_err)?;
                let rows = stmt
                    .query_map([&db, &ns], |row| {
                        let name: String = row.get(0)?;
                        let estimated: Option<i64> = row.get(1).ok();
                        let comment: Option<String> = row.get(2).ok().flatten();
                        Ok(TableInfo {
                            database: db.clone(),
                            namespace: ns.clone(),
                            name,
                            kind: TableKind::Table,
                            estimated_rows: estimated,
                            comment,
                        })
                    })
                    .map_err(map_duckdb_err)?;
                for r in rows {
                    tables.push(r.map_err(map_duckdb_err)?);
                }
            }

            {
                let mut stmt = guard
                    .prepare(
                        "SELECT view_name, comment FROM duckdb_views() \
                         WHERE database_name = ?1 AND schema_name = ?2 AND NOT internal \
                         ORDER BY view_name",
                    )
                    .map_err(map_duckdb_err)?;
                let rows = stmt
                    .query_map([&db, &ns], |row| {
                        let name: String = row.get(0)?;
                        let comment: Option<String> = row.get(1).ok().flatten();
                        Ok(TableInfo {
                            database: db.clone(),
                            namespace: ns.clone(),
                            name,
                            kind: TableKind::View,
                            estimated_rows: None,
                            comment,
                        })
                    })
                    .map_err(map_duckdb_err)?;
                for r in rows {
                    tables.push(r.map_err(map_duckdb_err)?);
                }
            }

            tables.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(tables)
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }

    async fn list_routines(&self, database: &str, namespace: &str) -> DbResult<Vec<RoutineInfo>> {
        let conn = Arc::clone(&self.conn);
        let db = database.to_string();
        let ns = if namespace.is_empty() {
            "main".to_string()
        } else {
            namespace.to_string()
        };
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("DuckDB connection lock poisoned".into()))?;
            let mut stmt = match guard.prepare(
                "SELECT DISTINCT function_name, return_type, CAST(parameters AS VARCHAR) \
                 FROM duckdb_functions() \
                 WHERE database_name = ?1 AND schema_name = ?2 AND NOT internal \
                 ORDER BY function_name",
            ) {
                Ok(s) => s,
                Err(_) => return Ok(Vec::new()),
            };
            let rows = match stmt.query_map([&db, &ns], |row| {
                let name: String = row.get(0)?;
                let return_type: Option<String> = row.get(1).ok().flatten();
                let arguments: Option<String> = row.get(2).ok().flatten();
                Ok(RoutineInfo {
                    database: db.clone(),
                    namespace: ns.clone(),
                    name,
                    kind: RoutineKind::Function,
                    return_type,
                    arguments,
                })
            }) {
                Ok(r) => r,
                Err(_) => return Ok(Vec::new()),
            };
            Ok(rows.filter_map(Result::ok).collect())
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }

    async fn get_table_details(
        &self,
        database: &str,
        namespace: &str,
        table: &str,
    ) -> DbResult<TableDetails> {
        let conn = Arc::clone(&self.conn);
        let db = if database.is_empty() {
            self.active_db.read().await.clone()
        } else {
            database.to_string()
        };
        let ns = if namespace.is_empty() {
            "main".to_string()
        } else {
            namespace.to_string()
        };
        let tbl = table.to_string();

        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::ConnectionFailed("DuckDB connection lock poisoned".into()))?;

            // 1. Constraints (also tells us primary key columns and foreign keys)
            let mut pk_cols: HashSet<String> = HashSet::new();
            let mut constraints = Vec::new();
            let mut foreign_keys = Vec::new();
            let mut indexes = Vec::new();

            if let Ok(mut stmt) = guard.prepare(
                "SELECT constraint_type, constraint_text, CAST(constraint_column_names AS VARCHAR) \
                 FROM duckdb_constraints() \
                 WHERE database_name = ?1 AND schema_name = ?2 AND table_name = ?3 \
                 ORDER BY constraint_index",
            ) && let Ok(rows) = stmt.query_map([&db, &ns, &tbl], |row| {
                let ctype: String = row.get(0)?;
                let ctext: String = row.get(1)?;
                let cols_str: Option<String> = row.get(2).ok().flatten();
                Ok((ctype, ctext, cols_str))
            }) {
                for (ix, item) in rows.filter_map(Result::ok).enumerate() {
                    let (ctype, ctext, cols_str) = item;
                    let cols = parse_duckdb_list_literal(cols_str.as_deref().unwrap_or(""));
                    let upper = ctype.to_ascii_uppercase();

                    if upper == "PRIMARY KEY" {
                        for col in &cols {
                            pk_cols.insert(col.clone());
                        }
                        indexes.push(IndexInfo {
                            name: format!("{tbl}_pkey"),
                            columns: cols.clone(),
                            is_unique: true,
                            is_primary: true,
                            index_type: Some("ART".into()),
                        });
                    } else if upper == "FOREIGN KEY"
                        && let Some(fk) = parse_foreign_key(&tbl, ix, &ns, &ctext, &cols)
                    {
                        foreign_keys.push(fk);
                    }

                    constraints.push(ConstraintInfo {
                        name: format!("{}_{}_{}", tbl, upper.to_ascii_lowercase().replace(' ', "_"), ix + 1),
                        kind: ctype,
                        definition: Some(ctext),
                    });
                }
            }

            // 2. Columns from duckdb_columns()
            let mut columns = Vec::new();
            {
                let mut stmt = guard
                    .prepare(
                        "SELECT column_name, data_type, is_nullable, column_default, column_index, comment \
                         FROM duckdb_columns() \
                         WHERE database_name = ?1 AND schema_name = ?2 AND table_name = ?3 \
                         ORDER BY column_index",
                    )
                    .map_err(map_duckdb_err)?;
                let rows = stmt
                    .query_map([&db, &ns, &tbl], |row| {
                        let name: String = row.get(0)?;
                        let data_type: String = row.get(1)?;
                        let is_nullable: bool = row.get(2).unwrap_or(true);
                        let default_value: Option<String> = row.get(3).ok().flatten();
                        let col_idx: i64 = row.get(4).unwrap_or(0);
                        let comment: Option<String> = row.get(5).ok().flatten();
                        let is_primary_key = pk_cols.contains(&name);
                        Ok(ColumnInfo {
                            name,
                            data_type,
                            nullable: is_nullable,
                            default_value,
                            is_primary_key,
                            ordinal_position: (col_idx + 1) as i32,
                            comment,
                        })
                    })
                    .map_err(map_duckdb_err)?;
                for r in rows {
                    columns.push(r.map_err(map_duckdb_err)?);
                }
            }

            // 3. Secondary indexes from duckdb_indexes()
            let mut ddl_parts: Vec<String> = Vec::new();
            if let Ok(mut stmt) = guard.prepare(
                "SELECT sql FROM duckdb_tables() \
                 WHERE database_name = ?1 AND schema_name = ?2 AND table_name = ?3 AND sql IS NOT NULL",
            ) && let Ok(mut rows) = stmt.query([&db, &ns, &tbl])
                && let Ok(Some(row)) = rows.next()
                && let Ok(sql) = row.get::<_, String>(0)
            {
                let trimmed = sql.trim().trim_end_matches(';');
                if !trimmed.is_empty() {
                    ddl_parts.push(format!("{trimmed};"));
                }
            }
            if ddl_parts.is_empty()
                && let Ok(mut stmt) = guard.prepare(
                    "SELECT sql FROM duckdb_views() \
                     WHERE database_name = ?1 AND schema_name = ?2 AND view_name = ?3 AND sql IS NOT NULL",
                )
                && let Ok(mut rows) = stmt.query([&db, &ns, &tbl])
                && let Ok(Some(row)) = rows.next()
                && let Ok(sql) = row.get::<_, String>(0)
            {
                let trimmed = sql.trim().trim_end_matches(';');
                if !trimmed.is_empty() {
                    ddl_parts.push(format!("{trimmed};"));
                }
            }

            if let Ok(mut stmt) = guard.prepare(
                "SELECT index_name, is_unique, is_primary, expressions, sql \
                 FROM duckdb_indexes() \
                 WHERE database_name = ?1 AND schema_name = ?2 AND table_name = ?3 \
                 ORDER BY index_name",
            ) && let Ok(rows) = stmt.query_map([&db, &ns, &tbl], |row| {
                let name: String = row.get(0)?;
                let is_unique: bool = row.get(1).unwrap_or(false);
                let is_primary: bool = row.get(2).unwrap_or(false);
                let exprs: Option<String> = row.get(3).ok().flatten();
                let sql: Option<String> = row.get(4).ok().flatten();
                Ok((name, is_unique, is_primary, exprs, sql))
            }) {
                for (name, is_unique, is_primary, exprs, sql) in rows.filter_map(Result::ok) {
                    let cols = parse_duckdb_list_literal(exprs.as_deref().unwrap_or(""));
                    if let Some(s) = sql {
                        let trimmed = s.trim().trim_end_matches(';');
                        if !trimmed.is_empty() {
                            ddl_parts.push(format!("{trimmed};"));
                        }
                    }
                    indexes.push(IndexInfo {
                        name,
                        columns: cols,
                        is_unique,
                        is_primary,
                        index_type: Some("ART".into()),
                    });
                }
            }

            let ddl = if ddl_parts.is_empty() {
                None
            } else {
                Some(ddl_parts.join("\n\n"))
            };

            Ok(TableDetails {
                columns,
                indexes,
                foreign_keys,
                constraints,
                triggers: Vec::new(),
                ddl,
            })
        })
        .await
        .map_err(|e| DbError::ConnectionFailed(e.to_string()))?
    }
}

/// Parse a DuckDB stringified list such as `[id, name]` into `Vec<String>`.
fn parse_duckdb_list_literal(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    inner
        .split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Parse DuckDB's `FOREIGN KEY (col1, col2) REFERENCES target_table(ref1, ref2)` text.
fn parse_foreign_key(
    table: &str,
    ix: usize,
    default_ns: &str,
    text: &str,
    cols: &[String],
) -> Option<ForeignKeyInfo> {
    let upper = text.to_ascii_uppercase();
    let ref_pos = upper.find("REFERENCES")?;
    let after_ref = text[ref_pos + "REFERENCES".len()..].trim();
    let (target_part, ref_cols_part) = match after_ref.find('(') {
        Some(open) => {
            let close = after_ref[open + 1..].find(')').map(|i| open + 1 + i)?;
            (&after_ref[..open], &after_ref[open + 1..close])
        }
        None => (after_ref, ""),
    };
    let target_trimmed = target_part.trim();
    let (ref_ns, ref_table) = match target_trimmed.split_once('.') {
        Some((ns, tbl)) => (
            ns.trim().trim_matches('"').to_string(),
            tbl.trim().trim_matches('"').to_string(),
        ),
        None => (
            default_ns.to_string(),
            target_trimmed.trim_matches('"').to_string(),
        ),
    };
    let referenced_columns: Vec<String> = ref_cols_part
        .split(',')
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .collect();

    Some(ForeignKeyInfo {
        name: format!("fk_{table}_{}", ix + 1),
        columns: cols.to_vec(),
        referenced_namespace: ref_ns,
        referenced_table: ref_table,
        referenced_columns,
        on_delete: None,
        on_update: None,
    })
}
