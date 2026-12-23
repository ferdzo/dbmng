use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::NamespaceModel;

/// A database on the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseInfo {
    pub name: String,
    pub is_current: bool,
}

/// A namespace (schema in PostgreSQL; synonymous with database in MySQL).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamespaceInfo {
    pub database: String,
    pub name: String,
    pub is_system: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TableKind {
    Table,
    View,
    MaterializedView,
    Key,
    Collection,
}

impl TableKind {
    pub fn label(&self) -> &'static str {
        match self {
            TableKind::Table => "TABLE",
            TableKind::View => "VIEW",
            TableKind::MaterializedView => "MATVIEW",
            TableKind::Key => "KEY",
            TableKind::Collection => "COLLECTION",
        }
    }
}

/// Summary metadata for a table or view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableInfo {
    pub database: String,
    pub namespace: String,
    pub name: String,
    pub kind: TableKind,
    pub estimated_rows: Option<i64>,
    pub comment: Option<String>,
}

/// Column metadata in the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default_value: Option<String>,
    pub is_primary_key: bool,
    pub ordinal_position: i32,
    pub comment: Option<String>,
}

/// Foreign key relationship metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForeignKeyInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub referenced_namespace: String,
    pub referenced_table: String,
    pub referenced_columns: Vec<String>,
    pub on_update: Option<String>,
    pub on_delete: Option<String>,
}

/// Index metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub is_unique: bool,
    pub is_primary: bool,
    pub index_type: Option<String>,
}

/// Constraint metadata (PRIMARY KEY, UNIQUE, CHECK, FOREIGN KEY).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConstraintInfo {
    pub name: String,
    pub kind: String,
    pub definition: Option<String>,
}

/// Per-table trigger metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerInfo {
    pub name: String,
    pub timing: Option<String>,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default = "default_trigger_enabled")]
    pub enabled: bool,
    pub definition: Option<String>,
}

fn default_trigger_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoutineKind {
    Function,
    Procedure,
}

/// Stored function or procedure metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineInfo {
    pub database: String,
    pub namespace: String,
    pub name: String,
    pub kind: RoutineKind,
    pub return_type: Option<String>,
    pub arguments: Option<String>,
}

/// Full lazily-loaded details for a single table or view.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableDetails {
    pub columns: Vec<ColumnInfo>,
    pub foreign_keys: Vec<ForeignKeyInfo>,
    pub indexes: Vec<IndexInfo>,
    pub constraints: Vec<ConstraintInfo>,
    #[serde(default)]
    pub triggers: Vec<TriggerInfo>,
    /// Optional server-native DDL (e.g. MySQL `SHOW CREATE TABLE`, SQLite `sqlite_master.sql`,
    /// PostgreSQL `pg_get_viewdef`). When `None`, call [`TableDetails::render_ddl`] to synthesize
    /// dialect-aware `CREATE TABLE` + index DDL from the structured metadata.
    #[serde(default)]
    pub ddl: Option<String>,
}

