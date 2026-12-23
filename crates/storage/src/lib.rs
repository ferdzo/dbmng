//! Lightweight local SQLite persistence and isolated credential storage.

pub mod credentials;

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use dbmng_database::ConnectionConfig;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub use credentials::CredentialStore;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedQuery {
    pub id: Uuid,
    pub name: String,
    pub connection_id: Option<Uuid>,
    pub sql: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryHistoryEntry {
    pub id: i64,
    pub connection_id: Option<Uuid>,
    pub sql: String,
    pub executed_at: DateTime<Utc>,
    pub duration_ms: u64,
    pub row_count: Option<usize>,
    pub success: bool,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    #[default]
    Dark,
    Light,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppPreferences {
    pub theme: ThemePreference,
    pub font_size: f32,
    pub page_size: usize,
    pub max_buffered_rows: usize,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            theme: ThemePreference::Dark,
            font_size: 13.0,
            page_size: 100,
            max_buffered_rows: 50_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedTab {
    pub title: String,
    pub sql: String,
    pub connection_id: Option<Uuid>,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct WorkspaceState {
    pub active_connection_id: Option<Uuid>,
    pub active_tab_index: usize,
    pub tabs: Vec<PersistedTab>,
    pub sidebar_width: Option<f32>,
    pub editor_height_ratio: Option<f32>,
    #[serde(default)]
    pub results_open: Option<bool>,
}

/// Default application data directory (`~/.local/share/dbmng` on Linux).
pub fn default_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("dbmng")
}

/// Ensure a directory exists with owner-only (`0700`) permissions on Unix.
pub(crate) fn ensure_private_dir(dir: &Path) -> Result<(), StorageError> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// SQLite-backed local persistence for connections, queries, history, preferences, and workspace state.
pub struct LocalStore {
    conn: Connection,
}

impl LocalStore {
    pub fn open_default() -> Result<Self, StorageError> {
        let dir = default_data_dir();
        ensure_private_dir(&dir)?;
        Self::open(&dir.join("dbmng.db"))
    }

    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<(), StorageError> {
        self.conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS connections (
                 id TEXT PRIMARY KEY,
                 name TEXT NOT NULL,
                 config_json TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS saved_queries (
                 id TEXT PRIMARY KEY,
                 name TEXT NOT NULL,
                 connection_id TEXT,
                 sql TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS query_history (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 connection_id TEXT,
                 sql TEXT NOT NULL,
                 executed_at TEXT NOT NULL,
                 duration_ms INTEGER NOT NULL,
                 row_count INTEGER,
                 success INTEGER NOT NULL,
                 error_message TEXT
             );
             CREATE TABLE IF NOT EXISTS kv_state (
                 key TEXT PRIMARY KEY,
                 value_json TEXT NOT NULL
             );",
        )?;
        Ok(())
    }

    // --- Connections ---

    pub fn save_connection(&self, config: &ConnectionConfig) -> Result<(), StorageError> {
        let json = serde_json::to_string(config)?;
        self.conn.execute(
            "INSERT INTO connections (id, name, config_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 config_json = excluded.config_json,
                 updated_at = excluded.updated_at",
            params![
                config.id.to_string(),
                config.name,
                json,
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn save_connections_batch(&self, configs: &[ConnectionConfig]) -> Result<(), StorageError> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO connections (id, name, config_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                     name = excluded.name,
                     config_json = excluded.config_json,
                     updated_at = excluded.updated_at",
            )?;
            let now = Utc::now().to_rfc3339();
            for config in configs {
                let json = serde_json::to_string(config)?;
                stmt.execute(params![config.id.to_string(), config.name, json, &now])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_connections(&self) -> Result<Vec<ConnectionConfig>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT config_json FROM connections ORDER BY name COLLATE NOCASE")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut result = Vec::new();
        for row in rows {
            let json = row?;
            match serde_json::from_str::<ConnectionConfig>(&json) {
                Ok(cfg) => result.push(cfg),
                Err(err) => {
                    tracing::warn!("Skipping unrecognized connection profile in dbmng.db: {err}");
                }
            }
        }
        Ok(result)
    }

    pub fn get_connection(&self, id: Uuid) -> Result<Option<ConnectionConfig>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT config_json FROM connections WHERE id = ?1")?;
        let mut rows = stmt.query(params![id.to_string()])?;
        if let Some(row) = rows.next()? {
            let json: String = row.get(0)?;
            Ok(Some(serde_json::from_str(&json)?))
        } else {
            Ok(None)
        }
    }

    /// Find saved connections matching `name` (exact match first, then case-insensitive).
    pub fn find_connections_by_name(
        &self,
        name: &str,
    ) -> Result<Vec<ConnectionConfig>, StorageError> {
        let all = self.list_connections()?;
        let exact: Vec<ConnectionConfig> = all.iter().filter(|c| c.name == name).cloned().collect();
        if !exact.is_empty() {
            return Ok(exact);
        }
        let lower = name.to_ascii_lowercase();
        Ok(all
            .into_iter()
            .filter(|c| c.name.to_ascii_lowercase() == lower)
            .collect())
    }

    pub fn delete_connection(&self, id: Uuid) -> Result<(), StorageError> {
        self.conn.execute(
            "DELETE FROM connections WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(())
    }

    // --- Saved queries ---

    pub fn save_query(&self, query: &SavedQuery) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO saved_queries (id, name, connection_id, sql, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 connection_id = excluded.connection_id,
                 sql = excluded.sql,
                 updated_at = excluded.updated_at",
            params![
                query.id.to_string(),
                query.name,
                query.connection_id.map(|u| u.to_string()),
                query.sql,
                query.updated_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn list_saved_queries(&self) -> Result<Vec<SavedQuery>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, connection_id, sql, updated_at
             FROM saved_queries ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (id, name, conn_id, sql, updated) = r?;
            out.push(SavedQuery {
                id: Uuid::parse_str(&id).unwrap_or_else(|_| Uuid::new_v4()),
                name,
                connection_id: conn_id.and_then(|s| Uuid::parse_str(&s).ok()),
                sql,
                updated_at: DateTime::parse_from_rfc3339(&updated)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            });
        }
        Ok(out)
    }

    pub fn delete_saved_query(&self, id: Uuid) -> Result<(), StorageError> {
        self.conn.execute(
            "DELETE FROM saved_queries WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(())
    }

    // --- Query history ---

    pub fn record_history(
        &self,
        connection_id: Option<Uuid>,
        sql: &str,
        duration_ms: u64,
        row_count: Option<usize>,
        success: bool,
        error_message: Option<&str>,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO query_history (connection_id, sql, executed_at, duration_ms, row_count, success, error_message)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                connection_id.map(|u| u.to_string()),
                sql,
                Utc::now().to_rfc3339(),
                duration_ms as i64,
                row_count.map(|c| c as i64),
                if success { 1i32 } else { 0i32 },
                error_message
            ],
        )?;
        Ok(())
    }

    pub fn list_history(&self, limit: usize) -> Result<Vec<QueryHistoryEntry>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, connection_id, sql, executed_at, duration_ms, row_count, success, error_message
             FROM query_history ORDER BY id DESC LIMIT ?1",
        )?;
        let limit_i64 = limit.min(i64::MAX as usize) as i64;
        let rows = stmt.query_map(params![limit_i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, i32>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (id, conn_id, sql, executed_at, duration_ms, row_count, success, error_message) =
                r?;
            out.push(QueryHistoryEntry {
                id,
                connection_id: conn_id.and_then(|s| Uuid::parse_str(&s).ok()),
                sql,
                executed_at: DateTime::parse_from_rfc3339(&executed_at)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
                duration_ms: duration_ms.max(0) as u64,
                row_count: row_count.map(|c| c.max(0) as usize),
                success: success != 0,
                error_message,
            });
        }
        Ok(out)
    }

    // --- Preferences & Workspace state ---

    pub fn save_preferences(&self, prefs: &AppPreferences) -> Result<(), StorageError> {
        self.set_kv("preferences", prefs)
    }

    pub fn load_preferences(&self) -> Result<AppPreferences, StorageError> {
        Ok(self.get_kv("preferences")?.unwrap_or_default())
    }

    pub fn save_workspace_state(&self, state: &WorkspaceState) -> Result<(), StorageError> {
        self.set_kv("workspace_state", state)
    }

    pub fn load_workspace_state(&self) -> Result<WorkspaceState, StorageError> {
        Ok(self.get_kv("workspace_state")?.unwrap_or_default())
    }

    fn set_kv<T: Serialize>(&self, key: &str, value: &T) -> Result<(), StorageError> {
        let json = serde_json::to_string(value)?;
        self.conn.execute(
            "INSERT INTO kv_state (key, value_json) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            params![key, json],
        )?;
        Ok(())
    }

    fn get_kv<T: for<'de> Deserialize<'de>>(&self, key: &str) -> Result<Option<T>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT value_json FROM kv_state WHERE key = ?1")?;
        let mut rows = stmt.query(params![key])?;
        if let Some(row) = rows.next()? {
            let json: String = row.get(0)?;
            Ok(Some(serde_json::from_str(&json)?))
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmng_database::DatabaseEngine;

    #[test]
    fn persists_connections_queries_history_and_state() {
        let store = LocalStore::open_in_memory().unwrap();

        let conn = ConnectionConfig::new(
            "Dev PG",
            DatabaseEngine::Postgres,
            "127.0.0.1",
            15432,
            "dbmng",
            Some("dbmng_dev".into()),
        );
        store.save_connection(&conn).unwrap();
        let conns = store.list_connections().unwrap();
        assert_eq!(conns.len(), 1);
        assert_eq!(conns[0].name, "Dev PG");

        let saved = SavedQuery {
            id: Uuid::new_v4(),
            name: "Active Users".into(),
            connection_id: Some(conn.id),
            sql: "SELECT * FROM users WHERE is_active = true".into(),
            updated_at: Utc::now(),
        };
        store.save_query(&saved).unwrap();
        assert_eq!(store.list_saved_queries().unwrap().len(), 1);

        store
            .record_history(Some(conn.id), "SELECT 1", 4, Some(1), true, None)
            .unwrap();
        let hist = store.list_history(10).unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].duration_ms, 4);

        let prefs = AppPreferences {
            theme: ThemePreference::Light,
            font_size: 14.0,
            page_size: 200,
            max_buffered_rows: 100_000,
        };
        store.save_preferences(&prefs).unwrap();
        assert_eq!(store.load_preferences().unwrap(), prefs);

        let ws = WorkspaceState {
            active_connection_id: Some(conn.id),
            active_tab_index: 0,
            tabs: vec![PersistedTab {
                title: "Query 1".into(),
                sql: "SELECT 1".into(),
                connection_id: Some(conn.id),
                file_path: None,
                dirty: false,
            }],
            sidebar_width: Some(280.0),
            editor_height_ratio: Some(0.45),
            results_open: Some(false),
        };
        store.save_workspace_state(&ws).unwrap();
        assert_eq!(store.load_workspace_state().unwrap(), ws);
    }

    #[test]
    fn credential_store_fallback_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("dbmng_cred_test_{}.json", Uuid::new_v4()));
        let store = CredentialStore::file_only(tmp.clone());
        store
            .set_password("dbmng:conn:test", "super_secret")
            .unwrap();
        assert_eq!(
            store.get_password("dbmng:conn:test").unwrap(),
            Some("super_secret".into())
        );
        store.delete_password("dbmng:conn:test").unwrap();
        assert_eq!(store.get_password("dbmng:conn:test").unwrap(), None);
        let _ = fs::remove_file(tmp);
    }

    #[test]
    fn open_bare_relative_filename_works() {
        let filename = format!("dbmng_rel_store_{}.db", Uuid::new_v4());
        let path = PathBuf::from(&filename);
        let res = LocalStore::open(&path).map(|store| {
            drop(store);
        });
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(format!("{filename}-wal"));
        let _ = fs::remove_file(format!("{filename}-shm"));
        res.unwrap();
    }

    #[test]
    fn list_history_clamps_usize_max() {
        let store = LocalStore::open_in_memory().unwrap();
        store
            .record_history(None, "SELECT 1", 1, Some(1), true, None)
            .unwrap();
        let rows = store.list_history(usize::MAX).unwrap();
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn save_connections_batch_persists_all_atomically() {
        let store = LocalStore::open_in_memory().unwrap();
        let a = ConnectionConfig::new(
            "Alpha",
            DatabaseEngine::Sqlite,
            "",
            0,
            "",
            Some(":memory:".into()),
        );
        let b = ConnectionConfig::new(
            "Beta",
            DatabaseEngine::Postgres,
            "127.0.0.1",
            5432,
            "pg",
            Some("app".into()),
        );
        store
            .save_connections_batch(&[a.clone(), b.clone()])
            .unwrap();
        let loaded = store.list_connections().unwrap();
        assert_eq!(loaded.len(), 2);
        assert!(loaded.iter().any(|c| c.id == a.id));
        assert!(loaded.iter().any(|c| c.id == b.id));
    }

    #[cfg(unix)]
    #[test]
    fn ensure_private_dir_sets_0700_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("dbmng_private_dir_{}", Uuid::new_v4()));
        ensure_private_dir(&dir).unwrap();
        let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(mode, 0o700);
    }
}
