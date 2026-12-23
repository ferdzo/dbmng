use crate::{DatabaseCapabilities, DatabaseEngine, ProviderDescriptor, QueryLanguage};

/// Single source of truth for static per-engine metadata across `dbmng-database`,
/// providers, CLI parsing, and desktop UI.
#[derive(Debug, Clone, Copy)]
pub struct EngineMeta {
    pub engine: DatabaseEngine,
    pub display_name: &'static str,
    pub description: &'static str,
    pub aliases: &'static [&'static str],
    pub url_schemes: &'static [&'static str],
    pub icon_asset: &'static str,
    pub brand_color_hex: u32,
    pub default_port: u16,
    pub default_username: &'static str,
    pub is_file_based: bool,
    pub query_language: QueryLanguage,
}

impl EngineMeta {
    pub fn capabilities(&self) -> DatabaseCapabilities {
        match self.engine {
            DatabaseEngine::Postgres => DatabaseCapabilities::postgres(),
            DatabaseEngine::MySql => DatabaseCapabilities::mysql(),
            DatabaseEngine::MariaDb => DatabaseCapabilities::mariadb(),
            DatabaseEngine::Sqlite => DatabaseCapabilities::sqlite(),
            DatabaseEngine::CockroachDb => DatabaseCapabilities::cockroachdb(),
            DatabaseEngine::TiDb => DatabaseCapabilities::tidb(),
            DatabaseEngine::ClickHouse => DatabaseCapabilities::clickhouse(),
            DatabaseEngine::Mssql => DatabaseCapabilities::mssql(),
            DatabaseEngine::Redis | DatabaseEngine::Valkey => DatabaseCapabilities::redis(),
            DatabaseEngine::MongoDb => DatabaseCapabilities::mongodb(),
            DatabaseEngine::Oracle => DatabaseCapabilities::oracle(),
            DatabaseEngine::ScyllaDb | DatabaseEngine::Cassandra => DatabaseCapabilities::cql(),
        }
    }

    pub fn to_descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            engine: self.engine,
            display_name: self.display_name,
            description: self.description,
            aliases: self.aliases,
            icon_asset: self.icon_asset,
            brand_color_hex: self.brand_color_hex,
            default_port: self.default_port,
            default_username: self.default_username,
            is_file_based: self.is_file_based,
            capabilities: self.capabilities(),
        }
    }
}

