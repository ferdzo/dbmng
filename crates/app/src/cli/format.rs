use std::io::{self, BufWriter, Write};

use dbmng_database::{ColumnMeta, DbValue};
pub use dbmng_result_engine::db_value_to_json;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Table,
    Csv,
    Json,
    Jsonl,
}

impl OutputFormat {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "table" => Ok(Self::Table),
            "csv" => Ok(Self::Csv),
            "json" => Ok(Self::Json),
            "jsonl" | "ndjson" => Ok(Self::Jsonl),
            other => Err(format!(
                "Unknown format '{other}'. Expected one of: table, csv, json, jsonl"
            )),
        }
    }
}

pub fn format_cli_value(val: &DbValue) -> String {
    if val.is_null() {
        "NULL".to_string()
    } else {
        val.to_display_string()
    }
}

pub fn format_csv_header(name: &str) -> String {
    dbmng_result_engine::neutralize_csv_formula(name.to_string())
}

pub fn format_csv_value(val: &DbValue) -> String {
    dbmng_result_engine::db_value_to_csv_cell(val)
}

pub fn row_to_json(columns: &[ColumnMeta], row: &[DbValue]) -> Value {
    let mut map = Map::with_capacity(columns.len());
    for (idx, col) in columns.iter().enumerate() {
        let val = row.get(idx).map(db_value_to_json).unwrap_or(Value::Null);
        map.insert(col.name.clone(), val);
    }
    Value::Object(map)
}

pub fn print_table(headers: &[String], rows: &[Vec<String>]) {
    if headers.is_empty() {
        return;
    }
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(cell.chars().count().min(80));
            }
        }
    }

    let mut out = BufWriter::new(io::stdout().lock());
    let write_row = |out: &mut BufWriter<io::StdoutLock<'_>>, cells: &[String]| -> io::Result<()> {
        for (i, c) in cells.iter().enumerate() {
            if i > 0 {
                out.write_all(b" | ")?;
            }
            let w = widths.get(i).copied().unwrap_or(0);
            let char_len = c.chars().count();
            if char_len > 80 {
                for ch in c.chars().take(79) {
                    write!(out, "{ch}")?;
                }
                out.write_all("…".as_bytes())?;
            } else {
                out.write_all(c.as_bytes())?;
                for _ in char_len..w {
                    out.write_all(b" ")?;
                }
            }
        }
        out.write_all(b"\n")
    };

    let _ = write_row(&mut out, headers);
    for (i, &w) in widths.iter().enumerate() {
        if i > 0 {
            let _ = out.write_all(b"-+-");
        }
        for _ in 0..w {
            let _ = out.write_all(b"-");
        }
    }
    let _ = out.write_all(b"\n");
    for row in rows {
        if write_row(&mut out, row).is_err() {
            break;
        }
    }
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::ColumnMeta;

    #[test]
    fn output_format_parse_accepts_known_names_and_rejects_unknown() {
        assert_eq!(OutputFormat::parse("table"), Ok(OutputFormat::Table));
        assert_eq!(OutputFormat::parse("CSV"), Ok(OutputFormat::Csv));
        assert_eq!(OutputFormat::parse("  json "), Ok(OutputFormat::Json));
        assert_eq!(OutputFormat::parse("jsonl"), Ok(OutputFormat::Jsonl));
        assert_eq!(OutputFormat::parse("ndjson"), Ok(OutputFormat::Jsonl));
        assert!(OutputFormat::parse("yaml").is_err());
    }

    #[test]
    fn cli_and_csv_value_formatters_handle_null_and_formulas() {
        assert_eq!(format_cli_value(&DbValue::Null), "NULL");
        assert_eq!(format_cli_value(&DbValue::Int64(42)), "42");
        assert_eq!(format_cli_value(&DbValue::Text("hello".into())), "hello");

        assert_eq!(format_csv_header("=SUM(A1)"), "'=SUM(A1)");
        assert_eq!(format_csv_header("name"), "name");
        assert_eq!(
            format_csv_value(&DbValue::Text("+cmd|' /C calc'!A0".into())),
            "'+cmd|' /C calc'!A0"
        );
        assert_eq!(format_csv_value(&DbValue::Null), "");
    }

    #[test]
    fn row_to_json_maps_columns_and_pads_missing_cells_with_null() {
        let cols = vec![
            ColumnMeta {
                name: "id".into(),
                native_type: "INTEGER".into(),
                nullable: Some(false),
                ordinal: 0,
            },
            ColumnMeta {
                name: "name".into(),
                native_type: "TEXT".into(),
                nullable: Some(true),
                ordinal: 1,
            },
        ];
        let row = vec![DbValue::Int64(7)];
        let json = row_to_json(&cols, &row);
        assert_eq!(json, serde_json::json!({ "id": 7, "name": null }));
    }
}
