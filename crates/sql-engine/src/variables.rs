use std::collections::{HashMap, HashSet};
use std::ops::Range;

use dbmng_database::{DatabaseEngine, QueryLanguage};

use crate::lexer::{tokenize, TokenKind};

#[derive(Debug, Clone, PartialEq, Eq)]
struct VarOccurrence {
    name: String,
    range: Range<usize>,
    is_mustache: bool,
}

/// Extract unique variable names (`:param` or `{{var}}`) referenced in `sql`,
/// preserving order of first appearance while ignoring strings, comments,
/// quoted identifiers, and PostgreSQL `::type` casts.
pub fn extract_variables(sql: &str, engine: DatabaseEngine) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for occ in scan_variables(sql, engine) {
        if seen.insert(occ.name.clone()) {
            names.push(occ.name);
        }
    }
    names
}

/// Substitute all `:param` and `{{var}}` occurrences in `sql` using `values`.
///
/// Returns `Err(missing)` if any referenced variable is not present in `values`.
pub fn substitute_variables(
    sql: &str,
    values: &HashMap<String, String>,
    engine: DatabaseEngine,
) -> Result<String, Vec<String>> {
    let occurrences = scan_variables(sql, engine);
    if occurrences.is_empty() {
        return Ok(sql.to_string());
    }

    let mut missing = Vec::new();
    let mut missing_seen = HashSet::new();
    for occ in &occurrences {
        if !values.contains_key(&occ.name) && missing_seen.insert(occ.name.clone()) {
            missing.push(occ.name.clone());
        }
    }
    if !missing.is_empty() {
        return Err(missing);
    }

    let mut out = String::with_capacity(sql.len() + 32);
    let mut cursor = 0usize;
    for occ in occurrences {
        if occ.range.start < cursor {
            continue;
        }
        out.push_str(&sql[cursor..occ.range.start]);
        let raw = &values[&occ.name];
        if engine.query_language() == QueryLanguage::RedisCommand || occ.is_mustache {
            out.push_str(&format_sql_param(raw, engine, occ.is_mustache));
        } else {
            out.push_str(&format_sql_param(raw, engine, false));
        }
        cursor = occ.range.end;
    }
    out.push_str(&sql[cursor..]);
    Ok(out)
}

fn format_sql_param(raw: &str, engine: DatabaseEngine, is_mustache: bool) -> String {
    let trimmed = raw.trim();
    if engine.query_language() == QueryLanguage::RedisCommand {
        return raw.to_string();
    }
    // Pass through NULL, booleans, numbers, or already single-quoted literals.
    if trimmed.eq_ignore_ascii_case("null")
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("false")
        || trimmed.parse::<i64>().is_ok()
        || trimmed.parse::<f64>().is_ok()
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
    {
        return trimmed.to_string();
    }
    // For `{{var}}`, also allow explicit identifier/expression passthrough if empty is quoted.
    if is_mustache && trimmed.is_empty() {
        return "''".to_string();
    }
    format!("'{}'", raw.replace('\'', "''"))
}

fn scan_variables(sql: &str, engine: DatabaseEngine) -> Vec<VarOccurrence> {
    if engine.query_language() == QueryLanguage::RedisCommand {
        return scan_mustache_only(sql, 0);
    }

    // Build sorted list of excluded byte ranges (strings, comments, quoted idents).
    let excluded: Vec<Range<usize>> = tokenize(sql, engine)
        .into_iter()
        .filter(|t| {
            matches!(
                t.kind,
                TokenKind::StringLiteral | TokenKind::Comment | TokenKind::QuotedIdentifier
            )
        })
        .map(|t| t.range)
        .collect();

    let mut out = Vec::new();
    let mut pos = 0usize;
    for ex in &excluded {
        if pos < ex.start {
            scan_sql_segment(&sql[pos..ex.start], pos, &mut out);
        }
        pos = ex.end;
    }
    if pos < sql.len() {
        scan_sql_segment(&sql[pos..], pos, &mut out);
    }
    out
}

