use dbmng_database::{ColumnMeta, DbValue};
use redis::Value as RedisValue;

/// Convert a RESP value into tabular `(columns, rows)` tailored to the executed Redis command.
pub fn resp_to_table(
    cmd_upper: &str,
    args: &[String],
    val: RedisValue,
) -> (Vec<ColumnMeta>, Vec<Vec<DbValue>>) {
    match val {
        RedisValue::Nil => (vec![col(0, "value", "nil")], vec![vec![DbValue::Null]]),
        RedisValue::Int(i) => (
            vec![col(0, "value", "integer")],
            vec![vec![DbValue::Int64(i)]],
        ),
        RedisValue::Double(f) => (
            vec![col(0, "value", "double")],
            vec![vec![DbValue::Float64(f)]],
        ),
        RedisValue::Boolean(b) => (
            vec![col(0, "value", "boolean")],
            vec![vec![DbValue::Bool(b)]],
        ),
        RedisValue::Okay => (
            vec![col(0, "status", "simple_string")],
            vec![vec![DbValue::Text("OK".to_string())]],
        ),
        RedisValue::SimpleString(s) => (
            vec![col(0, "value", "string")],
            vec![vec![text_or_json(s)]],
        ),
        RedisValue::BulkString(bytes) => {
            if cmd_upper == "INFO" {
                return format_info_output(&String::from_utf8_lossy(&bytes));
            }
            (
                vec![col(0, "value", "bulk_string")],
                vec![vec![bytes_to_db_value(bytes)]],
            )
        }
        RedisValue::VerbatimString { text, .. } => (
            vec![col(0, "value", "string")],
            vec![vec![text_or_json(text)]],
        ),
        RedisValue::Map(pairs) => {
            let rows = pairs
                .into_iter()
                .map(|(k, v)| vec![scalar_to_db_value(k), scalar_to_db_value(v)])
                .collect();
            (
                vec![col(0, "field", "string"), col(1, "value", "value")],
                rows,
            )
        }
        RedisValue::Array(items) | RedisValue::Set(items) => {
            format_array_for_command(cmd_upper, args, items)
        }
        other => (
            vec![col(0, "value", "resp")],
            vec![vec![DbValue::Text(format!("{other:?}"))]],
        ),
    }
}

fn format_array_for_command(
    cmd_upper: &str,
    args: &[String],
    items: Vec<RedisValue>,
) -> (Vec<ColumnMeta>, Vec<Vec<DbValue>>) {
    // SCAN / HSCAN / SSCAN / ZSCAN returns [cursor, [elements...]]
    if matches!(cmd_upper, "SCAN" | "HSCAN" | "SSCAN" | "ZSCAN")
        && items.len() == 2
        && matches!(items.get(1), Some(RedisValue::Array(_)))
    {
        let mut iter = items.into_iter();
        let cursor = scalar_to_db_value(iter.next().unwrap_or(RedisValue::Nil));
        if let Some(RedisValue::Array(elems)) = iter.next() {
            if matches!(cmd_upper, "HSCAN" | "ZSCAN") {
                let mut rows = Vec::with_capacity(elems.len() / 2);
                let mut it = elems.into_iter();
                while let Some(k) = it.next() {
                    let v = it.next().unwrap_or(RedisValue::Nil);
                    rows.push(vec![
                        cursor.clone(),
                        scalar_to_db_value(k),
                        scalar_to_db_value(v),
                    ]);
                }
                let val_col = if cmd_upper == "ZSCAN" {
                    "score"
                } else {
                    "value"
                };
                return (
                    vec![
                        col(0, "cursor", "string"),
                        col(1, "key", "string"),
                        col(2, val_col, "value"),
                    ],
                    rows,
                );
            }
            let rows = elems
                .into_iter()
                .map(|e| vec![cursor.clone(), scalar_to_db_value(e)])
                .collect();
            return (
                vec![col(0, "cursor", "string"), col(1, "key", "string")],
                rows,
            );
        }
        return (vec![col(0, "cursor", "string")], vec![vec![cursor]]);
    }

    // HGETALL or ZRANGE ... WITHSCORES returns alternating key/value pairs
    let is_withscores = args.iter().any(|a| a.eq_ignore_ascii_case("WITHSCORES"));
    if (cmd_upper == "HGETALL" || is_withscores) && items.len().is_multiple_of(2) {
        let mut rows = Vec::with_capacity(items.len() / 2);
        let mut it = items.into_iter();
        while let Some(k) = it.next() {
            let v = it.next().unwrap_or(RedisValue::Nil);
            rows.push(vec![scalar_to_db_value(k), scalar_to_db_value(v)]);
        }
        let cols = if is_withscores {
            vec![col(0, "member", "string"), col(1, "score", "number")]
        } else {
            vec![col(0, "field", "string"), col(1, "value", "value")]
        };
        return (cols, rows);
    }

    // Generic indexed array (LRANGE, SMEMBERS, MGET, KEYS, etc.)
    let rows = items
        .into_iter()
        .enumerate()
        .map(|(idx, item)| vec![DbValue::Int64(idx as i64), scalar_to_db_value(item)])
        .collect();
    (
        vec![col(0, "index", "integer"), col(1, "value", "value")],
        rows,
    )
}

fn format_info_output(raw: &str) -> (Vec<ColumnMeta>, Vec<Vec<DbValue>>) {
    let mut section = String::from("general");
    let mut rows = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(sec) = trimmed.strip_prefix('#') {
            section = sec.trim().to_string();
        } else if let Some((k, v)) = trimmed.split_once(':') {
            rows.push(vec![
                DbValue::Text(section.clone()),
                DbValue::Text(k.to_string()),
                DbValue::Text(v.to_string()),
            ]);
        }
    }
    (
        vec![
            col(0, "section", "string"),
            col(1, "metric", "string"),
            col(2, "value", "string"),
        ],
        rows,
    )
}

fn scalar_to_db_value(val: RedisValue) -> DbValue {
    match val {
        RedisValue::Nil => DbValue::Null,
        RedisValue::Int(i) => DbValue::Int64(i),
        RedisValue::Double(f) => DbValue::Float64(f),
        RedisValue::Boolean(b) => DbValue::Bool(b),
        RedisValue::Okay => DbValue::Text("OK".to_string()),
        RedisValue::SimpleString(s) => text_or_json(s),
        RedisValue::BulkString(b) => bytes_to_db_value(b),
        RedisValue::VerbatimString { text, .. } => text_or_json(text),
        RedisValue::Array(items) => {
            DbValue::Array(items.into_iter().map(scalar_to_db_value).collect())
        }
        other => DbValue::Text(format!("{other:?}")),
    }
}

fn bytes_to_db_value(bytes: Vec<u8>) -> DbValue {
    match String::from_utf8(bytes) {
        Ok(s) => text_or_json(s),
        Err(err) => DbValue::Bytes(err.into_bytes()),
    }
}

fn text_or_json(s: String) -> DbValue {
    let trimmed = s.trim();
    if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed)
    {
        return DbValue::Json(v);
    }
    DbValue::Text(s)
}

fn col(ordinal: usize, name: &str, native_type: &str) -> ColumnMeta {
    ColumnMeta {
        ordinal,
        name: name.to_string(),
        native_type: native_type.to_string(),
        nullable: Some(true),
    }
}
