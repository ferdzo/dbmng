use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::QueryLanguage;

/// Supported database engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseEngine {
    Postgres,
    MySql,
    MariaDb,
    Sqlite,
    CockroachDb,
    TiDb,
    ClickHouse,
    Mssql,
    Redis,
    Valkey,
    MongoDb,
    Oracle,
    ScyllaDb,
    Cassandra,
}

impl DatabaseEngine {
    pub fn display_name(&self) -> &'static str {
        match self {
            DatabaseEngine::Postgres => "PostgreSQL",
            DatabaseEngine::MySql => "MySQL",
            DatabaseEngine::MariaDb => "MariaDB",
            DatabaseEngine::Sqlite => "SQLite",
            DatabaseEngine::CockroachDb => "CockroachDB",
            DatabaseEngine::TiDb => "TiDB",
            DatabaseEngine::ClickHouse => "ClickHouse",
            DatabaseEngine::Mssql => "SQL Server",
            DatabaseEngine::Redis => "Redis",
            DatabaseEngine::Valkey => "Valkey",
            DatabaseEngine::MongoDb => "MongoDB",
            DatabaseEngine::Oracle => "Oracle",
            DatabaseEngine::ScyllaDb => "ScyllaDB",
            DatabaseEngine::Cassandra => "Cassandra",
        }
    }

    pub fn default_port(&self) -> u16 {
        match self {
            DatabaseEngine::Postgres => 5432,
            DatabaseEngine::MySql | DatabaseEngine::MariaDb => 3306,
            DatabaseEngine::Sqlite => 0,
            DatabaseEngine::CockroachDb => 26257,
            DatabaseEngine::TiDb => 4000,
            DatabaseEngine::ClickHouse => 8123,
            DatabaseEngine::Mssql => 1433,
            DatabaseEngine::Redis | DatabaseEngine::Valkey => 6379,
            DatabaseEngine::MongoDb => 27017,
            DatabaseEngine::Oracle => 1521,
            DatabaseEngine::ScyllaDb | DatabaseEngine::Cassandra => 9042,
        }
    }

    pub fn query_language(&self) -> QueryLanguage {
        match self {
            DatabaseEngine::Redis | DatabaseEngine::Valkey => QueryLanguage::RedisCommand,
            DatabaseEngine::MongoDb => QueryLanguage::MongoQuery,
            _ => QueryLanguage::Sql,
        }
    }

    pub fn is_file_based(&self) -> bool {
        matches!(self, DatabaseEngine::Sqlite)
    }

    pub fn quote_identifier(&self, ident: &str) -> String {
        match self {
            DatabaseEngine::Postgres
            | DatabaseEngine::Sqlite
            | DatabaseEngine::CockroachDb
            | DatabaseEngine::MongoDb
            | DatabaseEngine::Oracle
            | DatabaseEngine::ScyllaDb
            | DatabaseEngine::Cassandra => {
                format!("\"{}\"", ident.replace('"', "\"\""))
            }
            DatabaseEngine::Redis | DatabaseEngine::Valkey => {
                let mut escaped = String::with_capacity(ident.len() + 2);
                escaped.push('"');
                for ch in ident.chars() {
                    match ch {
                        '\\' => escaped.push_str("\\\\"),
                        '"' => escaped.push_str("\\\""),
                        '\n' => escaped.push_str("\\n"),
                        '\r' => escaped.push_str("\\r"),
                        '\t' => escaped.push_str("\\t"),
                        c => escaped.push(c),
                    }
                }
                escaped.push('"');
                escaped
            }
            DatabaseEngine::MySql
            | DatabaseEngine::MariaDb
            | DatabaseEngine::TiDb
            | DatabaseEngine::ClickHouse => {
                format!("`{}`", ident.replace('`', "``"))
            }
            DatabaseEngine::Mssql => {
                format!("[{}]", ident.replace(']', "]]"))
            }
        }
    }
}

impl std::fmt::Display for DatabaseEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.display_name())
    }
}

