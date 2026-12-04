use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use dbmng_database::{ColumnMeta, DbValue};
use rust_decimal::Decimal;
use tokio_postgres::types::{FromSql, Type};
use tokio_postgres::{Column, Row};
use uuid::Uuid;

/// Raw fallback decoder for PostgreSQL types without a dedicated Rust type mapping
/// (e.g., enums, intervals, inet, cidr, regclass, money).
struct RawPgFallback(String);

impl<'a> FromSql<'a> for RawPgFallback {
    fn from_sql(
        _ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        match std::str::from_utf8(raw) {
            Ok(s) => Ok(RawPgFallback(s.to_string())),
            Err(_) => {
                let hex: String = raw.iter().map(|b| format!("{b:02X}")).collect();
                Ok(RawPgFallback(format!("0x{hex}")))
            }
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

pub fn columns_to_meta(columns: &[Column]) -> Vec<ColumnMeta> {
    columns
        .iter()
        .enumerate()
        .map(|(ordinal, col)| ColumnMeta {
            name: col.name().to_string(),
            native_type: col.type_().name().to_string(),
            nullable: None,
            ordinal,
        })
        .collect()
}

pub fn decode_row(row: &Row) -> Vec<DbValue> {
    let mut values = Vec::with_capacity(row.len());
    for (idx, col) in row.columns().iter().enumerate() {
        values.push(decode_cell(row, idx, col.type_()));
    }
    values
}

fn decode_cell(row: &Row, idx: usize, ty: &Type) -> DbValue {
    match *ty {
        Type::BOOL => row
            .try_get::<_, Option<bool>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Bool),
        Type::INT2 => row
            .try_get::<_, Option<i16>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Int16),
        Type::INT4 => row
            .try_get::<_, Option<i32>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Int32),
        Type::INT8 => row
            .try_get::<_, Option<i64>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Int64),
        Type::OID => row
            .try_get::<_, Option<u32>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, |v| DbValue::UInt64(v as u64)),
        Type::FLOAT4 => row
            .try_get::<_, Option<f32>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Float32),
        Type::FLOAT8 => row
            .try_get::<_, Option<f64>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Float64),
        Type::NUMERIC => row
            .try_get::<_, Option<Decimal>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Decimal),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => row
            .try_get::<_, Option<String>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Text),
        Type::BYTEA => row
            .try_get::<_, Option<Vec<u8>>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Bytes),
        Type::UUID => row
            .try_get::<_, Option<Uuid>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Uuid),
        Type::JSON | Type::JSONB => row
            .try_get::<_, Option<serde_json::Value>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Json),
        Type::DATE => row
            .try_get::<_, Option<NaiveDate>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Date),
        Type::TIME => row
            .try_get::<_, Option<NaiveTime>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::Time),
        Type::TIMESTAMP => row
            .try_get::<_, Option<NaiveDateTime>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::DateTime),
        Type::TIMESTAMPTZ => row
            .try_get::<_, Option<DateTime<Utc>>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, DbValue::DateTimeTz),
        Type::TEXT_ARRAY | Type::VARCHAR_ARRAY => row
            .try_get::<_, Option<Vec<Option<String>>>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, |arr| {
                DbValue::Array(
                    arr.into_iter()
                        .map(|item| item.map_or(DbValue::Null, DbValue::Text))
                        .collect(),
                )
            }),
        Type::INT4_ARRAY => row
            .try_get::<_, Option<Vec<Option<i32>>>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, |arr| {
                DbValue::Array(
                    arr.into_iter()
                        .map(|item| item.map_or(DbValue::Null, DbValue::Int32))
                        .collect(),
                )
            }),
        Type::INT8_ARRAY => row
            .try_get::<_, Option<Vec<Option<i64>>>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, |arr| {
                DbValue::Array(
                    arr.into_iter()
                        .map(|item| item.map_or(DbValue::Null, DbValue::Int64))
                        .collect(),
                )
            }),
        Type::BOOL_ARRAY => row
            .try_get::<_, Option<Vec<Option<bool>>>>(idx)
            .ok()
            .flatten()
            .map_or(DbValue::Null, |arr| {
                DbValue::Array(
                    arr.into_iter()
                        .map(|item| item.map_or(DbValue::Null, DbValue::Bool))
                        .collect(),
                )
            }),
        _ => match row.try_get::<_, Option<RawPgFallback>>(idx) {
            Ok(Some(raw)) => DbValue::Custom {
                type_name: ty.name().to_string(),
                text: raw.0,
            },
            _ => DbValue::Null,
        },
    }
}
