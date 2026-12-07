use std::io::{self, BufWriter, Write};

use dbmng_database::{ColumnMeta, DbValue};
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

pub fn format_csv_value(val: &DbValue) -> String {
    if val.is_null() {
        String::new()
    } else {
        val.to_display_string()
    }
}

pub fn db_value_to_json(val: &DbValue) -> Value {
    match val {
        DbValue::Null => Value::Null,
        DbValue::Bool(b) => Value::Bool(*b),
        DbValue::Int16(i) => Value::from(*i),
        DbValue::Int32(i) => Value::from(*i),
        DbValue::Int64(i) => Value::from(*i),
        DbValue::UInt64(u) => Value::from(*u),
        DbValue::Float32(f) => serde_json::Number::from_f64(*f as f64)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(f.to_string())),
        DbValue::Float64(f) => serde_json::Number::from_f64(*f)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(f.to_string())),
        DbValue::Json(v) => v.clone(),
        DbValue::Array(items) => Value::Array(items.iter().map(db_value_to_json).collect()),
        other => Value::String(other.to_display_string()),
    }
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
