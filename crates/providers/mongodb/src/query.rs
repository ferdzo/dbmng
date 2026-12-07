//! Parser for MongoDB queries supporting both `db.<collection>.<op>(...)` shell syntax
//! and raw JSON database command documents (e.g. `{"find": "users", "filter": {}}`).

use mongodb::bson::{self, Bson, Document};

#[derive(Debug, Clone, PartialEq)]
pub enum MongoOperation {
    Find {
        collection: String,
        filter: Document,
        projection: Option<Document>,
        sort: Option<Document>,
        limit: Option<i64>,
        skip: Option<u64>,
    },
    Aggregate {
        collection: String,
        pipeline: Vec<Document>,
    },
    Count {
        collection: String,
        filter: Document,
    },
    Distinct {
        collection: String,
        field: String,
        filter: Document,
    },
    InsertOne {
        collection: String,
        document: Document,
    },
    InsertMany {
        collection: String,
        documents: Vec<Document>,
    },
    Update {
        collection: String,
        filter: Document,
        update: Document,
        many: bool,
    },
    Delete {
        collection: String,
        filter: Document,
        many: bool,
    },
    Drop {
        collection: String,
    },
    RawCommand {
        command: Document,
    },
}

/// Parse a MongoDB query string into a structured [`MongoOperation`].
pub fn parse_mongo_query(input: &str) -> Result<MongoOperation, String> {
    let trimmed = input.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err("Empty MongoDB query".to_string());
    }

    // 1. Raw JSON command document: `{ "find": "users", ... }` or `{ "ping": 1 }`
    if trimmed.starts_with('{') {
        let doc = parse_json_doc(trimmed)?;
        return Ok(MongoOperation::RawCommand { command: doc });
    }

    // 2. Shell syntax: `db.<collection>.<method>(...)` or `db.getCollection("<name>").<method>(...)`
    let rest = trimmed
        .strip_prefix("db.")
        .ok_or_else(|| {
            "MongoDB query must be a JSON command `{...}` or `db.<collection>.<method>(...)`"
                .to_string()
        })?;

    let (collection, after_coll) = if let Some(after_get) = rest.strip_prefix("getCollection(") {
        let (coll_arg, remainder) = extract_balanced_parens(after_get)?;
        let coll_name = parse_string_arg(coll_arg.trim())?;
        let remainder = remainder
            .trim_start()
            .strip_prefix('.')
            .ok_or_else(|| "Expected `.method(...)` after `db.getCollection(...)`".to_string())?;
        (coll_name, remainder)
    } else {
        let dot_pos = rest
            .find('.')
            .ok_or_else(|| "Expected `db.<collection>.<method>(...)`".to_string())?;
        let coll = rest[..dot_pos].trim().to_string();
        if coll.is_empty() {
            return Err("Missing collection name in `db.<collection>.<method>(...)`".to_string());
        }
        (coll, &rest[dot_pos + 1..])
    };

    let paren_pos = after_coll
        .find('(')
        .ok_or_else(|| format!("Expected `(` after method name in `{after_coll}`"))?;
    let method = after_coll[..paren_pos].trim();
    let (args_raw, chain_raw) = extract_balanced_parens(&after_coll[paren_pos + 1..])?;
    let args = split_top_level_args(args_raw);

    match method {
        "find" | "findOne" => {
            let filter = if let Some(first) = args.first() {
                parse_json_doc(first)?
            } else {
                Document::new()
            };
            let projection = if let Some(second) = args.get(1) {
                Some(parse_json_doc(second)?)
            } else {
                None
            };
            let mut sort = None;
            let mut limit = if method == "findOne" { Some(1) } else { None };
            let mut skip = None;

            parse_find_chain(chain_raw, &mut sort, &mut limit, &mut skip)?;
            Ok(MongoOperation::Find {
                collection,
                filter,
                projection,
                sort,
                limit,
                skip,
            })
        }
        "aggregate" => {
            let first = args
                .first()
                .ok_or_else(|| "aggregate() requires a JSON pipeline array `[...]`".to_string())?;
            let pipeline = parse_json_doc_array(first)?;
            Ok(MongoOperation::Aggregate {
                collection,
                pipeline,
            })
        }
        "count" | "countDocuments" | "estimatedDocumentCount" => {
            let filter = if let Some(first) = args.first() {
                parse_json_doc(first)?
            } else {
                Document::new()
            };
            Ok(MongoOperation::Count { collection, filter })
        }
        "distinct" => {
            let field_raw = args
                .first()
                .ok_or_else(|| "distinct() requires a field name argument".to_string())?;
            let field = parse_string_arg(field_raw)?;
            let filter = if let Some(second) = args.get(1) {
                parse_json_doc(second)?
            } else {
                Document::new()
            };
            Ok(MongoOperation::Distinct {
                collection,
                field,
                filter,
            })
        }
        "insertOne" => {
            let first = args
                .first()
                .ok_or_else(|| "insertOne() requires a JSON document".to_string())?;
            Ok(MongoOperation::InsertOne {
                collection,
                document: parse_json_doc(first)?,
            })
        }
        "insertMany" => {
            let first = args
                .first()
                .ok_or_else(|| "insertMany() requires a JSON array of documents".to_string())?;
            Ok(MongoOperation::InsertMany {
                collection,
                documents: parse_json_doc_array(first)?,
            })
        }
        "updateOne" | "updateMany" => {
            let filter_raw = args
                .first()
                .ok_or_else(|| format!("{method}() requires filter and update documents"))?;
            let update_raw = args
                .get(1)
                .ok_or_else(|| format!("{method}() requires a second update document"))?;
            Ok(MongoOperation::Update {
                collection,
                filter: parse_json_doc(filter_raw)?,
                update: parse_json_doc(update_raw)?,
                many: method == "updateMany",
            })
        }
        "deleteOne" | "deleteMany" => {
            let filter = if let Some(first) = args.first() {
                parse_json_doc(first)?
            } else {
                Document::new()
            };
            Ok(MongoOperation::Delete {
                collection,
                filter,
                many: method == "deleteMany",
            })
        }
        "drop" => Ok(MongoOperation::Drop { collection }),
        other => Err(format!(
            "Unsupported MongoDB shell method `{other}` (use find, findOne, aggregate, countDocuments, distinct, insertOne, insertMany, updateOne, updateMany, deleteOne, deleteMany, drop, or a raw JSON command `{{...}}`)"
        )),
    }
}

