use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use dbmng_database::{ColumnMeta, DbValue};
use mysql_async::consts::{ColumnFlags, ColumnType};
use mysql_async::{Column, Row, Value};
use rust_decimal::Decimal;
use std::str::FromStr;

const MYSQL_BINARY_CHARSET: u16 = 63;

pub fn columns_to_meta(columns: &[Column]) -> Vec<ColumnMeta> {
    columns
        .iter()
        .enumerate()
        .map(|(ordinal, col)| ColumnMeta {
            name: col.name_str().into_owned(),
            native_type: column_type_name(col.column_type(), col.flags(), col.character_set())
                .to_string(),
            nullable: Some(!col.flags().contains(ColumnFlags::NOT_NULL_FLAG)),
            ordinal,
        })
        .collect()
}

fn column_type_name(ct: ColumnType, flags: ColumnFlags, charset: u16) -> &'static str {
    let unsigned = flags.contains(ColumnFlags::UNSIGNED_FLAG);
    let is_binary = flags.contains(ColumnFlags::BINARY_FLAG) && charset == MYSQL_BINARY_CHARSET;
    match ct {
        ColumnType::MYSQL_TYPE_TINY => {
            if unsigned {
                "tinyint unsigned"
            } else {
                "tinyint"
            }
        }
        ColumnType::MYSQL_TYPE_SHORT => {
            if unsigned {
                "smallint unsigned"
            } else {
                "smallint"
            }
        }
        ColumnType::MYSQL_TYPE_LONG | ColumnType::MYSQL_TYPE_INT24 => {
            if unsigned {
                "int unsigned"
            } else {
                "int"
            }
        }
        ColumnType::MYSQL_TYPE_LONGLONG => {
            if unsigned {
                "bigint unsigned"
            } else {
                "bigint"
            }
        }
        ColumnType::MYSQL_TYPE_FLOAT => "float",
        ColumnType::MYSQL_TYPE_DOUBLE => "double",
        ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL => "decimal",
        ColumnType::MYSQL_TYPE_DATE | ColumnType::MYSQL_TYPE_NEWDATE => "date",
        ColumnType::MYSQL_TYPE_TIME | ColumnType::MYSQL_TYPE_TIME2 => "time",
        ColumnType::MYSQL_TYPE_DATETIME | ColumnType::MYSQL_TYPE_DATETIME2 => "datetime",
        ColumnType::MYSQL_TYPE_TIMESTAMP | ColumnType::MYSQL_TYPE_TIMESTAMP2 => "timestamp",
        ColumnType::MYSQL_TYPE_JSON => "json",
        ColumnType::MYSQL_TYPE_BIT => "bit",
        ColumnType::MYSQL_TYPE_ENUM => "enum",
        ColumnType::MYSQL_TYPE_SET => "set",
        ColumnType::MYSQL_TYPE_BLOB
        | ColumnType::MYSQL_TYPE_TINY_BLOB
        | ColumnType::MYSQL_TYPE_MEDIUM_BLOB
        | ColumnType::MYSQL_TYPE_LONG_BLOB => {
            if is_binary {
                "blob"
            } else {
                "text"
            }
        }
        ColumnType::MYSQL_TYPE_VAR_STRING | ColumnType::MYSQL_TYPE_STRING => {
            if is_binary {
                "varbinary"
            } else {
                "varchar"
            }
        }
        ColumnType::MYSQL_TYPE_NULL => "null",
        _ => "unknown",
    }
}

pub fn decode_row(row: Row) -> Vec<DbValue> {
    let columns = row.columns();
    let mut result = Vec::with_capacity(columns.len());
    for idx in 0..columns.len() {
        let col = &columns[idx];
        let val = row.as_ref(idx).cloned().unwrap_or(Value::NULL);
        result.push(decode_value(
            val,
            col.column_type(),
            col.flags(),
            col.column_length(),
            col.character_set(),
        ));
    }
    result
}

