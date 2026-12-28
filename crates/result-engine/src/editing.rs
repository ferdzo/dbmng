use std::collections::{BTreeMap, BTreeSet};

use dbmng_database::{ColumnMeta, DatabaseEngine, DbValue, TableDetails};
use thiserror::Error;

use crate::ResultBuffer;
use crate::export::{db_value_to_sql_literal, quote_sql_string};

/// Error returned when validating or generating SQL for staged row edits.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("{0}")]
pub struct StagedEditError(pub String);

/// Metadata for a single column belonging to an editable table result set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditableColumn {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub is_primary_key: bool,
    pub has_default: bool,
}

/// Primary-key editing context attached to a single-table query result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditableTableContext {
    pub engine: DatabaseEngine,
    pub namespace: Option<String>,
    pub table: String,
    pub pk_column_indices: Vec<usize>,
    pub columns: Vec<Option<EditableColumn>>,
}

impl EditableTableContext {
    /// Build an edit context when `result_columns` includes every primary-key column
    /// of the base table described by `details`. Returns `None` if the table has no
    /// primary key or if any primary-key column is missing from the projection.
    pub fn from_table_details(
        engine: DatabaseEngine,
        namespace: Option<String>,
        table: String,
        result_columns: &[ColumnMeta],
        details: &TableDetails,
    ) -> Option<Self> {
        let pk_names: Vec<String> = details
            .columns
            .iter()
            .filter(|c| c.is_primary_key)
            .map(|c| c.name.clone())
            .collect();
        if pk_names.is_empty() {
            return None;
        }

        let columns: Vec<Option<EditableColumn>> = result_columns
            .iter()
            .map(|rc| {
                details
                    .columns
                    .iter()
                    .find(|dc| dc.name.eq_ignore_ascii_case(&rc.name))
                    .map(|dc| EditableColumn {
                        name: dc.name.clone(),
                        data_type: if !dc.data_type.is_empty() {
                            dc.data_type.clone()
                        } else {
                            rc.native_type.clone()
                        },
                        nullable: dc.nullable,
                        is_primary_key: dc.is_primary_key,
                        has_default: dc.default_value.is_some(),
                    })
            })
            .collect();

        let mut pk_column_indices = Vec::with_capacity(pk_names.len());
        for pk in &pk_names {
            let idx = columns.iter().position(|col| {
                col.as_ref()
                    .is_some_and(|c| c.name.eq_ignore_ascii_case(pk))
            })?;
            pk_column_indices.push(idx);
        }

        Some(Self {
            engine,
            namespace,
            table,
            pk_column_indices,
            columns,
        })
    }

    pub fn qualified_table(&self) -> String {
        let quoted_table = self.engine.quote_identifier(&self.table);
        match self.namespace.as_deref().map(str::trim) {
            Some(ns) if !ns.is_empty() => {
                format!("{}.{}", self.engine.quote_identifier(ns), quoted_table)
            }
            _ => quoted_table,
        }
    }
}

/// User-entered cell override pending SQL review and commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StagedValue {
    Null,
    Text(String),
}

impl StagedValue {
    pub fn display_text(&self) -> &str {
        match self {
            StagedValue::Null => "NULL",
            StagedValue::Text(s) => s.as_str(),
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, StagedValue::Null)
    }

    fn matches_original(&self, original: &DbValue) -> bool {
        match self {
            StagedValue::Null => original.is_null(),
            StagedValue::Text(s) => !original.is_null() && s == &original.to_display_string(),
        }
    }
}

/// Pending inline edits keyed by raw `ResultBuffer` row indices and inserted row list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowChangeSet {
    pub updated_cells: BTreeMap<usize, BTreeMap<usize, StagedValue>>,
    pub deleted_rows: BTreeSet<usize>,
    pub inserted_rows: Vec<BTreeMap<usize, StagedValue>>,
}

impl RowChangeSet {
    pub fn stage_cell_edit(
        &mut self,
        raw_row_idx: usize,
        col_idx: usize,
        new_val: StagedValue,
        original: &DbValue,
    ) {
        if new_val.matches_original(original) {
            self.revert_cell(raw_row_idx, col_idx);
            return;
        }
        self.updated_cells
            .entry(raw_row_idx)
            .or_default()
            .insert(col_idx, new_val);
    }

