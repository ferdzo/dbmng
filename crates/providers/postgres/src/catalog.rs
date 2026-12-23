use dbmng_database::{
    ColumnInfo, ConstraintInfo, DatabaseInfo, DbResult, ForeignKeyInfo, IndexInfo, NamespaceInfo,
    RoutineInfo, RoutineKind, TableDetails, TableInfo, TableKind, TriggerInfo,
};
use tokio_postgres::Client;

use crate::error::map_pg_error;

pub async fn list_databases(client: &Client) -> DbResult<Vec<DatabaseInfo>> {
    let rows = client
        .query(
            "SELECT datname, datname = current_database() AS is_current
             FROM pg_database
             WHERE datistemplate = false
               AND datallowconn = true
               AND has_database_privilege(datname, 'CONNECT')
             ORDER BY is_current DESC, datname",
            &[],
        )
        .await
        .map_err(map_pg_error)?;

    Ok(rows
        .into_iter()
        .map(|r| DatabaseInfo {
            name: r.get::<_, String>(0),
            is_current: r.get::<_, bool>(1),
        })
        .collect())
}

pub async fn list_namespaces(client: &Client, database: &str) -> DbResult<Vec<NamespaceInfo>> {
    let rows = client
        .query(
            "SELECT nspname
             FROM pg_namespace
             WHERE nspname NOT LIKE 'pg_temp_%'
               AND nspname NOT LIKE 'pg_toast_temp_%'
             ORDER BY
               CASE WHEN nspname = 'public' THEN 0
                    WHEN nspname LIKE 'pg_%' OR nspname = 'information_schema' THEN 2
                    ELSE 1 END,
               nspname",
            &[],
        )
        .await
        .map_err(map_pg_error)?;

    Ok(rows
        .into_iter()
        .map(|r| {
            let name: String = r.get(0);
            let is_system = name.starts_with("pg_") || name == "information_schema";
            NamespaceInfo {
                database: database.to_string(),
                name,
                is_system,
            }
        })
        .collect())
}

pub async fn list_tables(
    client: &Client,
    database: &str,
    namespace: &str,
) -> DbResult<Vec<TableInfo>> {
    let rows = client
        .query(
            "SELECT
                c.relname,
                c.relkind::text,
                CASE WHEN c.reltuples < 0 THEN NULL ELSE c.reltuples::bigint END AS est_rows,
                pg_catalog.obj_description(c.oid, 'pg_class') AS comment
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = $1
               AND c.relkind IN ('r', 'p', 'v', 'm')
             ORDER BY c.relkind, c.relname",
            &[&namespace],
        )
        .await
        .map_err(map_pg_error)?;

    Ok(rows
        .into_iter()
        .map(|r| {
            let name: String = r.get(0);
            let relkind: String = r.get(1);
            let estimated_rows: Option<i64> = r.get(2);
            let comment: Option<String> = r.get(3);
            let kind = match relkind.as_str() {
                "v" => TableKind::View,
                "m" => TableKind::MaterializedView,
                _ => TableKind::Table,
            };
            TableInfo {
                database: database.to_string(),
                namespace: namespace.to_string(),
                name,
                kind,
                estimated_rows,
                comment,
            }
        })
        .collect())
}

pub async fn list_routines(
    client: &Client,
    database: &str,
    namespace: &str,
) -> DbResult<Vec<RoutineInfo>> {
    let rows = client
        .query(
            "SELECT
                p.proname,
                p.prokind::text,
                pg_catalog.pg_get_function_result(p.oid) AS return_type,
                pg_catalog.pg_get_function_identity_arguments(p.oid) AS arguments
             FROM pg_catalog.pg_proc p
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             WHERE n.nspname = $1
               AND p.prokind IN ('f', 'p')
             ORDER BY p.proname",
            &[&namespace],
        )
        .await
        .map_err(map_pg_error)?;

    Ok(rows
        .into_iter()
        .map(|r| {
            let prokind: String = r.get(1);
            RoutineInfo {
                database: database.to_string(),
                namespace: namespace.to_string(),
                name: r.get(0),
                kind: if prokind == "p" {
                    RoutineKind::Procedure
                } else {
                    RoutineKind::Function
                },
                return_type: r.get(2),
                arguments: r.get(3),
            }
        })
        .collect())
}

