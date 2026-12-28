use dbmng_database::{ColumnInfo, DatabaseEngine, ForeignKeyInfo, IndexInfo};

use super::{ColumnChange, SchemaDiff};

pub(super) fn generate_migration_sql(diff: &mut SchemaDiff) {
    let engine = diff.target_engine;
    let ns_opt = {
        let ns = diff.target_scope.namespace.trim();
        if ns.is_empty() || (engine == DatabaseEngine::Sqlite && ns.eq_ignore_ascii_case("main")) {
            None
        } else {
            Some(ns)
        }
    };
    let q = |ident: &str| engine.quote_identifier(ident);
    let q_rel = |table: &str| match ns_opt {
        Some(ns) => format!("{}.{}", q(ns), q(table)),
        None => q(table),
    };

    let mut stmts = Vec::new();

    // 1. Added tables
    for tbl in &diff.added_tables {
        if let Some(ddl) = tbl.details.render_ddl(engine, ns_opt, &tbl.name) {
            stmts.push(ensure_semicolon(&ddl));
        } else {
            stmts.push(format!(
                "-- CREATE TABLE {} (details unavailable);",
                q_rel(&tbl.name)
            ));
        }
    }

    // 2. Modified tables
    for tdiff in &diff.modified_tables {
        let rel = q_rel(&tdiff.name);

        // Drop removed triggers first
        for tr in &tdiff.removed_triggers {
            stmts.push(drop_trigger_sql(engine, ns_opt, &tdiff.name, &tr.name));
        }
        // Drop removed foreign keys
        for fk in &tdiff.removed_foreign_keys {
            stmts.push(drop_fk_sql(engine, &rel, fk));
        }
        // Drop removed indexes
        for idx in &tdiff.removed_indexes {
            stmts.push(drop_index_sql(engine, ns_opt, &rel, idx));
        }
        // Added columns
        for col in &tdiff.added_columns {
            stmts.push(add_column_sql(engine, &rel, col));
        }
        // Modified columns
        for change in &tdiff.modified_columns {
            stmts.extend(alter_column_sql(engine, &rel, change));
        }
        // Removed columns
        for col in &tdiff.removed_columns {
            stmts.push(format!("ALTER TABLE {rel} DROP COLUMN {};", q(&col.name)));
        }
        // Added indexes
        for idx in &tdiff.added_indexes {
            stmts.push(create_index_sql(engine, &rel, idx));
        }
        // Added foreign keys
        for fk in &tdiff.added_foreign_keys {
            stmts.push(add_fk_sql(engine, ns_opt, &rel, fk));
        }
        // Added triggers
        for tr in &tdiff.added_triggers {
            if let Some(def) = tr
                .definition
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                stmts.push(ensure_semicolon(def));
            } else {
                stmts.push(format!(
                    "-- Trigger '{}' added on {} (definition unavailable);",
                    tr.name, rel
                ));
            }
        }
    }

    // 3. Views
    for v in &diff.added_views {
        if let Some(ddl) = v
            .details
            .ddl
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            stmts.push(ensure_semicolon(ddl));
        } else {
            stmts.push(format!(
                "-- CREATE VIEW {} (DDL unavailable);",
                q_rel(&v.name)
            ));
        }
    }
    for v in &diff.modified_views {
        stmts.push(format!("DROP VIEW IF EXISTS {};", q_rel(&v.name)));
        if let Some(ddl) = v
            .source_ddl
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            stmts.push(ensure_semicolon(ddl));
        } else {
            stmts.push(format!(
                "-- CREATE VIEW {} (DDL unavailable);",
                q_rel(&v.name)
            ));
        }
    }
    for v in &diff.removed_views {
        stmts.push(format!("DROP VIEW IF EXISTS {};", q_rel(&v.name)));
    }

    // 4. Removed tables last
    for tbl in &diff.removed_tables {
        stmts.push(format!("DROP TABLE {};", q_rel(&tbl.name)));
    }

    diff.migration_sql = stmts;
}

fn ensure_semicolon(sql: &str) -> String {
    let trimmed = sql.trim();
    if trimmed.ends_with(';') {
        trimmed.to_string()
    } else {
        format!("{trimmed};")
    }
}

fn col_spec(col: &ColumnInfo) -> String {
    let mut s = col.data_type.clone();
    if !col.nullable {
        s.push_str(" NOT NULL");
    }
    if let Some(ref def) = col.default_value
        && !def.trim().is_empty()
    {
        s.push_str(" DEFAULT ");
        s.push_str(def.trim());
    }
    s
}

fn add_column_sql(engine: DatabaseEngine, rel: &str, col: &ColumnInfo) -> String {
    let qcol = engine.quote_identifier(&col.name);
    let spec = col_spec(col);
    if engine == DatabaseEngine::Mssql {
        format!("ALTER TABLE {rel} ADD {qcol} {spec};")
    } else {
        format!("ALTER TABLE {rel} ADD COLUMN {qcol} {spec};")
    }
}