    pub fn revert_cell(&mut self, raw_row_idx: usize, col_idx: usize) {
        if let Some(cols) = self.updated_cells.get_mut(&raw_row_idx) {
            cols.remove(&col_idx);
            if cols.is_empty() {
                self.updated_cells.remove(&raw_row_idx);
            }
        }
    }

    pub fn toggle_delete_row(&mut self, raw_row_idx: usize) -> bool {
        if !self.deleted_rows.remove(&raw_row_idx) {
            self.deleted_rows.insert(raw_row_idx);
            true
        } else {
            false
        }
    }

    pub fn add_inserted_row(&mut self) -> usize {
        let idx = self.inserted_rows.len();
        self.inserted_rows.push(BTreeMap::new());
        idx
    }

    pub fn set_inserted_cell(&mut self, insert_idx: usize, col_idx: usize, val: StagedValue) {
        if let Some(row) = self.inserted_rows.get_mut(insert_idx) {
            row.insert(col_idx, val);
        }
    }

    pub fn revert_inserted_cell(&mut self, insert_idx: usize, col_idx: usize) {
        if let Some(row) = self.inserted_rows.get_mut(insert_idx) {
            row.remove(&col_idx);
        }
    }

    pub fn remove_inserted_row(&mut self, insert_idx: usize) {
        if insert_idx < self.inserted_rows.len() {
            self.inserted_rows.remove(insert_idx);
        }
    }

    pub fn clear(&mut self) {
        self.updated_cells.clear();
        self.deleted_rows.clear();
        self.inserted_rows.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.updated_cells.is_empty()
            && self.deleted_rows.is_empty()
            && self.inserted_rows.is_empty()
    }

    pub fn updated_row_count(&self) -> usize {
        self.updated_cells
            .keys()
            .filter(|r| !self.deleted_rows.contains(r))
            .count()
    }

    pub fn statement_count(&self) -> usize {
        self.updated_row_count() + self.inserted_rows.len() + self.deleted_rows.len()
    }

    pub fn has_deletes(&self) -> bool {
        !self.deleted_rows.is_empty()
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        let updates = self.updated_row_count();
        let inserts = self.inserted_rows.len();
        let deletes = self.deleted_rows.len();
        if updates > 0 {
            parts.push(format!(
                "{updates} update{}",
                if updates == 1 { "" } else { "s" }
            ));
        }
        if inserts > 0 {
            parts.push(format!(
                "{inserts} insert{}",
                if inserts == 1 { "" } else { "s" }
            ));
        }
        if deletes > 0 {
            parts.push(format!(
                "{deletes} delete{}",
                if deletes == 1 { "" } else { "s" }
            ));
        }
        if parts.is_empty() {
            "No staged changes".to_string()
        } else {
            parts.join(", ")
        }
    }

    pub fn staged_cell(&self, raw_row_idx: usize, col_idx: usize) -> Option<&StagedValue> {
        self.updated_cells
            .get(&raw_row_idx)
            .and_then(|cols| cols.get(&col_idx))
    }

    pub fn has_row_updates(&self, raw_row_idx: usize) -> bool {
        self.updated_cells
            .get(&raw_row_idx)
            .is_some_and(|cols| !cols.is_empty())
    }

    pub fn is_row_deleted(&self, raw_row_idx: usize) -> bool {
        self.deleted_rows.contains(&raw_row_idx)
    }
}