pub async fn get_table_details(
    client: &Client,
    namespace: &str,
    table: &str,
) -> DbResult<TableDetails> {
    let col_rows = client
        .query(
            "SELECT
                a.attname,
                pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type,
                NOT a.attnotnull AS is_nullable,
                pg_catalog.pg_get_expr(ad.adbin, ad.adrelid) AS default_val,
                EXISTS (
                    SELECT 1 FROM pg_catalog.pg_index i
                    WHERE i.indrelid = c.oid
                      AND i.indisprimary
                      AND a.attnum = ANY(i.indkey)
                ) AS is_pk,
                a.attnum::int4 AS ordinal,
                pg_catalog.col_description(c.oid, a.attnum) AS comment
             FROM pg_catalog.pg_attribute a
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             LEFT JOIN pg_catalog.pg_attrdef ad ON ad.adrelid = a.attrelid AND ad.adnum = a.attnum
             WHERE n.nspname = $1
               AND c.relname = $2
               AND a.attnum > 0
               AND NOT a.attisdropped
             ORDER BY a.attnum",
            &[&namespace, &table],
        )
        .await
        .map_err(map_pg_error)?;

    let columns: Vec<ColumnInfo> = col_rows
        .into_iter()
        .map(|r| ColumnInfo {
            name: r.get(0),
            data_type: r.get(1),
            nullable: r.get(2),
            default_value: r.get(3),
            is_primary_key: r.get(4),
            ordinal_position: r.get(5),
            comment: r.get(6),
        })
        .collect();

    let fk_rows = client
        .query(
            "SELECT
                con.conname,
                ARRAY(
                    SELECT a.attname FROM unnest(con.conkey) WITH ORDINALITY AS k(attnum, ord)
                    JOIN pg_attribute a ON a.attrelid = con.conrelid AND a.attnum = k.attnum
                    ORDER BY k.ord
                ) AS src_cols,
                ref_n.nspname AS ref_ns,
                ref_c.relname AS ref_table,
                ARRAY(
                    SELECT a.attname FROM unnest(con.confkey) WITH ORDINALITY AS k(attnum, ord)
                    JOIN pg_attribute a ON a.attrelid = con.confrelid AND a.attnum = k.attnum
                    ORDER BY k.ord
                ) AS ref_cols,
                con.confupdtype::text,
                con.confdeltype::text
             FROM pg_catalog.pg_constraint con
             JOIN pg_catalog.pg_class c ON c.oid = con.conrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             JOIN pg_catalog.pg_class ref_c ON ref_c.oid = con.confrelid
             JOIN pg_catalog.pg_namespace ref_n ON ref_n.oid = ref_c.relnamespace
             WHERE n.nspname = $1
               AND c.relname = $2
               AND con.contype = 'f'
             ORDER BY con.conname",
            &[&namespace, &table],
        )
        .await
        .map_err(map_pg_error)?;

    let fk_action = |code: String| -> Option<String> {
        Some(
            match code.as_str() {
                "a" => "NO ACTION",
                "r" => "RESTRICT",
                "c" => "CASCADE",
                "n" => "SET NULL",
                "d" => "SET DEFAULT",
                other => other,
            }
            .to_string(),
        )
    };

    let foreign_keys = fk_rows
        .into_iter()
        .map(|r| ForeignKeyInfo {
            name: r.get(0),
            columns: r.get(1),
            referenced_namespace: r.get(2),
            referenced_table: r.get(3),
            referenced_columns: r.get(4),
            on_update: fk_action(r.get(5)),
            on_delete: fk_action(r.get(6)),
        })
        .collect();

    let idx_rows = client
        .query(
            "SELECT
                ic.relname AS index_name,
                ARRAY(
                    SELECT a.attname
                    FROM unnest(i.indkey::int2[]) WITH ORDINALITY AS k(attnum, ord)
                    LEFT JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = k.attnum
                    WHERE k.attnum > 0
                    ORDER BY k.ord
                ) AS cols,
                i.indisunique,
                i.indisprimary,
                am.amname
             FROM pg_catalog.pg_index i
             JOIN pg_catalog.pg_class c ON c.oid = i.indrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             JOIN pg_catalog.pg_class ic ON ic.oid = i.indexrelid
             JOIN pg_catalog.pg_am am ON am.oid = ic.relam
             WHERE n.nspname = $1
               AND c.relname = $2
             ORDER BY i.indisprimary DESC, ic.relname",
            &[&namespace, &table],
        )
        .await
        .map_err(map_pg_error)?;

    let indexes = idx_rows
        .into_iter()
        .map(|r| IndexInfo {
            name: r.get(0),
            columns: r
                .get::<_, Vec<Option<String>>>(1)
                .into_iter()
                .flatten()
                .collect(),
            is_unique: r.get(2),
            is_primary: r.get(3),
            index_type: r.get(4),
        })
        .collect();

    let con_rows = client
        .query(
            "SELECT
                con.conname,
                CASE con.contype
                    WHEN 'p' THEN 'PRIMARY KEY'
                    WHEN 'u' THEN 'UNIQUE'
                    WHEN 'f' THEN 'FOREIGN KEY'
                    WHEN 'c' THEN 'CHECK'
                    WHEN 'x' THEN 'EXCLUDE'
                    ELSE con.contype::text
                END AS kind,
                pg_catalog.pg_get_constraintdef(con.oid) AS def
             FROM pg_catalog.pg_constraint con
             JOIN pg_catalog.pg_class c ON c.oid = con.conrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = $1
               AND c.relname = $2
             ORDER BY con.contype, con.conname",
            &[&namespace, &table],
        )
        .await
        .map_err(map_pg_error)?;

    let constraints: Vec<ConstraintInfo> = con_rows
        .into_iter()
        .map(|r| ConstraintInfo {
            name: r.get(0),
            kind: r.get(1),
            definition: r.get(2),
        })
        .collect();

    let ddl = fetch_postgres_view_ddl(client, namespace, table).await;

    let triggers = fetch_postgres_triggers(client, namespace, table).await;

    Ok(TableDetails {
        columns,
        foreign_keys,
        indexes,
        constraints,
        triggers,
        ddl,
    })
}

