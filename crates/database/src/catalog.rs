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
}

impl TableKind {
    pub fn label(&self) -> &'static str {
        match self {
            TableKind::Table => "TABLE",
            TableKind::View => "VIEW",
            TableKind::MaterializedView => "MATVIEW",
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
    pub ddl: Option<String>,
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
                Some(ns) => key.namespace.eq_ignore_ascii_case(ns) || key.database.eq_ignore_ascii_case(ns),
                None => true,
            };
            if table_match && ns_match {
                results.extend(details.columns.iter());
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