/// Generate dialect-aware `UPDATE`, `INSERT`, and `DELETE` SQL statements for all
/// staged changes in `changes`, keyed by original primary-key values from `buffer`.
pub fn generate_staged_sql(
    ctx: &EditableTableContext,
    buffer: &ResultBuffer,
    changes: &RowChangeSet,
) -> Result<Vec<String>, String> {
    let table = ctx.qualified_table();
    let engine = ctx.engine;
    let mut statements = Vec::with_capacity(changes.statement_count());

    // 1. UPDATEs (skipping rows that are also marked deleted).
    for (&raw_row_idx, cols) in &changes.updated_cells {
        if changes.deleted_rows.contains(&raw_row_idx) || cols.is_empty() {
            continue;
        }
        let orig_row = buffer
            .raw_row(raw_row_idx)
            .ok_or_else(|| format!("Original row #{raw_row_idx} is no longer in buffer"))?;

        let mut assignments = Vec::with_capacity(cols.len());
        for (&col_idx, staged) in cols {
            let col = ctx
                .columns
                .get(col_idx)
                .and_then(Option::as_ref)
                .ok_or_else(|| format!("Column #{col_idx} is not editable"))?;
            let orig_val = orig_row.get(col_idx);
            let lit = staged_value_to_sql_literal(staged, col, orig_val, engine)?;
            assignments.push(format!("{} = {lit}", engine.quote_identifier(&col.name)));
        }

        let where_clause = build_pk_where(ctx, orig_row)?;
        statements.push(format!(
            "UPDATE {table} SET {} WHERE {where_clause};",
            assignments.join(", ")
        ));
    }

    // 2. INSERTs.
    for row_map in &changes.inserted_rows {
        if row_map.is_empty() {
            let sql = match engine {
                DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb => {
                    format!("INSERT INTO {table} () VALUES ();")
                }
                DatabaseEngine::Oracle => {
                    return Err(
                        "Oracle does not support empty INSERT statements; set at least one column value."
                            .to_string(),
                    );
                }
                _ => format!("INSERT INTO {table} DEFAULT VALUES;"),
            };
            statements.push(sql);
            continue;
        }

        let mut col_names = Vec::with_capacity(row_map.len());
        let mut values = Vec::with_capacity(row_map.len());
        for (&col_idx, staged) in row_map {
            let col = ctx
                .columns
                .get(col_idx)
                .and_then(Option::as_ref)
                .ok_or_else(|| format!("Column #{col_idx} is not editable"))?;
            let lit = staged_value_to_sql_literal(staged, col, None, engine)?;
            col_names.push(engine.quote_identifier(&col.name));
            values.push(lit);
        }
        statements.push(format!(
            "INSERT INTO {table} ({}) VALUES ({});",
            col_names.join(", "),
            values.join(", ")
        ));
    }

    // 3. DELETEs.
    for &raw_row_idx in &changes.deleted_rows {
        let orig_row = buffer
            .raw_row(raw_row_idx)
            .ok_or_else(|| format!("Original row #{raw_row_idx} is no longer in buffer"))?;
        let where_clause = build_pk_where(ctx, orig_row)?;
        statements.push(format!("DELETE FROM {table} WHERE {where_clause};"));
    }

    Ok(statements)
}

fn build_pk_where(ctx: &EditableTableContext, orig_row: &[DbValue]) -> Result<String, String> {
    let mut predicates = Vec::with_capacity(ctx.pk_column_indices.len());
    for &pk_idx in &ctx.pk_column_indices {
        let col = ctx
            .columns
            .get(pk_idx)
            .and_then(Option::as_ref)
            .ok_or_else(|| format!("Primary-key column #{pk_idx} metadata missing"))?;
        let val = orig_row.get(pk_idx).unwrap_or(&DbValue::Null);
        let qcol = ctx.engine.quote_identifier(&col.name);
        if val.is_null() {
            predicates.push(format!("{qcol} IS NULL"));
        } else {
            let lit = db_value_to_sql_literal(val, ctx.engine);
            predicates.push(format!("{qcol} = {lit}"));
        }
    }
    Ok(predicates.join(" AND "))
}

