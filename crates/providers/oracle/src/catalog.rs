//! Oracle data dictionary catalog introspection (`ALL_*` views + `DBMS_METADATA`).

use std::collections::BTreeMap;

use async_trait::async_trait;
use dbmng_database::{
    CatalogProvider, ColumnInfo, ConstraintInfo, DatabaseInfo, DbError, DbResult, ForeignKeyInfo,
    IndexInfo, NamespaceInfo, RoutineInfo, RoutineKind, TableDetails, TableInfo, TableKind,
    TriggerInfo,
};

use crate::{OracleConnectParams, OracleSession, open_oracle_conn};

fn with_catalog_conn<T>(
    slot: &std::sync::Mutex<Option<oracledb::Connection>>,
    params: &OracleConnectParams,
    f: impl FnOnce(&oracledb::Connection) -> DbResult<T>,
) -> DbResult<T> {
    let mut guard = slot
        .lock()
        .map_err(|_| DbError::ConnectionLost("Oracle catalog lock poisoned".into()))?;
    if guard.is_none() {
        let c = open_oracle_conn(
            &params.connect_str,
            &params.user,
            &params.password,
            params.timeout_secs,
        )?;
        *guard = Some(c);
    }
    let conn = guard.as_ref().expect("catalog connection initialized");
    let res = f(conn);
    if res.is_err()
        && let Some(mut stale) = guard.take()
    {
        let _ = stale.close();
    }
    res
}

const SYSTEM_SCHEMAS: &[&str] = &[
    "SYS",
    "SYSTEM",
    "OUTLN",
    "DBSNMP",
    "APPQOSSYS",
    "DBSFWUSER",
    "GGSYS",
    "ANONYMOUS",
    "CTXSYS",
    "DVSYS",
    "DVF",
    "GSMADMIN_INTERNAL",
    "LBACSYS",
    "MDSYS",
    "OJVMSYS",
    "OLAPSYS",
    "ORDDATA",
    "ORDSYS",
    "WMSYS",
    "XDB",
    "AUDSYS",
    "REMOTE_SCHEDULER_AGENT",
];

#[async_trait]
impl CatalogProvider for OracleSession {
    async fn list_databases(&self) -> DbResult<Vec<DatabaseInfo>> {
        let name = self.db_name.clone();
        Ok(vec![DatabaseInfo {
            name,
            is_current: true,
        }])
    }

    async fn list_namespaces(&self, _database: &str) -> DbResult<Vec<NamespaceInfo>> {
        let cat = self.catalog_conn.clone();
        let params = self.catalog_params.clone();
        let db_name = self.db_name.clone();
        tokio::task::spawn_blocking(move || {
            with_catalog_conn(&cat, &params, |guard| {
                let sql = "SELECT USERNAME FROM ALL_USERS ORDER BY USERNAME";
                let cursor = guard
                    .query(sql, &[])
                    .map_err(|e| DbError::query_message(e.to_string()))?;

                let mut out = Vec::new();
                for row_res in cursor {
                    let row = row_res.map_err(|e| DbError::query_message(e.to_string()))?;
                    if let Ok(Some(owner)) = row.get::<Option<String>>(0) {
                        let is_system = SYSTEM_SCHEMAS.contains(&owner.as_str());
                        out.push(NamespaceInfo {
                            database: db_name.clone(),
                            name: owner,
                            is_system,
                        });
                    }
                }
                Ok(out)
            })
        })
        .await
        .map_err(|e| DbError::query_message(e.to_string()))?
    }

