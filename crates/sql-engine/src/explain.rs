use dbmng_database::DatabaseEngine;

use crate::readonly::check_read_only_sql;

/// Build a dialect-appropriate `EXPLAIN` statement for `sql`.
///
/// When `analyze` is `true`, verifies `sql` is read-only first so `EXPLAIN ANALYZE`
/// cannot accidentally execute mutating DML/DDL.
pub fn build_explain_sql(
    sql: &str,
    engine: DatabaseEngine,
    analyze: bool,
) -> Result<String, String> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err("No SQL statement to explain.".to_string());
    }

    if analyze {
        check_read_only_sql(trimmed, engine)
            .map_err(|reason| format!("EXPLAIN ANALYZE blocked: {reason}"))?;
    }

    match engine {
        DatabaseEngine::Postgres | DatabaseEngine::CockroachDb => {
            if analyze {
                Ok(format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {trimmed}"))
            } else {
                Ok(format!("EXPLAIN (FORMAT JSON) {trimmed}"))
            }
        }
        DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb => {
            if analyze {
                Ok(format!("EXPLAIN ANALYZE {trimmed}"))
            } else {
                Ok(format!("EXPLAIN FORMAT=JSON {trimmed}"))
            }
        }
        DatabaseEngine::Sqlite => Ok(format!("EXPLAIN QUERY PLAN {trimmed}")),
        DatabaseEngine::DuckDb => {
            if analyze {
                Ok(format!("EXPLAIN (ANALYZE, FORMAT JSON) {trimmed}"))
            } else {
                Ok(format!("EXPLAIN (FORMAT JSON) {trimmed}"))
            }
        }
        DatabaseEngine::ClickHouse => Ok(format!("EXPLAIN PLAN {trimmed}")),
        DatabaseEngine::Oracle => Ok(format!("EXPLAIN PLAN FOR {trimmed}")),
        other => Err(format!(
            "EXPLAIN is not supported for {}.",
            other.display_name()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_dialect_specific_explain_queries() {
        assert_eq!(
            build_explain_sql("SELECT 1;", DatabaseEngine::Postgres, false).unwrap(),
            "EXPLAIN (FORMAT JSON) SELECT 1"
        );
        assert_eq!(
            build_explain_sql("SELECT 1", DatabaseEngine::Postgres, true).unwrap(),
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) SELECT 1"
        );
        assert_eq!(
            build_explain_sql("SELECT 1", DatabaseEngine::MySql, false).unwrap(),
            "EXPLAIN FORMAT=JSON SELECT 1"
        );
        assert_eq!(
            build_explain_sql("SELECT 1", DatabaseEngine::Sqlite, false).unwrap(),
            "EXPLAIN QUERY PLAN SELECT 1"
        );
        assert_eq!(
            build_explain_sql("SELECT 1", DatabaseEngine::DuckDb, false).unwrap(),
            "EXPLAIN (FORMAT JSON) SELECT 1"
        );
        assert_eq!(
            build_explain_sql("SELECT 1", DatabaseEngine::DuckDb, true).unwrap(),
            "EXPLAIN (ANALYZE, FORMAT JSON) SELECT 1"
        );
        assert_eq!(
            build_explain_sql("SELECT 1", DatabaseEngine::ClickHouse, false).unwrap(),
            "EXPLAIN PLAN SELECT 1"
        );
        assert!(build_explain_sql("GET k", DatabaseEngine::Redis, false).is_err());
    }

    #[test]
    fn explain_analyze_blocks_mutating_statements() {
        assert!(build_explain_sql("DELETE FROM users", DatabaseEngine::Postgres, true).is_err());
        assert!(build_explain_sql("UPDATE users SET a = 1", DatabaseEngine::MySql, true).is_err());
    }
}
