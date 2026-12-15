use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

const POSTGRESQL_SVG: &[u8] = include_bytes!("../assets/engines/postgresql.svg");
const MYSQL_SVG: &[u8] = include_bytes!("../assets/engines/mysql.svg");
const MARIADB_SVG: &[u8] = include_bytes!("../assets/engines/mariadb.svg");
const SQLITE_SVG: &[u8] = include_bytes!("../assets/engines/sqlite.svg");
const COCKROACHDB_SVG: &[u8] = include_bytes!("../assets/engines/cockroachdb.svg");
const TIDB_SVG: &[u8] = include_bytes!("../assets/engines/tidb.svg");
const CLICKHOUSE_SVG: &[u8] = include_bytes!("../assets/engines/clickhouse.svg");
const MSSQL_SVG: &[u8] = include_bytes!("../assets/engines/mssql.svg");
const REDIS_SVG: &[u8] = include_bytes!("../assets/engines/redis.svg");
const VALKEY_SVG: &[u8] = include_bytes!("../assets/engines/valkey.svg");
const MONGODB_SVG: &[u8] = include_bytes!("../assets/engines/mongodb.svg");
const ORACLE_SVG: &[u8] = include_bytes!("../assets/engines/oracle.svg");
const SCYLLADB_SVG: &[u8] = include_bytes!("../assets/engines/scylladb.svg");
const CASSANDRA_SVG: &[u8] = include_bytes!("../assets/engines/cassandra.svg");

/// Combined asset source bundling local database engine SVGs alongside
/// `gpui-kit`'s Lucide icon catalog (`AllAssets`).
pub struct DbmngAssets;

impl AssetSource for DbmngAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match path {
            "engines/postgresql.svg" => Ok(Some(Cow::Borrowed(POSTGRESQL_SVG))),
            "engines/mysql.svg" => Ok(Some(Cow::Borrowed(MYSQL_SVG))),
            "engines/mariadb.svg" => Ok(Some(Cow::Borrowed(MARIADB_SVG))),
            "engines/sqlite.svg" => Ok(Some(Cow::Borrowed(SQLITE_SVG))),
            "engines/cockroachdb.svg" => Ok(Some(Cow::Borrowed(COCKROACHDB_SVG))),
            "engines/tidb.svg" => Ok(Some(Cow::Borrowed(TIDB_SVG))),
            "engines/clickhouse.svg" => Ok(Some(Cow::Borrowed(CLICKHOUSE_SVG))),
            "engines/mssql.svg" => Ok(Some(Cow::Borrowed(MSSQL_SVG))),
            "engines/redis.svg" => Ok(Some(Cow::Borrowed(REDIS_SVG))),
            "engines/valkey.svg" => Ok(Some(Cow::Borrowed(VALKEY_SVG))),
            "engines/mongodb.svg" => Ok(Some(Cow::Borrowed(MONGODB_SVG))),
            "engines/oracle.svg" => Ok(Some(Cow::Borrowed(ORACLE_SVG))),
            "engines/scylladb.svg" => Ok(Some(Cow::Borrowed(SCYLLADB_SVG))),
            "engines/cassandra.svg" => Ok(Some(Cow::Borrowed(CASSANDRA_SVG))),
            _ => gpui_kit::assets::AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        if path == "engines" {
            return Ok(vec![
                "engines/postgresql.svg".into(),
                "engines/mysql.svg".into(),
                "engines/mariadb.svg".into(),
                "engines/sqlite.svg".into(),
                "engines/cockroachdb.svg".into(),
                "engines/tidb.svg".into(),
                "engines/clickhouse.svg".into(),
                "engines/mssql.svg".into(),
                "engines/redis.svg".into(),
                "engines/valkey.svg".into(),
                "engines/mongodb.svg".into(),
                "engines/oracle.svg".into(),
                "engines/scylladb.svg".into(),
                "engines/cassandra.svg".into(),
            ]);
        }
        gpui_kit::assets::AllAssets.list(path)
    }
}