fn parse_find_chain(
    mut chain: &str,
    sort: &mut Option<Document>,
    limit: &mut Option<i64>,
    skip: &mut Option<u64>,
) -> Result<(), String> {
    loop {
        chain = chain.trim();
        if chain.is_empty() {
            return Ok(());
        }
        let Some(rest) = chain.strip_prefix('.') else {
            return Err(format!("Unexpected trailing tokens in query: `{chain}`"));
        };
        let paren_pos = rest
            .find('(')
            .ok_or_else(|| format!("Expected `(` in chained call `.{rest}`"))?;
        let method = rest[..paren_pos].trim();
        let (arg_raw, next_chain) = extract_balanced_parens(&rest[paren_pos + 1..])?;
        let arg = arg_raw.trim();
        match method {
            "sort" => *sort = Some(parse_json_doc(arg)?),
            "limit" => {
                let n = arg
                    .parse::<i64>()
                    .map_err(|_| format!("Invalid integer in `.limit({arg})`"))?;
                *limit = Some(n);
            }
            "skip" => {
                let n = arg
                    .parse::<u64>()
                    .map_err(|_| format!("Invalid unsigned integer in `.skip({arg})`"))?;
                *skip = Some(n);
            }
            other => {
                return Err(format!(
                    "Unsupported chained cursor modifier `.{other}(...)` (supported: sort, limit, skip)"
                ));
            }
        }
        chain = next_chain;
    }
}

