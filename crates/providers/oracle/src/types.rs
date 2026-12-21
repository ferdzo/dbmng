//! Oracle `Row` / `Metadata` decoding into `dbmng_database::DbValue`.

use dbmng_database::{ColumnMeta, DbValue};
use oracledb::{Metadata, Row};
use rust_decimal::Decimal;

/// Convert Oracle cursor column metadata into `ColumnMeta`.
pub fn metadata_to_columns(meta: &[Metadata]) -> Vec<ColumnMeta> {
    meta.iter()
        .enumerate()
        .map(|(ordinal, m)| ColumnMeta {
            ordinal,
            name: m.name().to_string(),
            native_type: m.db_type().name().to_string(),
            nullable: Some(m.nullable()),
        })
        .collect()
}

/// Decode a single Oracle row into `Vec<DbValue>` aligned with `meta`.
pub fn decode_row(row: &Row, meta: &[Metadata]) -> Vec<DbValue> {
    let mut values = Vec::with_capacity(meta.len());
    for (idx, col) in meta.iter().enumerate() {
        values.push(decode_cell(row, idx, col));
    }
    values
}

fn decode_cell(row: &Row, idx: usize, meta: &Metadata) -> DbValue {
    let db_type = meta.db_type();
    let type_name = db_type.name();

    if db_type.is_binary_type() {
        return match row.get::<Option<Vec<u8>>>(idx) {
            Ok(Some(bytes)) => DbValue::Bytes(bytes),
            Ok(None) => DbValue::Null,
            Err(_) => fallback_string(row, idx),
        };
    }

    match type_name {
        "BOOLEAN" => match row.get::<Option<bool>>(idx) {
            Ok(Some(b)) => DbValue::Bool(b),
            Ok(None) => DbValue::Null,
            Err(_) => fallback_string(row, idx),
        },
        "BINARY_INTEGER" => match row.get::<Option<i64>>(idx) {
            Ok(Some(n)) => DbValue::Int64(n),
            Ok(None) => DbValue::Null,
            Err(_) => fallback_string(row, idx),
        },
        "BINARY_FLOAT" => match row.get::<Option<f32>>(idx) {
            Ok(Some(f)) => DbValue::Float32(f),
            Ok(None) => DbValue::Null,
            Err(_) => fallback_string(row, idx),
        },
        "BINARY_DOUBLE" => match row.get::<Option<f64>>(idx) {
            Ok(Some(f)) => DbValue::Float64(f),
            Ok(None) => DbValue::Null,
            Err(_) => fallback_string(row, idx),
        },
        "NUMBER" => match row.get::<Option<String>>(idx) {
            Ok(Some(s)) => {
                if let Ok(i) = s.parse::<i64>() {
                    DbValue::Int64(i)
                } else if let Ok(d) = s.parse::<Decimal>() {
                    DbValue::Decimal(d)
                } else if let Ok(f) = s.parse::<f64>() {
                    DbValue::Float64(f)
                } else {
                    DbValue::Text(s)
                }
            }
            Ok(None) => DbValue::Null,
            Err(_) => fallback_string(row, idx),
        },
        "JSON" => match row.get::<Option<String>>(idx) {
            Ok(Some(s)) => match serde_json::from_str::<serde_json::Value>(&s) {
                Ok(v) => DbValue::Json(v),
                Err(_) => DbValue::Text(s),
            },
            Ok(None) => DbValue::Null,
            Err(_) => fallback_string(row, idx),
        },
        _ => fallback_string(row, idx),
    }
}

fn fallback_string(row: &Row, idx: usize) -> DbValue {
    match row.get::<Option<String>>(idx) {
        Ok(Some(s)) => DbValue::Text(s),
        Ok(None) => DbValue::Null,
        Err(e) => DbValue::Text(format!("<decode error: {e}>")),
    }
}
