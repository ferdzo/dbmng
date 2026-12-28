use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use dbmng_database::{DatabaseEngine, DbValue};

use crate::{ResultBuffer, ResultEngineError};

/// Supported full-result export formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Json,
    Jsonl,
    SqlInsert,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Json => "json",
            Self::Jsonl => "jsonl",
            Self::SqlInsert => "sql",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Csv => "CSV",
            Self::Json => "JSON",
            Self::Jsonl => "JSONL",
            Self::SqlInsert => "SQL INSERT",
        }
    }
}

/// Convert a `DbValue` to a lossless `serde_json::Value`:
/// - `DbValue::Array` serializes as a real JSON array.
/// - `DbValue::Bytes` encodes all bytes as full `0x...` hex (never truncated).
pub fn db_value_to_json(val: &DbValue) -> serde_json::Value {
    match val {
        DbValue::Null => serde_json::Value::Null,
        DbValue::Bool(b) => serde_json::Value::Bool(*b),
        DbValue::Int16(n) => serde_json::Value::from(*n),
        DbValue::Int32(n) => serde_json::Value::from(*n),
        DbValue::Int64(n) => serde_json::Value::from(*n),
        DbValue::UInt64(n) => serde_json::Value::from(*n),
        DbValue::Float32(f) => serde_json::Number::from_f64(*f as f64)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(f.to_string())),
        DbValue::Float64(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(f.to_string())),
        DbValue::Json(v) => v.clone(),
        DbValue::Array(items) => {
            serde_json::Value::Array(items.iter().map(db_value_to_json).collect())
        }
        DbValue::Bytes(bytes) => serde_json::Value::String(format!("0x{}", encode_hex(bytes))),
        other => serde_json::Value::String(other.to_display_string()),
    }
}

/// Format a single `DbValue` for CSV output (empty string for NULL, full hex for Bytes,
/// JSON for arrays). Neutralizes spreadsheet formula injection for string values without
/// altering genuine numeric types.
pub fn db_value_to_csv_cell(val: &DbValue) -> String {
    match val {
        DbValue::Null => String::new(),
        DbValue::Bytes(bytes) => format!("0x{}", encode_hex(bytes)),
        DbValue::Array(_) => serde_json::to_string(&db_value_to_json(val)).unwrap_or_default(),
        DbValue::Text(_) | DbValue::Enum { .. } | DbValue::Custom { .. } => {
            neutralize_csv_formula(val.to_display_string())
        }
        other => other.to_display_string(),
    }
}

pub fn neutralize_csv_formula(cell: String) -> String {
    if cell.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{cell}")
    } else {
        cell
    }
}

