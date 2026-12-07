//! BSON-to-`DbValue` conversion and tabular document projection.

use std::collections::BTreeSet;

use dbmng_database::{ColumnMeta, DbValue};
use mongodb::bson::{Bson, Document};

/// Convert a single `Bson` value into a typed [`DbValue`].
pub fn bson_to_db_value(val: &Bson) -> DbValue {
    match val {
        Bson::Null | Bson::Undefined => DbValue::Null,
        Bson::Boolean(b) => DbValue::Bool(*b),
        Bson::Int32(n) => DbValue::Int32(*n),
        Bson::Int64(n) => DbValue::Int64(*n),
        Bson::Double(f) => DbValue::Float64(*f),
        Bson::String(s) => DbValue::Text(s.clone()),
        Bson::ObjectId(oid) => DbValue::Text(oid.to_hex()),
        Bson::DateTime(dt) => {
            if let Some(chrono_dt) = chrono::DateTime::from_timestamp_millis(dt.timestamp_millis())
            {
                DbValue::DateTimeTz(chrono_dt)
            } else {
                DbValue::Text(dt.to_string())
            }
        }
        Bson::Binary(bin) => DbValue::Bytes(bin.bytes.clone()),
        Bson::Decimal128(dec) => DbValue::Text(dec.to_string()),
        Bson::Document(_) | Bson::Array(_) => match serde_json::to_value(val) {
            Ok(json) => DbValue::Json(json),
            Err(_) => DbValue::Text(val.to_string()),
        },
        other => DbValue::Text(other.to_string()),
    }
}

/// Human-readable BSON type label for catalog/column metadata.
pub fn bson_type_name(val: &Bson) -> &'static str {
    match val {
        Bson::Null | Bson::Undefined => "null",
        Bson::Boolean(_) => "bool",
        Bson::Int32(_) => "int32",
        Bson::Int64(_) => "int64",
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::ObjectId(_) => "objectId",
        Bson::DateTime(_) => "date",
        Bson::Binary(_) => "binary",
        Bson::Decimal128(_) => "decimal128",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::RegularExpression(_) => "regex",
        Bson::Timestamp(_) => "timestamp",
        _ => "bson",
    }
}

/// Derive a deterministic column list (`_id` first, then sorted field names) from a slice of BSON documents.
pub fn infer_columns(docs: &[Document]) -> Vec<ColumnMeta> {
    let mut has_id = false;
    let mut keys = BTreeSet::new();
    let mut types = std::collections::HashMap::<String, &'static str>::new();

    for doc in docs {
        for (k, v) in doc {
            if k == "_id" {
                has_id = true;
            } else {
                keys.insert(k.clone());
            }
            if !matches!(v, Bson::Null | Bson::Undefined) {
                types.entry(k.clone()).or_insert_with(|| bson_type_name(v));
            }
        }
    }

    let mut ordered = Vec::with_capacity(keys.len() + usize::from(has_id));
    if has_id {
        ordered.push("_id".to_string());
    }
    ordered.extend(keys);

    ordered
        .into_iter()
        .enumerate()
        .map(|(ordinal, name)| {
            let native_type = types.get(&name).copied().unwrap_or("bson").to_string();
            ColumnMeta {
                ordinal,
                name,
                native_type,
                nullable: Some(true),
            }
        })
        .collect()
}

/// Project a BSON document into a row aligned with `columns`.
pub fn doc_to_row(doc: &Document, columns: &[ColumnMeta]) -> Vec<DbValue> {
    columns
        .iter()
        .map(|c| match doc.get(&c.name) {
            Some(v) => bson_to_db_value(v),
            None => DbValue::Null,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::doc;

    #[test]
    fn infers_columns_with_id_first_and_projects_values() {
        let docs = vec![
            doc! { "_id": "abc", "name": "Ada", "score": 42_i32, "meta": { "role": "admin" } },
            doc! { "_id": "def", "name": "Grace", "active": true },
        ];
        let cols = infer_columns(&docs);
        let names: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["_id", "active", "meta", "name", "score"]);

        let row0 = doc_to_row(&docs[0], &cols);
        assert_eq!(row0[0], DbValue::Text("abc".into()));
        assert_eq!(row0[1], DbValue::Null);
        assert!(matches!(row0[2], DbValue::Json(_)));
        assert_eq!(row0[3], DbValue::Text("Ada".into()));
        assert_eq!(row0[4], DbValue::Int32(42));
    }
}