impl TableDetails {
    /// Return native server DDL when available, or synthesize clean, dialect-quoted
    /// `CREATE TABLE` + constraint + index DDL from the structured metadata so any
    /// database provider gets DDL support automatically.
    pub fn render_ddl(
        &self,
        engine: crate::DatabaseEngine,
        namespace: Option<&str>,
        table: &str,
    ) -> Option<String> {
        if let Some(ref native) = self.ddl {
            let trimmed = native.trim();
            if !trimmed.is_empty() {
                let mut out = trimmed.to_string();
                self.append_trigger_ddl(&mut out);
                return Some(out);
            }
        }
        if self.columns.is_empty() {
            return None;
        }

        let q = |ident: &str| engine.quote_identifier(ident);
        let q_rel = match namespace.map(str::trim).filter(|s| !s.is_empty()) {
            Some(ns) => format!("{}.{}", q(ns), q(table)),
            None => q(table),
        };

        let mut body_lines: Vec<String> =
            Vec::with_capacity(self.columns.len() + self.constraints.len());
        for col in &self.columns {
            let mut line = format!("    {} {}", q(&col.name), col.data_type);
            if !col.nullable {
                line.push_str(" NOT NULL");
            }
            if let Some(ref def) = col.default_value
                && !def.trim().is_empty()
            {
                line.push_str(" DEFAULT ");
                line.push_str(def.trim());
            }
            body_lines.push(line);
        }

        let has_defined_constraints = self.constraints.iter().any(|c| {
            c.definition
                .as_deref()
                .is_some_and(|d| !d.trim().is_empty())
        });

        if has_defined_constraints {
            for con in &self.constraints {
                if let Some(ref def) = con.definition
                    && !def.trim().is_empty()
                {
                    body_lines.push(format!("    CONSTRAINT {} {}", q(&con.name), def.trim()));
                }
            }
        } else {
            let pk_cols: Vec<String> = self
                .columns
                .iter()
                .filter(|c| c.is_primary_key)
                .map(|c| q(&c.name))
                .collect();
            if !pk_cols.is_empty() {
                body_lines.push(format!("    PRIMARY KEY ({})", pk_cols.join(", ")));
            }
            for fk in &self.foreign_keys {
                if fk.columns.is_empty() || fk.referenced_columns.is_empty() {
                    continue;
                }
                let cols = fk
                    .columns
                    .iter()
                    .map(|c| q(c))
                    .collect::<Vec<_>>()
                    .join(", ");
                let ref_cols = fk
                    .referenced_columns
                    .iter()
                    .map(|c| q(c))
                    .collect::<Vec<_>>()
                    .join(", ");
                let ref_tbl = if fk.referenced_namespace.trim().is_empty() {
                    q(&fk.referenced_table)
                } else {
                    format!(
                        "{}.{}",
                        q(&fk.referenced_namespace),
                        q(&fk.referenced_table)
                    )
                };
                let mut fk_line = format!(
                    "    CONSTRAINT {} FOREIGN KEY ({cols}) REFERENCES {ref_tbl} ({ref_cols})",
                    q(&fk.name)
                );
                if let Some(ref on_del) = fk.on_delete
                    && !on_del.trim().is_empty()
                {
                    fk_line.push_str(&format!(" ON DELETE {}", on_del.trim()));
                }
                if let Some(ref on_upd) = fk.on_update
                    && !on_upd.trim().is_empty()
                {
                    fk_line.push_str(&format!(" ON UPDATE {}", on_upd.trim()));
                }
                body_lines.push(fk_line);
            }
        }

        let mut ddl = format!("CREATE TABLE {q_rel} (\n{}\n);", body_lines.join(",\n"));

        // Append standalone indexes not already represented by a PK/UNIQUE constraint.
        let constraint_names: std::collections::HashSet<&str> = self
            .constraints
            .iter()
            .filter(|c| c.kind == "PRIMARY KEY" || c.kind == "UNIQUE")
            .map(|c| c.name.as_str())
            .collect();

        for idx in &self.indexes {
            if idx.is_primary
                || idx.columns.is_empty()
                || constraint_names.contains(idx.name.as_str())
            {
                continue;
            }
            let unique_kw = if idx.is_unique { "UNIQUE " } else { "" };
            let cols = idx
                .columns
                .iter()
                .map(|c| q(c))
                .collect::<Vec<_>>()
                .join(", ");
            ddl.push_str(&format!(
                "\n\nCREATE {unique_kw}INDEX {} ON {q_rel} ({cols});",
                q(&idx.name)
            ));
        }

        self.append_trigger_ddl(&mut ddl);
        Some(ddl)
    }

    fn append_trigger_ddl(&self, ddl: &mut String) {
        for trig in &self.triggers {
            if let Some(ref def) = trig.definition {
                let t = def.trim();
                if t.is_empty() || ddl.contains(t) {
                    continue;
                }
                ddl.push_str("\n\n");
                ddl.push_str(t);
                if !t.ends_with(';') {
                    ddl.push(';');
                }
            }
        }
    }
}

/// Key uniquely identifying a namespace in the cache.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NamespaceKey {
    pub database: String,
    pub namespace: String,
}

/// Key uniquely identifying a table/view in the cache.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TableKey {
    pub database: String,
    pub namespace: String,
    pub table: String,
}

