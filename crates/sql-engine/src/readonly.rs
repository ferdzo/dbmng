use dbmng_database::{DatabaseEngine, QueryLanguage};
use sqlparser::ast::{SetExpr, Statement};
use sqlparser::parser::Parser;

use crate::dialect::sqlparser_dialect;
use crate::lexer::{tokenize, TokenKind};

/// Verify that every statement in `sql` is read-only.
///
/// Uses `sqlparser`'s dialect-aware AST check and rejects any DML, DDL,
/// mutating CTE (`WITH x AS (DELETE ...) SELECT ...`), `SELECT ... INTO`,
/// or `EXPLAIN ANALYZE` on a mutating statement.
pub fn check_read_only_sql(sql: &str, engine: DatabaseEngine) -> Result<(), String> {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Ok(());
    }

    if engine.query_language() == QueryLanguage::RedisCommand {
        for span in crate::statements::split_statements(trimmed, engine) {
            check_read_only_redis(&span.sql)?;
        }
        return Ok(());
    }
    if engine.query_language() == QueryLanguage::MongoQuery {
        return check_read_only_mongo(trimmed);
    }

    let dialect = sqlparser_dialect(engine);
    match Parser::parse_sql(dialect.as_ref(), trimmed) {
        Ok(stmts) => {
            for stmt in &stmts {
                check_statement(stmt)?;
            }
            Ok(())
        }
        Err(_) => check_fallback_tokens(trimmed, engine),
    }
}

fn check_statement(stmt: &Statement) -> Result<(), String> {
    match stmt {
        Statement::Query(query) => check_query(query),
        Statement::Explain {
            statement, analyze, ..
        } => {
            if *analyze {
                check_statement(statement)?;
            } else {
                // Even non-ANALYZE EXPLAIN is safe only if inner statement is read-only
                // (some engines execute sub-plans or side effects).
                check_statement(statement)?;
            }
            Ok(())
        }
        Statement::ExplainTable { .. }
        | Statement::ShowTables { .. }
        | Statement::ShowColumns { .. }
        | Statement::ShowDatabases { .. }
        | Statement::ShowSchemas { .. }
        | Statement::ShowCreate { .. }
        | Statement::ShowFunctions { .. }
        | Statement::ShowVariable { .. }
        | Statement::ShowVariables { .. }
        | Statement::ShowStatus { .. }
        | Statement::ShowCollation { .. } => Ok(()),
        Statement::Pragma { is_eq: false, .. } => Ok(()),
        Statement::Pragma { is_eq: true, .. } => {
            Err("PRAGMA assignment is not allowed in read-only mode".to_string())
        }
        other => Err(format!(
            "statement '{}' is not allowed in read-only mode",
            statement_label(other)
        )),
    }
}

fn check_query(query: &sqlparser::ast::Query) -> Result<(), String> {
    if let Some(with) = &query.with {
        for cte in &with.cte_tables {
            check_query(&cte.query)?;
        }
    }
    check_set_expr(&query.body)
}

fn check_set_expr(body: &SetExpr) -> Result<(), String> {
    match body {
        SetExpr::Select(select) => {
            if select.into.is_some() {
                return Err("SELECT INTO is not allowed in read-only mode".to_string());
            }
            Ok(())
        }
        SetExpr::Query(q) => check_query(q),
        SetExpr::SetOperation { left, right, .. } => {
            check_set_expr(left)?;
            check_set_expr(right)
        }
        SetExpr::Values(_) | SetExpr::Table(_) => Ok(()),
        SetExpr::Insert(_) | SetExpr::Update(_) | SetExpr::Delete(_) | SetExpr::Merge(_) => {
            Err("data-modifying CTE is not allowed in read-only mode".to_string())
        }
    }
}

