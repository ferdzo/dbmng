use std::collections::BTreeMap;

use dbmng_database::{ColumnInfo, ForeignKeyInfo, IndexInfo, TableKind, TriggerInfo};

use super::sql::generate_migration_sql;
use super::{
    ColumnChange, DestructiveChange, DestructiveKind, SchemaDiff, SchemaSnapshot, SnapshotTable,
    TableDiff, ViewChange,
};

fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn norm_type(s: &str) -> String {
    normalize_ws(s).to_ascii_lowercase()
}

fn norm_default(d: Option<&str>) -> Option<String> {
    d.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_ws(s).to_ascii_lowercase())
}

fn fk_signature(fk: &ForeignKeyInfo) -> String {
    let cols = fk
        .columns
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(",");
    let ref_cols = fk
        .referenced_columns
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{cols}->{}.{}({ref_cols})|{:?}|{:?}",
        fk.referenced_namespace.to_ascii_lowercase(),
        fk.referenced_table.to_ascii_lowercase(),
        fk.on_delete.as_deref().map(|s| s.to_ascii_uppercase()),
        fk.on_update.as_deref().map(|s| s.to_ascii_uppercase()),
    )
}

fn index_signature(idx: &IndexInfo) -> (String, String) {
    let key = idx.name.to_ascii_lowercase();
    let cols = idx
        .columns
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(",");
    let sig = format!("{}|{cols}", idx.is_unique);
    (key, sig)
}

fn trigger_signature(tr: &TriggerInfo) -> String {
    format!(
        "{}|{}",
        tr.name.to_ascii_lowercase(),
        tr.definition
            .as_deref()
            .map(normalize_ws)
            .unwrap_or_default()
            .to_ascii_lowercase()
    )
}

fn map_by_kind(
    snapshot: &SchemaSnapshot,
) -> (
    BTreeMap<String, &SnapshotTable>,
    BTreeMap<String, &SnapshotTable>,
) {
    let mut tables = BTreeMap::new();
    let mut views = BTreeMap::new();
    for obj in &snapshot.tables {
        let key = obj.name.to_ascii_lowercase();
        match obj.kind {
            TableKind::Table => {
                tables.insert(key, obj);
            }
            TableKind::View | TableKind::MaterializedView => {
                views.insert(key, obj);
            }
            _ => {}
        }
    }
    (tables, views)
}

/// Compute a deterministic `SchemaDiff` describing changes needed to bring `target`
/// in line with `source`, flagging potentially destructive operations.
pub fn compute_schema_diff(source: &SchemaSnapshot, target: &SchemaSnapshot) -> SchemaDiff {
    let (src_tables, src_views) = map_by_kind(source);
    let (tgt_tables, tgt_views) = map_by_kind(target);

    let mut diff = SchemaDiff {
        target_engine: target.engine,
        source_scope: source.scope.clone(),
        target_scope: target.scope.clone(),
        added_tables: Vec::new(),
        removed_tables: Vec::new(),
        modified_tables: Vec::new(),
        added_views: Vec::new(),
        removed_views: Vec::new(),
        modified_views: Vec::new(),
        destructive_changes: Vec::new(),
        migration_sql: Vec::new(),
    };

    // Tables
    for (key, src_tbl) in &src_tables {
        match tgt_tables.get(key) {
            None => diff.added_tables.push((*src_tbl).clone()),
            Some(tgt_tbl) => {
                let mut tdiff = diff_table(src_tbl, tgt_tbl, &mut diff.destructive_changes);
                if !tdiff.is_empty() {
                    tdiff.name = src_tbl.name.clone();
                    diff.modified_tables.push(tdiff);
                }
            }
        }
    }
    for (key, tgt_tbl) in &tgt_tables {
        if !src_tables.contains_key(key) {
            diff.removed_tables.push((*tgt_tbl).clone());
            diff.destructive_changes.push(DestructiveChange {
                kind: DestructiveKind::DropTable,
                object: tgt_tbl.name.clone(),
                reason: format!("Table '{}' will be dropped", tgt_tbl.name),
            });
        }
    }

    // Views
    for (key, src_view) in &src_views {
        match tgt_views.get(key) {
            None => diff.added_views.push((*src_view).clone()),
            Some(tgt_view) => {
                let src_norm = src_view.details.ddl.as_deref().map(normalize_ws);
                let tgt_norm = tgt_view.details.ddl.as_deref().map(normalize_ws);
                if src_norm != tgt_norm {
                    diff.modified_views.push(ViewChange {
                        name: src_view.name.clone(),
                        source_ddl: src_view.details.ddl.clone(),
                        target_ddl: tgt_view.details.ddl.clone(),
                    });
                }
            }
        }
    }
    for (key, tgt_view) in &tgt_views {
        if !src_views.contains_key(key) {
            diff.removed_views.push((*tgt_view).clone());
            diff.destructive_changes.push(DestructiveChange {
                kind: DestructiveKind::DropView,
                object: tgt_view.name.clone(),
                reason: format!("View '{}' will be dropped", tgt_view.name),
            });
        }
    }

    generate_migration_sql(&mut diff);
    diff
}

