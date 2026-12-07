use std::path::Path;

use dbmng_database::{
    ConnectionConfig, ConnectionCredentials, DatabaseEngine, DbResult, ProviderDescriptor,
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
        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.list_connections()?)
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
        Ok(())
    }

    pub fn resolve_credentials(&self, config: &ConnectionConfig) -> ConnectionCredentials {
        let password = self
            .credentials
            .get_password(&config.credential_key())
            .ok()
            .flatten();
        ConnectionCredentials { password }
    }

    /// Test a connection and return `(server_version, discovered_databases)`.
    pub async fn test_connection(
        &self,
        config: &ConnectionConfig,
        credentials: &ConnectionCredentials,
    ) -> DbResult<(String, Vec<String>)> {
        let provider = self.registry.get(config.engine)?;
        let session = provider.connect(config, credentials).await?;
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
        Ok((version, databases))
    }
}