fn scan_mustache_only(segment: &str, base: usize) -> Vec<VarOccurrence> {
    let mut out = Vec::new();
    let bytes = segment.as_bytes();
    let mut i = 0usize;
    while i + 4 < bytes.len() {
        if bytes[i] == b'{' && bytes[i + 1] == b'{' {
            let start = i;
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let name_start = j;
            if j < bytes.len() && (bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
                j += 1;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                let name_end = j;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j + 1 < bytes.len() && bytes[j] == b'}' && bytes[j + 1] == b'}' {
                    out.push(VarOccurrence {
                        name: segment[name_start..name_end].to_string(),
                        range: (base + start)..(base + j + 2),
                        is_mustache: true,
                    });
                    i = j + 2;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

fn scan_sql_segment(segment: &str, base: usize, out: &mut Vec<VarOccurrence>) {
    let bytes = segment.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        // 1. `{{var_name}}`
        if i + 4 < bytes.len() && bytes[i] == b'{' && bytes[i + 1] == b'{' {
            let start = i;
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let name_start = j;
            if j < bytes.len() && (bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
                j += 1;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                let name_end = j;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j + 1 < bytes.len() && bytes[j] == b'}' && bytes[j + 1] == b'}' {
                    out.push(VarOccurrence {
                        name: segment[name_start..name_end].to_string(),
                        range: (base + start)..(base + j + 2),
                        is_mustache: true,
                    });
                    i = j + 2;
                    continue;
                }
            }
        }

        // 2. `:param_name` (skip `::cast` and `ident:foo`)
        if bytes[i] == b':' {
            let prev = if i > 0 { Some(bytes[i - 1]) } else { None };
            let next = bytes.get(i + 1).copied();
            let prev_ok = !matches!(
                prev,
                Some(b':') | Some(b'a'..=b'z') | Some(b'A'..=b'Z') | Some(b'0'..=b'9') | Some(b'_')
            );
            if prev_ok
                && let Some(b) = next
                && (b.is_ascii_alphabetic() || b == b'_')
            {
                let start = i;
                let mut j = i + 2;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                out.push(VarOccurrence {
                    name: segment[start + 1..j].to_string(),
                    range: (base + start)..(base + j),
                    is_mustache: false,
                });
                i = j;
                continue;
            }
        }

        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_and_substitutes_params_ignoring_casts_strings_and_comments() {
        let sql = "SELECT 'ignore :str {{nope}}'::text, id FROM users WHERE id = :user_id AND status = {{status}} -- :comment";
        let vars = extract_variables(sql, DatabaseEngine::Postgres);
        assert_eq!(vars, vec!["user_id", "status"]);

        let mut values = HashMap::new();
        values.insert("user_id".to_string(), "42".to_string());
        values.insert("status".to_string(), "active".to_string());
        let rendered = substitute_variables(sql, &values, DatabaseEngine::Postgres).unwrap();
        assert_eq!(
            rendered,
            "SELECT 'ignore :str {{nope}}'::text, id FROM users WHERE id = 42 AND status = 'active' -- :comment"
        );
    }

    #[test]
    fn reports_missing_variables_and_handles_redis() {
        let err = substitute_variables(
            "SELECT * FROM t WHERE a = :a AND b = {{b}}",
            &HashMap::new(),
            DatabaseEngine::Sqlite,
        )
        .unwrap_err();
        assert_eq!(err, vec!["a", "b"]);

        let redis_sql = "GET user:123:{{suffix}}";
        assert_eq!(
            extract_variables(redis_sql, DatabaseEngine::Redis),
            vec!["suffix"]
        );
        let mut map = HashMap::new();
        map.insert("suffix".to_string(), "profile".to_string());
        assert_eq!(
            substitute_variables(redis_sql, &map, DatabaseEngine::Redis).unwrap(),
            "GET user:123:profile"
        );
    }
}
