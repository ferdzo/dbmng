mod compare;
mod snapshot;
mod sql;
#[cfg(test)]
mod tests;

use dbmng_database::{
    ColumnInfo, DatabaseEngine, ForeignKeyInfo, IndexInfo, TableDetails, TableKind, TriggerInfo,
};
use serde::{Deserialize, Serialize};

pub use compare::compute_schema_diff;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaScope {
    pub database: String,
    pub namespace: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotTable {
    pub name: String,
    pub kind: TableKind,
    pub details: TableDetails,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaSnapshot {
    pub engine: DatabaseEngine,
    pub scope: SchemaScope,
    pub tables: Vec<SnapshotTable>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DestructiveKind {
    DropTable,
    DropView,
    DropColumn,
    NarrowColumnType,
    SetNotNullWithoutDefault,
    DropConstraint,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestructiveChange {
    pub kind: DestructiveKind,
    pub object: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnChange {
    pub name: String,
    pub source: ColumnInfo,
    pub target: ColumnInfo,
    pub type_changed: bool,
    pub nullability_changed: bool,
    pub default_changed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableDiff {
    pub name: String,
    pub added_columns: Vec<ColumnInfo>,
    pub removed_columns: Vec<ColumnInfo>,
    pub modified_columns: Vec<ColumnChange>,
    pub added_indexes: Vec<IndexInfo>,
    pub removed_indexes: Vec<IndexInfo>,
    pub added_foreign_keys: Vec<ForeignKeyInfo>,
    pub removed_foreign_keys: Vec<ForeignKeyInfo>,
    pub added_triggers: Vec<TriggerInfo>,
    pub removed_triggers: Vec<TriggerInfo>,
}

impl TableDiff {
    pub fn is_empty(&self) -> bool {
        self.added_columns.is_empty()
            && self.removed_columns.is_empty()
            && self.modified_columns.is_empty()
            && self.added_indexes.is_empty()
            && self.removed_indexes.is_empty()
            && self.added_foreign_keys.is_empty()
            && self.removed_foreign_keys.is_empty()
            && self.added_triggers.is_empty()
            && self.removed_triggers.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewChange {
    pub name: String,
    pub source_ddl: Option<String>,
    pub target_ddl: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaDiff {
    pub target_engine: DatabaseEngine,
    pub source_scope: SchemaScope,
    pub target_scope: SchemaScope,
    pub added_tables: Vec<SnapshotTable>,
    pub removed_tables: Vec<SnapshotTable>,
    pub modified_tables: Vec<TableDiff>,
    pub added_views: Vec<SnapshotTable>,
    pub removed_views: Vec<SnapshotTable>,
    pub modified_views: Vec<ViewChange>,
    pub destructive_changes: Vec<DestructiveChange>,
    pub migration_sql: Vec<String>,
}

impl SchemaDiff {
    pub fn is_empty(&self) -> bool {
        self.change_count() == 0
    }

    pub fn change_count(&self) -> usize {
        self.added_tables.len()
            + self.removed_tables.len()
            + self.modified_tables.len()
            + self.added_views.len()
            + self.removed_views.len()
            + self.modified_views.len()
    }

    pub fn summary(&self) -> String {
        if self.is_empty() {
            return "Schemas are in sync".to_string();
        }
        let mut parts = Vec::new();
        if !self.added_tables.is_empty() {
            parts.push(format!("+{} table(s)", self.added_tables.len()));
        }
        if !self.removed_tables.is_empty() {
            parts.push(format!("-{} table(s)", self.removed_tables.len()));
        }
        if !self.modified_tables.is_empty() {
            parts.push(format!("~{} table(s)", self.modified_tables.len()));
        }
        if !self.added_views.is_empty() {
            parts.push(format!("+{} view(s)", self.added_views.len()));
        }
        if !self.removed_views.is_empty() {
            parts.push(format!("-{} view(s)", self.removed_views.len()));
        }
        if !self.modified_views.is_empty() {
            parts.push(format!("~{} view(s)", self.modified_views.len()));
        }
        if !self.destructive_changes.is_empty() {
            parts.push(format!(
                "{} destructive warning(s)",
                self.destructive_changes.len()
            ));
        }
        parts.join(", ")
    }

    pub fn render_migration_script(&self) -> String {
        if self.is_empty() {
            return "-- Schemas are in sync; no migration SQL required.\n".to_string();
        }
        let mut sections = Vec::new();
        if !self.destructive_changes.is_empty() {
            let mut header = String::from("-- WARNING: Destructive changes detected:\n");
            for d in &self.destructive_changes {
                header.push_str(&format!("--   * {}: {}\n", d.object, d.reason));
            }
            sections.push(header.trim_end().to_string());
        }
        sections.extend(self.migration_sql.iter().cloned());
        sections.join("\n\n")
    }
}