fn extract_balanced_parens(s: &str) -> Result<(&str, &str), String> {
    let mut depth = 1usize;
    let mut in_string: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if let Some(q) = in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_string = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => in_string = Some(ch),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok((&s[..idx], &s[idx + 1..]));
                }
            }
            _ => {}
        }
    }
    Err("Unbalanced parentheses in MongoDB query".to_string())
}

fn split_top_level_args(s: &str) -> Vec<&str> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut in_string: Option<char> = None;
    let mut escaped = false;
    let mut start = 0usize;

    for (idx, ch) in trimmed.char_indices() {
        if let Some(q) = in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_string = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => in_string = Some(ch),
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let piece = trimmed[start..idx].trim();
                if !piece.is_empty() {
                    parts.push(piece);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = trimmed[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn parse_string_arg(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if (t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')) {
        if t.len() >= 2 {
            return Ok(t[1..t.len() - 1].to_string());
        }
    }
    serde_json::from_str::<String>(t).map_err(|e| format!("Expected quoted string argument: {e}"))
}

fn parse_json_doc(raw: &str) -> Result<Document, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw.trim()).map_err(|e| format!("Invalid JSON document: {e}"))?;
    let bson_val = bson::to_bson(&val).map_err(|e| format!("BSON conversion error: {e}"))?;
    match bson_val {
        Bson::Document(doc) => Ok(doc),
        _ => Err("Expected a JSON object `{...}`".to_string()),
    }
}

fn parse_json_doc_array(raw: &str) -> Result<Vec<Document>, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw.trim()).map_err(|e| format!("Invalid JSON array: {e}"))?;
    let serde_json::Value::Array(items) = val else {
        return Err("Expected a JSON array `[...]`".to_string());
    };
    let mut docs = Vec::with_capacity(items.len());
    for item in items {
        let bson_val = bson::to_bson(&item).map_err(|e| format!("BSON conversion error: {e}"))?;
        match bson_val {
            Bson::Document(doc) => docs.push(doc),
            _ => return Err("Every element in the array must be a JSON object `{...}`".to_string()),
        }
    }
    Ok(docs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_find_with_chain_and_get_collection() {
        let op = parse_mongo_query(
            r#"db.users.find({"active": true}, {"name": 1}).sort({"age": -1}).skip(10).limit(25)"#,
        )
        .unwrap();
        match op {
            MongoOperation::Find {
                collection,
                filter,
                projection,
                sort,
                limit,
                skip,
            } => {
                assert_eq!(collection, "users");
                assert_eq!(filter.get_bool("active").unwrap(), true);
                assert!(projection.is_some());
                assert!(sort.is_some());
                assert_eq!(limit, Some(25));
                assert_eq!(skip, Some(10));
            }
            other => panic!("unexpected op: {other:?}"),
        }

        let op2 = parse_mongo_query(r#"db.getCollection("audit-logs").findOne({})"#).unwrap();
        assert!(matches!(
            op2,
            MongoOperation::Find {
                collection,
                limit: Some(1),
                ..
            } if collection == "audit-logs"
        ));
    }

    #[test]
    fn parses_raw_json_command_and_aggregate() {
        let cmd = parse_mongo_query(r#"{"ping": 1}"#).unwrap();
        assert!(matches!(cmd, MongoOperation::RawCommand { .. }));

        let agg =
            parse_mongo_query(r#"db.orders.aggregate([{"$match": {"status": "paid"}}, {"$limit": 5}])"#)
                .unwrap();
        match agg {
            MongoOperation::Aggregate {
                collection,
                pipeline,
            } => {
                assert_eq!(collection, "orders");
                assert_eq!(pipeline.len(), 2);
            }
            other => panic!("unexpected op: {other:?}"),
        }
    }
}
