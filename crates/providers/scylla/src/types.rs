//! CQL `CqlValue` / `ColumnType` mapping into `dbmng_database::DbValue`.

use chrono::{DateTime, NaiveDate, NaiveTime};
use dbmng_database::DbValue;
use rust_decimal::Decimal;
use scylla::cluster::metadata::{CollectionType, ColumnType, NativeType};
use scylla::value::CqlValue;
use uuid::Uuid;

/// Days from 0001-01-01 (CE) to 1970-01-01 (Unix epoch).
const UNIX_EPOCH_CE_DAYS: i64 = 719_163;

/// Format a CQL `ColumnType` as a readable CQL type name.
pub(crate) fn column_type_name(ty: &ColumnType<'_>) -> String {
    match ty {
        ColumnType::Native(native) => match native {
            NativeType::Ascii => "ascii".into(),
            NativeType::Boolean => "boolean".into(),
            NativeType::Blob => "blob".into(),
            NativeType::Counter => "counter".into(),
            NativeType::Date => "date".into(),
            NativeType::Decimal => "decimal".into(),
            NativeType::Double => "double".into(),
            NativeType::Duration => "duration".into(),
            NativeType::Float => "float".into(),
            NativeType::Int => "int".into(),
            NativeType::BigInt => "bigint".into(),
            NativeType::Text => "text".into(),
            NativeType::Timestamp => "timestamp".into(),
            NativeType::Inet => "inet".into(),
            NativeType::SmallInt => "smallint".into(),
            NativeType::TinyInt => "tinyint".into(),
            NativeType::Time => "time".into(),
            NativeType::Timeuuid => "timeuuid".into(),
            NativeType::Uuid => "uuid".into(),
            NativeType::Varint => "varint".into(),
            _ => "custom".into(),
        },
        ColumnType::Collection { typ, .. } => match typ {
            CollectionType::List(inner) => format!("list<{}>", column_type_name(inner)),
            CollectionType::Set(inner) => format!("set<{}>", column_type_name(inner)),
            CollectionType::Map(k, v) => {
                format!("map<{}, {}>", column_type_name(k), column_type_name(v))
            }
            _ => "collection".into(),
        },
        ColumnType::Tuple(elems) => {
            let inner: Vec<String> = elems.iter().map(column_type_name).collect();
            format!("tuple<{}>", inner.join(", "))
        }
        ColumnType::UserDefinedType { definition, .. } => definition.name.to_string(),
        ColumnType::Vector { typ, dimensions } => {
            format!("vector<{}, {dimensions}>", column_type_name(typ))
        }
        _ => "custom".into(),
    }
}

/// Decode a `CqlValue` into `DbValue`.
pub(crate) fn cql_value_to_db_value(val: CqlValue) -> DbValue {
    match val {
        CqlValue::Ascii(s) | CqlValue::Text(s) => DbValue::Text(s),
        CqlValue::Boolean(b) => DbValue::Bool(b),
        CqlValue::TinyInt(v) => DbValue::Int16(i16::from(v)),
        CqlValue::SmallInt(v) => DbValue::Int16(v),
        CqlValue::Int(v) => DbValue::Int32(v),
        CqlValue::BigInt(v) => DbValue::Int64(v),
        CqlValue::Counter(c) => DbValue::Int64(c.0),
        CqlValue::Float(v) => DbValue::Float32(v),
        CqlValue::Double(v) => DbValue::Float64(v),
        CqlValue::Blob(bytes) => DbValue::Bytes(bytes),
        CqlValue::Uuid(u) => DbValue::Uuid(u),
        CqlValue::Timeuuid(tu) => DbValue::Uuid(Uuid::from(tu)),
        CqlValue::Inet(ip) => DbValue::Text(ip.to_string()),
        CqlValue::Varint(v) => decode_varint(v.as_signed_bytes_be_slice()),
        CqlValue::Decimal(d) => {
            let (mantissa_bytes, scale) = d.as_signed_be_bytes_slice_and_exponent();
            decode_decimal(mantissa_bytes, scale)
        }
        CqlValue::Date(d) => {
            let days_since_epoch = i64::from(d.0) - (1_i64 << 31);
            let ce_days = UNIX_EPOCH_CE_DAYS + days_since_epoch;
            i32::try_from(ce_days)
                .ok()
                .and_then(NaiveDate::from_num_days_from_ce_opt)
                .map(DbValue::Date)
                .unwrap_or_else(|| DbValue::Custom {
                    type_name: "date".into(),
                    text: d.0.to_string(),
                })
        }
        CqlValue::Time(t) => {
            if t.0 >= 0 {
                let secs = (t.0 / 1_000_000_000) as u32;
                let nanos = (t.0 % 1_000_000_000) as u32;
                if let Some(nt) = NaiveTime::from_num_seconds_from_midnight_opt(secs, nanos) {
                    return DbValue::Time(nt);
                }
            }
            DbValue::Custom {
                type_name: "time".into(),
                text: t.0.to_string(),
            }
        }
        CqlValue::Timestamp(ts) => DateTime::from_timestamp_millis(ts.0)
            .map(DbValue::DateTimeTz)
            .unwrap_or_else(|| DbValue::Custom {
                type_name: "timestamp".into(),
                text: ts.0.to_string(),
            }),
        CqlValue::Duration(dur) => DbValue::Custom {
            type_name: "duration".into(),
            text: format!("{}mo {}d {}ns", dur.months, dur.days, dur.nanoseconds),
        },
        CqlValue::List(items) | CqlValue::Set(items) | CqlValue::Vector(items) => {
            DbValue::Array(items.into_iter().map(cql_value_to_db_value).collect())
        }
        CqlValue::Tuple(items) => DbValue::Array(
            items
                .into_iter()
                .map(|opt| opt.map(cql_value_to_db_value).unwrap_or(DbValue::Null))
                .collect(),
        ),
        CqlValue::Map(entries) => {
            let mut obj = serde_json::Map::with_capacity(entries.len());
            for (k, v) in entries {
                let key = cql_value_to_db_value(k).to_display_string();
                obj.insert(key, cql_value_to_json(v));
            }
            DbValue::Json(serde_json::Value::Object(obj))
        }
        CqlValue::UserDefinedType { fields, .. } => {
            let mut obj = serde_json::Map::with_capacity(fields.len());
            for (name, val_opt) in fields {
                let jv = match val_opt {
                    Some(v) => cql_value_to_json(v),
                    None => serde_json::Value::Null,
                };
                obj.insert(name, jv);
            }
            DbValue::Json(serde_json::Value::Object(obj))
        }
        CqlValue::Empty => DbValue::Null,
        other => DbValue::Custom {
            type_name: "cql".into(),
            text: format!("{other:?}"),
        },
    }
}

