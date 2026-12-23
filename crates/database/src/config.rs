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
        self.meta().display_name
    }

    pub fn default_port(&self) -> u16 {
        self.meta().default_port
    }

    pub fn query_language(&self) -> QueryLanguage {
        self.meta().query_language
    }

    pub fn is_file_based(&self) -> bool {
        self.meta().is_file_based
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
        let redacted_host = redact_uri_userinfo(&self.host);
        if uri_scheme_end(redacted_host.as_ref()).is_some() {
            return redacted_host.trim().to_string();
        }
        let db = self.database.as_deref().unwrap_or("(default)");
        format!("{}@{}:{}/{}", self.username, redacted_host, self.port, db)
    }
}

fn uri_scheme_end(raw: &str) -> Option<usize> {
    let lead = raw.len() - raw.trim_start().len();
    let trimmed = &raw[lead..];
    let scheme_end = trimmed.find("://")?;
    let scheme = &trimmed[..scheme_end];
    if scheme.is_empty()
        || !scheme.as_bytes()[0].is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }
    Some(lead + scheme_end + 3)
}

fn uri_userinfo_span(raw: &str) -> Option<(usize, usize)> {
    let after_scheme = uri_scheme_end(raw)?;
    let authority_end = raw[after_scheme..]
        .find(['/', '?', '#'])
        .map(|off| after_scheme + off)
        .unwrap_or(raw.len());
    let authority = &raw[after_scheme..authority_end];
    // Use rfind so passwords containing literal '@' are redacted completely.
    let at_rel = authority.rfind('@')?;
    if at_rel == 0 {
        return None;
    }
    Some((after_scheme, after_scheme + at_rel))
}

/// Returns `true` when `raw` looks like a URI with embedded userinfo (`scheme://userinfo@authority`)
/// before any `/`, `?`, or `#`.
pub fn has_uri_userinfo(raw: &str) -> bool {
    uri_userinfo_span(raw).is_some()
}

/// Replaces embedded URI userinfo (`scheme://userinfo@authority`) with `***`.
pub fn redact_uri_userinfo(raw: &str) -> std::borrow::Cow<'_, str> {
    let Some((start, end)) = uri_userinfo_span(raw) else {
        return std::borrow::Cow::Borrowed(raw);
    };
    let mut out = String::with_capacity(raw.len());
    out.push_str(&raw[..start]);
    out.push_str("***");
    out.push_str(&raw[end..]);
    std::borrow::Cow::Owned(out)
}

/// Secret-free export bundle of connection profiles for team sharing or backup.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionExportBundle {
    pub version: u32,
    pub connections: Vec<ConnectionConfig>,
}
#[derive(Clone, Default)]
pub struct ConnectionCredentials {
    pub password: Option<String>,
    pub ssh_secret: Option<String>,
}

impl std::fmt::Debug for ConnectionCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionCredentials")
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field(
                "ssh_secret",
                &self.ssh_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl ConnectionCredentials {
    pub fn with_password(password: impl Into<String>) -> Self {
        Self {
            password: Some(password.into()),
            ssh_secret: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_and_redacts_uri_userinfo() {
        assert!(has_uri_userinfo(
            "mongodb://alice:s3cr3t@cluster.example.net:27017/app"
        ));
        assert!(has_uri_userinfo(
            "mongodb+srv://alice:p@ss@cluster.example.net/app"
        ));
        assert!(has_uri_userinfo("postgres://alice@db.internal:5432/app"));
        assert!(has_uri_userinfo("  mongodb://:onlypass@host:27017"));
        assert!(!has_uri_userinfo(
            "mongodb://cluster.example.net:27017/app?opt=a@b"
        ));
        assert!(!has_uri_userinfo("mongodb://cluster.example.net:27017/a@b"));
        assert!(!has_uri_userinfo("db.internal"));
        assert!(!has_uri_userinfo("mongodb://@host:27017"));

        assert_eq!(
            redact_uri_userinfo("mongodb://alice:s3cr3t@cluster.example.net:27017/app"),
            "mongodb://***@cluster.example.net:27017/app"
        );
        assert_eq!(
            redact_uri_userinfo("mongodb+srv://alice:p@ss@cluster.example.net/app"),
            "mongodb+srv://***@cluster.example.net/app"
        );
        assert_eq!(
            redact_uri_userinfo("mongodb://cluster.example.net:27017/app"),
            "mongodb://cluster.example.net:27017/app"
        );
    }

    #[test]
    fn summary_redacts_and_formats_uri_hosts() {
        let cfg = ConnectionConfig::new(
            "Mongo Legacy",
            DatabaseEngine::MongoDb,
            "mongodb://admin:topsecret@mongo.internal:27017/app",
            27017,
            "",
            Some("app".into()),
        );
        let s = cfg.summary();
        assert_eq!(s, "mongodb://***@mongo.internal:27017/app");
        assert!(!s.contains("topsecret"));
        assert!(!s.contains("admin"));

        let clean_uri = ConnectionConfig::new(
            "Mongo Clean URI",
            DatabaseEngine::MongoDb,
            "mongodb+srv://cluster0.example.net/app",
            27017,
            "",
            Some("app".into()),
        );
        assert_eq!(
            clean_uri.summary(),
            "mongodb+srv://cluster0.example.net/app"
        );

        let standard = ConnectionConfig::new(
            "PG",
            DatabaseEngine::Postgres,
            "db.internal",
            5432,
            "reader",
            Some("app".into()),
        );
        assert_eq!(standard.summary(), "reader@db.internal:5432/app");
    }

    #[test]
    fn credentials_debug_redacts_secrets() {
        let creds = ConnectionCredentials {
            password: Some("super-secret-db-pass".into()),
            ssh_secret: Some("private-key-material".into()),
        };
        let rendered = format!("{creds:?}");
        assert!(!rendered.contains("super-secret-db-pass"));
        assert!(!rendered.contains("private-key-material"));
        assert!(rendered.contains("[REDACTED]"));

        let empty = ConnectionCredentials::default();
        let empty_rendered = format!("{empty:?}");
        assert!(empty_rendered.contains("password: None"));
        assert!(empty_rendered.contains("ssh_secret: None"));
    }
}