/// Escape a single CSV cell per RFC-4180 (quoting when containing `,`, `"`, `\n`, or `\r`).
pub fn escape_csv_cell(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Format a single `DbValue` as a dialect-aware SQL literal.
pub fn db_value_to_sql_literal(val: &DbValue, engine: DatabaseEngine) -> String {
    match val {
        DbValue::Null => "NULL".to_string(),
        DbValue::Bool(b) => match engine {
            DatabaseEngine::Mssql => {
                if *b {
                    "1".to_string()
                } else {
                    "0".to_string()
                }
            }
            _ => {
                if *b {
                    "TRUE".to_string()
                } else {
                    "FALSE".to_string()
                }
            }
        },
        DbValue::Int16(n) => n.to_string(),
        DbValue::Int32(n) => n.to_string(),
        DbValue::Int64(n) => n.to_string(),
        DbValue::UInt64(n) => n.to_string(),
        DbValue::Float32(f) => {
            if f.is_finite() {
                f.to_string()
            } else {
                "NULL".to_string()
            }
        }
        DbValue::Float64(f) => {
            if f.is_finite() {
                f.to_string()
            } else {
                "NULL".to_string()
            }
        }
        DbValue::Decimal(d) => d.to_string(),
        DbValue::Bytes(bytes) => {
            let hex = encode_hex(bytes);
            match engine {
                DatabaseEngine::Postgres | DatabaseEngine::CockroachDb => format!("E'\\\\x{hex}'"),
                DatabaseEngine::Mssql => format!("0x{hex}"),
                DatabaseEngine::ClickHouse => format!("unhex('{hex}')"),
                _ => format!("X'{hex}'"),
            }
        }
        DbValue::Json(v) => quote_sql_string(&v.to_string(), engine),
        DbValue::Array(_) => {
            let s = serde_json::to_string(&db_value_to_json(val)).unwrap_or_default();
            quote_sql_string(&s, engine)
        }
        other => quote_sql_string(&other.to_display_string(), engine),
    }
}

pub(crate) fn quote_sql_string(s: &str, engine: DatabaseEngine) -> String {
    let escaped = if matches!(
        engine,
        DatabaseEngine::MySql
            | DatabaseEngine::MariaDb
            | DatabaseEngine::TiDb
            | DatabaseEngine::ClickHouse
    ) {
        s.replace('\\', "\\\\").replace('\'', "''")
    } else {
        s.replace('\'', "''")
    };
    format!("'{escaped}'")
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

impl ResultBuffer {
    fn row_to_json_object(&self, row: &[DbValue]) -> serde_json::Value {
        let mut obj = serde_json::Map::with_capacity(self.columns.len());
        for (idx, col) in self.columns.iter().enumerate() {
            let val = row.get(idx).unwrap_or(&DbValue::Null);
            obj.insert(col.name.clone(), db_value_to_json(val));
        }
        serde_json::Value::Object(obj)
    }

    /// Format a single visible row as RFC-4180 CSV.
    pub fn format_row_csv(&self, visible_idx: usize) -> Option<String> {
        let row = self.visible_row(visible_idx)?;
        let cells: Vec<String> = row
            .iter()
            .map(|v| escape_csv_cell(&db_value_to_csv_cell(v)))
            .collect();
        Some(cells.join(","))
    }

    /// Format a single visible row as a dialect-aware `INSERT INTO <table> (...) VALUES (...);` statement.
    pub fn format_row_sql_insert(
        &self,
        visible_idx: usize,
        table_name: &str,
        engine: DatabaseEngine,
    ) -> Option<String> {
        let row = self.visible_row(visible_idx)?;
        if self.columns.is_empty() {
            return None;
        }
        let table_ident = if table_name.trim().is_empty() {
            engine.quote_identifier("table_name")
        } else {
            table_name
                .split('.')
                .map(|part| engine.quote_identifier(part.trim()))
                .collect::<Vec<_>>()
                .join(".")
        };
        let cols: String = self
            .columns
            .iter()
            .map(|c| engine.quote_identifier(&c.name))
            .collect::<Vec<_>>()
            .join(", ");
        let vals: String = (0..self.columns.len())
            .map(|i| {
                let val = row.get(i).unwrap_or(&DbValue::Null);
                db_value_to_sql_literal(val, engine)
            })
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "INSERT INTO {table_ident} ({cols}) VALUES ({vals});"
        ))
    }

    /// Export all currently visible (filtered & sorted) rows to a CSV writer.
    pub fn export_csv<W: Write>(&self, writer: W) -> Result<(), ResultEngineError> {
        let mut wtr = csv::Writer::from_writer(writer);
        let headers: Vec<String> = self
            .columns
            .iter()
            .map(|c| neutralize_csv_formula(c.name.clone()))
            .collect();
        wtr.write_record(&headers)?;

        for &raw_idx in &self.visible_indices {
            if let Some(row) = self.rows.get(raw_idx) {
                let record: Vec<String> = row.iter().map(db_value_to_csv_cell).collect();
                wtr.write_record(&record)?;
            }
        }
        wtr.flush()?;
        Ok(())
    }

    /// Export all currently visible rows as a pretty-printed JSON array of objects.
    pub fn export_json<W: Write>(&self, mut writer: W) -> Result<(), ResultEngineError> {
        let objects: Vec<serde_json::Value> = self
            .visible_indices
            .iter()
            .filter_map(|&idx| self.rows.get(idx))
            .map(|row| self.row_to_json_object(row))
            .collect();
        serde_json::to_writer_pretty(&mut writer, &objects)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        writer.write_all(b"\n")?;
        writer.flush()?;
        Ok(())
    }

    /// Export all currently visible rows as newline-delimited JSON (JSONL / NDJSON).
    pub fn export_jsonl<W: Write>(&self, mut writer: W) -> Result<(), ResultEngineError> {
        for &raw_idx in &self.visible_indices {
            if let Some(row) = self.rows.get(raw_idx) {
                let obj = self.row_to_json_object(row);
                serde_json::to_writer(&mut writer, &obj)
                    .map_err(|e| std::io::Error::other(e.to_string()))?;
                writer.write_all(b"\n")?;
            }
        }
        writer.flush()?;
        Ok(())
    }

    /// Export all currently visible rows as dialect-aware `INSERT INTO` statements.
    pub fn export_sql_inserts<W: Write>(
        &self,
        mut writer: W,
        table_name: &str,
        engine: DatabaseEngine,
    ) -> Result<(), ResultEngineError> {
        if self.columns.is_empty() {
            return Ok(());
        }
        let table_ident = if table_name.trim().is_empty() {
            engine.quote_identifier("exported_rows")
        } else {
            table_name
                .split('.')
                .map(|part| engine.quote_identifier(part.trim()))
                .collect::<Vec<_>>()
                .join(".")
        };
        let col_list: String = self
            .columns
            .iter()
            .map(|c| engine.quote_identifier(&c.name))
            .collect::<Vec<_>>()
            .join(", ");

        for &raw_idx in &self.visible_indices {
            if let Some(row) = self.rows.get(raw_idx) {
                let vals: Vec<String> = (0..self.columns.len())
                    .map(|i| {
                        let val = row.get(i).unwrap_or(&DbValue::Null);
                        db_value_to_sql_literal(val, engine)
                    })
                    .collect();
                writeln!(
                    writer,
                    "INSERT INTO {table_ident} ({col_list}) VALUES ({});",
                    vals.join(", ")
                )?;
            }
        }
        writer.flush()?;
        Ok(())
    }

    pub fn export_csv_to_file(&self, path: &Path) -> Result<(), ResultEngineError> {
        self.export_to_file(
            path,
            ExportFormat::Csv,
            "exported_rows",
            DatabaseEngine::Postgres,
        )
    }

    pub fn export_to_file(
        &self,
        path: &Path,
        format: ExportFormat,
        table_name: &str,
        engine: DatabaseEngine,
    ) -> Result<(), ResultEngineError> {
        let file = File::create(path)?;
        let writer = BufWriter::new(file);
        match format {
            ExportFormat::Csv => self.export_csv(writer),
            ExportFormat::Json => self.export_json(writer),
            ExportFormat::Jsonl => self.export_jsonl(writer),
            ExportFormat::SqlInsert => self.export_sql_inserts(writer, table_name, engine),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::{ColumnMeta, QueryEvent};

    fn sample_buffer() -> ResultBuffer {
        let mut buf = ResultBuffer::new(100, 50);
        buf.begin_execution();
        buf.consume_event(QueryEvent::Columns(vec![
            ColumnMeta {
                name: "id".into(),
                native_type: "int8".into(),
                nullable: Some(false),
                ordinal: 0,
            },
            ColumnMeta {
                name: "tags".into(),
                native_type: "text[]".into(),
                nullable: Some(true),
                ordinal: 1,
            },
            ColumnMeta {
                name: "payload".into(),
                native_type: "bytea".into(),
                nullable: Some(true),
                ordinal: 2,
            },
        ]));
        let long_bytes: Vec<u8> = (0u8..48u8).collect();
        buf.consume_event(QueryEvent::RowsBatch(vec![vec![
            DbValue::Int64(7),
            DbValue::Array(vec![DbValue::Text("a".into()), DbValue::Text("b".into())]),
            DbValue::Bytes(long_bytes),
        ]]));
        buf
    }

    #[test]
    fn json_and_jsonl_preserve_arrays_and_full_bytes() {
        let buf = sample_buffer();

        let mut json_out = Vec::new();
        buf.export_json(&mut json_out).unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&json_out).unwrap();
        assert_eq!(parsed[0]["id"], 7);
        assert_eq!(parsed[0]["tags"], serde_json::json!(["a", "b"]));
        let hex_str = parsed[0]["payload"].as_str().unwrap();
        assert_eq!(
            hex_str.len(),
            2 + 48 * 2,
            "must not truncate >32 byte blobs"
        );
        assert!(hex_str.starts_with("0x00010203"));

        let mut jsonl_out = Vec::new();
        buf.export_jsonl(&mut jsonl_out).unwrap();
        let lines: Vec<&str> = std::str::from_utf8(&jsonl_out).unwrap().lines().collect();
        assert_eq!(lines.len(), 1);
        let line_val: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(line_val["tags"], serde_json::json!(["a", "b"]));
    }

    #[test]
    fn csv_does_not_truncate_binary_blobs() {
        let buf = sample_buffer();
        let mut out = Vec::new();
        buf.export_csv(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            !text.contains("bytes"),
            "must export full hex, not truncated display string"
        );
        assert!(text.contains("0x00010203"));
    }

    #[test]
    fn sql_inserts_format_per_dialect() {
        let buf = sample_buffer();
        let mut pg_out = Vec::new();
        buf.export_sql_inserts(&mut pg_out, "public.items", DatabaseEngine::Postgres)
            .unwrap();
        let pg_sql = String::from_utf8(pg_out).unwrap();
        assert!(pg_sql.starts_with(
            "INSERT INTO \"public\".\"items\" (\"id\", \"tags\", \"payload\") VALUES (7, "
        ));
        assert!(pg_sql.contains("E'\\\\x00010203"));

        let mut my_out = Vec::new();
        buf.export_sql_inserts(&mut my_out, "items", DatabaseEngine::MySql)
            .unwrap();
        let my_sql = String::from_utf8(my_out).unwrap();
        assert!(my_sql.starts_with("INSERT INTO `items` (`id`, `tags`, `payload`) VALUES (7, "));
        assert!(my_sql.contains("X'00010203"));
    }

    #[test]
    fn row_csv_and_sql_helpers_share_canonical_formatting() {
        let buf = sample_buffer();
        let row_csv = buf.format_row_csv(0).unwrap();
        assert!(row_csv.starts_with("7,\"[\"\"a\"\",\"\"b\"\"]\",0x00010203"));

        let row_sql = buf
            .format_row_sql_insert(0, "public.items", DatabaseEngine::Postgres)
            .unwrap();
        assert!(row_sql.starts_with(
            "INSERT INTO \"public\".\"items\" (\"id\", \"tags\", \"payload\") VALUES (7, "
        ));
        assert!(row_sql.contains("E'\\\\x00010203"));

        assert_eq!(escape_csv_cell("plain"), "plain");
        assert_eq!(escape_csv_cell("a,b\"c"), "\"a,b\"\"c\"");
        assert_eq!(
            db_value_to_sql_literal(&DbValue::Bool(true), DatabaseEngine::Mssql),
            "1"
        );
        assert_eq!(
            db_value_to_sql_literal(&DbValue::Bool(true), DatabaseEngine::Postgres),
            "TRUE"
        );
    }

    #[test]
    fn escapes_backslashes_for_mysql_and_clickhouse() {
        let val = DbValue::Text("a\\b'c".into());
        assert_eq!(
            db_value_to_sql_literal(&val, DatabaseEngine::MySql),
            "'a\\\\b''c'"
        );
        assert_eq!(
            db_value_to_sql_literal(&val, DatabaseEngine::MariaDb),
            "'a\\\\b''c'"
        );
        assert_eq!(
            db_value_to_sql_literal(&val, DatabaseEngine::TiDb),
            "'a\\\\b''c'"
        );
        assert_eq!(
            db_value_to_sql_literal(&val, DatabaseEngine::ClickHouse),
            "'a\\\\b''c'"
        );
        // Standard SQL engines do not double backslashes in plain string literals
        assert_eq!(
            db_value_to_sql_literal(&val, DatabaseEngine::Postgres),
            "'a\\b''c'"
        );
    }

    #[test]
    fn export_sql_inserts_skips_empty_columns() {
        let buf = ResultBuffer::new(10, 10);
        let mut out = Vec::new();
        buf.export_sql_inserts(&mut out, "items", DatabaseEngine::Postgres)
            .unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn non_finite_floats_emit_sql_null() {
        for v in [
            DbValue::Float32(f32::NAN),
            DbValue::Float32(f32::INFINITY),
            DbValue::Float32(f32::NEG_INFINITY),
            DbValue::Float64(f64::NAN),
            DbValue::Float64(f64::INFINITY),
            DbValue::Float64(f64::NEG_INFINITY),
        ] {
            assert_eq!(
                db_value_to_sql_literal(&v, DatabaseEngine::Postgres),
                "NULL"
            );
        }
    }

    #[test]
    fn csv_neutralizes_formula_injection_on_text_not_numbers() {
        for prefix in ["=SUM(A1)", "+1+1", "-1+1", "@cmd", "\tx", "\rx"] {
            assert_eq!(
                db_value_to_csv_cell(&DbValue::Text(prefix.into())),
                format!("'{prefix}")
            );
        }
        assert_eq!(
            db_value_to_csv_cell(&DbValue::Text("hello".into())),
            "hello"
        );
        assert_eq!(db_value_to_csv_cell(&DbValue::Int64(-42)), "-42");
        assert_eq!(db_value_to_csv_cell(&DbValue::Float64(-3.5)), "-3.5");
    }

    #[test]
    fn export_csv_neutralizes_formula_injection_in_headers() {
        let mut buf = ResultBuffer::new(10, 10);
        buf.begin_execution();
        buf.consume_event(dbmng_database::QueryEvent::Columns(vec![
            dbmng_database::ColumnMeta {
                name: "=cmd|' /C calc'!A0".into(),
                native_type: "text".into(),
                nullable: Some(true),
                ordinal: 0,
            },
        ]));
        let mut out = Vec::new();
        buf.export_csv(&mut out).unwrap();
        let csv_str = String::from_utf8(out).unwrap();
        assert_eq!(csv_str, "'=cmd|' /C calc'!A0\n");
    }
}
