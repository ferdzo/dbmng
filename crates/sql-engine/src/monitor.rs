use dbmng_database::DatabaseEngine;

/// Dialect-specific active session / running query introspection spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionMonitorSpec {
    pub list_sql: &'static str,
    pub id_column: &'static str,
}

/// Return the active-session / running-queries SQL for `engine`, if supported.
pub fn session_monitor_spec(engine: DatabaseEngine) -> Option<SessionMonitorSpec> {
    match engine {
        DatabaseEngine::Postgres | DatabaseEngine::CockroachDb => Some(SessionMonitorSpec {
            list_sql: "SELECT pid, usename AS user, datname AS database, state, query_start, LEFT(query, 200) AS query FROM pg_stat_activity WHERE pid <> pg_backend_pid() ORDER BY query_start DESC NULLS LAST LIMIT 200",
            id_column: "pid",
        }),
        DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb => {
            Some(SessionMonitorSpec {
                list_sql: "SHOW FULL PROCESSLIST",
                id_column: "Id",
            })
        }
        DatabaseEngine::ClickHouse => Some(SessionMonitorSpec {
            list_sql: "SELECT query_id, user, elapsed, read_rows, LEFT(query, 200) AS query FROM system.processes ORDER BY elapsed DESC LIMIT 200",
            id_column: "query_id",
        }),
        DatabaseEngine::Mssql => Some(SessionMonitorSpec {
            list_sql: "SELECT r.session_id, s.login_name, DB_NAME(r.database_id) AS database_name, r.status, r.total_elapsed_time, SUBSTRING(t.text, 1, 200) AS query FROM sys.dm_exec_requests r JOIN sys.dm_exec_sessions s ON r.session_id = s.session_id CROSS APPLY sys.dm_exec_sql_text(r.sql_handle) t WHERE r.session_id <> @@SPID",
            id_column: "session_id",
        }),
        _ => None,
    }
}

/// Build a dialect-specific `KILL` / cancel query statement for `target_id`.
pub fn build_kill_query_sql(engine: DatabaseEngine, target_id: &str) -> Result<String, String> {
    let trimmed = target_id.trim();
    if trimmed.is_empty() {
        return Err("Session/query ID is empty.".to_string());
    }

    match engine {
        DatabaseEngine::Postgres | DatabaseEngine::CockroachDb => {
            let pid: i64 = trimmed
                .parse()
                .map_err(|_| format!("Invalid PostgreSQL PID '{trimmed}'"))?;
            Ok(format!("SELECT pg_cancel_backend({pid})"))
        }
        DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb => {
            let id: u64 = trimmed
                .parse()
                .map_err(|_| format!("Invalid MySQL process ID '{trimmed}'"))?;
            Ok(format!("KILL QUERY {id}"))
        }
        DatabaseEngine::ClickHouse => {
            let escaped = trimmed.replace('\\', "\\\\").replace('\'', "''");
            Ok(format!("KILL QUERY WHERE query_id = '{escaped}' SYNC"))
        }
        DatabaseEngine::Mssql => {
            let spid: i64 = trimmed
                .parse()
                .map_err(|_| format!("Invalid SQL Server SPID '{trimmed}'"))?;
            Ok(format!("KILL {spid}"))
        }
        other => Err(format!(
            "Kill Query is not supported for {}.",
            other.display_name()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_session_monitor_and_kill_queries() {
        assert!(session_monitor_spec(DatabaseEngine::Postgres).is_some());
        assert!(session_monitor_spec(DatabaseEngine::MySql).is_some());
        assert!(session_monitor_spec(DatabaseEngine::ClickHouse).is_some());
        assert!(session_monitor_spec(DatabaseEngine::Mssql).is_some());
        assert!(session_monitor_spec(DatabaseEngine::Sqlite).is_none());

        assert_eq!(
            build_kill_query_sql(DatabaseEngine::Postgres, "1234").unwrap(),
            "SELECT pg_cancel_backend(1234)"
        );
        assert_eq!(
            build_kill_query_sql(DatabaseEngine::MySql, "42").unwrap(),
            "KILL QUERY 42"
        );
        assert_eq!(
            build_kill_query_sql(DatabaseEngine::ClickHouse, "abc'1").unwrap(),
            "KILL QUERY WHERE query_id = 'abc''1' SYNC"
        );
        assert_eq!(
            build_kill_query_sql(DatabaseEngine::ClickHouse, "abc\\").unwrap(),
            r"KILL QUERY WHERE query_id = 'abc\\' SYNC"
        );
        assert_eq!(
            build_kill_query_sql(DatabaseEngine::ClickHouse, "a\\'b").unwrap(),
            r"KILL QUERY WHERE query_id = 'a\\''b' SYNC"
        );
        assert_eq!(
            build_kill_query_sql(DatabaseEngine::Mssql, "55").unwrap(),
            "KILL 55"
        );
        assert!(build_kill_query_sql(DatabaseEngine::Postgres, "1; DROP TABLE x").is_err());
    }
}