fn diff_table(
    src: &SnapshotTable,
    tgt: &SnapshotTable,
    destructive: &mut Vec<DestructiveChange>,
) -> TableDiff {
    let mut tdiff = TableDiff::default();

    // Columns
    let src_cols: BTreeMap<String, &ColumnInfo> = src
        .details
        .columns
        .iter()
        .map(|c| (c.name.to_ascii_lowercase(), c))
        .collect();
    let tgt_cols: BTreeMap<String, &ColumnInfo> = tgt
        .details
        .columns
        .iter()
        .map(|c| (c.name.to_ascii_lowercase(), c))
        .collect();

    for (key, sc) in &src_cols {
        match tgt_cols.get(key) {
            None => {
                if !sc.nullable && norm_default(sc.default_value.as_deref()).is_none() {
                    destructive.push(DestructiveChange {
                        kind: DestructiveKind::SetNotNullWithoutDefault,
                        object: format!("{}.{}", src.name, sc.name),
                        reason: format!(
                            "Adding NOT NULL column '{}.{}' without a DEFAULT may fail on non-empty tables",
                            src.name, sc.name
                        ),
                    });
                }
                tdiff.added_columns.push((*sc).clone());
            }
            Some(tc) => {
                let type_changed = norm_type(&sc.data_type) != norm_type(&tc.data_type);
                let nullability_changed = sc.nullable != tc.nullable;
                let default_changed = norm_default(sc.default_value.as_deref())
                    != norm_default(tc.default_value.as_deref());
                if type_changed || nullability_changed || default_changed {
                    if type_changed {
                        destructive.push(DestructiveChange {
                            kind: DestructiveKind::NarrowColumnType,
                            object: format!("{}.{}", src.name, sc.name),
                            reason: format!(
                                "Column '{}.{}' type changes from '{}' to '{}'",
                                src.name, sc.name, tc.data_type, sc.data_type
                            ),
                        });
                    }
                    if nullability_changed
                        && !sc.nullable
                        && norm_default(sc.default_value.as_deref()).is_none()
                    {
                        destructive.push(DestructiveChange {
                            kind: DestructiveKind::SetNotNullWithoutDefault,
                            object: format!("{}.{}", src.name, sc.name),
                            reason: format!(
                                "Column '{}.{}' becomes NOT NULL without a DEFAULT",
                                src.name, sc.name
                            ),
                        });
                    }
                    tdiff.modified_columns.push(ColumnChange {
                        name: sc.name.clone(),
                        source: (*sc).clone(),
                        target: (*tc).clone(),
                        type_changed,
                        nullability_changed,
                        default_changed,
                    });
                }
            }
        }
    }
    for (key, tc) in &tgt_cols {
        if !src_cols.contains_key(key) {
            tdiff.removed_columns.push((*tc).clone());
            destructive.push(DestructiveChange {
                kind: DestructiveKind::DropColumn,
                object: format!("{}.{}", tgt.name, tc.name),
                reason: format!("Column '{}.{}' will be dropped", tgt.name, tc.name),
            });
        }
    }

    // Non-PK indexes
    let src_idx: BTreeMap<String, (&IndexInfo, String)> = src
        .details
        .indexes
        .iter()
        .filter(|i| !i.is_primary)
        .map(|i| {
            let (k, sig) = index_signature(i);
            (k, (i, sig))
        })
        .collect();
    let tgt_idx: BTreeMap<String, (&IndexInfo, String)> = tgt
        .details
        .indexes
        .iter()
        .filter(|i| !i.is_primary)
        .map(|i| {
            let (k, sig) = index_signature(i);
            (k, (i, sig))
        })
        .collect();

    for (key, (si, s_sig)) in &src_idx {
        match tgt_idx.get(key) {
            None => tdiff.added_indexes.push((*si).clone()),
            Some((ti, t_sig)) if s_sig != t_sig => {
                tdiff.removed_indexes.push((*ti).clone());
                tdiff.added_indexes.push((*si).clone());
            }
            _ => {}
        }
    }
    for (key, (ti, _)) in &tgt_idx {
        if !src_idx.contains_key(key) {
            tdiff.removed_indexes.push((*ti).clone());
        }
    }

    // Foreign keys
    let src_fks: BTreeMap<String, &ForeignKeyInfo> = src
        .details
        .foreign_keys
        .iter()
        .map(|fk| (fk_signature(fk), fk))
        .collect();
    let tgt_fks: BTreeMap<String, &ForeignKeyInfo> = tgt
        .details
        .foreign_keys
        .iter()
        .map(|fk| (fk_signature(fk), fk))
        .collect();

    for (sig, fk) in &src_fks {
        if !tgt_fks.contains_key(sig) {
            tdiff.added_foreign_keys.push((*fk).clone());
        }
    }
    for (sig, fk) in &tgt_fks {
        if !src_fks.contains_key(sig) {
            tdiff.removed_foreign_keys.push((*fk).clone());
            destructive.push(DestructiveChange {
                kind: DestructiveKind::DropConstraint,
                object: format!("{}.{}", tgt.name, fk.name),
                reason: format!(
                    "Foreign key '{}' on '{}' will be dropped",
                    fk.name, tgt.name
                ),
            });
        }
    }

    // Triggers
    let src_trigs: BTreeMap<String, &TriggerInfo> = src
        .details
        .triggers
        .iter()
        .map(|t| (trigger_signature(t), t))
        .collect();
    let tgt_trigs: BTreeMap<String, &TriggerInfo> = tgt
        .details
        .triggers
        .iter()
        .map(|t| (trigger_signature(t), t))
        .collect();

    for (sig, tr) in &src_trigs {
        if !tgt_trigs.contains_key(sig) {
            tdiff.added_triggers.push((*tr).clone());
        }
    }
    for (sig, tr) in &tgt_trigs {
        if !src_trigs.contains_key(sig) {
            tdiff.removed_triggers.push((*tr).clone());
        }
    }

    tdiff
}
