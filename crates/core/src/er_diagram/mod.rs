mod build;
mod export;
mod layout;
#[cfg(test)]
mod tests;

use dbmng_database::TableKind;

pub use layout::edge_anchor_points;

pub const ER_NODE_WIDTH: f32 = 240.0;
pub const ER_HEADER_HEIGHT: f32 = 34.0;
pub const ER_ROW_HEIGHT: f32 = 20.0;
pub const ER_MAX_VISIBLE_COLS: usize = 16;
const ER_FOOTER_PAD: f32 = 8.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErColumn {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub is_primary_key: bool,
    pub is_foreign_key: bool,
}

#[derive(Debug, Clone)]
pub struct ErTableNode {
    pub database: String,
    pub namespace: String,
    pub name: String,
    pub kind: TableKind,
    pub columns: Vec<ErColumn>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl ErTableNode {
    pub fn qualified_name(&self) -> String {
        if self.namespace.is_empty() || self.namespace == self.database {
            self.name.clone()
        } else {
            format!("{}.{}", self.namespace, self.name)
        }
    }

    pub fn visible_column_count(&self) -> usize {
        if self.columns.len() > ER_MAX_VISIBLE_COLS {
            ER_MAX_VISIBLE_COLS + 1
        } else {
            self.columns.len()
        }
    }

    pub fn compute_height(&self) -> f32 {
        let rows = self.visible_column_count().max(1);
        ER_HEADER_HEIGHT + (rows as f32 * ER_ROW_HEIGHT) + ER_FOOTER_PAD
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErEdge {
    pub name: String,
    pub from_idx: usize,
    pub from_columns: Vec<String>,
    pub to_idx: usize,
    pub to_columns: Vec<String>,
    pub on_update: Option<String>,
    pub on_delete: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ErDiagramData {
    pub database: String,
    pub namespace: Option<String>,
    pub tables: Vec<ErTableNode>,
    pub edges: Vec<ErEdge>,
    pub total_tables_in_scope: usize,
    pub truncated: bool,
}

impl ErDiagramData {
    /// Re-run the automatic layered/component layout on all nodes.
    pub fn relayout(&mut self) {
        layout::layout_er_nodes(&mut self.tables, &self.edges);
    }
}