    async fn list_tables(&self, _database: &str, namespace: &str) -> DbResult<Vec<TableInfo>> {
        let cat = self.catalog_conn.clone();
        let params = self.catalog_params.clone();
        let db_name = self.db_name.clone();
        let owner = if namespace.trim().is_empty() {
            self.current_schema
                .lock()
                .ok()
                .map(|g| g.clone())
                .unwrap_or_default()
        } else {
            namespace.trim().to_string()
        };

        tokio::task::spawn_blocking(move || {
            with_catalog_conn(&cat, &params, |guard| {
                let sql = "SELECT OBJECT_NAME, OBJECT_TYPE FROM ALL_OBJECTS \
                           WHERE OWNER = :1 AND OBJECT_TYPE IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW') \
                           ORDER BY OBJECT_NAME";
                let cursor = guard
                    .query(sql, &[&owner])
                    .map_err(|e| DbError::query_message(e.to_string()))?;

                let mut out = Vec::new();
                for row_res in cursor {
                    let row = row_res
                        .map_err(|e| DbError::query_message(e.to_string()))?;
                    let name = row.get::<Option<String>>(0).ok().flatten().unwrap_or_default();
                    let obj_type = row.get::<Option<String>>(1).ok().flatten().unwrap_or_default();
                    let kind = match obj_type.as_str() {
                        "VIEW" => TableKind::View,
                        "MATERIALIZED VIEW" => TableKind::MaterializedView,
                        _ => TableKind::Table,
                    };
                    out.push(TableInfo {
                        database: db_name.clone(),
                        namespace: owner.clone(),
                        name,
                        kind,
                        estimated_rows: None,
                        comment: None,
                    });
                }
                Ok(out)
            })
        })
        .await
        .map_err(|e| DbError::query_message(e.to_string()))?
    }

    async fn list_routines(&self, _database: &str, namespace: &str) -> DbResult<Vec<RoutineInfo>> {
        let cat = self.catalog_conn.clone();
        let params = self.catalog_params.clone();
        let db_name = self.db_name.clone();
        let owner = namespace.trim().to_string();

        tokio::task::spawn_blocking(move || {
            with_catalog_conn(&cat, &params, |guard| {
                let sql = "SELECT OBJECT_NAME, OBJECT_TYPE FROM ALL_PROCEDURES \
                           WHERE OWNER = :1 AND OBJECT_TYPE IN ('FUNCTION', 'PROCEDURE') \
                           AND PROCEDURE_NAME IS NULL \
                           ORDER BY OBJECT_NAME";
                let cursor = guard
                    .query(sql, &[&owner])
                    .map_err(|e| DbError::query_message(e.to_string()))?;

                let mut out = Vec::new();
                for row_res in cursor {
                    let row = row_res.map_err(|e| DbError::query_message(e.to_string()))?;
                    let name = row
                        .get::<Option<String>>(0)
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let kind_str = row
                        .get::<Option<String>>(1)
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let kind = if kind_str == "PROCEDURE" {
                        RoutineKind::Procedure
                    } else {
                        RoutineKind::Function
                    };
                    out.push(RoutineInfo {
                        database: db_name.clone(),
                        namespace: owner.clone(),
                        name,
                        kind,
                        return_type: None,
                        arguments: None,
                    });
                }
                Ok(out)
            })
        })
        .await
        .map_err(|e| DbError::query_message(e.to_string()))?
    }

