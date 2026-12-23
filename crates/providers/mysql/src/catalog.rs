use std::collections::BTreeMap;

use dbmng_database::{
    ColumnInfo, ConstraintInfo, DatabaseInfo, DbResult, ForeignKeyInfo, IndexInfo, NamespaceInfo,
    RoutineInfo, RoutineKind, TableDetails, TableInfo, TableKind, TriggerInfo,
};
use mysql_async::Conn;
use mysql_async::prelude::Queryable;

use crate::error::map_mysql_error;

fn is_system_database(name: &str) -> bool {
    matches!(
        name,
        "information_schema" | "mysql" | "performance_schema" | "sys"
    )
}

pub async fn list_databases(conn: &mut Conn) -> DbResult<Vec<DatabaseInfo>> {
    let current: Option<String> = conn
        .query_first("SELECT DATABASE()")
        .await
        .map_err(map_mysql_error)?
        .flatten();

    let dbs: Vec<String> = conn
        .query("SHOW DATABASES")
        .await
        .map_err(map_mysql_error)?;

    Ok(dbs
        .into_iter()
        .map(|name| {
            let is_current = current.as_deref() == Some(name.as_str());
            DatabaseInfo { name, is_current }
        })
        .collect())
}

pub async fn list_namespaces(database: &str) -> DbResult<Vec<NamespaceInfo>> {
    // In MySQL, database and schema are synonymous (NamespaceModel::DatabaseAsSchema).
    Ok(vec![NamespaceInfo {
        database: database.to_string(),
        name: database.to_string(),
        is_system: is_system_database(database),
    }])
}

pub async fn list_tables(
    conn: &mut Conn,
    database: &str,
    namespace: &str,
) -> DbResult<Vec<TableInfo>> {
    let schema = if namespace.is_empty() {
        database
    } else {
        namespace
    };

    let rows: Vec<(String, String, Option<i64>, Option<String>)> = conn
        .exec(
            "SELECT
                TABLE_NAME,
                TABLE_TYPE,
                TABLE_ROWS,
                NULLIF(TABLE_COMMENT, '')
             FROM information_schema.TABLES
             WHERE TABLE_SCHEMA = ?
             ORDER BY TABLE_TYPE, TABLE_NAME",
            (schema,),
        )
        .await
        .map_err(map_mysql_error)?;

    Ok(rows
        .into_iter()
        .map(|(name, table_type, estimated_rows, comment)| {
            let kind = if table_type.eq_ignore_ascii_case("VIEW") {
                TableKind::View
            } else {
                TableKind::Table
            };
            TableInfo {
                database: database.to_string(),
                namespace: schema.to_string(),
                name,
                kind,
                estimated_rows,
                comment,
            }
        })
        .collect())
}

pub async fn list_routines(
    conn: &mut Conn,
    database: &str,
    namespace: &str,
) -> DbResult<Vec<RoutineInfo>> {
    let schema = if namespace.is_empty() {
        database
    } else {
        namespace
    };

    let rows: Vec<(String, String, Option<String>)> = conn
        .exec(
            "SELECT ROUTINE_NAME, ROUTINE_TYPE, DTD_IDENTIFIER
             FROM information_schema.ROUTINES
             WHERE ROUTINE_SCHEMA = ?
             ORDER BY ROUTINE_NAME",
            (schema,),
        )
        .await
        .map_err(map_mysql_error)?;

    Ok(rows
        .into_iter()
        .map(|(name, routine_type, return_type)| RoutineInfo {
            database: database.to_string(),
            namespace: schema.to_string(),
            name,
            kind: if routine_type.eq_ignore_ascii_case("PROCEDURE") {
                RoutineKind::Procedure
            } else {
                RoutineKind::Function
            },
            return_type,
            arguments: None,
        })
        .collect())
}

