use dbmng_database::DatabaseEngine;
use sqlparser::dialect::{
    ClickHouseDialect, Dialect, MsSqlDialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect,
};

pub fn sqlparser_dialect(engine: DatabaseEngine) -> Box<dyn Dialect> {
    match engine {
        DatabaseEngine::Postgres | DatabaseEngine::CockroachDb => Box::new(PostgreSqlDialect {}),
        DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb => {
            Box::new(MySqlDialect {})
        }
        DatabaseEngine::Sqlite => Box::new(SQLiteDialect {}),
        DatabaseEngine::ClickHouse => Box::new(ClickHouseDialect {}),
        DatabaseEngine::Mssql => Box::new(MsSqlDialect {}),
        DatabaseEngine::Oracle => Box::new(sqlparser::dialect::AnsiDialect {}),
        DatabaseEngine::ScyllaDb | DatabaseEngine::Cassandra => {
            Box::new(sqlparser::dialect::AnsiDialect {})
        }
        DatabaseEngine::Redis | DatabaseEngine::Valkey | DatabaseEngine::MongoDb => {
            Box::new(PostgreSqlDialect {})
        }
    }
}

pub fn quote_identifier(engine: DatabaseEngine, ident: &str) -> String {
    engine.quote_identifier(ident)
}

pub fn quote_qualified(engine: DatabaseEngine, namespace: Option<&str>, table: &str) -> String {
    match namespace {
        Some(ns) if !ns.is_empty() => {
            format!(
                "{}.{}",
                engine.quote_identifier(ns),
                engine.quote_identifier(table)
            )
        }
        _ => engine.quote_identifier(table),
    }
}

pub fn is_keyword(word: &str, engine: DatabaseEngine) -> bool {
    let upper = word.to_ascii_uppercase();
    if matches!(engine, DatabaseEngine::Redis | DatabaseEngine::Valkey) {
        return REDIS_COMMANDS.contains(&upper.as_str());
    }
    if engine == DatabaseEngine::MongoDb {
        return MONGO_KEYWORDS.contains(&upper.as_str());
    }
    COMMON_KEYWORDS.contains(&upper.as_str())
        || match engine {
            DatabaseEngine::Postgres | DatabaseEngine::CockroachDb => {
                POSTGRES_KEYWORDS.contains(&upper.as_str())
            }
            DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb => {
                MYSQL_KEYWORDS.contains(&upper.as_str())
            }
            DatabaseEngine::Sqlite => SQLITE_KEYWORDS.contains(&upper.as_str()),
            DatabaseEngine::ClickHouse => CLICKHOUSE_KEYWORDS.contains(&upper.as_str()),
            DatabaseEngine::Mssql => MSSQL_KEYWORDS.contains(&upper.as_str()),
            DatabaseEngine::Oracle => ORACLE_KEYWORDS.contains(&upper.as_str()),
            DatabaseEngine::ScyllaDb | DatabaseEngine::Cassandra => {
                CQL_KEYWORDS.contains(&upper.as_str())
            }
            DatabaseEngine::Redis | DatabaseEngine::Valkey | DatabaseEngine::MongoDb => false,
        }
}

pub fn keywords_for(engine: DatabaseEngine) -> Vec<&'static str> {
    if matches!(engine, DatabaseEngine::Redis | DatabaseEngine::Valkey) {
        return REDIS_COMMANDS.to_vec();
    }
    if engine == DatabaseEngine::MongoDb {
        return MONGO_KEYWORDS.to_vec();
    }
    let mut list = COMMON_KEYWORDS.to_vec();
    match engine {
        DatabaseEngine::Postgres | DatabaseEngine::CockroachDb => {
            list.extend_from_slice(POSTGRES_KEYWORDS)
        }
        DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb => {
            list.extend_from_slice(MYSQL_KEYWORDS)
        }
        DatabaseEngine::Sqlite => list.extend_from_slice(SQLITE_KEYWORDS),
        DatabaseEngine::ClickHouse => list.extend_from_slice(CLICKHOUSE_KEYWORDS),
        DatabaseEngine::Mssql => list.extend_from_slice(MSSQL_KEYWORDS),
        DatabaseEngine::Oracle => list.extend_from_slice(ORACLE_KEYWORDS),
        DatabaseEngine::ScyllaDb | DatabaseEngine::Cassandra => {
            list.extend_from_slice(CQL_KEYWORDS)
        }
        DatabaseEngine::Redis | DatabaseEngine::Valkey | DatabaseEngine::MongoDb => {}
    }
    list
}