pub const ENGINE_METAS: &[EngineMeta] = &[
    EngineMeta {
        engine: DatabaseEngine::Postgres,
        display_name: "PostgreSQL",
        description: "Relational database",
        aliases: &["postgres", "postgresql", "pg", "psql"],
        url_schemes: &["postgres", "postgresql"],
        icon_asset: "engines/postgresql.svg",
        brand_color_hex: 0x5294E2,
        default_port: 5432,
        default_username: "postgres",
        is_file_based: false,
        query_language: QueryLanguage::Sql,
    },
    EngineMeta {
        engine: DatabaseEngine::MySql,
        display_name: "MySQL",
        description: "Relational database",
        aliases: &["mysql", "my"],
        url_schemes: &["mysql"],
        icon_asset: "engines/mysql.svg",
        brand_color_hex: 0x00A8C6,
        default_port: 3306,
        default_username: "root",
        is_file_based: false,
        query_language: QueryLanguage::Sql,
    },
    EngineMeta {
        engine: DatabaseEngine::MariaDb,
        display_name: "MariaDB",
        description: "Relational database",
        aliases: &["mariadb", "maria"],
        url_schemes: &["mariadb"],
        icon_asset: "engines/mariadb.svg",
        brand_color_hex: 0xC0765A,
        default_port: 3306,
        default_username: "root",
        is_file_based: false,
        query_language: QueryLanguage::Sql,
    },
    EngineMeta {
        engine: DatabaseEngine::Sqlite,
        display_name: "SQLite",
        description: "Local embedded file database",
        aliases: &["sqlite", "sqlite3", "db", "local", "file"],
        url_schemes: &["sqlite"],
        icon_asset: "engines/sqlite.svg",
        brand_color_hex: 0x4EA3D1,
        default_port: 0,
        default_username: "",
        is_file_based: true,
        query_language: QueryLanguage::Sql,
    },
    EngineMeta {
        engine: DatabaseEngine::CockroachDb,
        display_name: "CockroachDB",
        description: "Distributed SQL database",
        aliases: &["cockroachdb", "cockroach", "crdb"],
        url_schemes: &["cockroachdb"],
        icon_asset: "engines/cockroachdb.svg",
        brand_color_hex: 0x6933FF,
        default_port: 26257,
        default_username: "root",
        is_file_based: false,
        query_language: QueryLanguage::Sql,
    },
    EngineMeta {
        engine: DatabaseEngine::TiDb,
        display_name: "TiDB",
        description: "Distributed HTAP SQL database",
        aliases: &["tidb", "pingcap"],
        url_schemes: &["tidb"],
        icon_asset: "engines/tidb.svg",
        brand_color_hex: 0xE30C34,
        default_port: 4000,
        default_username: "root",
        is_file_based: false,
        query_language: QueryLanguage::Sql,
    },
    EngineMeta {
        engine: DatabaseEngine::ClickHouse,
        display_name: "ClickHouse",
        description: "Columnar OLAP analytics database",
        aliases: &["clickhouse", "ch", "olap"],
        url_schemes: &["clickhouse", "http", "https"],
        icon_asset: "engines/clickhouse.svg",
        brand_color_hex: 0xFFCC00,
        default_port: 8123,
        default_username: "default",
        is_file_based: false,
        query_language: QueryLanguage::Sql,
    },
    EngineMeta {
        engine: DatabaseEngine::Mssql,
        display_name: "SQL Server",
        description: "Microsoft SQL Server (TDS)",
        aliases: &["mssql", "sqlserver", "sql-server", "sql server", "tsql"],
        url_schemes: &["mssql", "sqlserver"],
        icon_asset: "engines/mssql.svg",
        brand_color_hex: 0xCC2927,
        default_port: 1433,
        default_username: "sa",
        is_file_based: false,
        query_language: QueryLanguage::Sql,
    },
    EngineMeta {
        engine: DatabaseEngine::Redis,
        display_name: "Redis",
        description: "In-memory key-value store",
        aliases: &["redis", "kv", "cache", "resp"],
        url_schemes: &["redis", "rediss"],
        icon_asset: "engines/redis.svg",
        brand_color_hex: 0xDC382D,
        default_port: 6379,
        default_username: "",
        is_file_based: false,
        query_language: QueryLanguage::RedisCommand,
    },
    EngineMeta {
        engine: DatabaseEngine::Valkey,
        display_name: "Valkey",
        description: "In-memory key-value store",
        aliases: &["valkey"],
        url_schemes: &["valkey", "valkeys"],
        icon_asset: "engines/valkey.svg",
        brand_color_hex: 0x4F6DF5,
        default_port: 6379,
        default_username: "",
        is_file_based: false,
        query_language: QueryLanguage::RedisCommand,
    },
    EngineMeta {
        engine: DatabaseEngine::MongoDb,
        display_name: "MongoDB",
        description: "Document database (BSON / JSON)",
        aliases: &["mongodb", "mongo", "document", "nosql"],
        url_schemes: &["mongodb", "mongodb+srv"],
        icon_asset: "engines/mongodb.svg",
        brand_color_hex: 0x00ED64,
        default_port: 27017,
        default_username: "",
        is_file_based: false,
        query_language: QueryLanguage::MongoQuery,
    },
    EngineMeta {
        engine: DatabaseEngine::Oracle,
        display_name: "Oracle",
        description: "Relational database",
        aliases: &["oracle", "oracledb", "ora", "tns"],
        url_schemes: &["oracle"],
        icon_asset: "engines/oracle.svg",
        brand_color_hex: 0xEA1B22,
        default_port: 1521,
        default_username: "system",
        is_file_based: false,
        query_language: QueryLanguage::Sql,
    },
    EngineMeta {
        engine: DatabaseEngine::ScyllaDb,
        display_name: "ScyllaDB",
        description: "Low-latency wide-column CQL database",
        aliases: &["scylladb", "scylla"],
        url_schemes: &["scylla", "scylladb"],
        icon_asset: "engines/scylladb.svg",
        brand_color_hex: 0x57D2E5,
        default_port: 9042,
        default_username: "cassandra",
        is_file_based: false,
        query_language: QueryLanguage::Sql,
    },
    EngineMeta {
        engine: DatabaseEngine::Cassandra,
        display_name: "Cassandra",
        description: "Distributed wide-column CQL database",
        aliases: &["cassandra", "cql", "apache-cassandra"],
        url_schemes: &["cassandra", "cql"],
        icon_asset: "engines/cassandra.svg",
        brand_color_hex: 0x1287B1,
        default_port: 9042,
        default_username: "cassandra",
        is_file_based: false,
        query_language: QueryLanguage::Sql,
    },
];

