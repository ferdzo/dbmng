use std::io::{self, Write};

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

    let mut stdout = io::stdout().lock();
    let format_row = |cells: &[String]| -> String {
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let w = widths.get(i).copied().unwrap_or(0);
                let clipped = if c.chars().count() > 80 {
                    let s: String = c.chars().take(79).collect();
                    format!("{s}…")
                } else {
                    c.clone()
                };
                format!("{clipped:<w$}")
            })
            .collect::<Vec<_>>()
            .join(" | ")
    };

    let _ = writeln!(stdout, "{}", format_row(headers));
    let sep: String = widths
        .iter()
        .map(|w| "-".repeat(*w))
        .collect::<Vec<_>>()
        .join("-+-");
    let _ = writeln!(stdout, "{sep}");
    for row in rows {
        let _ = writeln!(stdout, "{}", format_row(row));
    }
}
