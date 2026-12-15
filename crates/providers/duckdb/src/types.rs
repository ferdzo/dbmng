//! DuckDB `ValueRef` / `Value` decoding into `dbmng_database::DbValue`.

use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use dbmng_database::DbValue;
use duckdb::core::LogicalTypeId;
use duckdb::types::{TimeUnit, Value, ValueRef};
use rust_decimal::Decimal;
use uuid::Uuid;

/// Days from 0001-01-01 (CE) to 1970-01-01 (Unix epoch).
const UNIX_EPOCH_CE_DAYS: i32 = 719_163;

/// Return a readable DuckDB SQL type name for a `LogicalTypeId`.
pub(crate) fn logical_type_name(id: LogicalTypeId) -> &'static str {
    match id {
        LogicalTypeId::Boolean => "BOOLEAN",
        LogicalTypeId::Tinyint => "TINYINT",
        LogicalTypeId::Smallint => "SMALLINT",
        LogicalTypeId::Integer => "INTEGER",
        LogicalTypeId::Bigint => "BIGINT",
        LogicalTypeId::UTinyint => "UTINYINT",
        LogicalTypeId::USmallint => "USMALLINT",
        LogicalTypeId::UInteger => "UINTEGER",
        LogicalTypeId::UBigint => "UBIGINT",
        LogicalTypeId::Float => "FLOAT",
        LogicalTypeId::Double => "DOUBLE",
        LogicalTypeId::Timestamp => "TIMESTAMP",
        LogicalTypeId::Date => "DATE",
        LogicalTypeId::Time => "TIME",
        LogicalTypeId::Interval => "INTERVAL",
        LogicalTypeId::Hugeint => "HUGEINT",
        LogicalTypeId::UHugeint => "UHUGEINT",
        LogicalTypeId::Varchar => "VARCHAR",
        LogicalTypeId::Blob => "BLOB",
        LogicalTypeId::Decimal => "DECIMAL",
        LogicalTypeId::TimestampS => "TIMESTAMP_S",
        LogicalTypeId::TimestampMs => "TIMESTAMP_MS",
        LogicalTypeId::TimestampNs => "TIMESTAMP_NS",
        LogicalTypeId::Enum => "ENUM",
        LogicalTypeId::List => "LIST",
        LogicalTypeId::Struct => "STRUCT",
        LogicalTypeId::Map => "MAP",
        LogicalTypeId::Array => "ARRAY",
        LogicalTypeId::Uuid => "UUID",
        LogicalTypeId::Union => "UNION",
        LogicalTypeId::TimestampTZ => "TIMESTAMPTZ",
        LogicalTypeId::Bit => "BIT",
        LogicalTypeId::SqlNull => "NULL",
        _ => "ANY",
    }
}

/// Decode a borrowed DuckDB `ValueRef` into `DbValue` using optional column logical type.
pub(crate) fn decode_value_ref(val: ValueRef<'_>, logical_type: LogicalTypeId) -> DbValue {
    match val {
        ValueRef::Null => DbValue::Null,
        ValueRef::Boolean(b) => DbValue::Bool(b),
        ValueRef::TinyInt(v) => DbValue::Int16(i16::from(v)),
        ValueRef::SmallInt(v) => DbValue::Int16(v),
        ValueRef::Int(v) => DbValue::Int32(v),
        ValueRef::BigInt(v) => DbValue::Int64(v),
        ValueRef::UTinyInt(v) => DbValue::Int16(i16::from(v)),
        ValueRef::USmallInt(v) => DbValue::Int32(i32::from(v)),
        ValueRef::UInt(v) => DbValue::Int64(i64::from(v)),
        ValueRef::UBigInt(v) => DbValue::UInt64(v),
        ValueRef::HugeInt(v) => decode_hugeint(v, Some(logical_type)),
        ValueRef::UHugeInt(v) => decode_uhugeint(v),
        ValueRef::Float(v) => DbValue::Float32(v),
        ValueRef::Double(v) => DbValue::Float64(v),
        ValueRef::Decimal(d) => decode_decimal(&d.to_string()),
        ValueRef::Timestamp(unit, v) => decode_timestamp(unit, v, logical_type == LogicalTypeId::TimestampTZ),
        ValueRef::Date32(days) => decode_date32(days),
        ValueRef::Time64(unit, v) => decode_time64(unit, v),
        ValueRef::Interval { months, days, nanos } => decode_interval(months, days, nanos),
        ValueRef::Text(bytes) => {
            let s = String::from_utf8_lossy(bytes).into_owned();
            decode_text(s, Some(logical_type))
        }
        ValueRef::Blob(bytes) => decode_blob(bytes, Some(logical_type)),
        ValueRef::Geometry(bytes) => DbValue::Bytes(bytes.to_vec()),
        other => decode_owned_value(other.to_owned(), Some(logical_type)),
    }
}