/// Fallback for engine-specific read-only syntax that `sqlparser` cannot parse
/// (e.g. ClickHouse `SHOW ...`, SQLite `PRAGMA table_info(x)` without `=`).
fn check_fallback_tokens(sql: &str, engine: DatabaseEngine) -> Result<(), String> {
    let tokens = tokenize(sql, engine);
    let first = tokens
        .iter()
        .find(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment));
    let Some(first_tok) = first else {
        return Ok(());
    };
    let head = first_tok.text(sql).to_ascii_uppercase();
    match head.as_str() {
        "SHOW" | "DESCRIBE" | "DESC" => Ok(()),
        "SELECT" if matches!(engine, DatabaseEngine::ScyllaDb | DatabaseEngine::Cassandra) => {
            Ok(())
        }
        "LIST" if matches!(engine, DatabaseEngine::ScyllaDb | DatabaseEngine::Cassandra) => Ok(()),
        "PRAGMA" => {
            let has_eq = tokens
                .iter()
                .any(|t| t.kind == TokenKind::Operator && t.text(sql) == "=");
            if has_eq {
                Err("PRAGMA assignment is not allowed in read-only mode".to_string())
            } else {
                Ok(())
            }
        }
        _ => Err(format!(
            "statement starting with '{head}' could not be verified as read-only"
        )),
    }
}

fn check_read_only_redis(cmd_line: &str) -> Result<(), String> {
    let mut parts = cmd_line.split_whitespace();
    let Some(first) = parts.next() else {
        return Ok(());
    };
    let cmd = first.to_ascii_uppercase();
    const ALLOWED: &[&str] = &[
        "SELECT", "GET", "MGET", "STRLEN", "GETRANGE", "EXISTS", "TYPE", "TTL", "PTTL",
        "EXPIRETIME", "PEXPIRETIME", "SCAN", "HGET", "HMGET", "HGETALL", "HKEYS", "HVALS",
        "HLEN", "HEXISTS", "HSCAN", "LRANGE", "LLEN", "LINDEX", "LPOS", "SMEMBERS", "SCARD",
        "SISMEMBER", "SMISMEMBER", "SRANDMEMBER", "SSCAN", "ZRANGE", "ZREVRANGE",
        "ZRANGEBYSCORE", "ZREVRANGEBYSCORE", "ZSCORE", "ZCARD", "ZCOUNT", "ZRANK", "ZREVRANK",
        "ZSCAN", "XRANGE", "XREVRANGE", "XLEN", "XINFO", "INFO", "DBSIZE", "PING", "ECHO", "TIME",
        "JSON.GET", "JSON.MGET", "JSON.TYPE", "JSON.OBJKEYS", "JSON.OBJLEN", "JSON.ARRLEN",
        "JSON.STRLEN",
    ];
    if ALLOWED.contains(&cmd.as_str()) {
        return Ok(());
    }
    if matches!(cmd.as_str(), "OBJECT" | "MEMORY" | "CLIENT") {
        let sub = parts.next().unwrap_or("").to_ascii_uppercase();
        if matches!(
            (cmd.as_str(), sub.as_str()),
            ("OBJECT", "ENCODING" | "FREQ" | "IDLETIME" | "REFCOUNT")
                | ("MEMORY", "USAGE" | "STATS" | "DOCTOR")
                | ("CLIENT", "LIST" | "INFO" | "GETNAME" | "ID")
        ) {
            return Ok(());
        }
    }
    Err(format!(
        "Redis/Valkey command '{cmd}' is not allowed in read-only mode"
    ))
}

fn check_read_only_mongo(query: &str) -> Result<(), String> {
    let t = query.trim().trim_end_matches(';').trim();
    if t.is_empty() {
        return Ok(());
    }
    // Raw JSON command document
    if t.starts_with('{') {
        let lower = t.to_ascii_lowercase();
        let allowed_prefixes = [
            "\"find\"",
            "\"count\"",
            "\"distinct\"",
            "\"ping\"",
            "\"buildinfo\"",
            "\"serverstatus\"",
            "\"listcollections\"",
            "\"listdatabases\"",
            "\"listindexes\"",
            "\"collstats\"",
            "\"dbstats\"",
            "\"explain\"",
        ];
        if allowed_prefixes.iter().any(|k| lower.contains(k))
            && !lower.contains("\"$out\"")
            && !lower.contains("\"$merge\"")
        {
            return Ok(());
        }
        return Err("MongoDB command is not allowed in read-only mode".to_string());
    }

    // Shell syntax: `db.<coll>.<method>(...)`
    let lower = t.to_ascii_lowercase();
    if lower.contains(".$out") || lower.contains("\"$out\"") || lower.contains("\"$merge\"") {
        return Err("MongoDB $out/$merge stage is not allowed in read-only mode".to_string());
    }
    let read_methods = [
        ".find(",
        ".findone(",
        ".aggregate(",
        ".count(",
        ".countdocuments(",
        ".estimateddocumentcount(",
        ".distinct(",
    ];
    if lower.starts_with("db.") && read_methods.iter().any(|m| lower.contains(m)) {
        return Ok(());
    }
    Err("MongoDB write operation is not allowed in read-only mode".to_string())
}

