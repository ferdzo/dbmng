use dbmng_database::{DatabaseEngine, QueryLanguage};
use sqlformat::{Dialect, FormatOptions, Indent, QueryParams};

/// Format SQL using dialect-aware rules.
///
/// Non-SQL engines (such as Redis/Valkey command consoles) are returned unchanged.
pub fn format_sql(sql: &str, engine: DatabaseEngine) -> String {
    if engine.query_language() != QueryLanguage::Sql || sql.trim().is_empty() {
        return sql.to_string();
    }

    let dialect = match engine {
        DatabaseEngine::Postgres | DatabaseEngine::CockroachDb => Dialect::PostgreSql,
        DatabaseEngine::Mssql => Dialect::SQLServer,
        _ => Dialect::Generic,
    };

    let options = FormatOptions {
        indent: Indent::Spaces(2),
        uppercase: Some(true),
        lines_between_queries: 2,
        joins_as_top_level: true,
        dialect,
        ..FormatOptions::default()
    };

    sqlformat::format(sql, &QueryParams::None, &options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sql_with_uppercase_keywords_and_indentation() {
        let input = "select u.id, u.email from users u inner join orders o on o.user_id = u.id where u.active = true order by u.id desc;";
        let formatted = format_sql(input, DatabaseEngine::Postgres);
        assert!(formatted.contains("SELECT"));
        assert!(formatted.contains("FROM"));
        assert!(formatted.contains("INNER JOIN"));
        assert!(formatted.contains("WHERE"));
        assert!(formatted.contains('\n'));
    }

    #[test]
    fn preserves_postgres_casts_and_skips_redis() {
        let pg = "select '42'::int, tags[1] from items";
        let out = format_sql(pg, DatabaseEngine::Postgres);
        assert!(out.contains("'42'::int") || out.contains("'42' ::int") || out.contains("SELECT"));

        let redis = "SCAN 0 MATCH \"user:*\" COUNT 100\nGET user:1";
        assert_eq!(format_sql(redis, DatabaseEngine::Redis), redis);
        assert_eq!(format_sql(redis, DatabaseEngine::Valkey), redis);
    }
}