fn staged_value_to_sql_literal(
    value: &StagedValue,
    col: &EditableColumn,
    orig_val: Option<&DbValue>,
    engine: DatabaseEngine,
) -> Result<String, String> {
    let StagedValue::Text(raw) = value else {
        return Ok("NULL".to_string());
    };

    let base_type = col
        .data_type
        .split('(')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let trimmed = raw.trim();

    let is_bool = matches!(base_type.as_str(), "bool" | "boolean" | "bit")
        || matches!(orig_val, Some(DbValue::Bool(_)));
    if is_bool {
        let lower = trimmed.to_ascii_lowercase();
        let parsed = match lower.as_str() {
            "true" | "1" | "t" | "yes" => true,
            "false" | "0" | "f" | "no" => false,
            _ => {
                return Err(format!(
                    "Invalid boolean value '{raw}' for column '{}' ({})",
                    col.name, col.data_type
                ));
            }
        };
        return Ok(db_value_to_sql_literal(&DbValue::Bool(parsed), engine));
    }

    let is_int = matches!(
        base_type.as_str(),
        "int"
            | "int2"
            | "int4"
            | "int8"
            | "integer"
            | "bigint"
            | "smallint"
            | "tinyint"
            | "mediumint"
            | "serial"
            | "bigserial"
    );
    if is_int {
        if trimmed.parse::<i128>().is_err() {
            return Err(format!(
                "Invalid integer value '{raw}' for column '{}' ({})",
                col.name, col.data_type
            ));
        }
        return Ok(trimmed.to_string());
    }

    let is_decimal_or_float = matches!(
        base_type.as_str(),
        "float" | "float4" | "float8" | "double" | "real" | "numeric" | "decimal" | "money"
    );
    if is_decimal_or_float {
        if !is_valid_sql_number(trimmed) || !trimmed.parse::<f64>().is_ok_and(f64::is_finite) {
            return Err(format!(
                "Invalid numeric value '{raw}' for column '{}' ({})",
                col.name, col.data_type
            ));
        }
        return Ok(trimmed.to_string());
    }

    let is_binary = matches!(
        base_type.as_str(),
        "bytea" | "blob" | "binary" | "varbinary"
    );
    if is_binary && let Some(bytes) = decode_prefixed_hex(trimmed) {
        return Ok(db_value_to_sql_literal(&DbValue::Bytes(bytes), engine));
    }

    Ok(quote_sql_string(raw, engine))
}

fn is_valid_sql_number(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    if matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let mut digits = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        digits += 1;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            digits += 1;
            i += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let mut exp_digits = 0usize;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            exp_digits += 1;
            i += 1;
        }
        if exp_digits == 0 {
            return false;
        }
    }
    i == bytes.len()
}

