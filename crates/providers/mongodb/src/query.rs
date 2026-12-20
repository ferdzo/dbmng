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
        let paren_pos = find_top_level_open_paren(rest)
            .ok_or_else(|| "Expected `db.<collection>.<method>(...)`".to_string())?;
        let prefix = &rest[..paren_pos];
        let dot_pos = prefix
            .rfind('.')
            .ok_or_else(|| "Expected `db.<collection>.<method>(...)`".to_string())?;
        let coll = prefix[..dot_pos].trim().to_string();
        if coll.is_empty() {
            return Err("Missing collection name in `db.<collection>.<method>(...)`".to_string());
        }
        (coll, &rest[dot_pos + 1..])
    };

    let paren_pos = find_top_level_open_paren(after_coll)
        .ok_or_else(|| format!("Expected `(` after method name in `{after_coll}`"))?;
    let method = after_coll[..paren_pos].trim();
    let (args_raw, chain_raw) = extract_balanced_parens(&after_coll[paren_pos + 1..])?;
    let args = split_top_level_args(args_raw)?;
    if args.iter().any(|a| a.is_empty()) {
        return Err("Empty positional argument in MongoDB query".to_string());
    }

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
        let paren_pos = find_top_level_open_paren(rest)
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

fn find_top_level_open_paren(s: &str) -> Option<usize> {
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
            '(' => return Some(idx),
            _ => {}
        }
    }
    None
}

fn extract_balanced_parens(s: &str) -> Result<(&str, &str), String> {
    let mut stack = vec![')'];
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
            '(' => stack.push(')'),
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            ')' | '}' | ']' => {
                if stack.pop() != Some(ch) {
                    return Err("Unbalanced brackets in MongoDB query".to_string());
                }
                if stack.is_empty() {
                    return Ok((&s[..idx], &s[idx + 1..]));
                }
            }
            _ => {}
        }
    }
    Err("Unbalanced parentheses in MongoDB query".to_string())
}

fn split_top_level_args(s: &str) -> Result<Vec<&str>, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut parts = Vec::new();
    let mut stack: Vec<char> = Vec::new();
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
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '(' => stack.push(')'),
            '}' | ']' | ')' => {
                if stack.pop() != Some(ch) {
                    return Err("Unbalanced brackets in MongoDB query arguments".to_string());
                }
            }
            ',' if stack.is_empty() => {
                parts.push(trimmed[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    if in_string.is_some() || !stack.is_empty() {
        return Err("Unclosed string or bracket in MongoDB query arguments".to_string());
    }
    parts.push(trimmed[start..].trim());
    Ok(parts)
}

fn parse_string_arg(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if t.starts_with('"') && t.ends_with('"') && t.len() >= 2 {
        return serde_json::from_str::<String>(t)
            .map_err(|e| format!("Invalid double-quoted string argument: {e}"));
    }
    if t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2 {
        let mut out = String::with_capacity(t.len() - 2);
        let mut chars = t[1..t.len() - 1].chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('\\') => out.push('\\'),
                    Some('\'') => out.push('\''),
                    Some('"') => out.push('"'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('b') => out.push('\x08'),
                    Some('f') => out.push('\x0c'),
                    Some('/') => out.push('/'),
                    Some('u') => {
                        let hex: String = chars.by_ref().take(4).collect();
                        if hex.len() != 4 {
                            return Err("Invalid \\u escape in string argument".to_string());
                        }
                        let code = u16::from_str_radix(&hex, 16)
                            .map_err(|_| format!("Invalid \\u escape '\\u{hex}'"))?;
                        let decoded = char::from_u32(code as u32)
                            .ok_or_else(|| format!("Invalid unicode scalar '\\u{hex}'"))?;
                        out.push(decoded);
                    }
                    Some(other) => {
                        out.push(other);
                    }
                    None => {
                        return Err("Unterminated escape sequence in string argument".to_string());
                    }
                }
            } else if ch == '\'' {
                return Err("Unescaped single quote inside string argument".to_string());
            } else {
                out.push(ch);
            }
        }
        return Ok(out);
    }
    Err("Expected quoted string argument".to_string())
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
                assert!(filter.get_bool("active").unwrap());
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

    #[test]
    fn preserves_key_order_for_raw_command_and_sort() {
        let cmd = parse_mongo_query(r#"{"find": "users", "filter": {"a": 1}}"#).unwrap();
        match cmd {
            MongoOperation::RawCommand { command } => {
                let keys: Vec<&str> = command.keys().map(String::as_str).collect();
                assert_eq!(keys, vec!["find", "filter"]);
            }
            other => panic!("unexpected op: {other:?}"),
        }

        let find = parse_mongo_query(
            r#"db.users.find({}).sort({"year": -1, "name": 1})"#,
        )
        .unwrap();
        match find {
            MongoOperation::Find { sort: Some(sort), .. } => {
                let keys: Vec<&str> = sort.keys().map(String::as_str).collect();
                assert_eq!(keys, vec!["year", "name"]);
            }
            other => panic!("unexpected op: {other:?}"),
        }
    }

    #[test]
    fn handles_dotted_collections_empty_args_escapes_and_brackets() {
        let op = parse_mongo_query(r#"db.system.profile.find({"ns": "a.b"})"#).unwrap();
        assert!(matches!(
            op,
            MongoOperation::Find { collection, .. } if collection == "system.profile"
        ));

        // Empty positional argument must not shift projection into filter
        assert!(parse_mongo_query(r#"db.users.find(, {"a": 1})"#).is_err());

        // Escaped string arg in getCollection & distinct
        let gc = parse_mongo_query(r#"db.getCollection("my\"coll\\1").find({})"#).unwrap();
        assert!(matches!(
            gc,
            MongoOperation::Find { collection, .. } if collection == "my\"coll\\1"
        ));
        let dist = parse_mongo_query(r#"db.users.distinct('user\'s\nfield')"#).unwrap();
        assert!(matches!(
            dist,
            MongoOperation::Distinct { field, .. } if field == "user's\nfield"
        ));

        // Mismatched brackets rejected
        assert!(parse_mongo_query(r#"db.users.find({"a": [1, 2})"#).is_err());
        assert!(parse_mongo_query(r#"db.users.find({"a": 1])"#).is_err());
    }
}