fn decode_owned_value(val: Value, logical_type: Option<LogicalTypeId>) -> DbValue {
    match val {
        Value::Null => DbValue::Null,
        Value::Boolean(b) => DbValue::Bool(b),
        Value::TinyInt(v) => DbValue::Int16(i16::from(v)),
        Value::SmallInt(v) => DbValue::Int16(v),
        Value::Int(v) => DbValue::Int32(v),
        Value::BigInt(v) => DbValue::Int64(v),
        Value::UTinyInt(v) => DbValue::Int16(i16::from(v)),
        Value::USmallInt(v) => DbValue::Int32(i32::from(v)),
        Value::UInt(v) => DbValue::Int64(i64::from(v)),
        Value::UBigInt(v) => DbValue::UInt64(v),
        Value::HugeInt(v) => decode_hugeint(v, logical_type),
        Value::UHugeInt(v) => decode_uhugeint(v),
        Value::Float(v) => DbValue::Float32(v),
        Value::Double(v) => DbValue::Float64(v),
        Value::Decimal(d) => decode_decimal(&d.to_string()),
        Value::Timestamp(unit, v) => {
            decode_timestamp(unit, v, logical_type == Some(LogicalTypeId::TimestampTZ))
        }
        Value::Date32(days) => decode_date32(days),
        Value::Time64(unit, v) => decode_time64(unit, v),
        Value::Interval { months, days, nanos } => decode_interval(months, days, nanos),
        Value::Text(s) => decode_text(s, logical_type),
        Value::Blob(bytes) => decode_blob(&bytes, logical_type),
        Value::Geometry(bytes) => DbValue::Bytes(bytes),
        Value::Enum(s) => DbValue::Enum {
            type_name: "ENUM".into(),
            value: s,
        },
        Value::List(items) | Value::Array(items) => DbValue::Array(
            items
                .into_iter()
                .map(|item| decode_owned_value(item, None))
                .collect(),
        ),
        Value::Struct(map) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map.iter() {
                obj.insert(k.clone(), value_to_json(v.clone()));
            }
            DbValue::Json(serde_json::Value::Object(obj))
        }
        Value::Map(map) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map.iter() {
                let key = decode_owned_value(k.clone(), None).to_display_string();
                obj.insert(key, value_to_json(v.clone()));
            }
            DbValue::Json(serde_json::Value::Object(obj))
        }
        Value::Union(inner) => decode_owned_value(*inner, None),
        _ => DbValue::Custom {
            type_name: "DUCKDB".into(),
            text: format!("{val:?}"),
        },
    }
}

fn value_to_json(val: Value) -> serde_json::Value {
    match val {
        Value::Null => serde_json::Value::Null,
        Value::Boolean(b) => serde_json::Value::Bool(b),
        Value::TinyInt(v) => serde_json::json!(v),
        Value::SmallInt(v) => serde_json::json!(v),
        Value::Int(v) => serde_json::json!(v),
        Value::BigInt(v) => serde_json::json!(v),
        Value::UTinyInt(v) => serde_json::json!(v),
        Value::USmallInt(v) => serde_json::json!(v),
        Value::UInt(v) => serde_json::json!(v),
        Value::UBigInt(v) => serde_json::json!(v),
        Value::Float(v) => serde_json::json!(v),
        Value::Double(v) => serde_json::json!(v),
        Value::Text(s) | Value::Enum(s) => serde_json::Value::String(s),
        Value::List(items) | Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(value_to_json).collect())
        }
        Value::Struct(map) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map.iter() {
                obj.insert(k.clone(), value_to_json(v.clone()));
            }
            serde_json::Value::Object(obj)
        }
        Value::Map(map) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map.iter() {
                let key = decode_owned_value(k.clone(), None).to_display_string();
                obj.insert(key, value_to_json(v.clone()));
            }
            serde_json::Value::Object(obj)
        }
        other => serde_json::Value::String(decode_owned_value(other, None).to_display_string()),
    }
}

fn decode_hugeint(v: i128, logical_type: Option<LogicalTypeId>) -> DbValue {
    if logical_type == Some(LogicalTypeId::Uuid) {
        // DuckDB stores UUIDs internally with the sign bit flipped for ordering.
        let raw = (v as u128) ^ (1u128 << 127);
        return DbValue::Uuid(Uuid::from_u128(raw));
    }
    if let Ok(i) = i64::try_from(v) {
        DbValue::Int64(i)
    } else {
        DbValue::Custom {
            type_name: "HUGEINT".into(),
            text: v.to_string(),
        }
    }
}

