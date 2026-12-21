use dbmng_database::{ColumnMeta, DbValue};
use tokio_postgres::types::{FromSql, Type};
use tokio_postgres::{Column, Row};

/// Raw fallback decoder for PostgreSQL types without a dedicated Rust type mapping
/// (e.g., enums, intervals, inet, cidr, regclass, money, or overflowed values).
struct RawPgFallback(String);

impl<'a> FromSql<'a> for RawPgFallback {
    fn from_sql(
        ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        if *ty == Type::NUMERIC
            && let Some(formatted) = format_pg_numeric_binary(raw)
        {
            return Ok(RawPgFallback(formatted));
        }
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

/// Format PostgreSQL binary `numeric` wire payload (base-10000 digits) into a decimal string.
fn format_pg_numeric_binary(raw: &[u8]) -> Option<String> {
    if raw.len() < 8 {
        return None;
    }
    let ndigits = u16::from_be_bytes([raw[0], raw[1]]) as usize;
    let weight = i16::from_be_bytes([raw[2], raw[3]]) as i32;
    let sign = u16::from_be_bytes([raw[4], raw[5]]);
    let dscale = u16::from_be_bytes([raw[6], raw[7]]) as usize;

    match sign {
        0xC000 => return Some("NaN".to_string()),
        0xD000 => return Some("Infinity".to_string()),
        0xF000 => return Some("-Infinity".to_string()),
        0x0000 | 0x4000 => {}
        _ => return None,
    }
    if raw.len() < 8 + ndigits * 2 {
        return None;
    }
    let mut digits = Vec::with_capacity(ndigits);
    for i in 0..ndigits {
        let off = 8 + i * 2;
        digits.push(u16::from_be_bytes([raw[off], raw[off + 1]]));
    }

    let mut out = String::new();
    if sign == 0x4000 {
        out.push('-');
    }

    // Integer part
    if weight < 0 {
        out.push('0');
    } else {
        for i in 0..=weight {
            let d = digits.get(i as usize).copied().unwrap_or(0);
            if i == 0 {
                out.push_str(&d.to_string());
            } else {
                out.push_str(&format!("{d:04}"));
            }
        }
    }

    // Fractional part
    if dscale > 0 {
        out.push('.');
        let mut frac = String::with_capacity(dscale + 4);
        let mut idx = weight + 1;
        while frac.len() < dscale {
            if idx < 0 {
                frac.push_str("0000");
            } else {
                let d = digits.get(idx as usize).copied().unwrap_or(0);
                frac.push_str(&format!("{d:04}"));
            }
            idx += 1;
        }
        frac.truncate(dscale);
        out.push_str(&frac);
    }

    Some(out)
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

fn decode_fallback(row: &Row, idx: usize, ty: &Type) -> DbValue {
    match row.try_get::<_, Option<RawPgFallback>>(idx) {
        Ok(Some(raw)) => DbValue::Custom {
            type_name: ty.name().to_string(),
            text: raw.0,
        },
        Ok(None) => DbValue::Null,
        Err(e) => DbValue::Custom {
            type_name: ty.name().to_string(),
            text: format!("<decode error: {e}>"),
        },
    }
}

fn try_decode<T: for<'a> FromSql<'a>>(
    row: &Row,
    idx: usize,
    ty: &Type,
    map: impl FnOnce(T) -> DbValue,
) -> DbValue {
    match row.try_get::<_, Option<T>>(idx) {
        Ok(Some(v)) => map(v),
        Ok(None) => DbValue::Null,
        Err(_) => decode_fallback(row, idx, ty),
    }
}

fn decode_cell(row: &Row, idx: usize, ty: &Type) -> DbValue {
    match *ty {
        Type::BOOL => try_decode(row, idx, ty, DbValue::Bool),
        Type::INT2 => try_decode(row, idx, ty, DbValue::Int16),
        Type::INT4 => try_decode(row, idx, ty, DbValue::Int32),
        Type::INT8 => try_decode(row, idx, ty, DbValue::Int64),
        Type::OID => try_decode(row, idx, ty, |v: u32| DbValue::UInt64(v as u64)),
        Type::FLOAT4 => try_decode(row, idx, ty, DbValue::Float32),
        Type::FLOAT8 => try_decode(row, idx, ty, DbValue::Float64),
        Type::NUMERIC => try_decode(row, idx, ty, DbValue::Decimal),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => {
            try_decode(row, idx, ty, DbValue::Text)
        }
        Type::BYTEA => try_decode(row, idx, ty, DbValue::Bytes),
        Type::UUID => try_decode(row, idx, ty, DbValue::Uuid),
        Type::JSON | Type::JSONB => try_decode(row, idx, ty, DbValue::Json),
        Type::DATE => try_decode(row, idx, ty, DbValue::Date),
        Type::TIME => try_decode(row, idx, ty, DbValue::Time),
        Type::TIMESTAMP => try_decode(row, idx, ty, DbValue::DateTime),
        Type::TIMESTAMPTZ => try_decode(row, idx, ty, DbValue::DateTimeTz),
        Type::TEXT_ARRAY | Type::VARCHAR_ARRAY => {
            try_decode(row, idx, ty, |arr: Vec<Option<String>>| {
                DbValue::Array(
                    arr.into_iter()
                        .map(|item| item.map_or(DbValue::Null, DbValue::Text))
                        .collect(),
                )
            })
        }
        Type::INT4_ARRAY => try_decode(row, idx, ty, |arr: Vec<Option<i32>>| {
            DbValue::Array(
                arr.into_iter()
                    .map(|item| item.map_or(DbValue::Null, DbValue::Int32))
                    .collect(),
            )
        }),
        Type::INT8_ARRAY => try_decode(row, idx, ty, |arr: Vec<Option<i64>>| {
            DbValue::Array(
                arr.into_iter()
                    .map(|item| item.map_or(DbValue::Null, DbValue::Int64))
                    .collect(),
            )
        }),
        Type::BOOL_ARRAY => try_decode(row, idx, ty, |arr: Vec<Option<bool>>| {
            DbValue::Array(
                arr.into_iter()
                    .map(|item| item.map_or(DbValue::Null, DbValue::Bool))
                    .collect(),
            )
        }),
        _ => decode_fallback(row, idx, ty),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_pg_numeric_binary_payloads() {
        // 123456789012345678901234567890.12 (30 integer digits, 2 fractional)
        // weight = 7, base-10000 groups: [12, 3456, 7890, 1234, 5678, 9012, 3456, 7890, 1200]
        let mut buf = Vec::new();
        buf.extend_from_slice(&9u16.to_be_bytes());
        buf.extend_from_slice(&7i16.to_be_bytes());
        buf.extend_from_slice(&0x0000u16.to_be_bytes());
        buf.extend_from_slice(&2u16.to_be_bytes());
        for d in [12u16, 3456, 7890, 1234, 5678, 9012, 3456, 7890, 1200] {
            buf.extend_from_slice(&d.to_be_bytes());
        }
        assert_eq!(
            format_pg_numeric_binary(&buf).as_deref(),
            Some("123456789012345678901234567890.12")
        );

        // NaN
        let mut nan = Vec::new();
        nan.extend_from_slice(&0u16.to_be_bytes());
        nan.extend_from_slice(&0i16.to_be_bytes());
        nan.extend_from_slice(&0xC000u16.to_be_bytes());
        nan.extend_from_slice(&0u16.to_be_bytes());
        assert_eq!(format_pg_numeric_binary(&nan).as_deref(), Some("NaN"));
    }
}
