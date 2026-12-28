//! Bounded, driver-independent query result engine.
//!
//! Handles incremental streaming ingestion, bounded memory limits, zero-copy
//! indexed sorting and filtering, pagination, NULL/type-aware formatting,
//! clipboard serialization, table browsing query generation, and CSV export.

mod editing;
mod export;

pub use editing::{
    EditableColumn, EditableTableContext, RowChangeSet, StagedEditError, StagedValue,
    generate_staged_sql,
};
pub use export::{
    ExportFormat, db_value_to_csv_cell, db_value_to_json, db_value_to_sql_literal, escape_csv_cell,
    neutralize_csv_formula,
};

use std::cmp::Ordering;

use dbmng_database::{ColumnMeta, DatabaseEngine, DbError, DbValue, QueryEvent};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ResultEngineError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("CSV error: {0}")]
    Csv(#[from] csv::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortDirection {
    Asc,
    Desc,
}

impl SortDirection {
    pub fn toggle(self) -> Self {
        match self {
            SortDirection::Asc => SortDirection::Desc,
            SortDirection::Desc => SortDirection::Asc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionStatus {
    Idle,
    Running,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedCell {
    pub text: String,
    pub is_null: bool,
    pub align_right: bool,
    pub type_label: String,
}

pub fn format_cell(value: &DbValue) -> FormattedCell {
    FormattedCell {
        text: value.to_display_string(),
        is_null: value.is_null(),
        align_right: value.is_numeric(),
        type_label: value.type_label().to_string(),
    }
}

/// Bounded streaming result buffer with indexed sorting, filtering, and pagination.
#[derive(Debug, Clone)]
pub struct ResultBuffer {
    pub columns: Vec<ColumnMeta>,
    rows: Vec<Vec<DbValue>>,
    visible_indices: Vec<usize>,
    pub max_buffered_rows: usize,
    pub total_rows_seen: usize,
    pub truncated: bool,
    pub rows_affected: Option<u64>,
    pub duration_ms: u64,
    pub status: ExecutionStatus,
    pub error: Option<DbError>,

    // View state
    pub sort_column: Option<usize>,
    pub sort_direction: SortDirection,
    pub filter_text: String,
    pub page_size: usize,
    pub current_page: usize,
}

impl Default for ResultBuffer {
    fn default() -> Self {
        Self::new(50_000, 100)
    }
}

impl ResultBuffer {
    pub fn new(max_buffered_rows: usize, page_size: usize) -> Self {
        Self {
            columns: Vec::new(),
            rows: Vec::new(),
            visible_indices: Vec::new(),
            max_buffered_rows: max_buffered_rows.max(1),
            total_rows_seen: 0,
            truncated: false,
            rows_affected: None,
            duration_ms: 0,
            status: ExecutionStatus::Idle,
            error: None,
            sort_column: None,
            sort_direction: SortDirection::Asc,
            filter_text: String::new(),
            page_size: page_size.max(1),
            current_page: 0,
        }
    }

    pub fn begin_execution(&mut self) {
        self.columns.clear();
        self.rows.clear();
        self.visible_indices.clear();
        self.total_rows_seen = 0;
        self.truncated = false;
        self.rows_affected = None;
        self.duration_ms = 0;
        self.status = ExecutionStatus::Running;
        self.error = None;
        self.sort_column = None;
        self.current_page = 0;
    }

    /// Consume a single `QueryEvent` from a streaming provider.
    /// Returns `true` if the buffer wants more rows, or `false` if the stream is done.
    pub fn consume_event(&mut self, event: QueryEvent) -> bool {
        match event {
            QueryEvent::Columns(cols) => {
                self.columns = cols;
                true
            }
            QueryEvent::RowsBatch(batch) => {
                let needle =
                    (!self.filter_text.is_empty()).then(|| self.filter_text.to_ascii_lowercase());
                for row in batch {
                    self.total_rows_seen += 1;
                    if self.rows.len() < self.max_buffered_rows {
                        let idx = self.rows.len();
                        let matches_filter = match needle.as_deref() {
                            Some(n) => row_matches_needle(&row, n),
                            None => true,
                        };
                        self.rows.push(row);
                        if matches_filter {
                            self.visible_indices.push(idx);
                        }
                    } else {
                        self.truncated = true;
                    }
                }
                true
            }
            QueryEvent::Complete {
                rows_affected,
                total_rows_streamed,
                duration_ms,
            } => {
                self.rows_affected = rows_affected;
                if total_rows_streamed > self.total_rows_seen {
                    self.total_rows_seen = total_rows_streamed;
                }
                self.duration_ms = duration_ms;
                self.status = ExecutionStatus::Completed;
                if self.sort_column.is_some() {
                    self.apply_sort();
                }
                false
            }
            QueryEvent::Error(err) => {
                self.status = if err.is_cancelled() {
                    ExecutionStatus::Cancelled
                } else {
                    ExecutionStatus::Failed
                };
                self.error = Some(err);
                false
            }
        }
    }

    pub fn buffered_row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn visible_row_count(&self) -> usize {
        self.visible_indices.len()
    }

    /// Access a row by its visible (filtered & sorted) index for virtualized rendering.
    pub fn visible_row(&self, visible_idx: usize) -> Option<&[DbValue]> {
        self.visible_indices
            .get(visible_idx)
            .and_then(|&raw_idx| self.rows.get(raw_idx))
            .map(|r| r.as_slice())
    }

    /// Map a visible (filtered & sorted) row index to its stable raw buffer index.
    pub fn raw_row_index(&self, visible_idx: usize) -> Option<usize> {
        self.visible_indices.get(visible_idx).copied()
    }

    /// Access an original row directly by its raw buffer index.
    pub fn raw_row(&self, raw_idx: usize) -> Option<&[DbValue]> {
        self.rows.get(raw_idx).map(|r| r.as_slice())
    }

    /// Total number of pages for the current filtered view.
    pub fn total_pages(&self) -> usize {
        let count = self.visible_indices.len();
        if count == 0 {
            1
        } else {
            count.div_ceil(self.page_size)
        }
    }

    pub fn set_page(&mut self, page: usize) {
        self.current_page = page.min(self.total_pages().saturating_sub(1));
    }

    /// Returns the `[start..end)` range of visible row indices for the current page.
    pub fn current_page_range(&self) -> std::ops::Range<usize> {
        let start = self.current_page.saturating_mul(self.page_size);
        let end = (start + self.page_size).min(self.visible_indices.len());
        start.min(end)..end
    }

    pub fn set_filter(&mut self, filter: impl Into<String>) {
        self.filter_text = filter.into();
        self.current_page = 0;
        self.rebuild_visible_indices();
    }

    pub fn toggle_sort(&mut self, col_idx: usize) {
        if col_idx >= self.columns.len() {
            return;
        }
        if self.sort_column == Some(col_idx) {
            self.sort_direction = self.sort_direction.toggle();
        } else {
            self.sort_column = Some(col_idx);
            self.sort_direction = SortDirection::Asc;
        }
        self.apply_sort();
    }

    pub fn set_sort(&mut self, col_idx: usize, direction: SortDirection) {
        if col_idx >= self.columns.len() {
            return;
        }
        self.sort_column = Some(col_idx);
        self.sort_direction = direction;
        self.apply_sort();
    }

    pub fn clear_sort(&mut self) {
        self.sort_column = None;
        self.rebuild_visible_indices();
    }

    fn rebuild_visible_indices(&mut self) {
        self.visible_indices.clear();
        if self.filter_text.is_empty() {
            self.visible_indices.extend(0..self.rows.len());
        } else {
            let needle = self.filter_text.to_ascii_lowercase();
            for (idx, row) in self.rows.iter().enumerate() {
                if row_matches_needle(row, &needle) {
                    self.visible_indices.push(idx);
                }
            }
        }
        if self.sort_column.is_some() {
            self.apply_sort();
        }
    }

    fn apply_sort(&mut self) {
        let Some(col_idx) = self.sort_column else {
            return;
        };
        let dir = self.sort_direction;
        let rows = &self.rows;

        self.visible_indices.sort_by(|&a, &b| {
            let va = rows[a].get(col_idx).unwrap_or(&DbValue::Null);
            let vb = rows[b].get(col_idx).unwrap_or(&DbValue::Null);
            let ord = compare_db_values(va, vb);
            match dir {
                SortDirection::Asc => ord,
                SortDirection::Desc => ord.reverse(),
            }
        });
    }

    /// Format a single row as tab-separated values for clipboard copy.
    pub fn format_row_tsv(&self, visible_idx: usize) -> Option<String> {
        let row = self.visible_row(visible_idx)?;
        Some(
            row.iter()
                .map(|v| match v {
                    DbValue::Null => String::new(),
                    other => other.to_display_string(),
                })
                .collect::<Vec<_>>()
                .join("\t"),
        )
    }

    /// Format a single row as a JSON object string keyed by column names.
    pub fn format_row_json(&self, visible_idx: usize) -> Option<String> {
        let row = self.visible_row(visible_idx)?;
        let mut obj = serde_json::Map::with_capacity(self.columns.len());
        for (idx, col) in self.columns.iter().enumerate() {
            let val = row.get(idx).unwrap_or(&DbValue::Null);
            obj.insert(col.name.clone(), db_value_to_json(val));
        }
        serde_json::to_string_pretty(&serde_json::Value::Object(obj)).ok()
    }
}

fn compare_db_values(a: &DbValue, b: &DbValue) -> Ordering {
    match (a, b) {
        (DbValue::Null, DbValue::Null) => Ordering::Equal,
        (DbValue::Null, _) => Ordering::Greater,
        (_, DbValue::Null) => Ordering::Less,
        (DbValue::Bool(x), DbValue::Bool(y)) => x.cmp(y),
        (DbValue::Int16(x), DbValue::Int16(y)) => x.cmp(y),
        (DbValue::Int32(x), DbValue::Int32(y)) => x.cmp(y),
        (DbValue::Int64(x), DbValue::Int64(y)) => x.cmp(y),
        (DbValue::UInt64(x), DbValue::UInt64(y)) => x.cmp(y),
        (DbValue::Float32(x), DbValue::Float32(y)) => x.total_cmp(y),
        (DbValue::Float64(x), DbValue::Float64(y)) => x.total_cmp(y),
        (DbValue::Decimal(x), DbValue::Decimal(y)) => x.cmp(y),
        (DbValue::Date(x), DbValue::Date(y)) => x.cmp(y),
        (DbValue::Time(x), DbValue::Time(y)) => x.cmp(y),
        (DbValue::DateTime(x), DbValue::DateTime(y)) => x.cmp(y),
        (DbValue::DateTimeTz(x), DbValue::DateTimeTz(y)) => x.cmp(y),
        _ => a.to_display_string().cmp(&b.to_display_string()),
    }
}

/// Zero-allocation case-insensitive ASCII substring search (assumes `needle_lower` is already lowercased).
fn contains_ascii_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len())
        .any(|w| w.iter().zip(n).all(|(&a, &b)| a.to_ascii_lowercase() == b))
}

fn row_matches_needle(row: &[DbValue], needle_lower: &str) -> bool {
    row.iter().any(|v| match v {
        DbValue::Null => contains_ascii_ignore_case("null", needle_lower),
        DbValue::Text(s) => contains_ascii_ignore_case(s, needle_lower),
        DbValue::Bool(true) => contains_ascii_ignore_case("true", needle_lower),
        DbValue::Bool(false) => contains_ascii_ignore_case("false", needle_lower),
        other => contains_ascii_ignore_case(&other.to_display_string(), needle_lower),
    })
}

/// Build a safe, dialect-aware SQL query for table data browsing with pagination,
/// optional ordering, and optional WHERE filter.
pub fn build_table_browse_query(
    engine: DatabaseEngine,
    namespace: Option<&str>,
    table: &str,
    limit: usize,
    offset: usize,
    order_by: Option<(&str, SortDirection)>,
    where_clause: Option<&str>,
) -> String {
    if engine.query_language() == dbmng_database::QueryLanguage::RedisCommand {
        return format!("GET {}", engine.quote_identifier(table));
    }
    if engine.query_language() == dbmng_database::QueryLanguage::MongoQuery {
        let escaped = table.replace('\\', "\\\\").replace('"', "\\\"");
        return format!("db.getCollection(\"{escaped}\").find({{}}).limit({limit})");
    }
    let qualified = match namespace {
        Some(ns) if !ns.is_empty() => format!(
            "{}.{}",
            engine.quote_identifier(ns),
            engine.quote_identifier(table)
        ),
        _ => engine.quote_identifier(table),
    };

    if engine == DatabaseEngine::Mssql && offset == 0 {
        let mut sql = format!("SELECT TOP {limit} * FROM {qualified}");
        if let Some(w) = where_clause.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(&format!(" WHERE {w}"));
        }
        if let Some((col, dir)) = order_by {
            let dir_str = match dir {
                SortDirection::Asc => "ASC",
                SortDirection::Desc => "DESC",
            };
            sql.push_str(&format!(
                " ORDER BY {} {dir_str}",
                engine.quote_identifier(col)
            ));
        }
        return sql;
    }

    let mut sql = format!("SELECT * FROM {qualified}");
    if let Some(w) = where_clause.map(str::trim).filter(|s| !s.is_empty()) {
        sql.push_str(&format!(" WHERE {w}"));
    }
    if let Some((col, dir)) = order_by {
        let dir_str = match dir {
            SortDirection::Asc => "ASC",
            SortDirection::Desc => "DESC",
        };
        sql.push_str(&format!(
            " ORDER BY {} {dir_str}",
            engine.quote_identifier(col)
        ));
    } else if engine == DatabaseEngine::Mssql {
        sql.push_str(" ORDER BY (SELECT NULL)");
    }
    if matches!(engine, DatabaseEngine::Mssql | DatabaseEngine::Oracle) {
        sql.push_str(&format!(
            " OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY"
        ));
    } else {
        sql.push_str(&format!(" LIMIT {limit} OFFSET {offset}"));
    }
    sql
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cols() -> Vec<ColumnMeta> {
        vec![
            ColumnMeta {
                name: "id".into(),
                native_type: "int4".into(),
                nullable: Some(false),
                ordinal: 0,
            },
            ColumnMeta {
                name: "name".into(),
                native_type: "text".into(),
                nullable: Some(true),
                ordinal: 1,
            },
        ]
    }

    #[test]
    fn bounded_buffer_enforces_limit_and_tracks_truncation() {
        let mut buf = ResultBuffer::new(3, 2);
        buf.begin_execution();
        buf.consume_event(QueryEvent::Columns(sample_cols()));
        buf.consume_event(QueryEvent::RowsBatch(vec![
            vec![DbValue::Int32(1), DbValue::Text("Alice".into())],
            vec![DbValue::Int32(2), DbValue::Text("Bob".into())],
            vec![DbValue::Int32(3), DbValue::Text("Carol".into())],
            vec![DbValue::Int32(4), DbValue::Text("Dave".into())],
        ]));
        buf.consume_event(QueryEvent::Complete {
            rows_affected: None,
            total_rows_streamed: 4,
            duration_ms: 12,
        });

        assert_eq!(buf.buffered_row_count(), 3);
        assert_eq!(buf.total_rows_seen, 4);
        assert!(buf.truncated);
        assert_eq!(buf.total_pages(), 2);
    }

    #[test]
    fn sorting_filtering_and_csv_export() {
        let mut buf = ResultBuffer::new(100, 10);
        buf.begin_execution();
        buf.consume_event(QueryEvent::Columns(sample_cols()));
        buf.consume_event(QueryEvent::RowsBatch(vec![
            vec![DbValue::Int32(10), DbValue::Text("Zoe".into())],
            vec![DbValue::Int32(2), DbValue::Text("Alice".into())],
            vec![DbValue::Int32(5), DbValue::Null],
        ]));

        // Sort numeric ascending (2, 5, 10 — not lexicographical "10", "2", "5"!)
        buf.toggle_sort(0);
        assert_eq!(buf.visible_row(0).unwrap()[0], DbValue::Int32(2));
        assert_eq!(buf.visible_row(1).unwrap()[0], DbValue::Int32(5));
        assert_eq!(buf.visible_row(2).unwrap()[0], DbValue::Int32(10));

        // Filter
        buf.set_filter("ali");
        assert_eq!(buf.visible_row_count(), 1);
        assert_eq!(
            buf.visible_row(0).unwrap()[1],
            DbValue::Text("Alice".into())
        );

        // CSV export
        let mut out = Vec::new();
        buf.export_csv(&mut out).unwrap();
        let csv_str = String::from_utf8(out).unwrap();
        assert_eq!(csv_str, "id,name\n2,Alice\n");
    }

    #[test]
    fn builds_dialect_aware_browse_queries() {
        let pg = build_table_browse_query(
            DatabaseEngine::Postgres,
            Some("public"),
            "users",
            100,
            200,
            Some(("id", SortDirection::Desc)),
            Some("is_active = true"),
        );
        assert_eq!(
            pg,
            "SELECT * FROM \"public\".\"users\" WHERE is_active = true ORDER BY \"id\" DESC LIMIT 100 OFFSET 200"
        );

        let my = build_table_browse_query(
            DatabaseEngine::MySql,
            Some("dbmng_dev"),
            "users",
            50,
            0,
            None,
            None,
        );
        assert_eq!(my, "SELECT * FROM `dbmng_dev`.`users` LIMIT 50 OFFSET 0");
    }

    #[test]
    fn sort_handles_nan_values_with_total_ordering() {
        let mut buf = ResultBuffer::new(100, 10);
        buf.begin_execution();
        buf.consume_event(QueryEvent::Columns(vec![ColumnMeta {
            name: "v".into(),
            native_type: "float8".into(),
            nullable: Some(true),
            ordinal: 0,
        }]));
        buf.consume_event(QueryEvent::RowsBatch(vec![
            vec![DbValue::Float64(f64::NAN)],
            vec![DbValue::Float64(2.0)],
            vec![DbValue::Float64(-1.0)],
            vec![DbValue::Float64(f64::INFINITY)],
            vec![DbValue::Float64(f64::NAN)],
            vec![DbValue::Float64(0.0)],
        ]));
        buf.set_sort(0, SortDirection::Asc);
        assert_eq!(buf.visible_row(0).unwrap()[0], DbValue::Float64(-1.0));
        assert_eq!(buf.visible_row(1).unwrap()[0], DbValue::Float64(0.0));
        assert_eq!(buf.visible_row(2).unwrap()[0], DbValue::Float64(2.0));
        assert_eq!(
            buf.visible_row(3).unwrap()[0],
            DbValue::Float64(f64::INFINITY)
        );
        assert!(matches!(buf.visible_row(4).unwrap()[0], DbValue::Float64(f) if f.is_nan()));
        assert!(matches!(buf.visible_row(5).unwrap()[0], DbValue::Float64(f) if f.is_nan()));
    }

    #[test]
    fn streaming_defers_sort_until_complete() {
        let mut buf = ResultBuffer::new(100, 10);
        buf.begin_execution();
        buf.consume_event(QueryEvent::Columns(sample_cols()));
        buf.consume_event(QueryEvent::RowsBatch(vec![
            vec![DbValue::Int32(30), DbValue::Text("c".into())],
            vec![DbValue::Int32(10), DbValue::Text("a".into())],
        ]));
        // User enables sort mid-stream; existing rows are sorted immediately
        buf.set_sort(0, SortDirection::Asc);
        assert_eq!(buf.visible_row(0).unwrap()[0], DbValue::Int32(10));

        // Incoming batch is appended without re-sorting until Complete
        buf.consume_event(QueryEvent::RowsBatch(vec![vec![
            DbValue::Int32(5),
            DbValue::Text("z".into()),
        ]]));
        assert_eq!(buf.visible_row(2).unwrap()[0], DbValue::Int32(5));

        buf.consume_event(QueryEvent::Complete {
            rows_affected: None,
            total_rows_streamed: 3,
            duration_ms: 4,
        });
        assert_eq!(buf.visible_row(0).unwrap()[0], DbValue::Int32(5));
        assert_eq!(buf.visible_row(1).unwrap()[0], DbValue::Int32(10));
        assert_eq!(buf.visible_row(2).unwrap()[0], DbValue::Int32(30));
    }
}
