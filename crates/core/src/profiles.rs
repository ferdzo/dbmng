use std::path::Path;

use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, ConnectionExportBundle, DatabaseEngine, DbResult,
    ProviderDescriptor,
};
use uuid::Uuid;

use crate::{CoreError, CoreResult, DbmngCore};

/// Reference to a saved connection profile or an ad-hoc file database target.
#[derive(Debug, Clone)]
pub enum ConnectionRef<'a> {
    Id(Uuid),
    Name(&'a str),
    SqlitePath(&'a str),
    DuckDbPath(&'a str),
}

impl<'a> ConnectionRef<'a> {
    /// Parse a CLI/MCP connection target:
    /// - `.duckdb` / `.ddb` path -> `DuckDbPath`
    /// - `:memory:` or file-like SQLite path -> `SqlitePath`
    /// - valid UUID -> `Id`
    /// - otherwise -> `Name`
    pub fn parse(raw: &'a str) -> Self {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.ends_with(".duckdb") || lower.ends_with(".ddb") {
            return Self::DuckDbPath(trimmed);
        }
        if trimmed == ":memory:"
            || lower.ends_with(".db")
            || lower.ends_with(".sqlite")
            || lower.ends_with(".sqlite3")
            || trimmed.contains('/')
            || trimmed.contains('\\')
        {
            return Self::SqlitePath(trimmed);
        }
        if let Ok(id) = Uuid::parse_str(trimmed) {
            return Self::Id(id);
        }
        Self::Name(trimmed)
    }
}

impl DbmngCore {
    pub fn providers(&self) -> Vec<ProviderDescriptor> {
        self.registry.descriptors()
    }

    pub fn list_connections(&self) -> CoreResult<Vec<ConnectionConfig>> {
        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.list_connections()?)
    }

    /// Export all saved connection profiles as secret-free JSON (passwords are never included).
    pub fn export_connections_json(&self) -> CoreResult<String> {
        let connections = self.list_connections()?;
        let bundle = ConnectionExportBundle {
            version: 1,
            connections,
        };
        serde_json::to_string_pretty(&bundle)
            .map_err(|e| CoreError::InvalidInput(format!("Failed to serialize connections: {e}")))
    }

    /// Import connection profiles from secret-free JSON (`ConnectionExportBundle` or `Vec<ConnectionConfig>`).
    /// Returns the number of imported/updated profiles.
    pub fn import_connections_json(&self, json: &str, overwrite: bool) -> CoreResult<usize> {
        let imported: Vec<ConnectionConfig> =
            if let Ok(bundle) = serde_json::from_str::<ConnectionExportBundle>(json) {
                bundle.connections
            } else {
                serde_json::from_str::<Vec<ConnectionConfig>>(json).map_err(|e| {
                    CoreError::InvalidInput(format!("Invalid connection import JSON: {e}"))
                })?
            };

        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let existing = guard.list_connections()?;
        let mut count = 0usize;
        for mut cfg in imported {
            if let Some(prev) = existing.iter().find(|e| e.id == cfg.id) {
                if !overwrite {
                    continue;
                }
                let _ = prev;
            } else if existing
                .iter()
                .any(|e| e.name.eq_ignore_ascii_case(&cfg.name))
                && !overwrite
            {
                continue;
            } else if let Some(prev_by_name) = existing
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(&cfg.name))
            {
                cfg.id = prev_by_name.id;
            }
            guard.save_connection(&cfg)?;
            count += 1;
        }
        Ok(count)
    }

    pub fn resolve_connection(&self, target: ConnectionRef<'_>) -> CoreResult<ConnectionConfig> {
        match target {
            ConnectionRef::SqlitePath(path) => {
                let name = if path == ":memory:" {
                    "SQLite :memory:".to_string()
                } else {
                    Path::new(path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(path)
                        .to_string()
                };
                Ok(ConnectionConfig::new(
                    name,
                    DatabaseEngine::Sqlite,
                    "",
                    0,
                    "",
                    Some(path.to_string()),
                ))
            }
            ConnectionRef::DuckDbPath(path) => {
                let name = if path == ":memory:" {
                    "DuckDB :memory:".to_string()
                } else {
                    Path::new(path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(path)
                        .to_string()
                };
                Ok(ConnectionConfig::new(
                    name,
                    DatabaseEngine::DuckDb,
                    "",
                    0,
                    "",
                    Some(path.to_string()),
                ))
            }
            ConnectionRef::Id(id) => {
                let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .get_connection(id)?
                    .ok_or_else(|| CoreError::ConnectionNotFound(id.to_string()))
            }
            ConnectionRef::Name(name) => {
                let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
                let matches = guard.find_connections_by_name(name)?;
                match matches.len() {
                    0 => Err(CoreError::ConnectionNotFound(name.to_string())),
                    1 => Ok(matches.into_iter().next().unwrap()),
                    _ => Err(CoreError::AmbiguousConnection(name.to_string())),
                }
            }
        }
    }

    pub fn save_connection(
        &self,
        config: &ConnectionConfig,
        password: Option<&str>,
    ) -> CoreResult<()> {
        {
            let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
            guard.save_connection(config)?;
        }
        if let Some(pwd) = password {
            self.credentials
                .set_password(&config.credential_key(), pwd)?;
        }
        Ok(())
    }

    pub fn delete_connection(&self, id: Uuid) -> CoreResult<()> {
        let key = format!("dbmng:conn:{id}");
        {
            let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
            guard.delete_connection(id)?;
        }
        let _ = self.credentials.delete_password(&key);
        let _ = self.credentials.delete_password(&format!("dbmng:ssh:{id}"));
        Ok(())
    }

    pub fn resolve_credentials(&self, config: &ConnectionConfig) -> ConnectionCredentials {
        let password = self
            .credentials
            .get_password(&config.credential_key())
            .ok()
            .flatten();
        let ssh_secret = self
            .credentials
            .get_password(&config.ssh_credential_key())
            .ok()
            .flatten();
        ConnectionCredentials {
            password,
            ssh_secret,
        }
    }

    /// Test a connection and return `(server_version, discovered_databases)`.
    pub async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<(String, Vec<String>)> {
        let provider = self.registry.get(config.engine)?;
        let (effective_cfg, tunnel) = if let Some(ssh) = config
            .ssh_tunnel
            .as_ref()
            .filter(|t| t.enabled && !config.engine.is_file_based())
        {
            let active = crate::ssh_tunnel::open_ssh_tunnel(
                ssh,
                credentials.ssh_secret.as_deref(),
                &config.host,
                config.port,
            )
            .await
            .map_err(|e| dbmng_database::DbError::ConnectionFailed(e.to_string()))?;
            let mut tunneled = config.clone();
            tunneled.host = "127.0.0.1".to_string();
            tunneled.port = active.local_port();
            (tunneled, Some(active))
        } else {
            (config.clone(), None)
        };

        let session = match provider.connect(&effective_cfg, credentials).await {
            Ok(s) => s,
            Err(e) => {
                if let Some(t) = tunnel {
                    t.close().await;
                }
                return Err(e);
            }
        };
        let version = session
            .session_info()
            .await
            .ok()
            .map(|info| info.server_version)
            .unwrap_or_else(|| "Connected".to_string());
        let databases = session
            .list_databases()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|d| d.name)
            .collect();
        let _ = session.close().await;
        if let Some(t) = tunnel {
            t.close().await;
        }
        Ok((version, databases))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_and_import_connections_preserve_env_group_without_secrets() {
        let src = DbmngCore::open_in_memory().unwrap();
        let mut cfg = ConnectionConfig::new(
            "Prod PG",
            DatabaseEngine::Postgres,
            "db.prod.internal",
            5432,
            "readonly",
            Some("app".to_string()),
        );
        cfg.environment = Some("prod".to_string());
        cfg.group = Some("Core Infra".to_string());
        src.save_connection(&cfg, Some("super-secret-password"))
            .unwrap();

        let json = src.export_connections_json().unwrap();
        assert!(!json.contains("super-secret-password"));
        assert!(json.contains("\"environment\": \"prod\""));
        assert!(json.contains("\"group\": \"Core Infra\""));

        let dst = DbmngCore::open_in_memory().unwrap();
        let imported = dst.import_connections_json(&json, false).unwrap();
        assert_eq!(imported, 1);

        let loaded = dst.list_connections().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].environment.as_deref(), Some("prod"));
        assert_eq!(loaded[0].group.as_deref(), Some("Core Infra"));
        assert!(dst.resolve_credentials(&loaded[0]).password.is_none());
    }
}