fn statement_label(stmt: &Statement) -> &'static str {
    match stmt {
        Statement::Insert(_) => "INSERT",
        Statement::Update { .. } => "UPDATE",
        Statement::Delete(_) => "DELETE",
        Statement::Drop { .. } => "DROP",
        Statement::CreateTable(_) => "CREATE TABLE",
        Statement::CreateView { .. } => "CREATE VIEW",
        Statement::CreateIndex(_) => "CREATE INDEX",
        Statement::AlterTable { .. } => "ALTER TABLE",
        Statement::Truncate { .. } => "TRUNCATE",
        Statement::Grant { .. } => "GRANT",
        Statement::Revoke { .. } => "REVOKE",
        Statement::Copy { .. } => "COPY",
        Statement::Merge { .. } => "MERGE",
        Statement::Call(_) => "CALL",
        Statement::Set(_) => "SET",
        _ => "write/admin",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_read_only_queries() {
        assert!(check_read_only_sql("SELECT 1", DatabaseEngine::Postgres).is_ok());
        assert!(check_read_only_sql(
            "WITH cte AS (SELECT id FROM users) SELECT * FROM cte LIMIT 10",
            DatabaseEngine::Postgres
        )
        .is_ok());
        assert!(check_read_only_sql("EXPLAIN SELECT * FROM orders", DatabaseEngine::Postgres).is_ok());
        assert!(check_read_only_sql("SHOW TABLES", DatabaseEngine::MySql).is_ok());
        assert!(check_read_only_sql("PRAGMA table_info('users')", DatabaseEngine::Sqlite).is_ok());
    }

    #[test]
    fn blocks_writes_ddl_and_mutating_ctes() {
        assert!(check_read_only_sql("INSERT INTO t VALUES (1)", DatabaseEngine::Postgres).is_err());
        assert!(check_read_only_sql("UPDATE t SET a = 1", DatabaseEngine::Postgres).is_err());
        assert!(check_read_only_sql("DELETE FROM t", DatabaseEngine::Postgres).is_err());
        assert!(check_read_only_sql("DROP TABLE t", DatabaseEngine::Postgres).is_err());
        assert!(check_read_only_sql(
            "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
            DatabaseEngine::Postgres
        )
        .is_err());
        assert!(check_read_only_sql("SELECT * INTO backup FROM t", DatabaseEngine::Postgres).is_err());
        assert!(check_read_only_sql("PRAGMA journal_mode = WAL", DatabaseEngine::Sqlite).is_err());
    }

    #[test]
    fn enforces_redis_valkey_read_only_commands() {
        assert!(check_read_only_sql("GET user:1", DatabaseEngine::Redis).is_ok());
        assert!(check_read_only_sql("SELECT 3", DatabaseEngine::Redis).is_ok());
        assert!(check_read_only_sql("HGETALL session:42", DatabaseEngine::Valkey).is_ok());
        assert!(check_read_only_sql("SCAN 0 MATCH user:* COUNT 100", DatabaseEngine::Redis).is_ok());
        assert!(check_read_only_sql("SET user:1 foo", DatabaseEngine::Redis).is_err());
        assert!(check_read_only_sql("DEL user:1", DatabaseEngine::Valkey).is_err());
        assert!(check_read_only_sql("FLUSHALL", DatabaseEngine::Redis).is_err());
        assert!(check_read_only_sql("CONFIG GET requirepass", DatabaseEngine::Valkey).is_err());
        assert!(check_read_only_sql("CONFIG SET maxmemory 0", DatabaseEngine::Valkey).is_err());
        assert!(check_read_only_sql("GET a\nFLUSHALL", DatabaseEngine::Redis).is_err());
    }
}
