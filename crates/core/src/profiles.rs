use std::path::Path;

use dbmng_database::config::{has_uri_userinfo, redact_uri_userinfo};
use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, ConnectionExportBundle, DatabaseEngine, DbResult,
    MutexExt, ProviderDescriptor,
};
use uuid::Uuid;

use crate::{CoreError, CoreResult, DbmngCore};

/// Reference to a saved connection profile or an ad-hoc SQLite target.
#[derive(Debug, Clone)]
pub enum ConnectionRef<'a> {
    Id(Uuid),
    Name(&'a str),
    SqlitePath(&'a str),
}

impl<'a> ConnectionRef<'a> {
    /// Parse a CLI/MCP connection target:
    /// - `:memory:` or file-like SQLite path -> `SqlitePath`
    /// - valid UUID -> `Id`
    /// - otherwise -> `Name`
    pub fn parse(raw: &'a str) -> Self {
        let trimmed = raw.trim();
        if trimmed == ":memory:"
            || trimmed.ends_with(".db")
            || trimmed.ends_with(".sqlite")
            || trimmed.ends_with(".sqlite3")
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
        let guard = self.store.lock_ignore_poison();
        Ok(guard.list_connections()?)
    }

    /// Export all saved connection profiles as secret-free JSON (passwords are never included).
    pub fn export_connections_json(&self) -> CoreResult<String> {
        let mut connections = self.list_connections()?;
        for cfg in &mut connections {
            if has_uri_userinfo(&cfg.host) {
                cfg.host = redact_uri_userinfo(&cfg.host).into_owned();
            }
        }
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
                if bundle.version != 1 {
                    return Err(CoreError::InvalidInput(format!(
                        "Unsupported connection export bundle version: {} (expected 1)",
                        bundle.version
                    )));
                }
                bundle.connections
            } else {
                serde_json::from_str::<Vec<ConnectionConfig>>(json).map_err(|e| {
                    CoreError::InvalidInput(format!("Invalid connection import JSON: {e}"))
                })?
            };

        let guard = self.store.lock_ignore_poison();
        let mut existing = guard.list_connections()?;
        let mut to_save: Vec<ConnectionConfig> = Vec::new();
        for mut cfg in imported {
            if cfg.name.trim().is_empty() {
                return Err(CoreError::InvalidInput(
                    "Connection profile name cannot be empty".to_string(),
                ));
            }
            if has_uri_userinfo(&cfg.host) {
                return Err(CoreError::InvalidInput(
                    "Host must not contain embedded credentials (user:pass@); pass credentials via --url or the Username/Password fields instead.".to_string(),
                ));
            }
            if let Some(pos) = existing.iter().position(|e| e.id == cfg.id) {
                if !overwrite {
                    continue;
                }
                existing[pos] = cfg.clone();
            } else if let Some(pos) = existing
                .iter()
                .position(|e| e.name.eq_ignore_ascii_case(&cfg.name))
            {
                if !overwrite {
                    continue;
                }
                cfg.id = existing[pos].id;
                existing[pos] = cfg.clone();
            } else {
                existing.push(cfg.clone());
            }

            if let Some(batch_pos) = to_save.iter().position(|c| c.id == cfg.id) {
                to_save[batch_pos] = cfg;
            } else {
                to_save.push(cfg);
            }
        }

        let count = to_save.len();
        if !to_save.is_empty() {
            guard.save_connections_batch(&to_save)?;
        }
        Ok(count)
    }

    pub fn resolve_connection(&self, target: ConnectionRef<'_>) -> CoreResult<ConnectionConfig> {
        match target {
            ConnectionRef::SqlitePath(path) => {
                if path != ":memory:" {
                    let guard = self.store.lock_ignore_poison();
                    let matches = guard.find_connections_by_name(path)?;
                    match matches.len() {
                        0 => {}
                        1 => return Ok(matches.into_iter().next().unwrap()),
                        _ => return Err(CoreError::AmbiguousConnection(path.to_string())),
                    }
                }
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
            ConnectionRef::Id(id) => {
                let guard = self.store.lock_ignore_poison();
                guard
                    .get_connection(id)?
                    .ok_or_else(|| CoreError::ConnectionNotFound(id.to_string()))
            }
            ConnectionRef::Name(name) => {
                let guard = self.store.lock_ignore_poison();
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
        if has_uri_userinfo(&config.host) {
            return Err(CoreError::InvalidInput(
                "Host must not contain embedded credentials (user:pass@); pass credentials via --url or the Username/Password fields instead.".to_string(),
            ));
        }
        {
            let guard = self.store.lock_ignore_poison();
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
            let guard = self.store.lock_ignore_poison();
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

    #[test]
    fn resolve_saved_profile_with_slash_before_sqlite_fallback() {
        let core = DbmngCore::open_in_memory().unwrap();
        let cfg = ConnectionConfig::new(
            "prod/analytics",
            DatabaseEngine::Postgres,
            "pg.internal",
            5432,
            "reader",
            Some("analytics".to_string()),
        );
        core.save_connection(&cfg, None).unwrap();

        let parsed = ConnectionRef::parse("prod/analytics");
        assert!(matches!(
            parsed,
            ConnectionRef::SqlitePath("prod/analytics")
        ));
        let resolved = core.resolve_connection(parsed).unwrap();
        assert_eq!(resolved.id, cfg.id);
        assert_eq!(resolved.engine, DatabaseEngine::Postgres);
    }

    #[test]
    fn import_connections_deduplicates_within_bundle_and_validates() {
        let core = DbmngCore::open_in_memory().unwrap();

        let bad_version = serde_json::json!({
            "version": 2,
            "connections": []
        })
        .to_string();
        assert!(matches!(
            core.import_connections_json(&bad_version, false),
            Err(CoreError::InvalidInput(_))
        ));

        let empty_name = serde_json::to_string(&ConnectionExportBundle {
            version: 1,
            connections: vec![ConnectionConfig::new(
                "   ",
                DatabaseEngine::Sqlite,
                "",
                0,
                "",
                Some(":memory:".into()),
            )],
        })
        .unwrap();
        assert!(matches!(
            core.import_connections_json(&empty_name, false),
            Err(CoreError::InvalidInput(_))
        ));
        assert!(core.list_connections().unwrap().is_empty());

        let first = ConnectionConfig::new(
            "Analytics",
            DatabaseEngine::Postgres,
            "first.internal",
            5432,
            "u1",
            Some("db1".into()),
        );
        let second = ConnectionConfig::new(
            "analytics",
            DatabaseEngine::Postgres,
            "second.internal",
            5432,
            "u2",
            Some("db2".into()),
        );
        let bundle = serde_json::to_string(&ConnectionExportBundle {
            version: 1,
            connections: vec![first.clone(), second.clone()],
        })
        .unwrap();

        let imported = core.import_connections_json(&bundle, false).unwrap();
        assert_eq!(imported, 1);
        let loaded = core.list_connections().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].host, "first.internal");

        let updated = core.import_connections_json(&bundle, true).unwrap();
        assert_eq!(updated, 1);
        let loaded = core.list_connections().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, first.id);
        assert_eq!(loaded[0].host, "second.internal");
    }

    #[test]
    fn rejects_embedded_uri_credentials_in_host_and_redacts_legacy_export() {
        let core = DbmngCore::open_in_memory().unwrap();
        let bad_cfg = ConnectionConfig::new(
            "Mongo Secret",
            DatabaseEngine::MongoDb,
            "mongodb://alice:secret@mongo.internal:27017/app",
            27017,
            "",
            Some("app".into()),
        );
        assert!(matches!(
            core.save_connection(&bad_cfg, None),
            Err(CoreError::InvalidInput(_))
        ));

        let bad_bundle = serde_json::to_string(&ConnectionExportBundle {
            version: 1,
            connections: vec![bad_cfg.clone()],
        })
        .unwrap();
        assert!(matches!(
            core.import_connections_json(&bad_bundle, false),
            Err(CoreError::InvalidInput(_))
        ));

        // Simulate a legacy row written directly to LocalStore before validation existed.
        core.store
            .lock_ignore_poison()
            .save_connection(&bad_cfg)
            .unwrap();
        let exported = core.export_connections_json().unwrap();
        assert!(!exported.contains("secret"));
        assert!(!exported.contains("alice"));
        assert!(exported.contains("mongodb://***@mongo.internal:27017/app"));
    }
}
