use dbmng_database::{DatabaseEngine, QueryLanguage};
use serde_json::Value as JsonValue;
use sqlparser::ast::{
    Expr, FunctionArg, FunctionArgExpr, FunctionArguments, GroupByExpr, InTarget, JoinConstraint,
    JoinOperator, ObjectName, OrderByKind, Query, SelectItem, SetExpr, Statement, TableFactor,
    TableWithJoins, WindowType,
};
use sqlparser::parser::Parser;

use crate::dialect::sqlparser_dialect;
use crate::lexer::{TokenKind, tokenize};

const READ_ONLY_PRAGMAS: &[&str] = &[
    "table_info",
    "table_xinfo",
    "index_list",
    "index_info",
    "index_xinfo",
    "foreign_key_list",
    "database_list",
    "compile_options",
    "collation_list",
    "function_list",
    "module_list",
    "pragma_list",
    "integrity_check",
    "quick_check",
    "foreign_key_check",
    "stats",
];

const FORBIDDEN_FUNCTIONS: &[&str] = &[
    "pg_terminate_backend",
    "pg_cancel_backend",
    "pg_reload_conf",
    "pg_rotate_logfile",
    "pg_read_file",
    "pg_read_binary_file",
    "pg_ls_dir",
    "pg_stat_file",
    "dblink",
    "dblink_exec",
    "dblink_connect",
    "dblink_send_query",
    "set_config",
    "lo_unlink",
    "lo_import",
    "lo_export",
    "lo_create",
    "lo_from_bytea",
    "lo_put",
    "lo_truncate",
    "lo_truncate64",
    "pg_advisory_lock",
    "pg_advisory_lock_shared",
    "pg_try_advisory_lock",
    "pg_advisory_xact_lock",
    "pg_sleep",
    "nextval",
    "setval",
    "load_extension",
    "load_file",
    "get_lock",
    "release_lock",
    "sleep",
    "benchmark",
];

const MONGO_READ_COMMANDS: &[&str] = &[
    "find",
    "count",
    "distinct",
    "ping",
    "buildinfo",
    "serverstatus",
    "listcollections",
    "listdatabases",
    "listindexes",
    "collstats",
    "dbstats",
    "aggregate",
];

const MONGO_READ_METHODS: &[&str] = &[
    "find",
    "findOne",
    "aggregate",
    "count",
    "countDocuments",
    "estimatedDocumentCount",
    "distinct",
];

const MONGO_ALLOWED_CHAIN_METHODS: &[&str] = &["sort", "limit", "skip", "count", "explain"];