async fn fetch_postgres_triggers(
    client: &Client,
    namespace: &str,
    table: &str,
) -> Vec<TriggerInfo> {
    let Ok(rows) = client
        .query(
            "SELECT
                t.tgname,
                t.tgtype::int4,
                t.tgenabled::text,
                pg_catalog.pg_get_triggerdef(t.oid)
             FROM pg_catalog.pg_trigger t
             JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = $1
               AND c.relname = $2
               AND NOT t.tgisinternal
             ORDER BY t.tgname",
            &[&namespace, &table],
        )
        .await
    else {
        return Vec::new();
    };

    rows.into_iter()
        .map(|r| {
            let name: String = r.get(0);
            let tgtype: i32 = r.get(1);
            let enabled_code: String = r.get(2);
            let definition: Option<String> = r.get(3);

            let timing = if (tgtype & 2) != 0 {
                Some("BEFORE".to_string())
            } else if (tgtype & 64) != 0 {
                Some("INSTEAD OF".to_string())
            } else {
                Some("AFTER".to_string())
            };

            let mut events = Vec::new();
            if (tgtype & 4) != 0 {
                events.push("INSERT".to_string());
            }
            if (tgtype & 8) != 0 {
                events.push("DELETE".to_string());
            }
            if (tgtype & 16) != 0 {
                events.push("UPDATE".to_string());
            }
            if (tgtype & 32) != 0 {
                events.push("TRUNCATE".to_string());
            }

            TriggerInfo {
                name,
                timing,
                events,
                enabled: enabled_code != "D",
                definition,
            }
        })
        .collect()
}

/// Only views and materialized views need a server query (`pg_get_viewdef`); regular table DDL
/// is synthesized generically by `TableDetails::render_ddl`.
async fn fetch_postgres_view_ddl(client: &Client, namespace: &str, table: &str) -> Option<String> {
    let row = client
        .query_opt(
            "SELECT c.relkind::text, pg_catalog.pg_get_viewdef(c.oid, true)
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = $1
               AND c.relname = $2
               AND c.relkind IN ('v', 'm')",
            &[&namespace, &table],
        )
        .await
        .ok()
        .flatten()?;

    let relkind: String = row.get(0);
    let viewdef: String = row.get::<_, Option<String>>(1)?;
    let kw = if relkind == "m" {
        "CREATE MATERIALIZED VIEW"
    } else {
        "CREATE OR REPLACE VIEW"
    };
    let q_ns = format!("\"{}\"", namespace.replace('"', "\"\""));
    let q_tbl = format!("\"{}\"", table.replace('"', "\"\""));
    let trimmed = viewdef.trim().trim_end_matches(';');
    Some(format!("{kw} {q_ns}.{q_tbl} AS\n{trimmed};"))
}
