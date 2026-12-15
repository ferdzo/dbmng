use serde::{Deserialize, Serialize};

/// Query language spoken by an engine so the editor, splitter, diagnostics,
/// read-only guard, and result browser adapt cleanly to SQL and NoSQL engines alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QueryLanguage {
    #[default]
    Sql,
    RedisCommand,
    MongoQuery,
}

/// Describes how a database engine organizes databases and namespaces (schemas).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NamespaceModel {
    /// Two-level hierarchy: Database -> Schema -> Objects (e.g., PostgreSQL).
    DatabaseAndSchema,
    /// Single-level hierarchy where database and schema are synonymous (e.g., MySQL).
    DatabaseAsSchema,
}

/// Capability flags reported by a database provider so the UI and SQL engine
/// adapt cleanly without scattering engine-specific conditionals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseCapabilities {
    pub query_language: QueryLanguage,
    pub namespace_model: NamespaceModel,
    pub supports_query_cancellation: bool,
    pub supports_transactions: bool,
    pub supports_savepoints: bool,
    pub supports_returning: bool,
    pub supports_views: bool,
    pub supports_materialized_views: bool,
    pub supports_functions: bool,
    pub supports_procedures: bool,
    pub supports_explain: bool,
    pub identifier_quote: char,
}

impl DatabaseCapabilities {
    pub fn is_sql(&self) -> bool {
        self.query_language == QueryLanguage::Sql
    }

    pub fn postgres() -> Self {
        Self {
            query_language: QueryLanguage::Sql,
            namespace_model: NamespaceModel::DatabaseAndSchema,
            supports_query_cancellation: true,
            supports_transactions: true,
            supports_savepoints: true,
            supports_returning: true,
            supports_views: true,
            supports_materialized_views: true,
            supports_functions: true,
            supports_procedures: true,
            supports_explain: true,
            identifier_quote: '"',
        }
    }

    pub fn mysql() -> Self {
        Self {
            query_language: QueryLanguage::Sql,
            namespace_model: NamespaceModel::DatabaseAsSchema,
            supports_query_cancellation: true,
            supports_transactions: true,
            supports_savepoints: true,
            supports_returning: false,
            supports_views: true,
            supports_materialized_views: false,
            supports_functions: true,
            supports_procedures: true,
            supports_explain: true,
            identifier_quote: '`',
        }
    }

    pub fn mariadb() -> Self {
        Self {
            query_language: QueryLanguage::Sql,
            namespace_model: NamespaceModel::DatabaseAsSchema,
            supports_query_cancellation: true,
            supports_transactions: true,
            supports_savepoints: true,
            supports_returning: true,
            supports_views: true,
            supports_materialized_views: false,
            supports_functions: true,
            supports_procedures: true,
            supports_explain: true,
            identifier_quote: '`',
        }
    }

    pub fn sqlite() -> Self {
        Self {
            query_language: QueryLanguage::Sql,
            namespace_model: NamespaceModel::DatabaseAsSchema,
            supports_query_cancellation: true,
            supports_transactions: true,
            supports_savepoints: true,
            supports_returning: true,
            supports_views: true,
            supports_materialized_views: false,
            supports_functions: false,
            supports_procedures: false,
            supports_explain: true,
            identifier_quote: '"',
        }
    }

    pub fn cockroachdb() -> Self {
        Self {
            supports_procedures: false,
            ..Self::postgres()
        }
    }

    pub fn tidb() -> Self {
        Self {
            supports_procedures: false,
            supports_functions: false,
            ..Self::mysql()
        }
    }

    pub fn clickhouse() -> Self {
        Self {
            query_language: QueryLanguage::Sql,
            namespace_model: NamespaceModel::DatabaseAsSchema,
            supports_query_cancellation: true,
            supports_transactions: false,
            supports_savepoints: false,
            supports_returning: false,
            supports_views: true,
            supports_materialized_views: true,
            supports_functions: true,
            supports_procedures: false,
            supports_explain: true,
            identifier_quote: '`',
        }
    }

    pub fn mssql() -> Self {
        Self {
            query_language: QueryLanguage::Sql,
            namespace_model: NamespaceModel::DatabaseAndSchema,
            supports_query_cancellation: false,
            supports_transactions: true,
            supports_savepoints: true,
            supports_returning: false,
            supports_views: true,
            supports_materialized_views: false,
            supports_functions: true,
            supports_procedures: true,
            supports_explain: false,
            identifier_quote: '[',
        }
    }

    pub fn redis() -> Self {
        Self {
            query_language: QueryLanguage::RedisCommand,
            namespace_model: NamespaceModel::DatabaseAndSchema,
            supports_query_cancellation: false,
            supports_transactions: false,
            supports_savepoints: false,
            supports_returning: false,
            supports_views: false,
            supports_materialized_views: false,
            supports_functions: false,
            supports_procedures: false,
            supports_explain: false,
            identifier_quote: '"',
        }
    }

    pub fn mongodb() -> Self {
        Self {
            query_language: QueryLanguage::MongoQuery,
            namespace_model: NamespaceModel::DatabaseAsSchema,
            supports_query_cancellation: false,
            supports_transactions: false,
            supports_savepoints: false,
            supports_returning: false,
            supports_views: false,
            supports_materialized_views: false,
            supports_functions: false,
            supports_procedures: false,
            supports_explain: false,
            identifier_quote: '"',
        }
    }

    pub fn oracle() -> Self {
        Self {
            query_language: QueryLanguage::Sql,
            namespace_model: NamespaceModel::DatabaseAndSchema,
            supports_query_cancellation: false,
            supports_transactions: true,
            supports_savepoints: true,
            supports_returning: true,
            supports_views: true,
            supports_materialized_views: true,
            supports_functions: true,
            supports_procedures: true,
            supports_explain: true,
            identifier_quote: '"',
        }
    }

    pub fn duckdb() -> Self {
        Self {
            query_language: QueryLanguage::Sql,
            namespace_model: NamespaceModel::DatabaseAndSchema,
            supports_query_cancellation: true,
            supports_transactions: true,
            supports_savepoints: false,
            supports_returning: true,
            supports_views: true,
            supports_materialized_views: false,
            supports_functions: true,
            supports_procedures: false,
            supports_explain: true,
            identifier_quote: '"',
        }
    }
}