/// Verify that every statement in `sql` is read-only.
///
/// Uses `sqlparser`'s dialect-aware AST check and rejects any DML, DDL,
/// mutating CTE (`WITH x AS (DELETE ...) SELECT ...`), `SELECT ... INTO`,
/// locking clauses (`FOR UPDATE`/`FOR SHARE`), side-effecting admin functions,
/// mutating SQLite PRAGMAs, MySQL executable comments, or `EXPLAIN` on a
/// mutating statement.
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

    if matches!(
        engine,
        DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb
    ) && has_mysql_executable_comment(trimmed, engine)
    {
        return Err(
            "MySQL executable comments (/*!...*/) are not allowed in read-only mode".to_string(),
        );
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

fn has_mysql_executable_comment(sql: &str, engine: DatabaseEngine) -> bool {
    tokenize(sql, engine)
        .iter()
        .any(|t| t.kind == TokenKind::Comment && t.text(sql).starts_with("/*!"))
}

fn last_ident_lower(name: &ObjectName) -> Option<String> {
    name.0
        .last()
        .and_then(|part| part.as_ident())
        .map(|ident| ident.value.to_ascii_lowercase())
}

fn check_function_name(name: &ObjectName) -> Result<(), String> {
    if let Some(func) = last_ident_lower(name)
        && FORBIDDEN_FUNCTIONS.contains(&func.as_str())
    {
        return Err(format!(
            "function '{func}' is not allowed in read-only mode"
        ));
    }
    Ok(())
}

fn check_statement(stmt: &Statement) -> Result<(), String> {
    match stmt {
        Statement::Query(query) => check_query(query),
        Statement::Explain { statement, .. } => check_statement(statement),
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
        Statement::Pragma { name, value, is_eq } => {
            if *is_eq || value.is_some() {
                if let Some(pragma) = last_ident_lower(name)
                    && READ_ONLY_PRAGMAS.contains(&pragma.as_str())
                {
                    Ok(())
                } else {
                    Err("PRAGMA assignment is not allowed in read-only mode".to_string())
                }
            } else {
                Ok(())
            }
        }
        other => Err(format!(
            "statement '{}' is not allowed in read-only mode",
            statement_label(other)
        )),
    }
}

fn check_query(query: &Query) -> Result<(), String> {
    if !query.locks.is_empty() {
        return Err(
            "SELECT ... FOR UPDATE/SHARE locking is not allowed in read-only mode".to_string(),
        );
    }
    if let Some(with) = &query.with {
        for cte in &with.cte_tables {
            check_query(&cte.query)?;
        }
    }
    check_set_expr(&query.body)?;
    if let Some(order_by) = &query.order_by
        && let OrderByKind::Expressions(exprs) = &order_by.kind
    {
        for ob in exprs {
            check_expr(&ob.expr)?;
        }
    }
    Ok(())
}

fn check_set_expr(body: &SetExpr) -> Result<(), String> {
    match body {
        SetExpr::Select(select) => {
            if select.into.is_some() {
                return Err("SELECT INTO is not allowed in read-only mode".to_string());
            }
            for item in &select.projection {
                match item {
                    SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
                        check_expr(e)?;
                    }
                    _ => {}
                }
            }
            for twj in &select.from {
                check_table_with_joins(twj)?;
            }
            if let Some(sel) = &select.selection {
                check_expr(sel)?;
            }
            if let GroupByExpr::Expressions(exprs, _) = &select.group_by {
                for e in exprs {
                    check_expr(e)?;
                }
            }
            if let Some(having) = &select.having {
                check_expr(having)?;
            }
            if let Some(qualify) = &select.qualify {
                check_expr(qualify)?;
            }
            Ok(())
        }
        SetExpr::Query(q) => check_query(q),
        SetExpr::SetOperation { left, right, .. } => {
            check_set_expr(left)?;
            check_set_expr(right)
        }
        SetExpr::Values(values) => {
            for row in &values.rows {
                for e in &row.content {
                    check_expr(e)?;
                }
            }
            Ok(())
        }
        SetExpr::Table(_) => Ok(()),
        SetExpr::Insert(_) | SetExpr::Update(_) | SetExpr::Delete(_) | SetExpr::Merge(_) => {
            Err("data-modifying CTE is not allowed in read-only mode".to_string())
        }
    }
}