pub async fn get_table_details(
    conn: &mut Conn,
    database: &str,
    namespace: &str,
    table: &str,
) -> DbResult<TableDetails> {
    let schema = if namespace.is_empty() {
        database
    } else {
        namespace
    };

    type MysqlColRow = (
        String,
        String,
        String,
        Option<String>,
        String,
        i32,
        Option<String>,
    );
    let col_rows: Vec<MysqlColRow> = conn
        .exec(
            "SELECT
                COLUMN_NAME,
                COLUMN_TYPE,
                IS_NULLABLE,
                COLUMN_DEFAULT,
                COLUMN_KEY,
                CAST(ORDINAL_POSITION AS SIGNED),
                NULLIF(COLUMN_COMMENT, '')
             FROM information_schema.COLUMNS
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?
             ORDER BY ORDINAL_POSITION",
            (schema, table),
        )
        .await
        .map_err(map_mysql_error)?;

    let columns = col_rows
        .into_iter()
        .map(
            |(
                name,
                data_type,
                is_nullable,
                default_value,
                column_key,
                ordinal_position,
                comment,
            )| {
                ColumnInfo {
                    name,
                    data_type,
                    nullable: is_nullable.eq_ignore_ascii_case("YES"),
                    default_value,
                    is_primary_key: column_key.eq_ignore_ascii_case("PRI"),
                    ordinal_position,
                    comment,
                }
            },
        )
        .collect();

    let fk_rows: Vec<(String, String, String, String, String, String, String)> = conn
        .exec(
            "SELECT
                kcu.CONSTRAINT_NAME,
                kcu.COLUMN_NAME,
                kcu.REFERENCED_TABLE_SCHEMA,
                kcu.REFERENCED_TABLE_NAME,
                kcu.REFERENCED_COLUMN_NAME,
                rc.UPDATE_RULE,
                rc.DELETE_RULE
             FROM information_schema.KEY_COLUMN_USAGE kcu
             JOIN information_schema.REFERENTIAL_CONSTRAINTS rc
               ON rc.CONSTRAINT_SCHEMA = kcu.CONSTRAINT_SCHEMA
              AND rc.CONSTRAINT_NAME = kcu.CONSTRAINT_NAME
              AND rc.TABLE_NAME = kcu.TABLE_NAME
             WHERE kcu.TABLE_SCHEMA = ?
               AND kcu.TABLE_NAME = ?
               AND kcu.REFERENCED_TABLE_NAME IS NOT NULL
             ORDER BY kcu.CONSTRAINT_NAME, kcu.ORDINAL_POSITION",
            (schema, table),
        )
        .await
        .map_err(map_mysql_error)?;

    let mut fk_map: BTreeMap<String, ForeignKeyInfo> = BTreeMap::new();
    for (name, col, ref_ns, ref_table, ref_col, on_upd, on_del) in fk_rows {
        let entry = fk_map
            .entry(name.clone())
            .or_insert_with(|| ForeignKeyInfo {
                name,
                columns: Vec::new(),
                referenced_namespace: ref_ns,
                referenced_table: ref_table,
                referenced_columns: Vec::new(),
                on_update: Some(on_upd),
                on_delete: Some(on_del),
            });
        entry.columns.push(col);
        entry.referenced_columns.push(ref_col);
    }
    let foreign_keys = fk_map.into_values().collect();

    let idx_rows: Vec<(String, String, i64, String)> = conn
        .exec(
            "SELECT
                INDEX_NAME,
                COLUMN_NAME,
                NON_UNIQUE,
                INDEX_TYPE
             FROM information_schema.STATISTICS
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?
             ORDER BY INDEX_NAME, SEQ_IN_INDEX",
            (schema, table),
        )
        .await
        .map_err(map_mysql_error)?;

    let mut idx_map: BTreeMap<String, IndexInfo> = BTreeMap::new();
    for (name, col, non_unique, idx_type) in idx_rows {
        let is_primary = name.eq_ignore_ascii_case("PRIMARY");
        let entry = idx_map.entry(name.clone()).or_insert_with(|| IndexInfo {
            name,
            columns: Vec::new(),
            is_unique: non_unique == 0,
            is_primary,
            index_type: Some(idx_type),
        });
        entry.columns.push(col);
    }
    let indexes = idx_map.into_values().collect();

    let con_rows: Vec<(String, String)> = conn
        .exec(
            "SELECT CONSTRAINT_NAME, CONSTRAINT_TYPE
             FROM information_schema.TABLE_CONSTRAINTS
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?
             ORDER BY CONSTRAINT_TYPE, CONSTRAINT_NAME",
            (schema, table),
        )
        .await
        .map_err(map_mysql_error)?;

    let constraints = con_rows
        .into_iter()
        .map(|(name, kind)| ConstraintInfo {
            name,
            kind,
            definition: None,
        })
        .collect();

    let quoted_schema = format!("`{}`", schema.replace('`', "``"));
    let quoted_table = format!("`{}`", table.replace('`', "``"));
    let ddl = conn
        .query_first::<mysql_async::Row, _>(format!(
            "SHOW CREATE TABLE {quoted_schema}.{quoted_table}"
        ))
        .await
        .ok()
        .flatten()
        .and_then(|row| row.get::<String, usize>(1))
        .map(|raw| {
            let trimmed = raw.trim();
            if trimmed.ends_with(';') {
                trimmed.to_string()
            } else {
                format!("{trimmed};")
            }
        });

    let triggers: Vec<TriggerInfo> = conn
        .exec::<(String, String, String, String), _, _>(
            "SELECT TRIGGER_NAME, ACTION_TIMING, EVENT_MANIPULATION, ACTION_STATEMENT
             FROM information_schema.TRIGGERS
             WHERE EVENT_OBJECT_SCHEMA = ? AND EVENT_OBJECT_TABLE = ?
             ORDER BY TRIGGER_NAME",
            (schema, table),
        )
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(name, timing, event, stmt)| TriggerInfo {
            name,
            timing: Some(timing),
            events: vec![event],
            enabled: true,
            definition: Some(stmt),
        })
        .collect();

    Ok(TableDetails {
        columns,
        foreign_keys,
        indexes,
        constraints,
        triggers,
        ddl,
    })
}