fn decode_value(
    val: Value,
    col_type: ColumnType,
    flags: ColumnFlags,
    col_len: u32,
    charset: u16,
) -> DbValue {
    match val {
        Value::NULL => DbValue::Null,
        Value::Int(i) => {
            if col_type == ColumnType::MYSQL_TYPE_TINY && col_len == 1 {
                DbValue::Bool(i != 0)
            } else if i >= i32::MIN as i64
                && i <= i32::MAX as i64
                && matches!(
                    col_type,
                    ColumnType::MYSQL_TYPE_TINY
                        | ColumnType::MYSQL_TYPE_SHORT
                        | ColumnType::MYSQL_TYPE_INT24
                        | ColumnType::MYSQL_TYPE_LONG
                )
            {
                DbValue::Int32(i as i32)
            } else {
                DbValue::Int64(i)
            }
        }
        Value::UInt(u) => DbValue::UInt64(u),
        Value::Float(f) => DbValue::Float32(f),
        Value::Double(d) => DbValue::Float64(d),
        Value::Date(year, month, day, hour, min, sec, micros) => {
            if col_type == ColumnType::MYSQL_TYPE_DATE || col_type == ColumnType::MYSQL_TYPE_NEWDATE
            {
                NaiveDate::from_ymd_opt(year as i32, month as u32, day as u32)
                    .map(DbValue::Date)
                    .unwrap_or_else(|| DbValue::Custom {
                        type_name: "date".into(),
                        text: format!("{year:04}-{month:02}-{day:02}"),
                    })
            } else if let (Some(d), Some(t)) = (
                NaiveDate::from_ymd_opt(year as i32, month as u32, day as u32),
                NaiveTime::from_hms_micro_opt(hour as u32, min as u32, sec as u32, micros),
            ) {
                DbValue::DateTime(NaiveDateTime::new(d, t))
            } else {
                DbValue::Custom {
                    type_name: "datetime".into(),
                    text: format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}"),
                }
            }
        }
        Value::Time(neg, days, hours, mins, secs, micros) => {
            let total_hours = days * 24 + hours as u32;
            if !neg
                && total_hours < 24
                && let Some(t) =
                    NaiveTime::from_hms_micro_opt(total_hours, mins as u32, secs as u32, micros)
            {
                return DbValue::Time(t);
            }
            let sign = if neg { "-" } else { "" };
            DbValue::Custom {
                type_name: "time".into(),
                text: format!("{sign}{total_hours:02}:{mins:02}:{secs:02}"),
            }
        }
        Value::Bytes(bytes) => decode_bytes_for_type(bytes, col_type, flags, col_len, charset),
    }
}