pub fn functions_for(engine: DatabaseEngine) -> Vec<(&'static str, &'static str)> {
    if matches!(
        engine,
        DatabaseEngine::Redis | DatabaseEngine::Valkey | DatabaseEngine::MongoDb
    ) {
        return Vec::new();
    }
    let mut list = COMMON_FUNCTIONS.to_vec();
    match engine {
        DatabaseEngine::Postgres | DatabaseEngine::CockroachDb => {
            list.extend_from_slice(POSTGRES_FUNCTIONS)
        }
        DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb => {
            list.extend_from_slice(MYSQL_FUNCTIONS)
        }
        DatabaseEngine::Sqlite => list.extend_from_slice(SQLITE_FUNCTIONS),
        DatabaseEngine::ClickHouse => list.extend_from_slice(CLICKHOUSE_FUNCTIONS),
        DatabaseEngine::Mssql => list.extend_from_slice(MSSQL_FUNCTIONS),
        DatabaseEngine::Oracle => list.extend_from_slice(ORACLE_FUNCTIONS),
        DatabaseEngine::ScyllaDb | DatabaseEngine::Cassandra => {
            list.extend_from_slice(CQL_FUNCTIONS)
        }
        DatabaseEngine::Redis | DatabaseEngine::Valkey | DatabaseEngine::MongoDb => {}
    }
    list
}

const COMMON_KEYWORDS: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "FULL",
    "OUTER",
    "CROSS",
    "ON",
    "AS",
    "AND",
    "OR",
    "NOT",
    "IN",
    "IS",
    "NULL",
    "TRUE",
    "FALSE",
    "LIKE",
    "BETWEEN",
    "EXISTS",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "GROUP",
    "BY",
    "HAVING",
    "ORDER",
    "ASC",
    "DESC",
    "LIMIT",
    "OFFSET",
    "DISTINCT",
    "ALL",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "INSERT",
    "INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE",
    "CREATE",
    "ALTER",
    "DROP",
    "TABLE",
    "VIEW",
    "INDEX",
    "SCHEMA",
    "DATABASE",
    "PRIMARY",
    "KEY",
    "FOREIGN",
    "REFERENCES",
    "UNIQUE",
    "CHECK",
    "DEFAULT",
    "CONSTRAINT",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "TRANSACTION",
    "WITH",
    "RECURSIVE",
    "EXPLAIN",
    "ANALYZE",
    "CAST",
    "OVER",
    "PARTITION",
    "WINDOW",
    "TRUNCATE",
    "GRANT",
    "REVOKE",
];

const POSTGRES_KEYWORDS: &[&str] = &[
    "ILIKE",
    "RETURNING",
    "CONFLICT",
    "DO",
    "NOTHING",
    "LATERAL",
    "MATERIALIZED",
    "CONCURRENTLY",
    "SERIAL",
    "BIGSERIAL",
    "JSONB",
    "TIMESTAMPTZ",
    "BYTEA",
    "UUID",
    "FETCH",
    "NEXT",
    "ROWS",
    "ONLY",
    "NULLS",
    "FIRST",
    "LAST",
];

const MYSQL_KEYWORDS: &[&str] = &[
    "AUTO_INCREMENT",
    "ENGINE",
    "CHARSET",
    "COLLATE",
    "SHOW",
    "DATABASES",
    "TABLES",
    "DESCRIBE",
    "USE",
    "DUPLICATE",
    "IGNORE",
    "REPLACE",
    "STRAIGHT_JOIN",
    "UNSIGNED",
    "ZEROFILL",
    "ENUM",
    "TINYINT",
    "MEDIUMINT",
    "BIGINT",
    "DATETIME",
    "RETURNING",
];

const SQLITE_KEYWORDS: &[&str] = &[
    "AUTOINCREMENT",
    "PRAGMA",
    "ATTACH",
    "DETACH",
    "VACUUM",
    "REINDEX",
    "WITHOUT",
    "ROWID",
    "STRICT",
    "GLOB",
    "REGEXP",
    "RETURNING",
    "CONFLICT",
    "DO",
    "NOTHING",
    "REPLACE",
    "ABORT",
    "FAIL",
    "IGNORE",
    "TEMP",
    "TEMPORARY",
    "INTEGER",
    "REAL",
    "TEXT",
    "BLOB",
];

