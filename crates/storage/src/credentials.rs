use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use tracing::warn;

use crate::StorageError;

const SERVICE_NAME: &str = "dbmng";

/// Secure local credential storage backed by the OS keyring (Linux Secret Service),
/// with an explicit owner-only (`0600`) local file fallback for headless environments.
pub struct CredentialStore {
    fallback_path: PathBuf,
    prefer_keyring: bool,
}

impl CredentialStore {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            fallback_path: data_dir.join(".credentials.json"),
            prefer_keyring: true,
        }
    }

    pub fn file_only(fallback_path: PathBuf) -> Self {
        Self {
            fallback_path,
            prefer_keyring: false,
        }
    }

    pub fn set_password(&self, key: &str, password: &str) -> Result<(), StorageError> {
        if self.prefer_keyring {
            match keyring::Entry::new(SERVICE_NAME, key) {
                Ok(entry) => {
                    if entry.set_password(password).is_ok() {
                        return Ok(());
                    }
                    warn!("OS keyring unavailable for set_password; falling back to 0600 local store");
                }
                Err(e) => {
                    warn!("OS keyring init error ({e}); falling back to 0600 local store");
                }
            }
        }
        self.set_fallback(key, password)
    }

    pub fn get_password(&self, key: &str) -> Result<Option<String>, StorageError> {
        if self.prefer_keyring {
            if let Ok(entry) = keyring::Entry::new(SERVICE_NAME, key) {
                match entry.get_password() {
                    Ok(pwd) => return Ok(Some(pwd)),
                    Err(keyring::Error::NoEntry) => {}
                    Err(_) => {}
                }
            }
        }
        self.get_fallback(key)
    }

    pub fn delete_password(&self, key: &str) -> Result<(), StorageError> {
        if self.prefer_keyring {
            if let Ok(entry) = keyring::Entry::new(SERVICE_NAME, key) {
                let _ = entry.delete_credential();
            }
        }
        self.delete_fallback(key)
    }

    fn load_fallback_map(&self) -> Result<HashMap<String, String>, StorageError> {
        if !self.fallback_path.exists() {
            return Ok(HashMap::new());
        }
        let raw = fs::read_to_string(&self.fallback_path)?;
        Ok(serde_json::from_str(&raw).unwrap_or_default())
    }

    fn save_fallback_map(&self, map: &HashMap<String, String>) -> Result<(), StorageError> {
        if let Some(parent) = self.fallback_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let raw = serde_json::to_string_pretty(map)?;
        fs::write(&self.fallback_path, raw)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = fs::Permissions::from_mode(0o600);
            let _ = fs::set_permissions(&self.fallback_path, perms);
        }
        Ok(())
    }

    fn set_fallback(&self, key: &str, password: &str) -> Result<(), StorageError> {
        let mut map = self.load_fallback_map()?;
        map.insert(key.to_string(), password.to_string());
        self.save_fallback_map(&map)
    }

    fn get_fallback(&self, key: &str) -> Result<Option<String>, StorageError> {
        let map = self.load_fallback_map()?;
        Ok(map.get(key).cloned())
    }

    fn delete_fallback(&self, key: &str) -> Result<(), StorageError> {
        let mut map = self.load_fallback_map()?;
        if map.remove(key).is_some() {
            self.save_fallback_map(&map)?;
        }
        Ok(())
    }
}