fn decode_bytes_for_type(
    bytes: Vec<u8>,
    col_type: ColumnType,
    flags: ColumnFlags,
    col_len: u32,
    charset: u16,
) -> DbValue {
    // Text protocol returns almost all values as UTF-8 bytes; parse into native DbValue types.
    // Only charset 63 (`binary`) represents true binary columns; `_bin` collations like
    // `utf8mb4_bin` also set BINARY_FLAG but contain text.
    let is_binary_charset = flags.contains(ColumnFlags::BINARY_FLAG)
        && charset == MYSQL_BINARY_CHARSET
        && matches!(
            col_type,
            ColumnType::MYSQL_TYPE_BLOB
                | ColumnType::MYSQL_TYPE_TINY_BLOB
                | ColumnType::MYSQL_TYPE_MEDIUM_BLOB
                | ColumnType::MYSQL_TYPE_LONG_BLOB
                | ColumnType::MYSQL_TYPE_VAR_STRING
                | ColumnType::MYSQL_TYPE_STRING
        );

    if is_binary_charset || col_type == ColumnType::MYSQL_TYPE_BIT {
        return DbValue::Bytes(bytes);
    }

    let Ok(s) = std::str::from_utf8(&bytes) else {
        return DbValue::Bytes(bytes);
    };

    match col_type {
        ColumnType::MYSQL_TYPE_TINY => {
            if col_len == 1
                && let Ok(n) = s.parse::<i8>()
            {
                return DbValue::Bool(n != 0);
            }
            s.parse::<i16>()
                .map(DbValue::Int16)
                .unwrap_or_else(|_| DbValue::Text(s.to_string()))
        }
        ColumnType::MYSQL_TYPE_SHORT => s
            .parse::<i16>()
            .map(DbValue::Int16)
            .unwrap_or_else(|_| DbValue::Text(s.to_string())),
        ColumnType::MYSQL_TYPE_LONG | ColumnType::MYSQL_TYPE_INT24 => {
            if flags.contains(ColumnFlags::UNSIGNED_FLAG) {
                s.parse::<u64>()
                    .map(DbValue::UInt64)
                    .unwrap_or_else(|_| DbValue::Text(s.to_string()))
            } else {
                s.parse::<i32>()
                    .map(DbValue::Int32)
                    .unwrap_or_else(|_| DbValue::Text(s.to_string()))
            }
        }
        ColumnType::MYSQL_TYPE_LONGLONG => {
            if flags.contains(ColumnFlags::UNSIGNED_FLAG) {
                s.parse::<u64>()
                    .map(DbValue::UInt64)
                    .unwrap_or_else(|_| DbValue::Text(s.to_string()))
            } else {
                s.parse::<i64>()
                    .map(DbValue::Int64)
                    .unwrap_or_else(|_| DbValue::Text(s.to_string()))
            }
        }
        ColumnType::MYSQL_TYPE_FLOAT => s
            .parse::<f32>()
            .map(DbValue::Float32)
            .unwrap_or_else(|_| DbValue::Text(s.to_string())),
        ColumnType::MYSQL_TYPE_DOUBLE => s
            .parse::<f64>()
            .map(DbValue::Float64)
            .unwrap_or_else(|_| DbValue::Text(s.to_string())),
        ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL => Decimal::from_str(s)
            .map(DbValue::Decimal)
            .unwrap_or_else(|_| DbValue::Text(s.to_string())),
        ColumnType::MYSQL_TYPE_JSON => serde_json::from_str(s)
            .map(DbValue::Json)
            .unwrap_or_else(|_| DbValue::Text(s.to_string())),
        ColumnType::MYSQL_TYPE_DATE | ColumnType::MYSQL_TYPE_NEWDATE => {
            NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .map(DbValue::Date)
                .unwrap_or_else(|_| DbValue::Text(s.to_string()))
        }
        ColumnType::MYSQL_TYPE_TIME | ColumnType::MYSQL_TYPE_TIME2 => {
            NaiveTime::parse_from_str(s, "%H:%M:%S%.f")
                .or_else(|_| NaiveTime::parse_from_str(s, "%H:%M:%S"))
                .map(DbValue::Time)
                .unwrap_or_else(|_| DbValue::Text(s.to_string()))
        }
        ColumnType::MYSQL_TYPE_DATETIME
        | ColumnType::MYSQL_TYPE_DATETIME2
        | ColumnType::MYSQL_TYPE_TIMESTAMP
        | ColumnType::MYSQL_TYPE_TIMESTAMP2 => {
            NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f")
                .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S"))
                .map(DbValue::DateTime)
                .unwrap_or_else(|_| DbValue::Text(s.to_string()))
        }
        ColumnType::MYSQL_TYPE_ENUM => DbValue::Enum {
            type_name: "enum".into(),
            value: s.to_string(),
        },
        _ => DbValue::Text(s.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_binary_charset_from_bin_collations() {
        let bin_flags = ColumnFlags::BINARY_FLAG;
        let utf8mb4_bin_charset = 46; // utf8mb4_bin collation uses utf8mb4, not binary (63)

        assert_eq!(
            column_type_name(
                ColumnType::MYSQL_TYPE_VAR_STRING,
                bin_flags,
                utf8mb4_bin_charset
            ),
            "varchar"
        );
        assert_eq!(
            column_type_name(
                ColumnType::MYSQL_TYPE_VAR_STRING,
                bin_flags,
                MYSQL_BINARY_CHARSET
            ),
            "varbinary"
        );
        assert_eq!(
            decode_bytes_for_type(
                b"Hello".to_vec(),
                ColumnType::MYSQL_TYPE_VAR_STRING,
                bin_flags,
                255,
                utf8mb4_bin_charset,
            ),
            DbValue::Text("Hello".into())
        );
        assert_eq!(
            decode_bytes_for_type(
                b"Hello".to_vec(),
                ColumnType::MYSQL_TYPE_VAR_STRING,
                bin_flags,
                255,
                MYSQL_BINARY_CHARSET,
            ),
            DbValue::Bytes(b"Hello".to_vec())
        );
    }
}