const COMMON_FUNCTIONS: &[(&str, &str)] = &[
    ("COUNT", "COUNT(expr) -> bigint"),
    ("SUM", "SUM(expr) -> numeric"),
    ("AVG", "AVG(expr) -> numeric"),
    ("MIN", "MIN(expr)"),
    ("MAX", "MAX(expr)"),
    ("COALESCE", "COALESCE(val1, val2, ...)"),
    ("NULLIF", "NULLIF(a, b)"),
    ("LOWER", "LOWER(text) -> text"),
    ("UPPER", "UPPER(text) -> text"),
    ("LENGTH", "LENGTH(text) -> int"),
    ("SUBSTRING", "SUBSTRING(text, start, len)"),
    ("TRIM", "TRIM(text)"),
    ("ABS", "ABS(num)"),
    ("ROUND", "ROUND(num, scale)"),
    ("NOW", "NOW() -> timestamp"),
    ("CURRENT_TIMESTAMP", "CURRENT_TIMESTAMP"),
    ("ROW_NUMBER", "ROW_NUMBER() OVER (...)"),
    ("RANK", "RANK() OVER (...)"),
    ("DENSE_RANK", "DENSE_RANK() OVER (...)"),
];

const POSTGRES_FUNCTIONS: &[(&str, &str)] = &[
    ("DATE_TRUNC", "DATE_TRUNC(field, source) -> timestamp"),
    ("TO_CHAR", "TO_CHAR(value, format) -> text"),
    ("STRING_AGG", "STRING_AGG(expr, delimiter) -> text"),
    ("ARRAY_AGG", "ARRAY_AGG(expr) -> array"),
    (
        "JSONB_BUILD_OBJECT",
        "JSONB_BUILD_OBJECT(k, v, ...) -> jsonb",
    ),
    (
        "JSONB_EXTRACT_PATH_TEXT",
        "JSONB_EXTRACT_PATH_TEXT(jsonb, ...) -> text",
    ),
    ("GENERATE_SERIES", "GENERATE_SERIES(start, stop[, step])"),
    ("GEN_RANDOM_UUID", "GEN_RANDOM_UUID() -> uuid"),
    ("PG_SIZE_PRETTY", "PG_SIZE_PRETTY(bytes) -> text"),
];

const MYSQL_FUNCTIONS: &[(&str, &str)] = &[
    ("CONCAT", "CONCAT(str1, str2, ...) -> string"),
    ("IFNULL", "IFNULL(expr1, expr2)"),
    ("IF", "IF(cond, true_val, false_val)"),
    ("GROUP_CONCAT", "GROUP_CONCAT(expr SEPARATOR ',')"),
    ("DATE_FORMAT", "DATE_FORMAT(date, format)"),
    ("JSON_EXTRACT", "JSON_EXTRACT(json_doc, path)"),
    ("JSON_OBJECT", "JSON_OBJECT(k, v, ...)"),
    ("DATABASE", "DATABASE() -> string"),
    ("VERSION", "VERSION() -> string"),
];

const SQLITE_FUNCTIONS: &[(&str, &str)] = &[
    ("IFNULL", "IFNULL(expr1, expr2)"),
    ("IIF", "IIF(cond, true_val, false_val)"),
    ("TYPEOF", "TYPEOF(expr) -> text"),
    ("GROUP_CONCAT", "GROUP_CONCAT(expr[, sep]) -> text"),
    ("STRFTIME", "STRFTIME(format, timestring, ...) -> text"),
    ("DATETIME", "DATETIME(timestring, ...) -> text"),
    ("JSON_EXTRACT", "JSON_EXTRACT(json, path)"),
    ("JSON_OBJECT", "JSON_OBJECT(k, v, ...)"),
    ("SQLITE_VERSION", "SQLITE_VERSION() -> text"),
    ("CHANGES", "CHANGES() -> integer"),
    ("LAST_INSERT_ROWID", "LAST_INSERT_ROWID() -> integer"),
];