/// TLS verification mode for database connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TlsMode {
    #[default]
    Disable,
    Prefer,
    Require,
    VerifyCa,
    VerifyFull,
}

impl TlsMode {
    pub fn display_name(&self) -> &'static str {
        match self {
            TlsMode::Disable => "Disable",
            TlsMode::Prefer => "Prefer",
            TlsMode::Require => "Require",
            TlsMode::VerifyCa => "Verify CA",
            TlsMode::VerifyFull => "Verify Full",
        }
    }
}

/// TLS configuration for a connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TlsConfig {
    pub mode: TlsMode,
    pub ca_cert_path: Option<String>,
    pub client_cert_path: Option<String>,
    pub client_key_path: Option<String>,
}

/// Authentication method for an SSH bastion/tunnel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SshAuthMethod {
    #[default]
    Agent,
    KeyFile,
    Password,
}

impl SshAuthMethod {
    pub fn display_name(&self) -> &'static str {
        match self {
            SshAuthMethod::Agent => "SSH Agent",
            SshAuthMethod::KeyFile => "Key File",
            SshAuthMethod::Password => "Password",
        }
    }
}

/// Optional SSH tunnel (local TCP port forwarding) configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshTunnelConfig {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub username: String,
    #[serde(default)]
    pub auth_method: SshAuthMethod,
    pub key_path: Option<String>,
}

impl Default for SshTunnelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 22,
            username: String::new(),
            auth_method: SshAuthMethod::Agent,
            key_path: None,
        }
    }
}

/// Persisted connection configuration.
///
/// Passwords and secrets are deliberately excluded from this struct and stored
/// separately via the credential store (`crates/storage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionConfig {
    pub id: Uuid,
    pub name: String,
    pub engine: DatabaseEngine,
    pub host: String,
    pub port: u16,
    pub database: Option<String>,
    pub username: String,
    pub tls: TlsConfig,
    pub connect_timeout_secs: u64,
    pub read_only: bool,
    pub color_tag: Option<String>,
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub ssh_tunnel: Option<SshTunnelConfig>,
}

impl ConnectionConfig {
    pub fn new(
        name: impl Into<String>,
        engine: DatabaseEngine,
        host: impl Into<String>,
        port: u16,
        username: impl Into<String>,
        database: Option<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            engine,
            host: host.into(),
            port,
            database,
            username: username.into(),
            tls: TlsConfig::default(),
            connect_timeout_secs: 10,
            read_only: false,
            color_tag: None,
            environment: None,
            group: None,
            ssh_tunnel: None,
        }
    }

    pub fn environment_tag(&self) -> Option<&str> {
        self.environment
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn group_name(&self) -> Option<&str> {
        self.group
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Credential storage key for this connection.
    pub fn credential_key(&self) -> String {
        format!("dbmng:conn:{}", self.id)
    }

    /// Credential storage key for this connection's SSH password or key passphrase.
    pub fn ssh_credential_key(&self) -> String {
        format!("dbmng:ssh:{}", self.id)
    }

    pub fn summary(&self) -> String {
        if self.engine.is_file_based() {
            return self
                .database
                .as_deref()
                .filter(|s| !s.is_empty())
                .or_else(|| (!self.host.is_empty()).then_some(self.host.as_str()))
                .unwrap_or(":memory:")
                .to_string();
        }
        let db = self.database.as_deref().unwrap_or("(default)");
        format!("{}@{}:{}/{}", self.username, self.host, self.port, db)
    }
}

/// Secret-free export bundle of connection profiles for team sharing or backup.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionExportBundle {
    pub version: u32,
    pub connections: Vec<ConnectionConfig>,
}
#[derive(Debug, Clone, Default)]
pub struct ConnectionCredentials {
    pub password: Option<String>,
    pub ssh_secret: Option<String>,
}

impl ConnectionCredentials {
    pub fn with_password(password: impl Into<String>) -> Self {
        Self {
            password: Some(password.into()),
            ssh_secret: None,
        }
    }
}