/// In-memory lazy catalog cache shared by the database explorer UI and the SQL engine.
#[derive(Debug, Clone)]
pub struct CatalogCache {
    pub namespace_model: NamespaceModel,
    pub databases: Vec<DatabaseInfo>,
    pub namespaces: HashMap<String, Vec<NamespaceInfo>>,
    pub tables: HashMap<NamespaceKey, Vec<TableInfo>>,
    pub routines: HashMap<NamespaceKey, Vec<RoutineInfo>>,
    pub table_details: HashMap<TableKey, TableDetails>,
}

impl CatalogCache {
    pub fn new(namespace_model: NamespaceModel) -> Self {
        Self {
            namespace_model,
            databases: Vec::new(),
            namespaces: HashMap::new(),
            tables: HashMap::new(),
            routines: HashMap::new(),
            table_details: HashMap::new(),
        }
    }

    pub fn set_databases(&mut self, databases: Vec<DatabaseInfo>) {
        self.databases = databases;
    }

    pub fn set_namespaces(&mut self, database: impl Into<String>, namespaces: Vec<NamespaceInfo>) {
        self.namespaces.insert(database.into(), namespaces);
    }

    pub fn set_tables(
        &mut self,
        database: impl Into<String>,
        namespace: impl Into<String>,
        tables: Vec<TableInfo>,
    ) {
        self.tables.insert(
            NamespaceKey {
                database: database.into(),
                namespace: namespace.into(),
            },
            tables,
        );
    }

    pub fn set_routines(
        &mut self,
        database: impl Into<String>,
        namespace: impl Into<String>,
        routines: Vec<RoutineInfo>,
    ) {
        self.routines.insert(
            NamespaceKey {
                database: database.into(),
                namespace: namespace.into(),
            },
            routines,
        );
    }

    pub fn set_table_details(
        &mut self,
        database: impl Into<String>,
        namespace: impl Into<String>,
        table: impl Into<String>,
        details: TableDetails,
    ) {
        self.table_details.insert(
            TableKey {
                database: database.into(),
                namespace: namespace.into(),
                table: table.into(),
            },
            details,
        );
    }

    pub fn get_tables(&self, database: &str, namespace: &str) -> Option<&[TableInfo]> {
        self.tables
            .get(&NamespaceKey {
                database: database.to_string(),
                namespace: namespace.to_string(),
            })
            .map(|v| v.as_slice())
    }

    pub fn get_table_details(
        &self,
        database: &str,
        namespace: &str,
        table: &str,
    ) -> Option<&TableDetails> {
        self.table_details.get(&TableKey {
            database: database.to_string(),
            namespace: namespace.to_string(),
            table: table.to_string(),
        })
    }

    /// Returns all cached tables across all loaded namespaces (used by SQL autocomplete).
    pub fn all_tables(&self) -> Vec<&TableInfo> {
        self.tables.values().flat_map(|v| v.iter()).collect()
    }

    /// Find columns for a table name, optionally qualified by a namespace.
    pub fn find_columns(&self, namespace: Option<&str>, table: &str) -> Vec<&ColumnInfo> {
        let mut results = Vec::new();
        for (key, details) in &self.table_details {
            let table_match = key.table.eq_ignore_ascii_case(table);
            let ns_match = match namespace {
                Some(ns) => {
                    key.namespace.eq_ignore_ascii_case(ns) || key.database.eq_ignore_ascii_case(ns)
                }
                None => true,
            };
            if table_match && ns_match {
                results.extend(details.columns.iter());
            }
        }
        results
    }

    /// Find foreign keys for a table name, optionally qualified by a namespace.
    pub fn find_foreign_keys(&self, namespace: Option<&str>, table: &str) -> Vec<&ForeignKeyInfo> {
        let mut results = Vec::new();
        for (key, details) in &self.table_details {
            let table_match = key.table.eq_ignore_ascii_case(table);
            let ns_match = match namespace {
                Some(ns) => {
                    key.namespace.eq_ignore_ascii_case(ns) || key.database.eq_ignore_ascii_case(ns)
                }
                None => true,
            };
            if table_match && ns_match {
                results.extend(details.foreign_keys.iter());
            }
        }
        results
    }

    pub fn clear(&mut self) {
        self.databases.clear();
        self.namespaces.clear();
        self.tables.clear();
        self.routines.clear();
        self.table_details.clear();
    }
}