fn decode_prefixed_hex(s: &str) -> Option<Vec<u8>> {
    let hex_part = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .or_else(|| s.strip_prefix("\\x"))
        .or_else(|| s.strip_prefix("\\X"))?;
    let clean: Vec<u8> = hex_part
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if !clean.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for pair in clean.as_chunks::<2>().0 {
        let hi = (pair[0] as char).to_digit(16)? as u8;
        let lo = (pair[1] as char).to_digit(16)? as u8;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::{ColumnInfo, QueryEvent};

    fn sample_buffer(cols: Vec<(&str, &str)>, rows: Vec<Vec<DbValue>>) -> ResultBuffer {
        let mut buf = ResultBuffer::new(100, 50);
        buf.consume_event(QueryEvent::Columns(
            cols.into_iter()
                .enumerate()
                .map(|(ordinal, (name, ty))| ColumnMeta {
                    name: name.to_string(),
                    native_type: ty.to_string(),
                    nullable: Some(true),
                    ordinal,
                })
                .collect(),
        ));
        buf.consume_event(QueryEvent::RowsBatch(rows));
        buf.consume_event(QueryEvent::Complete {
            rows_affected: None,
            total_rows_streamed: 0,
            duration_ms: 1,
        });
        buf
    }

    fn sample_details() -> TableDetails {
        TableDetails {
            columns: vec![
                ColumnInfo {
                    name: "id".into(),
                    data_type: "integer".into(),
                    nullable: false,
                    default_value: None,
                    is_primary_key: true,
                    ordinal_position: 1,
                    comment: None,
                },
                ColumnInfo {
                    name: "name".into(),
                    data_type: "text".into(),
                    nullable: true,
                    default_value: None,
                    is_primary_key: false,
                    ordinal_position: 2,
                    comment: None,
                },
                ColumnInfo {
                    name: "active".into(),
                    data_type: "boolean".into(),
                    nullable: false,
                    default_value: Some("true".into()),
                    is_primary_key: false,
                    ordinal_position: 3,
                    comment: None,
                },
                ColumnInfo {
                    name: "balance".into(),
                    data_type: "numeric(12,2)".into(),
                    nullable: true,
                    default_value: None,
                    is_primary_key: false,
                    ordinal_position: 4,
                    comment: None,
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn generates_update_insert_delete_and_respects_edit_precedence() {
        let buf = sample_buffer(
            vec![
                ("id", "int4"),
                ("name", "text"),
                ("active", "bool"),
                ("balance", "numeric"),
            ],
            vec![
                vec![
                    DbValue::Int64(1),
                    DbValue::Text("Alice".into()),
                    DbValue::Bool(true),
                    DbValue::Text("10.50".into()),
                ],
                vec![
                    DbValue::Int64(2),
                    DbValue::Text("Bob".into()),
                    DbValue::Bool(false),
                    DbValue::Null,
                ],
            ],
        );
        let ctx = EditableTableContext::from_table_details(
            DatabaseEngine::Postgres,
            Some("public".into()),
            "users".into(),
            &buf.columns,
            &sample_details(),
        )
        .unwrap();

        let mut changes = RowChangeSet::default();
        // Edit row 0 cell back to original should clear the edit.
        changes.stage_cell_edit(
            0,
            1,
            StagedValue::Text("Alice".into()),
            &DbValue::Text("Alice".into()),
        );
        assert!(changes.is_empty());

        // Real edit on row 0, edit + delete on row 1 (delete wins).
        changes.stage_cell_edit(
            0,
            1,
            StagedValue::Text("Alice O'Neil".into()),
            &DbValue::Text("Alice".into()),
        );
        changes.stage_cell_edit(0, 2, StagedValue::Text("no".into()), &DbValue::Bool(true));
        changes.stage_cell_edit(
            0,
            3,
            StagedValue::Text("12345678901234567890.25".into()),
            &DbValue::Text("10.50".into()),
        );
        changes.stage_cell_edit(
            1,
            1,
            StagedValue::Text("Robert".into()),
            &DbValue::Text("Bob".into()),
        );
        changes.toggle_delete_row(1);

        let ins = changes.add_inserted_row();
        changes.set_inserted_cell(ins, 1, StagedValue::Text("Charlie".into()));
        changes.set_inserted_cell(ins, 3, StagedValue::Null);
        let empty_ins = changes.add_inserted_row();
        assert_eq!(empty_ins, 1);

        assert_eq!(changes.updated_row_count(), 1);
        assert_eq!(changes.statement_count(), 4);
        assert_eq!(changes.summary(), "1 update, 2 inserts, 1 delete");

        let sqls = generate_staged_sql(&ctx, &buf, &changes).unwrap();
        assert_eq!(sqls.len(), 4);
        assert_eq!(
            sqls[0],
            "UPDATE \"public\".\"users\" SET \"name\" = 'Alice O''Neil', \"active\" = FALSE, \"balance\" = 12345678901234567890.25 WHERE \"id\" = 1;"
        );
        assert_eq!(
            sqls[1],
            "INSERT INTO \"public\".\"users\" (\"name\", \"balance\") VALUES ('Charlie', NULL);"
        );
        assert_eq!(
            sqls[2],
            "INSERT INTO \"public\".\"users\" () VALUES ();"
                .replace("() VALUES ()", "DEFAULT VALUES")
        );
        assert_eq!(
            sqls[3],
            "DELETE FROM \"public\".\"users\" WHERE \"id\" = 2;"
        );
    }

    #[test]
    fn supports_composite_primary_key_and_missing_pk_rejection() {
        let details = TableDetails {
            columns: vec![
                ColumnInfo {
                    name: "tenant_id".into(),
                    data_type: "integer".into(),
                    nullable: false,
                    default_value: None,
                    is_primary_key: true,
                    ordinal_position: 1,
                    comment: None,
                },
                ColumnInfo {
                    name: "user_id".into(),
                    data_type: "integer".into(),
                    nullable: false,
                    default_value: None,
                    is_primary_key: true,
                    ordinal_position: 2,
                    comment: None,
                },
                ColumnInfo {
                    name: "role".into(),
                    data_type: "text".into(),
                    nullable: false,
                    default_value: None,
                    is_primary_key: false,
                    ordinal_position: 3,
                    comment: None,
                },
            ],
            ..Default::default()
        };

        // Missing one PK column -> not editable
        let incomplete = sample_buffer(vec![("tenant_id", "int"), ("role", "text")], vec![]);
        assert!(
            EditableTableContext::from_table_details(
                DatabaseEngine::Sqlite,
                Some("main".into()),
                "members".into(),
                &incomplete.columns,
                &details,
            )
            .is_none()
        );

        let full = sample_buffer(
            vec![("tenant_id", "int"), ("user_id", "int"), ("role", "text")],
            vec![vec![
                DbValue::Int64(10),
                DbValue::Int64(20),
                DbValue::Text("viewer".into()),
            ]],
        );
        let ctx = EditableTableContext::from_table_details(
            DatabaseEngine::Sqlite,
            Some("main".into()),
            "members".into(),
            &full.columns,
            &details,
        )
        .unwrap();
        let mut changes = RowChangeSet::default();
        changes.stage_cell_edit(
            0,
            2,
            StagedValue::Text("admin".into()),
            &DbValue::Text("viewer".into()),
        );
        let sqls = generate_staged_sql(&ctx, &full, &changes).unwrap();
        assert_eq!(
            sqls[0],
            "UPDATE \"main\".\"members\" SET \"role\" = 'admin' WHERE \"tenant_id\" = 10 AND \"user_id\" = 20;"
        );
    }

    #[test]
    fn validates_typed_literals_and_mysql_mssql_dialects() {
        let buf = sample_buffer(
            vec![
                ("id", "int"),
                ("name", "text"),
                ("active", "bool"),
                ("balance", "numeric"),
            ],
            vec![vec![
                DbValue::Int64(1),
                DbValue::Text("a".into()),
                DbValue::Bool(true),
                DbValue::Text("1.0".into()),
            ]],
        );
        let pg_ctx = EditableTableContext::from_table_details(
            DatabaseEngine::Postgres,
            None,
            "items".into(),
            &buf.columns,
            &sample_details(),
        )
        .unwrap();

        let mut bad_int = RowChangeSet::default();
        bad_int.stage_cell_edit(0, 0, StagedValue::Text("abc".into()), &DbValue::Int64(1));
        assert!(generate_staged_sql(&pg_ctx, &buf, &bad_int).is_err());

        let mut bad_bool = RowChangeSet::default();
        bad_bool.stage_cell_edit(
            0,
            2,
            StagedValue::Text("maybe".into()),
            &DbValue::Bool(true),
        );
        assert!(generate_staged_sql(&pg_ctx, &buf, &bad_bool).is_err());

        let mut bad_dec = RowChangeSet::default();
        bad_dec.stage_cell_edit(
            0,
            3,
            StagedValue::Text("NaN".into()),
            &DbValue::Text("1.0".into()),
        );
        assert!(generate_staged_sql(&pg_ctx, &buf, &bad_dec).is_err());

        // MySQL backslash escaping and empty insert syntax
        let my_ctx = EditableTableContext::from_table_details(
            DatabaseEngine::MySql,
            Some("shop".into()),
            "items".into(),
            &buf.columns,
            &sample_details(),
        )
        .unwrap();
        let mut my_changes = RowChangeSet::default();
        my_changes.stage_cell_edit(
            0,
            1,
            StagedValue::Text("a\\b'c".into()),
            &DbValue::Text("a".into()),
        );
        my_changes.add_inserted_row();
        let my_sql = generate_staged_sql(&my_ctx, &buf, &my_changes).unwrap();
        assert_eq!(
            my_sql[0],
            "UPDATE `shop`.`items` SET `name` = 'a\\\\b''c' WHERE `id` = 1;"
        );
        assert_eq!(my_sql[1], "INSERT INTO `shop`.`items` () VALUES ();");

        // MSSQL bracket quoting and bit booleans
        let ms_ctx = EditableTableContext::from_table_details(
            DatabaseEngine::Mssql,
            Some("dbo".into()),
            "items".into(),
            &buf.columns,
            &sample_details(),
        )
        .unwrap();
        let mut ms_changes = RowChangeSet::default();
        ms_changes.stage_cell_edit(
            0,
            2,
            StagedValue::Text("false".into()),
            &DbValue::Bool(true),
        );
        let ms_sql = generate_staged_sql(&ms_ctx, &buf, &ms_changes).unwrap();
        assert_eq!(
            ms_sql[0],
            "UPDATE [dbo].[items] SET [active] = 0 WHERE [id] = 1;"
        );
    }
}
