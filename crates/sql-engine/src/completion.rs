use std::collections::{HashMap, HashSet};

use dbmng_database::{CatalogCache, DatabaseEngine};
use serde::{Deserialize, Serialize};

use crate::dialect::{functions_for, keywords_for};
use crate::lexer::{Token, TokenKind, tokenize};
use crate::statements::statement_at_cursor;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompletionKind {
    Keyword,
    Function,
    Database,
    Namespace,
    Table,
    View,
    Column,
    Alias,
}

impl CompletionKind {
    pub fn badge(&self) -> &'static str {
        match self {
            CompletionKind::Keyword => "KW",
            CompletionKind::Function => "FN",
            CompletionKind::Database => "DB",
            CompletionKind::Namespace => "NS",
            CompletionKind::Table => "TBL",
            CompletionKind::View => "VW",
            CompletionKind::Column => "COL",
            CompletionKind::Alias => "ALS",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionItem {
    pub label: String,
    pub insert_text: String,
    pub kind: CompletionKind,
    pub detail: Option<String>,
    pub score: i32,
}

/// Resolved table reference (e.g., `public.users AS u` -> alias `"u"`, namespace `Some("public")`, table `"users"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableAlias {
    pub namespace: Option<String>,
    pub table: String,
    pub alias: Option<String>,
}

/// Extract table references and aliases from a SQL statement (tolerating incomplete SQL).
pub fn resolve_table_aliases(sql: &str, engine: DatabaseEngine) -> Vec<TableAlias> {
    let tokens: Vec<Token> = tokenize(sql, engine)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .collect();

    let mut aliases = Vec::new();
    let mut i = 0;

    while i < tokens.len() {
        let word = tokens[i].text(sql).to_ascii_uppercase();
        if matches!(word.as_str(), "FROM" | "JOIN" | "UPDATE" | "INTO") {
            i += 1;
            // Parse one or more comma-separated table refs in FROM
            loop {
                if i >= tokens.len() {
                    break;
                }
                if !matches!(
                    tokens[i].kind,
                    TokenKind::Identifier | TokenKind::QuotedIdentifier
                ) {
                    break;
                }

                let first = tokens[i].unquoted_ident(sql);
                let (namespace, table) = if i + 2 < tokens.len()
                    && tokens[i + 1].text(sql) == "."
                    && matches!(
                        tokens[i + 2].kind,
                        TokenKind::Identifier | TokenKind::QuotedIdentifier
                    ) {
                    let tbl = tokens[i + 2].unquoted_ident(sql);
                    i += 3;
                    (Some(first), tbl)
                } else {
                    i += 1;
                    (None, first)
                };

                // Optional `AS alias` or bare `alias`
                let mut alias = None;
                if i < tokens.len() {
                    if tokens[i].kind == TokenKind::Keyword
                        && tokens[i].text(sql).eq_ignore_ascii_case("AS")
                        && i + 1 < tokens.len()
                        && matches!(
                            tokens[i + 1].kind,
                            TokenKind::Identifier | TokenKind::QuotedIdentifier
                        )
                    {
                        alias = Some(tokens[i + 1].unquoted_ident(sql));
                        i += 2;
                    } else if matches!(
                        tokens[i].kind,
                        TokenKind::Identifier | TokenKind::QuotedIdentifier
                    ) {
                        alias = Some(tokens[i].unquoted_ident(sql));
                        i += 1;
                    }
                }

                aliases.push(TableAlias {
                    namespace,
                    table,
                    alias,
                });

                // Continue if comma-separated in FROM clause
                if word == "FROM" && i < tokens.len() && tokens[i].text(sql) == "," {
                    i += 1;
                    continue;
                }
                break;
            }
        } else {
            i += 1;
        }
    }

    aliases
}

/// Generate context-aware SQL completions at `cursor_offset` using cached catalog metadata.
pub fn complete(
    sql: &str,
    cursor_offset: usize,
    engine: DatabaseEngine,
    catalog: Option<&CatalogCache>,
) -> Vec<CompletionItem> {
    let mut clamped = cursor_offset.min(sql.len());
    while clamped > 0 && !sql.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let before_cursor = &sql[..clamped];

    // Extract current identifier prefix and optional qualifier before `.`
    let (qualifier, prefix) = extract_completion_prefix(before_cursor);
    let prefix_lower = prefix.to_ascii_lowercase();

    // Determine active statement for alias resolution
    let active_stmt_sql = statement_at_cursor(sql, clamped, engine)
        .map(|s| s.sql)
        .unwrap_or_else(|| sql.to_string());
    let table_refs = resolve_table_aliases(&active_stmt_sql, engine);

    let mut alias_map: HashMap<String, &TableAlias> = HashMap::new();
    for tr in &table_refs {
        if let Some(a) = &tr.alias {
            alias_map.insert(a.to_ascii_lowercase(), tr);
        }
        alias_map.insert(tr.table.to_ascii_lowercase(), tr);
    }

    let mut items = Vec::new();
    let mut seen = HashSet::new();

    // Case 1: Qualified completion `qualifier.<prefix>`
    if let Some(qual) = qualifier {
        let qual_lower = qual.to_ascii_lowercase();
        if let Some(cat) = catalog {
            // 1a. Alias or table name -> suggest columns
            if let Some(tr) = alias_map.get(&qual_lower) {
                for col in cat.find_columns(tr.namespace.as_deref(), &tr.table) {
                    push_if_matches(
                        &mut items,
                        &mut seen,
                        &prefix_lower,
                        CompletionItem {
                            label: col.name.clone(),
                            insert_text: col.name.clone(),
                            kind: CompletionKind::Column,
                            detail: Some(format!("{} ({})", col.data_type, tr.table)),
                            score: 100,
                        },
                    );
                }
            }

            // 1b. Direct table name -> suggest columns
            for col in cat.find_columns(None, &qual) {
                push_if_matches(
                    &mut items,
                    &mut seen,
                    &prefix_lower,
                    CompletionItem {
                        label: col.name.clone(),
                        insert_text: col.name.clone(),
                        kind: CompletionKind::Column,
                        detail: Some(col.data_type.clone()),
                        score: 95,
                    },
                );
            }

            // 1c. Namespace or database name -> suggest tables/views in that namespace
            for tbl in cat.all_tables() {
                if tbl.namespace.eq_ignore_ascii_case(&qual)
                    || tbl.database.eq_ignore_ascii_case(&qual)
                {
                    let kind = match tbl.kind {
                        dbmng_database::TableKind::View
                        | dbmng_database::TableKind::MaterializedView => CompletionKind::View,
                        dbmng_database::TableKind::Table
                        | dbmng_database::TableKind::Key
                        | dbmng_database::TableKind::Collection => CompletionKind::Table,
                    };
                    push_if_matches(
                        &mut items,
                        &mut seen,
                        &prefix_lower,
                        CompletionItem {
                            label: tbl.name.clone(),
                            insert_text: tbl.name.clone(),
                            kind,
                            detail: Some(tbl.namespace.clone()),
                            score: 90,
                        },
                    );
                }
            }
        }
        items.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.label.cmp(&b.label)));
        return items;
    }

    // Case 2: Unqualified completion — determine SQL clause context
    let clause = detect_clause(before_cursor, engine);

    if let Some(cat) = catalog {
        match clause {
            ClauseContext::TablePosition => {
                for db in &cat.databases {
                    push_if_matches(
                        &mut items,
                        &mut seen,
                        &prefix_lower,
                        CompletionItem {
                            label: db.name.clone(),
                            insert_text: db.name.clone(),
                            kind: CompletionKind::Database,
                            detail: Some("database".into()),
                            score: 70,
                        },
                    );
                }
                for ns_list in cat.namespaces.values() {
                    for ns in ns_list {
                        if !ns.is_system {
                            push_if_matches(
                                &mut items,
                                &mut seen,
                                &prefix_lower,
                                CompletionItem {
                                    label: ns.name.clone(),
                                    insert_text: ns.name.clone(),
                                    kind: CompletionKind::Namespace,
                                    detail: Some("schema".into()),
                                    score: 80,
                                },
                            );
                        }
                    }
                }
                for tbl in cat.all_tables() {
                    let kind = match tbl.kind {
                        dbmng_database::TableKind::View
                        | dbmng_database::TableKind::MaterializedView => CompletionKind::View,
                        dbmng_database::TableKind::Table
                        | dbmng_database::TableKind::Key
                        | dbmng_database::TableKind::Collection => CompletionKind::Table,
                    };
                    push_if_matches(
                        &mut items,
                        &mut seen,
                        &prefix_lower,
                        CompletionItem {
                            label: tbl.name.clone(),
                            insert_text: tbl.name.clone(),
                            kind,
                            detail: Some(tbl.namespace.clone()),
                            score: 100,
                        },
                    );
                }
            }
            ClauseContext::JoinOn | ClauseContext::ColumnOrExpr => {
                if clause == ClauseContext::JoinOn && table_refs.len() >= 2 {
                    push_fk_join_suggestions(
                        &table_refs,
                        cat,
                        &prefix_lower,
                        &mut items,
                        &mut seen,
                    );
                }
                // Columns from tables referenced in the current statement get highest priority
                for tr in &table_refs {
                    if let Some(alias) = &tr.alias {
                        push_if_matches(
                            &mut items,
                            &mut seen,
                            &prefix_lower,
                            CompletionItem {
                                label: alias.clone(),
                                insert_text: alias.clone(),
                                kind: CompletionKind::Alias,
                                detail: Some(format!("alias for {}", tr.table)),
                                score: 95,
                            },
                        );
                    }
                    for col in cat.find_columns(tr.namespace.as_deref(), &tr.table) {
                        push_if_matches(
                            &mut items,
                            &mut seen,
                            &prefix_lower,
                            CompletionItem {
                                label: col.name.clone(),
                                insert_text: col.name.clone(),
                                kind: CompletionKind::Column,
                                detail: Some(format!("{} ({})", col.data_type, tr.table)),
                                score: 100,
                            },
                        );
                    }
                }
                // Also include tables at lower score
                for tbl in cat.all_tables() {
                    push_if_matches(
                        &mut items,
                        &mut seen,
                        &prefix_lower,
                        CompletionItem {
                            label: tbl.name.clone(),
                            insert_text: tbl.name.clone(),
                            kind: CompletionKind::Table,
                            detail: Some(tbl.namespace.clone()),
                            score: 60,
                        },
                    );
                }
            }
            ClauseContext::General => {
                for tbl in cat.all_tables() {
                    push_if_matches(
                        &mut items,
                        &mut seen,
                        &prefix_lower,
                        CompletionItem {
                            label: tbl.name.clone(),
                            insert_text: tbl.name.clone(),
                            kind: CompletionKind::Table,
                            detail: Some(tbl.namespace.clone()),
                            score: 65,
                        },
                    );
                }
            }
        }
    }

    // Add functions and keywords
    if matches!(clause, ClauseContext::ColumnOrExpr | ClauseContext::General) {
        for (fn_name, sig) in functions_for(engine) {
            push_if_matches(
                &mut items,
                &mut seen,
                &prefix_lower,
                CompletionItem {
                    label: fn_name.to_string(),
                    insert_text: format!("{fn_name}()"),
                    kind: CompletionKind::Function,
                    detail: Some(sig.to_string()),
                    score: 50,
                },
            );
        }
    }

    for kw in keywords_for(engine) {
        push_if_matches(
            &mut items,
            &mut seen,
            &prefix_lower,
            CompletionItem {
                label: kw.to_string(),
                insert_text: kw.to_string(),
                kind: CompletionKind::Keyword,
                detail: None,
                score: 40,
            },
        );
    }

    items.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.label.cmp(&b.label)));
    items.truncate(50);
    items
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClauseContext {
    TablePosition,
    JoinOn,
    ColumnOrExpr,
    General,
}