fn alter_column_sql(engine: DatabaseEngine, rel: &str, change: &ColumnChange) -> Vec<String> {
    let qcol = engine.quote_identifier(&change.name);
    let sc = &change.source;
    match engine {
        DatabaseEngine::Postgres | DatabaseEngine::CockroachDb => {
            let mut out = Vec::new();
            if change.type_changed {
                out.push(format!(
                    "ALTER TABLE {rel} ALTER COLUMN {qcol} TYPE {};",
                    sc.data_type
                ));
            }
            if change.default_changed {
                match sc
                    .default_value
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(def) => out.push(format!(
                        "ALTER TABLE {rel} ALTER COLUMN {qcol} SET DEFAULT {def};"
                    )),
                    None => out.push(format!(
                        "ALTER TABLE {rel} ALTER COLUMN {qcol} DROP DEFAULT;"
                    )),
                }
            }
            if change.nullability_changed {
                let op = if sc.nullable {
                    "DROP NOT NULL"
                } else {
                    "SET NOT NULL"
                };
                out.push(format!("ALTER TABLE {rel} ALTER COLUMN {qcol} {op};"));
            }
            out
        }
        DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb => {
            vec![format!(
                "ALTER TABLE {rel} MODIFY COLUMN {qcol} {};",
                col_spec(sc)
            )]
        }
        DatabaseEngine::Mssql => {
            vec![format!(
                "ALTER TABLE {rel} ALTER COLUMN {qcol} {};",
                col_spec(sc)
            )]
        }
        DatabaseEngine::Oracle => {
            vec![format!(
                "ALTER TABLE {rel} MODIFY ({qcol} {});",
                col_spec(sc)
            )]
        }
        DatabaseEngine::Sqlite => {
            vec![format!(
                "-- SQLite requires table rebuild to alter column {rel}.{qcol} ({} -> {});",
                change.target.data_type, sc.data_type
            )]
        }
        _ => {
            vec![format!(
                "ALTER TABLE {rel} ALTER COLUMN {qcol} {};",
                col_spec(sc)
            )]
        }
    }
}

fn create_index_sql(engine: DatabaseEngine, rel: &str, idx: &IndexInfo) -> String {
    let unique = if idx.is_unique { "UNIQUE " } else { "" };
    let cols = idx
        .columns
        .iter()
        .map(|c| engine.quote_identifier(c))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "CREATE {unique}INDEX {} ON {rel} ({cols});",
        engine.quote_identifier(&idx.name)
    )
}

fn drop_index_sql(
    engine: DatabaseEngine,
    ns_opt: Option<&str>,
    rel: &str,
    idx: &IndexInfo,
) -> String {
    let qidx = engine.quote_identifier(&idx.name);
    match engine {
        DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb => {
            format!("DROP INDEX {qidx} ON {rel};")
        }
        DatabaseEngine::Mssql => format!("DROP INDEX {qidx} ON {rel};"),
        DatabaseEngine::Sqlite => format!("DROP INDEX IF EXISTS {qidx};"),
        _ => match ns_opt {
            Some(ns) => format!(
                "DROP INDEX IF EXISTS {}.{};",
                engine.quote_identifier(ns),
                qidx
            ),
            None => format!("DROP INDEX IF EXISTS {qidx};"),
        },
    }
}

fn add_fk_sql(
    engine: DatabaseEngine,
    ns_opt: Option<&str>,
    rel: &str,
    fk: &ForeignKeyInfo,
) -> String {
    if engine == DatabaseEngine::Sqlite {
        return format!(
            "-- SQLite requires table rebuild to add foreign key '{}' on {rel};",
            fk.name
        );
    }
    let cols = fk
        .columns
        .iter()
        .map(|c| engine.quote_identifier(c))
        .collect::<Vec<_>>()
        .join(", ");
    let ref_cols = fk
        .referenced_columns
        .iter()
        .map(|c| engine.quote_identifier(c))
        .collect::<Vec<_>>()
        .join(", ");
    let ref_ns = if fk.referenced_namespace.trim().is_empty() {
        ns_opt
    } else {
        Some(fk.referenced_namespace.trim())
    };
    let ref_tbl = match ref_ns {
        Some(ns) => format!(
            "{}.{}",
            engine.quote_identifier(ns),
            engine.quote_identifier(&fk.referenced_table)
        ),
        None => engine.quote_identifier(&fk.referenced_table),
    };
    let mut sql = format!(
        "ALTER TABLE {rel} ADD CONSTRAINT {} FOREIGN KEY ({cols}) REFERENCES {ref_tbl} ({ref_cols})",
        engine.quote_identifier(&fk.name)
    );
    if let Some(ref on_del) = fk.on_delete
        && !on_del.trim().is_empty()
    {
        sql.push_str(&format!(" ON DELETE {}", on_del.trim()));
    }
    if let Some(ref on_upd) = fk.on_update
        && !on_upd.trim().is_empty()
    {
        sql.push_str(&format!(" ON UPDATE {}", on_upd.trim()));
    }
    sql.push(';');
    sql
}

fn drop_fk_sql(engine: DatabaseEngine, rel: &str, fk: &ForeignKeyInfo) -> String {
    let qname = engine.quote_identifier(&fk.name);
    match engine {
        DatabaseEngine::Sqlite => format!(
            "-- SQLite requires table rebuild to drop foreign key '{}' on {rel};",
            fk.name
        ),
        DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb => {
            format!("ALTER TABLE {rel} DROP FOREIGN KEY {qname};")
        }
        _ => format!("ALTER TABLE {rel} DROP CONSTRAINT {qname};"),
    }
}

fn drop_trigger_sql(
    engine: DatabaseEngine,
    ns_opt: Option<&str>,
    table: &str,
    trigger: &str,
) -> String {
    let qtrig = engine.quote_identifier(trigger);
    match engine {
        DatabaseEngine::Postgres | DatabaseEngine::CockroachDb => {
            let rel = match ns_opt {
                Some(ns) => format!(
                    "{}.{}",
                    engine.quote_identifier(ns),
                    engine.quote_identifier(table)
                ),
                None => engine.quote_identifier(table),
            };
            format!("DROP TRIGGER IF EXISTS {qtrig} ON {rel};")
        }
        _ => format!("DROP TRIGGER IF EXISTS {qtrig};"),
    }
}
