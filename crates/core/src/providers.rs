use std::sync::Arc;

use dbmng_clickhouse::ClickHouseProvider;
use dbmng_cockroachdb::CockroachDbProvider;
use dbmng_database::ProviderRegistry;
use dbmng_mariadb::MariaDbProvider;
use dbmng_mongodb::MongoDbProvider;
use dbmng_mssql::MssqlProvider;
use dbmng_mysql::MySqlProvider;
use dbmng_oracle::OracleProvider;
use dbmng_postgres::PostgresProvider;
use dbmng_redis::RedisProvider;
use dbmng_scylla::ScyllaProvider;
use dbmng_sqlite::SqliteProvider;
use dbmng_tidb::TiDbProvider;

/// Build the registry containing all built-in pure-Rust database providers.
pub fn build_provider_registry() -> ProviderRegistry {
    let mut registry = ProviderRegistry::new();
    registry.register(Arc::new(PostgresProvider::new()));
    registry.register(Arc::new(MySqlProvider::new()));
    registry.register(Arc::new(MariaDbProvider::new()));
    registry.register(Arc::new(SqliteProvider::new()));
    registry.register(Arc::new(CockroachDbProvider::new()));
    registry.register(Arc::new(TiDbProvider::new()));
    registry.register(Arc::new(ClickHouseProvider::new()));
    registry.register(Arc::new(MssqlProvider::new()));
    registry.register(Arc::new(RedisProvider::redis()));
    registry.register(Arc::new(RedisProvider::valkey()));
    registry.register(Arc::new(MongoDbProvider::new()));
    registry.register(Arc::new(OracleProvider::new()));
    registry.register(Arc::new(ScyllaProvider::scylla()));
    registry.register(Arc::new(ScyllaProvider::cassandra()));
    registry
}