const CLICKHOUSE_KEYWORDS: &[&str] = &[
    "ENGINE",
    "MERGETREE",
    "REPLACINGMERGETREE",
    "SUMMINGMERGETREE",
    "AGGREGATINGMERGETREE",
    "SETTINGS",
    "PREWHERE",
    "FINAL",
    "SAMPLE",
    "ARRAY",
    "TUPLE",
    "LOWCARDINALITY",
    "NULLABLE",
    "FORMAT",
    "TTL",
    "CODEC",
    "MATERIALIZED",
    "OPTIMIZE",
    "SYSTEM",
    "CLUSTER",
];

const MSSQL_KEYWORDS: &[&str] = &[
    "TOP",
    "NOLOCK",
    "IDENTITY",
    "NVARCHAR",
    "VARCHAR",
    "DATETIME2",
    "UNIQUEIDENTIFIER",
    "BIT",
    "MONEY",
    "EXEC",
    "EXECUTE",
    "GO",
    "MERGE",
    "OUTPUT",
    "APPLY",
    "CROSS",
    "OUTER",
    "TRY",
    "CATCH",
    "DECLARE",
    "FETCH",
    "NEXT",
    "ROWS",
    "ONLY",
];

const CLICKHOUSE_FUNCTIONS: &[(&str, &str)] = &[
    ("toDate", "toDate(expr) -> Date"),
    ("toDateTime", "toDateTime(expr) -> DateTime"),
    ("toStartOfHour", "toStartOfHour(dt) -> DateTime"),
    ("toStartOfDay", "toStartOfDay(dt) -> DateTime"),
    ("uniqExact", "uniqExact(expr) -> UInt64"),
    ("quantile", "quantile(level)(expr)"),
    ("groupArray", "groupArray(expr) -> Array"),
    ("arrayJoin", "arrayJoin(arr)"),
    (
        "JSONExtractString",
        "JSONExtractString(json, path) -> String",
    ),
    ("currentDatabase", "currentDatabase() -> String"),
    ("version", "version() -> String"),
];

const MSSQL_FUNCTIONS: &[(&str, &str)] = &[
    ("ISNULL", "ISNULL(expr, replacement)"),
    ("GETDATE", "GETDATE() -> datetime"),
    ("SYSUTCDATETIME", "SYSUTCDATETIME() -> datetime2"),
    ("DATEADD", "DATEADD(datepart, number, date)"),
    ("DATEDIFF", "DATEDIFF(datepart, startdate, enddate)"),
    ("CONVERT", "CONVERT(data_type, expression[, style])"),
    ("STRING_AGG", "STRING_AGG(expression, separator)"),
    ("JSON_VALUE", "JSON_VALUE(expression, path)"),
    ("DB_NAME", "DB_NAME() -> nvarchar"),
    ("SCHEMA_NAME", "SCHEMA_NAME() -> nvarchar"),
];

const REDIS_COMMANDS: &[&str] = &[
    "GET",
    "SET",
    "DEL",
    "MGET",
    "MSET",
    "EXISTS",
    "EXPIRE",
    "TTL",
    "PTTL",
    "TYPE",
    "SCAN",
    "HGET",
    "HSET",
    "HDEL",
    "HGETALL",
    "HKEYS",
    "HVALS",
    "HLEN",
    "HSCAN",
    "LPUSH",
    "RPUSH",
    "LPOP",
    "RPOP",
    "LRANGE",
    "LLEN",
    "SADD",
    "SREM",
    "SMEMBERS",
    "SCARD",
    "SISMEMBER",
    "SSCAN",
    "ZADD",
    "ZREM",
    "ZRANGE",
    "ZREVRANGE",
    "ZSCORE",
    "ZCARD",
    "ZSCAN",
    "XADD",
    "XRANGE",
    "XREVRANGE",
    "XLEN",
    "INFO",
    "DBSIZE",
    "PING",
    "SELECT",
    "MEMORY",
    "OBJECT",
    "CONFIG",
    "WITHSCORES",
    "MATCH",
    "COUNT",
    "NX",
    "XX",
    "EX",
    "PX",
];