impl DatabaseEngine {
    pub fn all_metas() -> &'static [EngineMeta] {
        ENGINE_METAS
    }

    pub fn meta(&self) -> &'static EngineMeta {
        let idx = match self {
            DatabaseEngine::Postgres => 0,
            DatabaseEngine::MySql => 1,
            DatabaseEngine::MariaDb => 2,
            DatabaseEngine::Sqlite => 3,
            DatabaseEngine::CockroachDb => 4,
            DatabaseEngine::TiDb => 5,
            DatabaseEngine::ClickHouse => 6,
            DatabaseEngine::Mssql => 7,
            DatabaseEngine::Redis => 8,
            DatabaseEngine::Valkey => 9,
            DatabaseEngine::MongoDb => 10,
            DatabaseEngine::Oracle => 11,
            DatabaseEngine::ScyllaDb => 12,
            DatabaseEngine::Cassandra => 13,
        };
        &ENGINE_METAS[idx]
    }

    pub fn descriptor(&self) -> ProviderDescriptor {
        self.meta().to_descriptor()
    }

    pub fn capabilities(&self) -> DatabaseCapabilities {
        self.meta().capabilities()
    }

    pub fn from_alias(raw: &str) -> Option<DatabaseEngine> {
        let key = raw.trim().to_ascii_lowercase();
        ENGINE_METAS
            .iter()
            .find(|m| m.aliases.iter().any(|a| *a == key))
            .map(|m| m.engine)
    }

    pub fn from_url_scheme(scheme: &str) -> Option<DatabaseEngine> {
        let key = scheme.trim().to_ascii_lowercase();
        ENGINE_METAS
            .iter()
            .find(|m| m.url_schemes.iter().any(|s| *s == key))
            .map(|m| m.engine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn engine_metas_have_unique_aliases_schemes_and_valid_assets() {
        let mut seen_engines = HashSet::new();
        let mut seen_aliases = HashSet::new();
        let mut seen_schemes = HashSet::new();

        for meta in ENGINE_METAS {
            assert!(
                seen_engines.insert(meta.engine),
                "duplicate engine in ENGINE_METAS: {:?}",
                meta.engine
            );
            assert_eq!(meta.engine.meta().engine, meta.engine);
            assert!(!meta.display_name.is_empty());
            assert!(
                meta.icon_asset.starts_with("engines/") && meta.icon_asset.ends_with(".svg"),
                "invalid icon asset path: {}",
                meta.icon_asset
            );
            assert!(
                !meta.aliases.is_empty(),
                "missing aliases for {:?}",
                meta.engine
            );
            assert!(
                !meta.url_schemes.is_empty(),
                "missing url_schemes for {:?}",
                meta.engine
            );

            for alias in meta.aliases {
                assert!(
                    seen_aliases.insert(*alias),
                    "duplicate alias '{alias}' across engines"
                );
                assert_eq!(
                    DatabaseEngine::from_alias(alias),
                    Some(meta.engine),
                    "alias '{alias}' failed round-trip"
                );
            }

            for scheme in meta.url_schemes {
                assert!(
                    seen_schemes.insert(*scheme),
                    "duplicate URL scheme '{scheme}' across engines"
                );
                assert_eq!(
                    DatabaseEngine::from_url_scheme(scheme),
                    Some(meta.engine),
                    "URL scheme '{scheme}' failed round-trip"
                );
            }
        }
    }
}