    async fn get_table_details(
        &self,
        _database: &str,
        namespace: &str,
        table: &str,
    ) -> DbResult<TableDetails> {
        let cat = self.catalog_conn.clone();
        let params = self.catalog_params.clone();
        let owner = if namespace.trim().is_empty() {
            self.current_schema
                .lock()
                .ok()
                .map(|g| g.clone())
                .unwrap_or_default()
        } else {
            namespace.trim().to_string()
        };
        let table_name = table.trim().to_string();

        tokio::task::spawn_blocking(move || {
            with_catalog_conn(&cat, &params, |guard| {

            // 1. Fetch constraints once (PK + UNIQUE + CHECK + FK targets) without
            // expensive 4-way ALL_CONSTRAINTS self-joins.
            let mut pk_constraint_names = std::collections::HashSet::new();
            let mut constraints = Vec::new();
            let mut fk_targets: Vec<(String, String, String, Option<String>)> = Vec::new();
            let con_sql = "SELECT CONSTRAINT_NAME, CONSTRAINT_TYPE, R_OWNER, R_CONSTRAINT_NAME, DELETE_RULE \
                           FROM ALL_CONSTRAINTS \
                           WHERE OWNER = :1 AND TABLE_NAME = :2 \
                             AND CONSTRAINT_TYPE IN ('P', 'U', 'R', 'C') \
                           ORDER BY CONSTRAINT_NAME";
            if let Ok(cur) = guard.query(con_sql, &[&owner, &table_name]) {
                for r in cur.flatten() {
                    let cname = r.get::<Option<String>>(0).ok().flatten().unwrap_or_default();
                    let ctype = r.get::<Option<String>>(1).ok().flatten().unwrap_or_default();
                    let r_owner = r.get::<Option<String>>(2).ok().flatten();
                    let r_cname = r.get::<Option<String>>(3).ok().flatten();
                    let del_rule = r.get::<Option<String>>(4).ok().flatten();
                    let kind = match ctype.as_str() {
                        "P" => {
                            pk_constraint_names.insert(cname.clone());
                            "PRIMARY KEY"
                        }
                        "U" => "UNIQUE",
                        "R" => {
                            if let (Some(ro), Some(rc)) = (r_owner, r_cname) {
                                fk_targets.push((cname.clone(), ro, rc, del_rule));
                            }
                            "FOREIGN KEY"
                        }
                        "C" => "CHECK",
                        _ => continue,
                    };
                    constraints.push(ConstraintInfo {
                        name: cname,
                        kind: kind.to_string(),
                        definition: None,
                    });
                }
            }

            // 2. Fetch local constraint columns once (maps both PK and FK source columns).
            let mut pk_cols = std::collections::HashSet::new();
            let mut local_con_cols: BTreeMap<String, Vec<String>> = BTreeMap::new();
            let cc_sql = "SELECT CONSTRAINT_NAME, COLUMN_NAME \
                          FROM ALL_CONS_COLUMNS \
                          WHERE OWNER = :1 AND TABLE_NAME = :2 \
                          ORDER BY CONSTRAINT_NAME, POSITION";
            if let Ok(cur) = guard.query(cc_sql, &[&owner, &table_name]) {
                for r in cur.flatten() {
                    let cname = r.get::<Option<String>>(0).ok().flatten().unwrap_or_default();
                    let col = r.get::<Option<String>>(1).ok().flatten().unwrap_or_default();
                    if pk_constraint_names.contains(&cname) {
                        pk_cols.insert(col.clone());
                    }
                    local_con_cols.entry(cname).or_default().push(col);
                }
            }

            // 3. Resolve referenced table/columns only for tables that actually have FKs.
            let mut foreign_keys = Vec::new();
            let ref_sql = "SELECT TABLE_NAME, COLUMN_NAME \
                           FROM ALL_CONS_COLUMNS \
                           WHERE OWNER = :1 AND CONSTRAINT_NAME = :2 \
                           ORDER BY POSITION";
            for (cname, r_owner, r_cname, on_delete) in fk_targets {
                let Some(src_cols) = local_con_cols.get(&cname).cloned() else {
                    continue;
                };
                if let Ok(cur) = guard.query(ref_sql, &[&r_owner, &r_cname]) {
                    let mut ref_table = String::new();
                    let mut ref_cols = Vec::new();
                    for r in cur.flatten() {
                        if ref_table.is_empty() {
                            ref_table = r.get::<Option<String>>(0).ok().flatten().unwrap_or_default();
                        }
                        if let Ok(Some(col)) = r.get::<Option<String>>(1) {
                            ref_cols.push(col);
                        }
                    }
                    if !ref_table.is_empty() && !ref_cols.is_empty() {
                        foreign_keys.push(ForeignKeyInfo {
                            name: cname,
                            columns: src_cols,
                            referenced_namespace: r_owner,
                            referenced_table: ref_table,
                            referenced_columns: ref_cols,
                            on_update: None,
                            on_delete,
                        });
                    }
                }
            }

            // 4. Columns
            let mut columns = Vec::new();
            let col_sql = "SELECT COLUMN_NAME, DATA_TYPE, DATA_LENGTH, DATA_PRECISION, DATA_SCALE, NULLABLE, COLUMN_ID \
                           FROM ALL_TAB_COLUMNS \
                           WHERE OWNER = :1 AND TABLE_NAME = :2 \
                           ORDER BY COLUMN_ID";
            let cur = guard
                .query(col_sql, &[&owner, &table_name])
                .map_err(|e| DbError::query_message(e.to_string()))?;
            for r in cur {
                let row =
                    r.map_err(|e| DbError::query_message(e.to_string()))?;
                let name = row.get::<Option<String>>(0).ok().flatten().unwrap_or_default();
                let base_type = row.get::<Option<String>>(1).ok().flatten().unwrap_or_default();
                let length = row.get::<Option<i64>>(2).ok().flatten();
                let precision = row.get::<Option<i64>>(3).ok().flatten();
                let scale = row.get::<Option<i64>>(4).ok().flatten();
                let nullable = row
                    .get::<Option<String>>(5)
                    .ok()
                    .flatten()
                    .map(|s| s == "Y")
                    .unwrap_or(true);
                let ordinal = row.get::<Option<i64>>(6).ok().flatten().unwrap_or(0) as i32;

                let data_type = match (base_type.as_str(), precision, scale, length) {
                    ("NUMBER", Some(p), Some(s), _) if s > 0 => format!("NUMBER({p},{s})"),
                    ("NUMBER", Some(p), _, _) => format!("NUMBER({p})"),
                    ("VARCHAR2" | "NVARCHAR2" | "CHAR" | "NCHAR" | "RAW", _, _, Some(l)) => {
                        format!("{base_type}({l})")
                    }
                    _ => base_type,
                };

                columns.push(ColumnInfo {
                    is_primary_key: pk_cols.contains(&name),
                    name,
                    data_type,
                    nullable,
                    default_value: None,
                    ordinal_position: ordinal,
                    comment: None,
                });
            }

            // 5. Indexes
            let mut indexes = Vec::new();
            let idx_sql = "SELECT i.INDEX_NAME, i.UNIQUENESS, i.INDEX_TYPE, ic.COLUMN_NAME \
                           FROM ALL_INDEXES i \
                           JOIN ALL_IND_COLUMNS ic ON i.OWNER = ic.INDEX_OWNER AND i.INDEX_NAME = ic.INDEX_NAME \
                           WHERE i.TABLE_OWNER = :1 AND i.TABLE_NAME = :2 \
                           ORDER BY i.INDEX_NAME, ic.COLUMN_POSITION";
            if let Ok(cur) = guard.query(idx_sql, &[&owner, &table_name]) {
                let mut grouped: BTreeMap<String, IndexInfo> = BTreeMap::new();
                for r in cur.flatten() {
                    let iname = r.get::<Option<String>>(0).ok().flatten().unwrap_or_default();
                    let is_unique = r
                        .get::<Option<String>>(1)
                        .ok()
                        .flatten()
                        .map(|s| s == "UNIQUE")
                        .unwrap_or(false);
                    let itype = r.get::<Option<String>>(2).ok().flatten();
                    let col = r.get::<Option<String>>(3).ok().flatten().unwrap_or_default();
                    let entry = grouped.entry(iname.clone()).or_insert_with(|| IndexInfo {
                        name: iname,
                        columns: Vec::new(),
                        is_unique,
                        is_primary: false,
                        index_type: itype,
                    });
                    entry.columns.push(col);
                }
                indexes.extend(grouped.into_values());
            }

            // 6. Triggers
            let mut triggers = Vec::new();
            let trig_sql = "SELECT TRIGGER_NAME, TRIGGER_TYPE, TRIGGERING_EVENT, STATUS, TRIGGER_BODY \
                            FROM ALL_TRIGGERS \
                            WHERE TABLE_OWNER = :1 AND TABLE_NAME = :2 \
                            ORDER BY TRIGGER_NAME";
            if let Ok(cur) = guard.query(trig_sql, &[&owner, &table_name]) {
                for r in cur.flatten() {
                    let name = r.get::<Option<String>>(0).ok().flatten().unwrap_or_default();
                    let timing = r
                        .get::<Option<String>>(1)
                        .ok()
                        .flatten()
                        .filter(|s| !s.is_empty());
                    let events_raw = r.get::<Option<String>>(2).ok().flatten().unwrap_or_default();
                    let enabled = r
                        .get::<Option<String>>(3)
                        .ok()
                        .flatten()
                        .map(|s| s.eq_ignore_ascii_case("ENABLED"))
                        .unwrap_or(true);
                    let definition = r.get::<Option<String>>(4).ok().flatten();
                    let events = events_raw
                        .split(" OR ")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    triggers.push(TriggerInfo {
                        name,
                        timing,
                        events,
                        enabled,
                        definition,
                    });
                }
            }

            // Let `TableDetails::render_ddl` synthesize DDL instantly from structured
            // metadata instead of invoking slow `DBMS_METADATA.GET_DDL` (~5.5s cold).
            Ok(TableDetails {
                columns,
                foreign_keys,
                indexes,
                constraints,
                triggers,
                ddl: None,
            })
            })
        })
        .await
        .map_err(|e| DbError::query_message(e.to_string()))?
    }
}