const MONGO_KEYWORDS: &[&str] = &[
    "DB",
    "FIND",
    "FINDONE",
    "AGGREGATE",
    "COUNTDOCUMENTS",
    "DISTINCT",
    "SORT",
    "LIMIT",
    "SKIP",
    "INSERTONE",
    "INSERTMANY",
    "UPDATEONE",
    "UPDATEMANY",
    "DELETEONE",
    "DELETEMANY",
    "DROP",
    "GETCOLLECTION",
];

const ORACLE_KEYWORDS: &[&str] = &[
    "DUAL",
    "ROWNUM",
    "ROWID",
    "SYSDATE",
    "SYSTIMESTAMP",
    "VARCHAR2",
    "NVARCHAR2",
    "NUMBER",
    "CLOB",
    "NCLOB",
    "BLOB",
    "RAW",
    "CONNECT",
    "START",
    "PRIOR",
    "LEVEL",
    "MINUS",
    "MERGE",
    "MATCHED",
    "FETCH",
    "NEXT",
    "ROWS",
    "ONLY",
    "DECODE",
    "NVL",
    "NVL2",
    "SEQUENCE",
    "NEXTVAL",
    "CURRVAL",
    "SYNONYM",
    "PACKAGE",
    "BODY",
    "PRAGMA",
    "BULK",
    "COLLECT",
    "RETURNING",
];

const ORACLE_FUNCTIONS: &[(&str, &str)] = &[
    ("SYSDATE", "SYSDATE -> DATE"),
    ("SYSTIMESTAMP", "SYSTIMESTAMP -> TIMESTAMP WITH TIME ZONE"),
    ("NVL", "NVL(expr1, expr2)"),
    ("NVL2", "NVL2(expr1, expr2, expr3)"),
    ("DECODE", "DECODE(expr, search, result, ...)"),
    ("TO_CHAR", "TO_CHAR(value, format) -> VARCHAR2"),
    ("TO_DATE", "TO_DATE(str, format) -> DATE"),
    ("TO_TIMESTAMP", "TO_TIMESTAMP(str, format) -> TIMESTAMP"),
    ("LISTAGG", "LISTAGG(col, delim) WITHIN GROUP (ORDER BY ...)"),
    (
        "SYS_CONTEXT",
        "SYS_CONTEXT(namespace, parameter) -> VARCHAR2",
    ),
    ("REGEXP_LIKE", "REGEXP_LIKE(src, pattern) -> BOOLEAN"),
];

const CQL_KEYWORDS: &[&str] = &[
    "KEYSPACE",
    "KEYSPACES",
    "REPLICATION",
    "CLUSTERING",
    "COMPACT",
    "STORAGE",
    "ALLOW",
    "FILTERING",
    "TTL",
    "TIMESTAMP",
    "WRITETIME",
    "FROZEN",
    "STATIC",
    "COUNTER",
    "MATERIALIZED",
    "BATCH",
    "UNLOGGED",
    "APPLY",
    "USING",
    "PER",
    "PARTITION",
    "TOKEN",
    "TIMEUUID",
    "UUID",
    "VARINT",
    "INET",
    "ASCII",
    "BLOB",
    "LIST",
    "SET",
    "MAP",
    "TUPLE",
    "TYPE",
    "IF",
    "NOT",
    "EXISTS",
    "BYPASS",
    "CACHE",
    "DESCRIBE",
    "USE",
];

const CQL_FUNCTIONS: &[(&str, &str)] = &[
    ("NOW", "NOW() -> timeuuid"),
    ("UUID", "UUID() -> uuid"),
    ("TOKEN", "TOKEN(partition_key, ...) -> bigint"),
    ("TTL", "TTL(column) -> int"),
    ("WRITETIME", "WRITETIME(column) -> bigint"),
    (
        "TOUNIXTIMESTAMP",
        "TOUNIXTIMESTAMP(timeuuid_or_timestamp) -> bigint",
    ),
    ("TOTIMESTAMP", "TOTIMESTAMP(timeuuid_or_date) -> timestamp"),
    ("TODATE", "TODATE(timeuuid_or_timestamp) -> date"),
    ("MINTIMEUUID", "MINTIMEUUID(timestamp) -> timeuuid"),
    ("MAXTIMEUUID", "MAXTIMEUUID(timestamp) -> timeuuid"),
    ("BLOBASBIGINT", "BLOBASBIGINT(blob) -> bigint"),
    ("TEXTASBLOB", "TEXTASBLOB(text) -> blob"),
];
