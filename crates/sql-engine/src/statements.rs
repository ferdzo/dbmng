use std::ops::Range;

use dbmng_database::{DatabaseEngine, QueryLanguage};

use crate::lexer::{Token, TokenKind, tokenize};

/// A single SQL statement's byte range and trimmed text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementSpan {
    pub range: Range<usize>,
    pub sql: String,
}

/// Result of incremental statement extraction from a streaming buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncrementalSplit {
    /// Complete statements ready to execute.
    pub statements: Vec<StatementSpan>,
    /// Number of leading bytes in the input buffer that have been fully consumed
    /// (including terminating delimiters) and can be drained.
    pub consumed_bytes: usize,
}

/// Split a script into individual statements/commands using the engine's query language.
/// For SQL engines, splits on `;` while respecting strings, comments, and dollar-quoted blocks.
/// For Redis/Valkey command engines, splits newline-delimited commands skipping blank/comment lines.
pub fn split_statements(sql: &str, engine: DatabaseEngine) -> Vec<StatementSpan> {
    extract_complete_statements(sql, engine, true).statements
}

/// Extract only statements that are lexically complete from `input`.
///
/// For SQL engines, a statement is only complete when terminated by a top-level
/// `TokenKind::Semicolon` outside strings, dollar-quoted blocks, quoted identifiers,
/// comments, and compound `BEGIN ... END` DDL bodies (such as `CREATE TRIGGER`,
/// `CREATE PROCEDURE`, `CREATE FUNCTION`, and `CREATE EVENT`) — unless `eof` is `true`,
/// in which case any trailing statement is flushed.
///
/// For newline-delimited command engines (e.g. Redis/Valkey), only lines ending
/// with `\n` are emitted until `eof` is `true`.
pub fn extract_complete_statements(
    sql: &str,
    engine: DatabaseEngine,
    eof: bool,
) -> IncrementalSplit {
    if engine.query_language() == QueryLanguage::RedisCommand {
        return extract_complete_line_commands(sql, eof);
    }

    let tokens = tokenize(sql, engine);
    let sig_tokens: Vec<&Token> = tokens
        .iter()
        .filter(|tok| !matches!(tok.kind, TokenKind::Whitespace | TokenKind::Comment))
        .collect();

    let mut statements = Vec::new();
    let mut stmt_start: Option<usize> = None;
    let mut stmt_end: usize = 0;
    let mut stmt_sig_start: usize = 0;
    let mut paren_depth: usize = 0;
    let mut block_stack: Vec<BlockKind> = Vec::new();
    let mut consumed_bytes: usize = 0;

    let mut idx = 0usize;
    while idx < sig_tokens.len() {
        let tok = sig_tokens[idx];
        match tok.kind {
            TokenKind::Semicolon => {
                if block_stack.is_empty() {
                    if let Some(start) = stmt_start.take() {
                        let slice = sql[start..stmt_end].trim();
                        if !slice.is_empty() {
                            statements.push(StatementSpan {
                                range: start..stmt_end,
                                sql: slice.to_string(),
                            });
                        }
                    }
                    stmt_sig_start = idx + 1;
                    paren_depth = 0;
                    block_stack.clear();
                    consumed_bytes = tok.range.end;
                } else {
                    stmt_end = tok.range.end;
                }
            }
            _ => {
                if stmt_start.is_none() {
                    stmt_start = Some(tok.range.start);
                    stmt_sig_start = idx;
                    paren_depth = 0;
                    block_stack.clear();
                }
                stmt_end = tok.range.end;

                if tok.kind == TokenKind::Punctuation {
                    match tok.text(sql) {
                        "(" => paren_depth += 1,
                        ")" => paren_depth = paren_depth.saturating_sub(1),
                        _ => {}
                    }
                } else if is_word_token(tok) {
                    let prev_tok = (idx > stmt_sig_start).then(|| sig_tokens[idx - 1]);
                    let is_qualified = prev_tok
                        .is_some_and(|p| p.kind == TokenKind::Punctuation && p.text(sql) == ".");

                    if !is_qualified {
                        let next_tok = sig_tokens.get(idx + 1).copied();
                        let word = tok.text(sql);

                        if word.eq_ignore_ascii_case("BEGIN") {
                            let is_block_begin = paren_depth == 0
                                && !is_non_block_begin_prev(prev_tok, sql)
                                && !is_transaction_begin_next(next_tok, sql)
                                && (!block_stack.is_empty()
                                    || is_compound_ddl_header(
                                        &sig_tokens[stmt_sig_start..idx],
                                        sql,
                                    ));
                            if is_block_begin {
                                block_stack.push(BlockKind::Begin);
                            }
                        } else if word.eq_ignore_ascii_case("CASE") {
                            if !block_stack.is_empty() {
                                block_stack.push(BlockKind::Case(paren_depth));
                            }
                        } else if word.eq_ignore_ascii_case("END") && !block_stack.is_empty() {
                            if next_tok.is_some_and(|n| word_eq(n, sql, "CASE")) {
                                if matches!(block_stack.last(), Some(BlockKind::Case(d)) if *d == paren_depth)
                                {
                                    block_stack.pop();
                                }
                                idx += 1;
                                stmt_end = sig_tokens[idx].range.end;
                            } else if paren_depth == 0
                                && is_non_begin_end_follower(
                                    next_tok,
                                    sig_tokens.get(idx + 2).copied(),
                                    sql,
                                )
                            {
                                idx += 1;
                                stmt_end = sig_tokens[idx].range.end;
                            } else {
                                match block_stack.last() {
                                    Some(BlockKind::Case(d)) if *d == paren_depth => {
                                        block_stack.pop();
                                    }
                                    Some(BlockKind::Begin) if paren_depth == 0 => {
                                        block_stack.pop();
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
        }
        idx += 1;
    }

    if eof {
        if let Some(start) = stmt_start {
            let slice = sql[start..stmt_end].trim();
            if !slice.is_empty() {
                statements.push(StatementSpan {
                    range: start..stmt_end,
                    sql: slice.to_string(),
                });
            }
        }
        consumed_bytes = sql.len();
    }

    IncrementalSplit {
        statements,
        consumed_bytes,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Begin,
    Case(usize),
}

fn is_word_token(tok: &Token) -> bool {
    matches!(tok.kind, TokenKind::Keyword | TokenKind::Identifier)
}

fn word_eq(tok: &Token, sql: &str, expected: &str) -> bool {
    is_word_token(tok) && tok.text(sql).eq_ignore_ascii_case(expected)
}

fn is_word_in(tok: &Token, sql: &str, candidates: &[&str]) -> bool {
    if !is_word_token(tok) {
        return false;
    }
    let text = tok.text(sql);
    candidates.iter().any(|c| text.eq_ignore_ascii_case(c))
}

fn is_non_block_begin_prev(prev_tok: Option<&Token>, sql: &str) -> bool {
    let Some(prev) = prev_tok else {
        return false;
    };
    if prev.kind == TokenKind::Punctuation && prev.text(sql) == "," {
        return true;
    }
    if prev.kind == TokenKind::Operator && prev.text(sql) != ":" {
        return true;
    }
    is_word_in(
        prev,
        sql,
        &[
            "SELECT",
            "FROM",
            "WHERE",
            "WHEN",
            "AND",
            "OR",
            "SET",
            "INTO",
            "VALUES",
            "ON",
            "OF",
            "BY",
            "TRIGGER",
            "PROCEDURE",
            "PROC",
            "FUNCTION",
            "EVENT",
            "EXISTS",
            "TABLE",
            "VIEW",
            "COLUMN",
            "DECLARE",
            "RETURN",
        ],
    )
}

fn is_transaction_begin_next(next_tok: Option<&Token>, sql: &str) -> bool {
    let Some(next) = next_tok else {
        return false;
    };
    if next.kind == TokenKind::Semicolon {
        return true;
    }
    is_word_in(
        next,
        sql,
        &[
            "TRANSACTION",
            "TRAN",
            "WORK",
            "DEFERRED",
            "IMMEDIATE",
            "EXCLUSIVE",
            "DISTRIBUTED",
            "ISOLATION",
            "READ",
        ],
    )
}

fn is_non_begin_end_follower(
    next_tok: Option<&Token>,
    after_next: Option<&Token>,
    sql: &str,
) -> bool {
    let Some(next) = next_tok else {
        return false;
    };
    if is_word_in(next, sql, &["IF", "LOOP", "WHILE", "REPEAT"]) {
        return true;
    }
    word_eq(next, sql, "FOR")
        && !after_next.is_some_and(|tok| is_word_in(tok, sql, &["UPDATE", "SHARE", "KEY", "NO"]))
}

fn skip_definer_clause(header: &[&Token], pos: usize, sql: &str) -> Option<usize> {
    if pos + 2 >= header.len()
        || !word_eq(header[pos], sql, "DEFINER")
        || header[pos + 1].kind != TokenKind::Operator
        || header[pos + 1].text(sql) != "="
    {
        return None;
    }

    let mut p = pos + 2;
    if word_eq(header[p], sql, "CURRENT_USER") {
        p += 1;
        if p + 1 < header.len() && header[p].text(sql) == "(" && header[p + 1].text(sql) == ")" {
            p += 2;
        }
    } else {
        p += 1;
        if p + 1 < header.len() && header[p].text(sql) == "@" {
            p += 2;
        }
    }
    Some(p)
}

fn is_compound_ddl_header(header: &[&Token], sql: &str) -> bool {
    let Some(first) = header.first().copied() else {
        return false;
    };
    let targets = [
        "TRIGGER",
        "PROCEDURE",
        "PROC",
        "FUNCTION",
        "EVENT",
        "PACKAGE",
    ];

    if word_eq(first, sql, "CREATE") {
        let mut pos = 1usize;
        while pos < header.len() {
            if pos + 1 < header.len()
                && word_eq(header[pos], sql, "OR")
                && (word_eq(header[pos + 1], sql, "REPLACE")
                    || word_eq(header[pos + 1], sql, "ALTER"))
            {
                pos += 2;
            } else if is_word_in(
                header[pos],
                sql,
                &[
                    "TEMP",
                    "TEMPORARY",
                    "CONSTRAINT",
                    "AGGREGATE",
                    "EDITIONABLE",
                    "NONEDITIONABLE",
                ],
            ) {
                pos += 1;
            } else if let Some(next_pos) = skip_definer_clause(header, pos, sql) {
                pos = next_pos;
            } else {
                break;
            }
        }
        return header
            .get(pos)
            .is_some_and(|tok| is_word_in(tok, sql, &targets));
    }

    if word_eq(first, sql, "ALTER") {
        let pos = skip_definer_clause(header, 1, sql).unwrap_or(1);
        return header
            .get(pos)
            .is_some_and(|tok| is_word_in(tok, sql, &targets));
    }

    false
}

/// Return the SQL statement at or immediately before `cursor_offset` (in bytes).
pub fn statement_at_cursor(
    sql: &str,
    cursor_offset: usize,
    engine: DatabaseEngine,
) -> Option<StatementSpan> {
    let statements = split_statements(sql, engine);
    if statements.is_empty() {
        return None;
    }

    let clamped = cursor_offset.min(sql.len());

    // 1. Exact containment (including end of statement)
    if let Some(stmt) = statements
        .iter()
        .find(|s| clamped >= s.range.start && clamped <= s.range.end)
    {
        return Some(stmt.clone());
    }

    // 2. Immediately after a statement (e.g., cursor right after `;` or trailing whitespace)
    if let Some(stmt) = statements.iter().rev().find(|s| s.range.end <= clamped) {
        return Some(stmt.clone());
    }

    // 3. Cursor before the first statement -> select the first statement
    statements.into_iter().next()
}

/// Split newline-delimited commands (e.g. Redis / Valkey CLI), skipping blank lines
/// and `#` / `--` comment lines while preserving exact byte offsets.
fn extract_complete_line_commands(input: &str, eof: bool) -> IncrementalSplit {
    let mut statements = Vec::new();
    let mut offset = 0usize;
    let mut consumed_bytes = 0usize;
    for raw_line in input.split_inclusive('\n') {
        let ends_with_nl = raw_line.ends_with('\n');
        if !ends_with_nl && !eof {
            break;
        }
        let line_no_nl = raw_line.trim_end_matches(['\r', '\n']);
        let leading_ws = line_no_nl.len() - line_no_nl.trim_start().len();
        let trimmed = line_no_nl.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with("--") {
            let start = offset + leading_ws;
            let end = start + trimmed.len();
            statements.push(StatementSpan {
                range: start..end,
                sql: trimmed.to_string(),
            });
        }
        offset += raw_line.len();
        consumed_bytes = offset;
    }
    IncrementalSplit {
        statements,
        consumed_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_split_holds_unclosed_multiline_string_with_semicolon() {
        let mut buf = String::from("INSERT INTO t VALUES ('first;\n");
        let first = extract_complete_statements(&buf, DatabaseEngine::Sqlite, false);
        assert!(first.statements.is_empty());
        assert_eq!(first.consumed_bytes, 0);

        buf.push_str("second');\n");
        let second = extract_complete_statements(&buf, DatabaseEngine::Sqlite, false);
        assert_eq!(second.statements.len(), 1);
        assert_eq!(
            second.statements[0].sql,
            "INSERT INTO t VALUES ('first;\nsecond')"
        );
        buf.drain(..second.consumed_bytes);
        assert_eq!(buf, "\n");
    }

    #[test]
    fn incremental_split_holds_unclosed_block_comment_and_dollar_quote() {
        let comment = "/* semicolons;\n";
        let r1 = extract_complete_statements(comment, DatabaseEngine::Postgres, false);
        assert!(r1.statements.is_empty());
        assert_eq!(r1.consumed_bytes, 0);

        let dollar = "CREATE FUNCTION f() RETURNS int AS $$\nSELECT 1;\n";
        let r2 = extract_complete_statements(dollar, DatabaseEngine::Postgres, false);
        assert!(r2.statements.is_empty());
        assert_eq!(r2.consumed_bytes, 0);

        let dollar_done = format!("{dollar}$$ LANGUAGE SQL;\n");
        let r3 = extract_complete_statements(&dollar_done, DatabaseEngine::Postgres, false);
        assert_eq!(r3.statements.len(), 1);
        assert!(r3.statements[0].sql.contains("SELECT 1;"));
    }

    #[test]
    fn incremental_split_flushes_trailing_statement_only_at_eof() {
        let input = "SELECT 1; -- trailing comment;\nSELECT 2";
        let mid = extract_complete_statements(input, DatabaseEngine::Sqlite, false);
        assert_eq!(mid.statements.len(), 1);
        assert_eq!(mid.statements[0].sql, "SELECT 1");

        let rest = &input[mid.consumed_bytes..];
        let end = extract_complete_statements(rest, DatabaseEngine::Sqlite, true);
        assert_eq!(end.statements.len(), 1);
        assert_eq!(end.statements[0].sql, "SELECT 2");
        assert_eq!(end.consumed_bytes, rest.len());
    }

    #[test]
    fn incremental_split_redis_waits_for_newline_until_eof() {
        let input = "GET a\nSET b 1";
        let mid = extract_complete_statements(input, DatabaseEngine::Redis, false);
        assert_eq!(mid.statements.len(), 1);
        assert_eq!(mid.statements[0].sql, "GET a");

        let rest = &input[mid.consumed_bytes..];
        let end = extract_complete_statements(rest, DatabaseEngine::Redis, true);
        assert_eq!(end.statements.len(), 1);
        assert_eq!(end.statements[0].sql, "SET b 1");
    }

    #[test]
    fn splits_sqlite_create_trigger_with_internal_semicolons() {
        let sql = "CREATE TRIGGER trg_orders_insert AFTER INSERT ON orders BEGIN SELECT 1; END;";
        let stmts = split_statements(sql, DatabaseEngine::Sqlite);
        assert_eq!(stmts.len(), 1);
        assert_eq!(
            stmts[0].sql,
            "CREATE TRIGGER trg_orders_insert AFTER INSERT ON orders BEGIN SELECT 1; END"
        );

        let multi = r#"
            CREATE TABLE orders (id INT);
            CREATE TRIGGER trg_orders_audit
            AFTER INSERT ON orders
            BEGIN
                INSERT INTO audit (order_id) VALUES (NEW.id);
                UPDATE stats SET total = total + 1;
            END;
            INSERT INTO orders VALUES (1);
        "#;
        let stmts = split_statements(multi, DatabaseEngine::Sqlite);
        assert_eq!(stmts.len(), 3);
        assert!(stmts[0].sql.starts_with("CREATE TABLE orders"));
        assert!(stmts[1].sql.starts_with("CREATE TRIGGER trg_orders_audit"));
        assert!(stmts[1].sql.contains("INSERT INTO audit"));
        assert!(stmts[1].sql.contains("UPDATE stats"));
        assert!(stmts[1].sql.ends_with("END"));
        assert_eq!(stmts[2].sql, "INSERT INTO orders VALUES (1)");
    }

    #[test]
    fn splits_sqlite_temp_trigger_with_case_expressions() {
        let sql = r#"
            CREATE TEMP TRIGGER trg_temp
            AFTER INSERT ON orders
            WHEN (CASE WHEN NEW.id > 0 THEN 1 ELSE 0 END = 1)
            BEGIN
                INSERT INTO audit (label)
                VALUES (
                    CASE
                        WHEN NEW.id > 10 THEN
                            CASE WHEN NEW.id > 100 THEN 'big' ELSE 'medium' END
                        ELSE 'small'
                    END
                );
                SELECT 1;
            END;
            CREATE TEMPORARY TRIGGER trg_tmp2
            BEFORE DELETE ON orders
            BEGIN
                SELECT 2;
            END;
            SELECT 3;
        "#;
        let stmts = split_statements(sql, DatabaseEngine::Sqlite);
        assert_eq!(stmts.len(), 3);
        assert!(stmts[0].sql.starts_with("CREATE TEMP TRIGGER trg_temp"));
        assert!(stmts[0].sql.contains("SELECT 1;"));
        assert!(stmts[0].sql.ends_with("END"));
        assert!(
            stmts[1]
                .sql
                .starts_with("CREATE TEMPORARY TRIGGER trg_tmp2")
        );
        assert!(stmts[1].sql.ends_with("END"));
        assert_eq!(stmts[2].sql, "SELECT 3");
    }

    #[test]
    fn standalone_transactions_still_split_normally() {
        let cases = [
            "BEGIN; SELECT 1; COMMIT;",
            "BEGIN TRANSACTION; SELECT 1; END TRANSACTION;",
            "BEGIN IMMEDIATE; INSERT INTO t VALUES (1); COMMIT;",
        ];
        for sql in cases {
            let stmts = split_statements(sql, DatabaseEngine::Sqlite);
            assert_eq!(stmts.len(), 3, "unexpected split for: {sql} -> {stmts:?}");
        }
    }

    #[test]
    fn trigger_handles_identifier_and_literal_collisions() {
        let sql = r#"
            CREATE TRIGGER trg_collide
            AFTER INSERT ON events
            BEGIN
                INSERT INTO logs (begin, end, note)
                VALUES (NEW.begin, NEW.end, 'BEGIN; END;');
                -- BEGIN; END;
                /* CASE WHEN 1 THEN 2 END; */
                SELECT "BEGIN", "END" FROM logs;
            END;
            INSERT INTO t (begin, end) VALUES (1, 2);
            SELECT 42;
        "#;
        let stmts = split_statements(sql, DatabaseEngine::Sqlite);
        assert_eq!(stmts.len(), 3);
        assert!(stmts[0].sql.starts_with("CREATE TRIGGER trg_collide"));
        assert!(stmts[0].sql.ends_with("END"));
        assert_eq!(stmts[1].sql, "INSERT INTO t (begin, end) VALUES (1, 2)");
        assert_eq!(stmts[2].sql, "SELECT 42");
    }

    #[test]
    fn splits_mysql_compound_ddl_blocks() {
        let sql = r#"
            CREATE DEFINER = 'admin'@'localhost' TRIGGER trg_my
            AFTER INSERT ON orders FOR EACH ROW
            BEGIN
                IF NEW.total > 0 THEN
                    UPDATE summary SET total = total + NEW.total;
                END IF;
            END;
            CREATE DEFINER = CURRENT_USER() PROCEDURE proc_demo()
            lbl: BEGIN
                DECLARE i INT DEFAULT 0;
                BEGIN
                    CASE i
                        WHEN 1 THEN
                            IF i = 1 THEN
                                SELECT 1;
                            END IF;
                        ELSE
                            SELECT 2;
                    END CASE;
                END;
                LOOP
                    LEAVE lbl;
                END LOOP;
                WHILE i < 3 DO
                    SET i = i + 1;
                END WHILE;
                REPEAT
                    SET i = i + 1;
                UNTIL i > 5
                END REPEAT;
                FOR rec IN (SELECT 1) DO
                    SELECT 1;
                END FOR;
            END lbl;
            CREATE FUNCTION fn_add(a INT, b INT) RETURNS INT
            BEGIN
                RETURN CASE WHEN a > b THEN a ELSE b END;
            END;
            CREATE EVENT ev_cleanup ON SCHEDULE EVERY 1 DAY
            DO
            BEGIN
                DELETE FROM logs WHERE old = 1;
                SELECT 1;
            END;
            SELECT 'done';
        "#;
        let stmts = split_statements(sql, DatabaseEngine::MySql);
        assert_eq!(stmts.len(), 5, "got: {stmts:#?}");
        assert!(stmts[0].sql.contains("TRIGGER trg_my"));
        assert!(stmts[0].sql.ends_with("END"));
        assert!(stmts[1].sql.contains("PROCEDURE proc_demo"));
        assert!(stmts[1].sql.ends_with("END lbl"));
        assert!(stmts[2].sql.contains("FUNCTION fn_add"));
        assert!(stmts[2].sql.ends_with("END"));
        assert!(stmts[3].sql.contains("EVENT ev_cleanup"));
        assert!(stmts[3].sql.ends_with("END"));
        assert_eq!(stmts[4].sql, "SELECT 'done'");
    }

    #[test]
    fn splits_postgres_begin_atomic_function_and_regular_trigger() {
        let sql = r#"
            CREATE OR REPLACE FUNCTION f_abs(x int)
            RETURNS int
            LANGUAGE SQL
            BEGIN ATOMIC
                SELECT CASE WHEN x < 0 THEN -x ELSE x END;
                SELECT 1;
            END;
            CREATE TRIGGER trg_pg AFTER INSERT ON orders
            FOR EACH ROW EXECUTE FUNCTION notify_order();
            BEGIN;
            SELECT 1;
            COMMIT;
        "#;
        let stmts = split_statements(sql, DatabaseEngine::Postgres);
        assert_eq!(stmts.len(), 5, "got: {stmts:#?}");
        assert!(stmts[0].sql.starts_with("CREATE OR REPLACE FUNCTION f_abs"));
        assert!(stmts[0].sql.contains("SELECT 1;"));
        assert!(stmts[0].sql.ends_with("END"));
        assert!(stmts[1].sql.starts_with("CREATE TRIGGER trg_pg"));
        assert_eq!(stmts[2].sql, "BEGIN");
        assert_eq!(stmts[3].sql, "SELECT 1");
        assert_eq!(stmts[4].sql, "COMMIT");
    }

    #[test]
    fn splits_mssql_procedure_with_begin_transaction_and_try_catch() {
        let sql = r#"
            CREATE PROCEDURE dbo.p_demo
            AS
            BEGIN
                BEGIN TRANSACTION;
                BEGIN TRY
                    INSERT INTO t VALUES (1);
                END TRY
                BEGIN CATCH
                    SELECT 1;
                END CATCH
                COMMIT;
            END;
            SELECT 2;
        "#;
        let stmts = split_statements(sql, DatabaseEngine::Mssql);
        assert_eq!(stmts.len(), 2, "got: {stmts:#?}");
        assert!(stmts[0].sql.starts_with("CREATE PROCEDURE dbo.p_demo"));
        assert!(stmts[0].sql.contains("COMMIT;"));
        assert!(stmts[0].sql.ends_with("END"));
        assert_eq!(stmts[1].sql, "SELECT 2");
    }

    #[test]
    fn incremental_split_holds_incomplete_trigger_body() {
        let mut buf =
            String::from("CREATE TRIGGER trg_stream AFTER INSERT ON t\nBEGIN\nSELECT 1;\n");
        let first = extract_complete_statements(&buf, DatabaseEngine::Sqlite, false);
        assert!(first.statements.is_empty());
        assert_eq!(first.consumed_bytes, 0);

        buf.push_str("END;\n");
        let second = extract_complete_statements(&buf, DatabaseEngine::Sqlite, false);
        assert_eq!(second.statements.len(), 1);
        assert!(second.statements[0].sql.contains("SELECT 1;"));
        assert!(second.statements[0].sql.ends_with("END"));
        buf.drain(..second.consumed_bytes);
        assert_eq!(buf, "\n");
    }

    #[test]
    fn statement_at_cursor_returns_full_trigger() {
        let sql = "SELECT 0;\nCREATE TRIGGER trg_a AFTER INSERT ON t BEGIN SELECT 1; SELECT 2; END;\nSELECT 3;";
        let cursor = sql.find("SELECT 2").expect("find SELECT 2");
        let stmt = statement_at_cursor(sql, cursor, DatabaseEngine::Sqlite).expect("stmt");
        assert!(stmt.sql.starts_with("CREATE TRIGGER trg_a"));
        assert!(stmt.sql.ends_with("END"));
    }

    #[test]
    fn case_end_for_update_still_closes_case_inside_trigger() {
        let sql = r#"
            CREATE TRIGGER trg_case_lock
            AFTER INSERT ON t
            BEGIN
                SELECT CASE WHEN 1 = 1 THEN 2 ELSE 3 END FOR UPDATE;
            END;
            SELECT 9;
        "#;
        let stmts = split_statements(sql, DatabaseEngine::MySql);
        assert_eq!(stmts.len(), 2, "got: {stmts:#?}");
        assert!(stmts[0].sql.starts_with("CREATE TRIGGER trg_case_lock"));
        assert!(stmts[0].sql.ends_with("END"));
        assert_eq!(stmts[1].sql, "SELECT 9");
    }
}
