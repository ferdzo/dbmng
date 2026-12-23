//! Core database abstractions, typed values, catalog model, capabilities, and traits.

pub mod capabilities;
pub mod catalog;
pub mod config;
pub mod engine_meta;
pub mod error;
pub mod sync;
pub mod traits;
pub mod types;

pub use capabilities::{DatabaseCapabilities, NamespaceModel, QueryLanguage};
pub use catalog::{
    CatalogCache, ColumnInfo, ConstraintInfo, DatabaseInfo, ForeignKeyInfo, IndexInfo,
    NamespaceInfo, NamespaceKey, RoutineInfo, RoutineKind, TableDetails, TableInfo, TableKey,
    TableKind, TriggerInfo,
};
pub use config::{
    ConnectionConfig, ConnectionCredentials, ConnectionExportBundle, DatabaseEngine, SshAuthMethod,
    SshTunnelConfig, TlsConfig, TlsMode,
};
pub use engine_meta::{ENGINE_METAS, EngineMeta};
pub use error::{DbError, DbResult, StructuredDbError};
pub use sync::{MutexExt, RwLockExt};
pub use traits::{
    CatalogProvider, DatabaseProvider, DatabaseSession, DelegatingSession, ProviderDescriptor,
    ProviderRegistry, QueryCanceller, QueryExecutionHandle, QueryOptions,
};
pub use types::{ColumnMeta, DbValue, QueryEvent, SessionInfo, TransactionState};

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;
    use std::str::FromStr;

    #[test]
    fn identifier_quoting_is_dialect_aware() {
        assert_eq!(
            DatabaseEngine::Postgres.quote_identifier("users"),
            "\"users\""
        );
        assert_eq!(
            DatabaseEngine::Postgres.quote_identifier("weird\"name"),
            "\"weird\"\"name\""
        );
        assert_eq!(DatabaseEngine::MySql.quote_identifier("users"), "`users`");
        assert_eq!(
            DatabaseEngine::MySql.quote_identifier("weird`name"),
            "`weird``name`"
        );
    }

    #[test]
    fn db_value_preserves_types_and_formats_cleanly() {
        assert!(DbValue::Null.is_null());
        assert_eq!(DbValue::Null.to_display_string(), "NULL");
        assert!(DbValue::Decimal(Decimal::from_str("123.45").unwrap()).is_numeric());
        assert_eq!(
            DbValue::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]).to_display_string(),
            "0xDEADBEEF"
        );
        assert_eq!(
            DbValue::Array(vec![DbValue::Int32(1), DbValue::Int32(2)]).to_display_string(),
            "{1, 2}"
        );
    }

    #[test]
    fn catalog_cache_stores_and_resolves_tables_and_columns() {
        let mut cache = CatalogCache::new(NamespaceModel::DatabaseAndSchema);
        cache.set_databases(vec![DatabaseInfo {
            name: "app".into(),
            is_current: true,
        }]);
        cache.set_tables(
            "app",
            "public",
            vec![TableInfo {
                database: "app".into(),
                namespace: "public".into(),
                name: "users".into(),
                kind: TableKind::Table,
                estimated_rows: Some(100),
                comment: None,
            }],
        );
        cache.set_table_details(
            "app",
            "public",
            "users",
            TableDetails {
                columns: vec![ColumnInfo {
                    name: "id".into(),
                    data_type: "int4".into(),
                    nullable: false,
                    default_value: None,
                    is_primary_key: true,
                    ordinal_position: 1,
                    comment: None,
                }],
                ..Default::default()
            },
        );

        assert_eq!(cache.all_tables().len(), 1);
        let cols = cache.find_columns(Some("public"), "users");
        assert_eq!(cols.len(), 1);
        assert_eq!(cols[0].name, "id");
        assert!(cols[0].is_primary_key);
    }

    #[test]
    fn connection_config_excludes_passwords_and_generates_credential_key() {
        let cfg = ConnectionConfig::new(
            "Local PG",
            DatabaseEngine::Postgres,
            "127.0.0.1",
            15432,
            "dbmng",
            Some("dbmng_dev".into()),
        );
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("password"));
        assert!(cfg.credential_key().starts_with("dbmng:conn:"));
    }
}