fn check_table_with_joins(twj: &TableWithJoins) -> Result<(), String> {
    check_table_factor(&twj.relation)?;
    for join in &twj.joins {
        check_table_factor(&join.relation)?;
        match &join.join_operator {
            JoinOperator::Join(c)
            | JoinOperator::Inner(c)
            | JoinOperator::Left(c)
            | JoinOperator::LeftOuter(c)
            | JoinOperator::Right(c)
            | JoinOperator::RightOuter(c)
            | JoinOperator::FullOuter(c)
            | JoinOperator::CrossJoin(c)
            | JoinOperator::Semi(c)
            | JoinOperator::LeftSemi(c)
            | JoinOperator::RightSemi(c)
            | JoinOperator::Anti(c)
            | JoinOperator::LeftAnti(c)
            | JoinOperator::RightAnti(c) => {
                if let JoinConstraint::On(expr) = c {
                    check_expr(expr)?;
                }
            }
            JoinOperator::AsOf {
                match_condition,
                constraint,
            } => {
                check_expr(match_condition)?;
                if let JoinConstraint::On(expr) = constraint {
                    check_expr(expr)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn check_table_factor(tf: &TableFactor) -> Result<(), String> {
    match tf {
        TableFactor::Derived { subquery, .. } => check_query(subquery),
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => check_table_with_joins(table_with_joins),
        TableFactor::Table { name, args, .. } => {
            if let Some(tf_args) = args {
                check_function_name(name)?;
                for arg in &tf_args.args {
                    check_function_arg(arg)?;
                }
            }
            Ok(())
        }
        TableFactor::Function { name, args, .. } => {
            check_function_name(name)?;
            for arg in args {
                check_function_arg(arg)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn check_function_args(args: &FunctionArguments) -> Result<(), String> {
    match args {
        FunctionArguments::None => Ok(()),
        FunctionArguments::Subquery(q) => check_query(q),
        FunctionArguments::List(list) => {
            for arg in &list.args {
                check_function_arg(arg)?;
            }
            Ok(())
        }
    }
}

fn check_function_arg(arg: &FunctionArg) -> Result<(), String> {
    match arg {
        FunctionArg::Unnamed(ae) | FunctionArg::Named { arg: ae, .. } => {
            if let FunctionArgExpr::Expr(e) = ae {
                check_expr(e)?;
            }
            Ok(())
        }
        FunctionArg::ExprNamed { name, arg: ae, .. } => {
            check_expr(name)?;
            if let FunctionArgExpr::Expr(e) = ae {
                check_expr(e)?;
            }
            Ok(())
        }
    }
}

fn check_expr(expr: &Expr) -> Result<(), String> {
    match expr {
        Expr::Function(func) => {
            check_function_name(&func.name)?;
            check_function_args(&func.parameters)?;
            check_function_args(&func.args)?;
            for ob in &func.within_group {
                check_expr(&ob.expr)?;
            }
            if let Some(filter) = &func.filter {
                check_expr(filter)?;
            }
            if let Some(WindowType::WindowSpec(spec)) = &func.over {
                for e in &spec.partition_by {
                    check_expr(e)?;
                }
                for ob in &spec.order_by {
                    check_expr(&ob.expr)?;
                }
            }
            Ok(())
        }
        Expr::Subquery(q) | Expr::Exists { subquery: q, .. } => check_query(q),
        Expr::In { expr, target, .. } => {
            check_expr(expr)?;
            match target {
                InTarget::List(items) => {
                    for item in items {
                        check_expr(item)?;
                    }
                    Ok(())
                }
                InTarget::Subquery(subquery) => check_query(subquery),
                InTarget::Unnest(e) => check_expr(e),
                InTarget::Table { .. } => Ok(()),
            }
        }
        Expr::BinaryOp { left, right, .. }
        | Expr::AnyOp { left, right, .. }
        | Expr::AllOp { left, right, .. } => {
            check_expr(left)?;
            check_expr(right)
        }
        Expr::UnaryOp { expr, .. }
        | Expr::Nested(expr)
        | Expr::IsNull(expr)
        | Expr::IsNotNull(expr)
        | Expr::IsTrue(expr)
        | Expr::IsFalse(expr)
        | Expr::IsUnknown(expr)
        | Expr::IsNotTrue(expr)
        | Expr::IsNotFalse(expr)
        | Expr::IsNotUnknown(expr)
        | Expr::Cast { expr, .. }
        | Expr::Collate { expr, .. }
        | Expr::Ceil { expr, .. }
        | Expr::Floor { expr, .. }
        | Expr::Extract { expr, .. }
        | Expr::JsonAccess { value: expr, .. }
        | Expr::CompoundFieldAccess { root: expr, .. } => check_expr(expr),
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            if let Some(op) = operand {
                check_expr(op)?;
            }
            for cw in conditions {
                check_expr(&cw.condition)?;
                check_expr(&cw.result)?;
            }
            if let Some(el) = else_result {
                check_expr(el)?;
            }
            Ok(())
        }
        Expr::Between {
            expr, low, high, ..
        } => {
            check_expr(expr)?;
            check_expr(low)?;
            check_expr(high)
        }
        Expr::Tuple(items) => {
            for e in items {
                check_expr(e)?;
            }
            Ok(())
        }
        Expr::Array(arr) => {
            for e in &arr.elem {
                check_expr(e)?;
            }
            Ok(())
        }
        Expr::Like { expr, pattern, .. }
        | Expr::ILike { expr, pattern, .. }
        | Expr::SimilarTo { expr, pattern, .. }
        | Expr::RLike { expr, pattern, .. } => {
            check_expr(expr)?;
            check_expr(pattern)
        }
        Expr::Substring {
            expr,
            substring_from,
            substring_for,
            ..
        } => {
            check_expr(expr)?;
            if let Some(e) = substring_from {
                check_expr(e)?;
            }
            if let Some(e) = substring_for {
                check_expr(e)?;
            }
            Ok(())
        }
        Expr::Trim {
            expr,
            trim_what,
            trim_characters,
            ..
        } => {
            check_expr(expr)?;
            if let Some(e) = trim_what {
                check_expr(e)?;
            }
            if let Some(chars) = trim_characters {
                for e in chars {
                    check_expr(e)?;
                }
            }
            Ok(())
        }
        Expr::Overlay {
            expr,
            overlay_what,
            overlay_from,
            overlay_for,
        } => {
            check_expr(expr)?;
            check_expr(overlay_what)?;
            check_expr(overlay_from)?;
            if let Some(e) = overlay_for {
                check_expr(e)?;
            }
            Ok(())
        }
        Expr::Position { expr, r#in } => {
            check_expr(expr)?;
            check_expr(r#in)
        }
        _ => Ok(()),
    }
}

/// Fallback for engine-specific read-only syntax that `sqlparser` cannot parse
/// (e.g. ClickHouse `SHOW ...`, SQLite `PRAGMA table_info(x)` without `=`).
fn check_fallback_tokens(sql: &str, engine: DatabaseEngine) -> Result<(), String> {
    let tokens = tokenize(sql, engine);
    if tokens
        .iter()
        .any(|t| t.kind == TokenKind::Comment && t.text(sql).starts_with("/*!"))
    {
        return Err(
            "MySQL executable comments (/*!...*/) are not allowed in read-only mode".to_string(),
        );
    }

    let significant: Vec<_> = tokens
        .iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .collect();
    let Some(first_tok) = significant.first() else {
        return Ok(());
    };

    // Reject multi-statement unsplit SQL (any top-level `;` followed by another token).
    let mut seen_semi = false;
    for tok in &significant {
        if seen_semi {
            return Err(
                "multiple statements are not allowed in fallback read-only check".to_string(),
            );
        }
        if tok.kind == TokenKind::Semicolon {
            seen_semi = true;
        }
    }

    let head = first_tok.text(sql).to_ascii_uppercase();
    match head.as_str() {
        "SHOW" | "DESCRIBE" | "DESC" => Ok(()),
        "SELECT" if matches!(engine, DatabaseEngine::ScyllaDb | DatabaseEngine::Cassandra) => {
            Ok(())
        }
        "LIST" if matches!(engine, DatabaseEngine::ScyllaDb | DatabaseEngine::Cassandra) => Ok(()),
        "PRAGMA" => {
            let has_eq = significant
                .iter()
                .any(|t| t.kind == TokenKind::Operator && t.text(sql) == "=");
            let (pragma_name, next_tok) = match significant.get(1) {
                Some(tok) => {
                    if significant
                        .get(2)
                        .is_some_and(|t| t.kind == TokenKind::Punctuation && t.text(sql) == ".")
                    {
                        (
                            significant.get(3).map(|t| t.unquoted_ident(sql)),
                            significant.get(4),
                        )
                    } else {
                        (Some(tok.unquoted_ident(sql)), significant.get(2))
                    }
                }
                None => (None, None),
            };
            let has_call_arg =
                next_tok.is_some_and(|t| t.kind == TokenKind::Punctuation && t.text(sql) == "(");
            if has_eq || has_call_arg {
                let allowed = pragma_name
                    .as_deref()
                    .map(|p| READ_ONLY_PRAGMAS.contains(&p.to_ascii_lowercase().as_str()))
                    .unwrap_or(false);
                if allowed {
                    Ok(())
                } else {
                    Err("PRAGMA assignment is not allowed in read-only mode".to_string())
                }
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
        "SELECT",
        "GET",
        "MGET",
        "STRLEN",
        "GETRANGE",
        "EXISTS",
        "TYPE",
        "TTL",
        "PTTL",
        "EXPIRETIME",
        "PEXPIRETIME",
        "SCAN",
        "HGET",
        "HMGET",
        "HGETALL",
        "HKEYS",
        "HVALS",
        "HLEN",
        "HEXISTS",
        "HSCAN",
        "LRANGE",
        "LLEN",
        "LINDEX",
        "LPOS",
        "SMEMBERS",
        "SCARD",
        "SISMEMBER",
        "SMISMEMBER",
        "SRANDMEMBER",
        "SSCAN",
        "ZRANGE",
        "ZREVRANGE",
        "ZRANGEBYSCORE",
        "ZREVRANGEBYSCORE",
        "ZSCORE",
        "ZCARD",
        "ZCOUNT",
        "ZRANK",
        "ZREVRANK",
        "ZSCAN",
        "XRANGE",
        "XREVRANGE",
        "XLEN",
        "XINFO",
        "INFO",
        "DBSIZE",
        "PING",
        "ECHO",
        "TIME",
        "JSON.GET",
        "JSON.MGET",
        "JSON.TYPE",
        "JSON.OBJKEYS",
        "JSON.OBJLEN",
        "JSON.ARRLEN",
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
    let t = query.trim();
    if t.is_empty() {
        return Ok(());
    }
    let t = strip_single_trailing_semicolon(t)?;
    if t.is_empty() {
        return Ok(());
    }

    // Raw JSON command document
    if t.starts_with('{') {
        let val: JsonValue = serde_json::from_str(t)
            .map_err(|e| format!("Invalid MongoDB JSON command in read-only mode: {e}"))?;
        let Some(obj) = val.as_object() else {
            return Err("MongoDB command must be a JSON object".to_string());
        };
        if contains_forbidden_mongo_stage(&val) {
            return Err("MongoDB $out/$merge stage is not allowed in read-only mode".to_string());
        }
        return check_mongo_command_object(obj);
    }

    // Shell syntax: `db.<coll>.<method>(...)` or `db.getCollection("...").<method>(...)`
    let rest = t
        .strip_prefix("db.")
        .ok_or_else(|| "MongoDB write operation is not allowed in read-only mode".to_string())?;

    let after_coll = if let Some(after_get) = rest.strip_prefix("getCollection(") {
        let (coll_arg, remainder) = extract_mongo_balanced_parens(after_get)?;
        let coll = coll_arg.trim();
        if !is_quoted_mongo_string(coll) {
            return Err("Invalid collection name in db.getCollection(...)".to_string());
        }
        remainder
            .trim_start()
            .strip_prefix('.')
            .ok_or_else(|| "Expected `.method(...)` after db.getCollection(...)".to_string())?
    } else {
        let paren_pos = find_top_level_open_paren(rest).ok_or_else(|| {
            "MongoDB write operation is not allowed in read-only mode".to_string()
        })?;
        let prefix = &rest[..paren_pos];
        let dot_pos = prefix.rfind('.').ok_or_else(|| {
            "MongoDB write operation is not allowed in read-only mode".to_string()
        })?;
        let coll = prefix[..dot_pos].trim();
        if coll.is_empty() {
            return Err("Missing collection name in MongoDB query".to_string());
        }
        &rest[dot_pos + 1..]
    };

    let paren_pos = find_top_level_open_paren(after_coll)
        .ok_or_else(|| "Expected `(` after MongoDB method name".to_string())?;
    let method = after_coll[..paren_pos].trim();
    if !MONGO_READ_METHODS.contains(&method) {
        return Err(format!(
            "MongoDB method '{method}' is not allowed in read-only mode"
        ));
    }

    let (args_raw, mut chain_raw) = extract_mongo_balanced_parens(&after_coll[paren_pos + 1..])?;

    if method == "aggregate" {
        let args = split_mongo_top_level_args(args_raw)?;
        let Some(first_arg) = args.first().filter(|a| !a.is_empty()) else {
            return Err("aggregate() requires a valid JSON pipeline array".to_string());
        };
        let pipeline_val: JsonValue = serde_json::from_str(first_arg)
            .map_err(|e| format!("Invalid aggregate() pipeline JSON: {e}"))?;
        if !pipeline_val.is_array() {
            return Err("aggregate() pipeline must be a JSON array".to_string());
        }
        if contains_forbidden_mongo_stage(&pipeline_val) {
            return Err("MongoDB $out/$merge stage is not allowed in read-only mode".to_string());
        }
        for extra in args.iter().skip(1) {
            if !extra.is_empty() {
                let extra_val: JsonValue = serde_json::from_str(extra)
                    .map_err(|e| format!("Invalid aggregate() option JSON: {e}"))?;
                if contains_forbidden_mongo_stage(&extra_val) {
                    return Err(
                        "MongoDB $out/$merge stage is not allowed in read-only mode".to_string()
                    );
                }
            }
        }
    }

    // Validate chained cursor methods strictly.
    loop {
        chain_raw = chain_raw.trim();
        if chain_raw.is_empty() {
            break;
        }
        let Some(chain_rest) = chain_raw.strip_prefix('.') else {
            return Err(format!(
                "Unexpected trailing tokens in MongoDB query: '{chain_raw}'"
            ));
        };
        let c_paren = find_top_level_open_paren(chain_rest)
            .ok_or_else(|| format!("Expected `(` in chained MongoDB method '.{chain_rest}'"))?;
        let chain_method = chain_rest[..c_paren].trim();
        if !MONGO_ALLOWED_CHAIN_METHODS.contains(&chain_method) {
            return Err(format!(
                "Chained MongoDB method '.{chain_method}()' is not allowed in read-only mode"
            ));
        }
        let (_chain_args, next_chain) = extract_mongo_balanced_parens(&chain_rest[c_paren + 1..])?;
        chain_raw = next_chain;
    }

    Ok(())
}

fn strip_single_trailing_semicolon(s: &str) -> Result<&str, String> {
    let mut stack: Vec<char> = Vec::new();
    let mut in_string: Option<char> = None;
    let mut escaped = false;
    let mut semi_pos: Option<usize> = None;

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
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '(' => stack.push(')'),
            '}' | ']' | ')' => {
                if stack.pop() != Some(ch) {
                    return Err("Unbalanced brackets in MongoDB query".to_string());
                }
            }
            ';' if stack.is_empty() => {
                semi_pos = Some(idx);
                break;
            }
            _ => {}
        }
    }

    if let Some(pos) = semi_pos {
        let after = s[pos + 1..].trim();
        if !after.is_empty() {
            return Err(
                "Multiple MongoDB statements are not allowed in read-only mode".to_string(),
            );
        }
        Ok(s[..pos].trim())
    } else {
        Ok(s)
    }
}

fn check_mongo_command_object(obj: &serde_json::Map<String, JsonValue>) -> Result<(), String> {
    let Some((first_key, first_val)) = obj.iter().next() else {
        return Err("Empty MongoDB command object is not allowed in read-only mode".to_string());
    };
    let cmd = first_key.to_ascii_lowercase();
    if cmd == "explain" {
        let Some(inner) = first_val.as_object() else {
            return Err("MongoDB explain command must wrap a read-only command object".to_string());
        };
        return check_mongo_command_object(inner);
    }
    if MONGO_READ_COMMANDS.contains(&cmd.as_str()) {
        Ok(())
    } else {
        Err(format!(
            "MongoDB command '{first_key}' is not allowed in read-only mode"
        ))
    }
}

fn contains_forbidden_mongo_stage(val: &JsonValue) -> bool {
    match val {
        JsonValue::Object(map) => map.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("$out")
                || k.eq_ignore_ascii_case("$merge")
                || contains_forbidden_mongo_stage(v)
        }),
        JsonValue::Array(items) => items.iter().any(contains_forbidden_mongo_stage),
        _ => false,
    }
}

fn is_quoted_mongo_string(s: &str) -> bool {
    if s.len() < 2 {
        return false;
    }
    let bytes = s.as_bytes();
    let quote = bytes[0];
    if (quote != b'"' && quote != b'\'') || bytes[bytes.len() - 1] != quote {
        return false;
    }
    let mut escaped = false;
    for (idx, ch) in s[1..s.len() - 1].char_indices() {
        let _ = idx;
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == quote as char {
            return false;
        }
    }
    !escaped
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

fn extract_mongo_balanced_parens(s: &str) -> Result<(&str, &str), String> {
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

fn split_mongo_top_level_args(s: &str) -> Result<Vec<&str>, String> {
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
        assert!(
            check_read_only_sql(
                "WITH cte AS (SELECT id FROM users) SELECT * FROM cte LIMIT 10",
                DatabaseEngine::Postgres
            )
            .is_ok()
        );
        assert!(
            check_read_only_sql("EXPLAIN SELECT * FROM orders", DatabaseEngine::Postgres).is_ok()
        );
        assert!(check_read_only_sql("SHOW TABLES", DatabaseEngine::MySql).is_ok());
        assert!(check_read_only_sql("PRAGMA table_info('users')", DatabaseEngine::Sqlite).is_ok());
    }

    #[test]
    fn blocks_writes_ddl_and_mutating_ctes() {
        assert!(check_read_only_sql("INSERT INTO t VALUES (1)", DatabaseEngine::Postgres).is_err());
        assert!(check_read_only_sql("UPDATE t SET a = 1", DatabaseEngine::Postgres).is_err());
        assert!(check_read_only_sql("DELETE FROM t", DatabaseEngine::Postgres).is_err());
        assert!(check_read_only_sql("DROP TABLE t", DatabaseEngine::Postgres).is_err());
        assert!(
            check_read_only_sql(
                "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
                DatabaseEngine::Postgres
            )
            .is_err()
        );
        assert!(
            check_read_only_sql("SELECT * INTO backup FROM t", DatabaseEngine::Postgres).is_err()
        );
        assert!(check_read_only_sql("PRAGMA journal_mode = WAL", DatabaseEngine::Sqlite).is_err());
    }

    #[test]
    fn enforces_redis_valkey_read_only_commands() {
        assert!(check_read_only_sql("GET user:1", DatabaseEngine::Redis).is_ok());
        assert!(check_read_only_sql("SELECT 3", DatabaseEngine::Redis).is_ok());
        assert!(check_read_only_sql("HGETALL session:42", DatabaseEngine::Valkey).is_ok());
        assert!(
            check_read_only_sql("SCAN 0 MATCH user:* COUNT 100", DatabaseEngine::Redis).is_ok()
        );
        assert!(check_read_only_sql("SET user:1 foo", DatabaseEngine::Redis).is_err());
        assert!(check_read_only_sql("DEL user:1", DatabaseEngine::Valkey).is_err());
        assert!(check_read_only_sql("FLUSHALL", DatabaseEngine::Redis).is_err());
        assert!(check_read_only_sql("CONFIG GET requirepass", DatabaseEngine::Valkey).is_err());
        assert!(check_read_only_sql("CONFIG SET maxmemory 0", DatabaseEngine::Valkey).is_err());
        assert!(check_read_only_sql("GET a\nFLUSHALL", DatabaseEngine::Redis).is_err());
    }

    #[test]
    fn blocks_mongo_read_only_bypasses() {
        // Allowed reads
        assert!(
            check_read_only_sql(
                r#"{"find": "users", "filter": {"active": true}}"#,
                DatabaseEngine::MongoDb
            )
            .is_ok()
        );
        assert!(
            check_read_only_sql(
                r#"db.system.profile.find({"ns": "app.users"}).sort({"ts": -1}).limit(10)"#,
                DatabaseEngine::MongoDb
            )
            .is_ok()
        );
        assert!(
            check_read_only_sql(
                r#"db.getCollection("orders").aggregate([{"$match": {"status": "paid"}}])"#,
                DatabaseEngine::MongoDb
            )
            .is_ok()
        );
        assert!(
            check_read_only_sql(
                r#"{"explain": {"find": "users", "filter": {}}}"#,
                DatabaseEngine::MongoDb
            )
            .is_ok()
        );

        // Blocked bypasses
        assert!(
            check_read_only_sql(
                r#"{"delete": "users", "comment": "find"}"#,
                DatabaseEngine::MongoDb
            )
            .is_err()
        );
        assert!(
            check_read_only_sql(
                r#"db.users.deleteMany({"x": ".find("})"#,
                DatabaseEngine::MongoDb
            )
            .is_err()
        );
        assert!(
            check_read_only_sql(
                r#"{"aggregate": "users", "pipeline": [{"\u0024out": "dump"}]}"#,
                DatabaseEngine::MongoDb
            )
            .is_err()
        );
        assert!(
            check_read_only_sql(
                r#"db.users.aggregate([{"\u0024merge": {"into": "dump"}}])"#,
                DatabaseEngine::MongoDb
            )
            .is_err()
        );
        assert!(
            check_read_only_sql(
                r#"{"explain": {"delete": "users", "deletes": []}}"#,
                DatabaseEngine::MongoDb
            )
            .is_err()
        );
        assert!(
            check_read_only_sql(r#"{"explain": "not-an-object"}"#, DatabaseEngine::MongoDb)
                .is_err()
        );
        assert!(
            check_read_only_sql(r#"db.users.find({}).remove()"#, DatabaseEngine::MongoDb).is_err()
        );
        assert!(
            check_read_only_sql(
                r#"db.users.find({}); db.users.drop()"#,
                DatabaseEngine::MongoDb
            )
            .is_err()
        );
        assert!(
            check_read_only_sql(r#"db.users.aggregate(not_json)"#, DatabaseEngine::MongoDb)
                .is_err()
        );
    }

    #[test]
    fn hardens_sqlite_pragmas() {
        assert!(check_read_only_sql("PRAGMA table_info(users)", DatabaseEngine::Sqlite).is_ok());
        assert!(
            check_read_only_sql("PRAGMA main.table_info('users')", DatabaseEngine::Sqlite).is_ok()
        );
        assert!(check_read_only_sql("PRAGMA journal_mode", DatabaseEngine::Sqlite).is_ok());
        assert!(check_read_only_sql("PRAGMA writable_schema(1)", DatabaseEngine::Sqlite).is_err());
        assert!(check_read_only_sql("PRAGMA journal_mode(WAL)", DatabaseEngine::Sqlite).is_err());
        assert!(
            check_read_only_sql("PRAGMA wal_checkpoint(TRUNCATE)", DatabaseEngine::Sqlite).is_err()
        );
        assert!(check_read_only_sql("PRAGMA foreign_keys(OFF)", DatabaseEngine::Sqlite).is_err());
        assert!(
            check_read_only_sql("PRAGMA incremental_vacuum(10)", DatabaseEngine::Sqlite).is_err()
        );
        assert!(
            check_read_only_sql("PRAGMA main.writable_schema(1)", DatabaseEngine::Sqlite).is_err()
        );
    }

    #[test]
    fn blocks_executable_comments_multistmt_locks_subquery_ctes_and_admin_funcs() {
        assert!(check_read_only_sql("/*!50000 DROP TABLE x */", DatabaseEngine::MySql).is_err());
        assert!(check_read_only_sql("SELECT 1 /*!50000 , 2 */", DatabaseEngine::MySql).is_err());
        assert!(
            check_read_only_sql("SELECT '/*!50000 DROP TABLE x */'", DatabaseEngine::MySql).is_ok()
        );

        // Multi-statement unsplit fallback
        assert!(
            check_fallback_tokens("SHOW TABLES; DROP TABLE users", DatabaseEngine::ClickHouse)
                .is_err()
        );
        assert!(check_fallback_tokens("SHOW TABLES;", DatabaseEngine::ClickHouse).is_ok());

        // Locking clauses
        assert!(
            check_read_only_sql("SELECT * FROM users FOR UPDATE", DatabaseEngine::Postgres)
                .is_err()
        );
        assert!(
            check_read_only_sql("SELECT * FROM users FOR SHARE", DatabaseEngine::Postgres).is_err()
        );

        // Mutating CTE inside subquery
        assert!(
            check_read_only_sql(
                "SELECT * FROM (WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d) sub",
                DatabaseEngine::Postgres
            )
            .is_err()
        );
        assert!(
            check_read_only_sql(
                "SELECT (WITH d AS (DELETE FROM t RETURNING id) SELECT id FROM d)",
                DatabaseEngine::Postgres
            )
            .is_err()
        );

        // Side-effecting admin functions
        assert!(
            check_read_only_sql("SELECT pg_terminate_backend(123)", DatabaseEngine::Postgres)
                .is_err()
        );
        assert!(
            check_read_only_sql(
                "SELECT pg_catalog.set_config('a', 'b', false)",
                DatabaseEngine::Postgres
            )
            .is_err()
        );
        assert!(
            check_read_only_sql("SELECT load_extension('evil.so')", DatabaseEngine::Sqlite)
                .is_err()
        );
        assert!(
            check_read_only_sql("SELECT nextval('users_id_seq')", DatabaseEngine::Postgres)
                .is_err()
        );
        assert!(
            check_read_only_sql(
                "SELECT * FROM pg_terminate_backend(123)",
                DatabaseEngine::Postgres
            )
            .is_err()
        );
        assert!(
            check_read_only_sql(
                "SELECT pg_read_file('/etc/passwd')",
                DatabaseEngine::Postgres
            )
            .is_err()
        );
        assert!(
            check_read_only_sql(
                "SELECT dblink_exec('conn', 'DELETE FROM t')",
                DatabaseEngine::Postgres
            )
            .is_err()
        );
        assert!(check_read_only_sql("SELECT lo_create(0)", DatabaseEngine::Postgres).is_err());
        assert!(
            check_read_only_sql("SELECT pg_advisory_lock(42)", DatabaseEngine::Postgres).is_err()
        );
        assert!(
            check_read_only_sql("SELECT LOAD_FILE('/etc/passwd')", DatabaseEngine::MySql).is_err()
        );
        assert!(check_read_only_sql("SELECT GET_LOCK('k', 1)", DatabaseEngine::MySql).is_err());
    }
}