fn cql_value_to_json(val: CqlValue) -> serde_json::Value {
    match val {
        CqlValue::Empty => serde_json::Value::Null,
        CqlValue::Boolean(b) => serde_json::Value::Bool(b),
        CqlValue::TinyInt(v) => serde_json::json!(v),
        CqlValue::SmallInt(v) => serde_json::json!(v),
        CqlValue::Int(v) => serde_json::json!(v),
        CqlValue::BigInt(v) => serde_json::json!(v),
        CqlValue::Counter(c) => serde_json::json!(c.0),
        CqlValue::Float(v) => serde_json::json!(v),
        CqlValue::Double(v) => serde_json::json!(v),
        CqlValue::Ascii(s) | CqlValue::Text(s) => serde_json::Value::String(s),
        CqlValue::List(items) | CqlValue::Set(items) | CqlValue::Vector(items) => {
            serde_json::Value::Array(items.into_iter().map(cql_value_to_json).collect())
        }
        CqlValue::Tuple(items) => serde_json::Value::Array(
            items
                .into_iter()
                .map(|o| o.map(cql_value_to_json).unwrap_or(serde_json::Value::Null))
                .collect(),
        ),
        CqlValue::Map(entries) => {
            let mut obj = serde_json::Map::with_capacity(entries.len());
            for (k, v) in entries {
                let key = cql_value_to_db_value(k).to_display_string();
                obj.insert(key, cql_value_to_json(v));
            }
            serde_json::Value::Object(obj)
        }
        CqlValue::UserDefinedType { fields, .. } => {
            let mut obj = serde_json::Map::with_capacity(fields.len());
            for (name, v) in fields {
                obj.insert(
                    name,
                    v.map(cql_value_to_json).unwrap_or(serde_json::Value::Null),
                );
            }
            serde_json::Value::Object(obj)
        }
        other => serde_json::Value::String(cql_value_to_db_value(other).to_display_string()),
    }
}

fn signed_be_bytes_to_i128(bytes: &[u8]) -> Option<i128> {
    if bytes.is_empty() {
        return Some(0);
    }
    if bytes.len() > 16 {
        return None;
    }
    let fill = if (bytes[0] & 0x80) != 0 { 0xFF } else { 0x00 };
    let mut buf = [fill; 16];
    let start = 16 - bytes.len();
    buf[start..].copy_from_slice(bytes);
    Some(i128::from_be_bytes(buf))
}

fn decode_varint(bytes: &[u8]) -> DbValue {
    if let Some(v) = signed_be_bytes_to_i128(bytes) {
        if let Ok(i) = i64::try_from(v) {
            return DbValue::Int64(i);
        }
        return DbValue::Custom {
            type_name: "varint".into(),
            text: v.to_string(),
        };
    }
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    DbValue::Custom {
        type_name: "varint".into(),
        text: format!("0x{hex}"),
    }
}

fn decode_decimal(mantissa_bytes: &[u8], scale: i32) -> DbValue {
    if let Some(m) = signed_be_bytes_to_i128(mantissa_bytes)
        && (0..=28).contains(&scale)
        && let Ok(d) = Decimal::try_from_i128_with_scale(m, scale as u32)
    {
        return DbValue::Decimal(d);
    }
    let mantissa_str = signed_be_bytes_to_i128(mantissa_bytes)
        .map(|v| v.to_string())
        .unwrap_or_else(|| {
            let hex: String = mantissa_bytes.iter().map(|b| format!("{b:02x}")).collect();
            format!("0x{hex}")
        });
    DbValue::Custom {
        type_name: "decimal".into(),
        text: format!("{mantissa_str}e{}", -scale),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_cql_varint_and_decimal() {
        assert_eq!(decode_varint(&[0x00, 0x2A]), DbValue::Int64(42));
        assert_eq!(decode_varint(&[0xFF]), DbValue::Int64(-1));
        assert_eq!(
            decode_decimal(&[0x30, 0x39], 2),
            DbValue::Decimal(Decimal::from_str_exact("123.45").unwrap())
        );
    }
}