fn detect_clause(before_cursor: &str, engine: DatabaseEngine) -> ClauseContext {
    let tokens: Vec<Token> = tokenize(before_cursor, engine)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .collect();

    for tok in tokens.iter().rev() {
        if tok.kind == TokenKind::Semicolon {
            return ClauseContext::General;
        }
        if tok.kind == TokenKind::Keyword {
            match tok.text(before_cursor).to_ascii_uppercase().as_str() {
                "FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE" => {
                    return ClauseContext::TablePosition;
                }
                "ON" => {
                    return ClauseContext::JoinOn;
                }
                "SELECT" | "WHERE" | "AND" | "OR" | "BY" | "HAVING" | "SET" => {
                    return ClauseContext::ColumnOrExpr;
                }
                _ => {}
            }
        }
    }
    ClauseContext::General
}

/// Suggest foreign-key-based `a.fk_col = b.pk_col` join conditions between tables
/// referenced in the current statement (supporting both FK directions and multi-column FKs).
fn push_fk_join_suggestions(
    table_refs: &[TableAlias],
    cat: &CatalogCache,
    prefix_lower: &str,
    items: &mut Vec<CompletionItem>,
    seen: &mut HashSet<(String, &'static str)>,
) {
    fn qualifier_of(tr: &TableAlias) -> &str {
        tr.alias.as_deref().unwrap_or(tr.table.as_str())
    }

    for (i, left) in table_refs.iter().enumerate() {
        for (j, right) in table_refs.iter().enumerate() {
            if i == j {
                continue;
            }
            for fk in cat.find_foreign_keys(left.namespace.as_deref(), &left.table) {
                if !fk.referenced_table.eq_ignore_ascii_case(&right.table) {
                    continue;
                }
                if fk.columns.is_empty() || fk.columns.len() != fk.referenced_columns.len() {
                    continue;
                }
                let lq = qualifier_of(left);
                let rq = qualifier_of(right);
                let expr = fk
                    .columns
                    .iter()
                    .zip(fk.referenced_columns.iter())
                    .map(|(lc, rc)| format!("{lq}.{lc} = {rq}.{rc}"))
                    .collect::<Vec<_>>()
                    .join(" AND ");
                push_if_matches(
                    items,
                    seen,
                    prefix_lower,
                    CompletionItem {
                        label: expr.clone(),
                        insert_text: expr,
                        kind: CompletionKind::Column,
                        detail: Some(format!("FK {}", fk.name)),
                        score: 120,
                    },
                );
            }
        }
    }
}

fn extract_completion_prefix(before_cursor: &str) -> (Option<String>, String) {
    let bytes = before_cursor.as_bytes();
    let mut i = bytes.len();
    while i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
        i -= 1;
    }
    let prefix = before_cursor[i..].to_string();

    if i > 0 && bytes[i - 1] == b'.' {
        let dot_pos = i - 1;
        let mut j = dot_pos;
        while j > 0
            && (bytes[j - 1].is_ascii_alphanumeric()
                || bytes[j - 1] == b'_'
                || bytes[j - 1] == b'"'
                || bytes[j - 1] == b'`')
        {
            j -= 1;
        }
        let raw_qual = before_cursor[j..dot_pos].trim_matches(|c| c == '"' || c == '`');
        if !raw_qual.is_empty() {
            return (Some(raw_qual.to_string()), prefix);
        }
    }

    (None, prefix)
}

fn push_if_matches(
    out: &mut Vec<CompletionItem>,
    seen: &mut HashSet<(String, &'static str)>,
    prefix_lower: &str,
    mut item: CompletionItem,
) {
    let label_lower = item.label.to_ascii_lowercase();
    if !prefix_lower.is_empty() {
        if label_lower.starts_with(prefix_lower) {
            item.score += 20;
        } else if label_lower.contains(prefix_lower) {
            item.score += 5;
        } else {
            return;
        }
    }
    if seen.insert((label_lower, item.kind.badge())) {
        out.push(item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_handles_mid_multibyte_cursor_offset_without_panic() {
        let sql = "SELECT 'café🚀' FROM users WHERE id = 1";
        let emoji_start = sql.find('🚀').unwrap();
        for offset in emoji_start..=(emoji_start + '🚀'.len_utf8()) {
            let _ = complete(sql, offset, DatabaseEngine::Postgres, None);
        }
    }
}