fn decode_uhugeint(v: u128) -> DbValue {
    if let Ok(u) = u64::try_from(v) {
        DbValue::UInt64(u)
    } else {
        DbValue::Custom {
            type_name: "UHUGEINT".into(),
            text: v.to_string(),
        }
    }
}

fn decode_decimal(text: &str) -> DbValue {
    if let Ok(d) = Decimal::from_str_exact(text) {
        DbValue::Decimal(d)
    } else {
        DbValue::Custom {
            type_name: "DECIMAL".into(),
            text: text.to_string(),
        }
    }
}

fn decode_text(s: String, logical_type: Option<LogicalTypeId>) -> DbValue {
    if logical_type == Some(LogicalTypeId::Uuid)
        && let Ok(u) = Uuid::parse_str(&s)
    {
        return DbValue::Uuid(u);
    }
    DbValue::Text(s)
}

fn decode_blob(bytes: &[u8], logical_type: Option<LogicalTypeId>) -> DbValue {
    if logical_type == Some(LogicalTypeId::Uuid)
        && bytes.len() == 16
        && let Ok(u) = Uuid::from_slice(bytes)
    {
        return DbValue::Uuid(u);
    }
    DbValue::Bytes(bytes.to_vec())
}

fn decode_date32(days: i32) -> DbValue {
    UNIX_EPOCH_CE_DAYS
        .checked_add(days)
        .and_then(NaiveDate::from_num_days_from_ce_opt)
        .map(DbValue::Date)
        .unwrap_or_else(|| DbValue::Custom {
            type_name: "DATE".into(),
            text: format!("days({days})"),
        })
}

fn decode_timestamp(unit: TimeUnit, value: i64, with_tz: bool) -> DbValue {
    let dt_opt: Option<DateTime<Utc>> = match unit {
        TimeUnit::Second => DateTime::from_timestamp(value, 0),
        TimeUnit::Millisecond => DateTime::from_timestamp_millis(value),
        TimeUnit::Microsecond => DateTime::from_timestamp_micros(value),
        TimeUnit::Nanosecond => Some(DateTime::from_timestamp_nanos(value)),
    };
    match dt_opt {
        Some(dt) if with_tz => DbValue::DateTimeTz(dt),
        Some(dt) => DbValue::DateTime(dt.naive_utc()),
        None => DbValue::Custom {
            type_name: if with_tz { "TIMESTAMPTZ" } else { "TIMESTAMP" }.into(),
            text: value.to_string(),
        },
    }
}

fn decode_time64(unit: TimeUnit, value: i64) -> DbValue {
    let nanos_total: i128 = match unit {
        TimeUnit::Second => i128::from(value) * 1_000_000_000,
        TimeUnit::Millisecond => i128::from(value) * 1_000_000,
        TimeUnit::Microsecond => i128::from(value) * 1_000,
        TimeUnit::Nanosecond => i128::from(value),
    };
    if nanos_total >= 0 {
        let secs = (nanos_total / 1_000_000_000) as u32;
        let sub_nanos = (nanos_total % 1_000_000_000) as u32;
        if let Some(t) = NaiveTime::from_num_seconds_from_midnight_opt(secs, sub_nanos) {
            return DbValue::Time(t);
        }
    }
    DbValue::Custom {
        type_name: "TIME".into(),
        text: value.to_string(),
    }
}

fn decode_interval(months: i32, days: i32, nanos: i64) -> DbValue {
    let mut parts = Vec::new();
    if months != 0 {
        let years = months / 12;
        let rem_months = months % 12;
        if years != 0 {
            parts.push(format!("{years}y"));
        }
        if rem_months != 0 {
            parts.push(format!("{rem_months}m"));
        }
    }
    if days != 0 {
        parts.push(format!("{days}d"));
    }
    if nanos != 0 || parts.is_empty() {
        let sign = if nanos < 0 { "-" } else { "" };
        let abs = nanos.unsigned_abs();
        let secs = abs / 1_000_000_000;
        let sub_ms = (abs % 1_000_000_000) / 1_000_000;
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        let rem_secs = secs % 60;
        if sub_ms > 0 {
            parts.push(format!("{sign}{hours:02}:{mins:02}:{rem_secs:02}.{sub_ms:03}"));
        } else {
            parts.push(format!("{sign}{hours:02}:{mins:02}:{rem_secs:02}"));
        }
    }
    DbValue::Custom {
        type_name: "INTERVAL".into(),
        text: parts.join(" "),
    }
}
