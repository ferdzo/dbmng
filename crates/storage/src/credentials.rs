use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use dbmng_database::MutexExt;
use tracing::warn;
use uuid::Uuid;

use crate::StorageError;

const SERVICE_NAME: &str = "dbmng";
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Secure local credential storage backed by the OS keyring (Linux Secret Service),
/// with an explicit owner-only (`0600`) local file fallback for headless environments.
pub struct CredentialStore {
    fallback_path: PathBuf,
    prefer_keyring: bool,
    file_lock: Mutex<()>,
}

impl CredentialStore {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            fallback_path: data_dir.join(".credentials.json"),
            prefer_keyring: true,
            file_lock: Mutex::new(()),
        }
    }

    pub fn file_only(fallback_path: PathBuf) -> Self {
        Self {
            fallback_path,
            prefer_keyring: false,
            file_lock: Mutex::new(()),
        }
    }

    pub fn set_password(&self, key: &str, password: &str) -> Result<(), StorageError> {
        if self.prefer_keyring {
            match keyring::Entry::new(SERVICE_NAME, key) {
                Ok(entry) => {
                    if entry.set_password(password).is_ok() {
                        if let Err(e) = self.delete_fallback(key) {
                            warn!("Failed to remove stale fallback credential: {e}");
                        }
                        return Ok(());
                    }
                    warn!(
                        "OS keyring unavailable for set_password; falling back to 0600 local store"
                    );
                }
                Err(e) => {
                    warn!("OS keyring init error ({e}); falling back to 0600 local store");
                }
            }
        }
        self.set_fallback(key, password)
    }

    pub fn get_password(&self, key: &str) -> Result<Option<String>, StorageError> {
        if self.prefer_keyring
            && let Ok(entry) = keyring::Entry::new(SERVICE_NAME, key)
        {
            match entry.get_password() {
                Ok(pwd) => return Ok(Some(pwd)),
                Err(keyring::Error::NoEntry) => {}
                Err(e) => {
                    warn!(
                        "OS keyring unavailable for get_password ({e}); falling back to 0600 local store"
                    );
                }
            }
        }
        self.get_fallback(key)
    }

    pub fn delete_password(&self, key: &str) -> Result<(), StorageError> {
        if self.prefer_keyring
            && let Ok(entry) = keyring::Entry::new(SERVICE_NAME, key)
        {
            let _ = entry.delete_credential();
        }
        self.delete_fallback(key)
    }

    fn load_fallback_map(&self) -> Result<HashMap<String, String>, StorageError> {
        if !self.fallback_path.exists() {
            return Ok(HashMap::new());
        }
        let raw = fs::read_to_string(&self.fallback_path)?;
        if raw.trim().is_empty() {
            return Ok(HashMap::new());
        }
        Ok(serde_json::from_str(&raw)?)
    }

    fn save_fallback_map(&self, map: &HashMap<String, String>) -> Result<(), StorageError> {
        if let Some(parent) = self
            .fallback_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            && !parent.exists()
        {
            crate::ensure_private_dir(parent)?;
        }
        let raw = serde_json::to_string_pretty(map)?;

        let file_name = self
            .fallback_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("credentials.json");
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{file_name}.tmp.{}.{seq}.{}",
            std::process::id(),
            Uuid::new_v4()
        );
        let tmp_path = match self
            .fallback_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            Some(parent) => parent.join(tmp_name),
            None => PathBuf::from(tmp_name),
        };

        let write_result = (|| -> Result<(), StorageError> {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp_path)?;
            file.write_all(raw.as_bytes())?;
            file.sync_all()?;

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let perms = fs::Permissions::from_mode(0o600);
                fs::set_permissions(&tmp_path, perms)?;
            }
            drop(file);
            fs::rename(&tmp_path, &self.fallback_path)?;
            Ok(())
        })();

        if write_result.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        write_result
    }

    fn set_fallback(&self, key: &str, password: &str) -> Result<(), StorageError> {
        let _guard = self.file_lock.lock_ignore_poison();
        let mut map = self.load_fallback_map()?;
        map.insert(key.to_string(), password.to_string());
        self.save_fallback_map(&map)
    }

    fn get_fallback(&self, key: &str) -> Result<Option<String>, StorageError> {
        let _guard = self.file_lock.lock_ignore_poison();
        let map = self.load_fallback_map()?;
        Ok(map.get(key).cloned())
    }

    fn delete_fallback(&self, key: &str) -> Result<(), StorageError> {
        let _guard = self.file_lock.lock_ignore_poison();
        let mut map = self.load_fallback_map()?;
        if map.remove(key).is_some() {
            self.save_fallback_map(&map)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_corrupt_json_returns_error_instead_of_wiping() {
        let tmp = std::env::temp_dir().join(format!("dbmng_corrupt_creds_{}.json", Uuid::new_v4()));
        let original = "{ invalid json";
        fs::write(&tmp, original).unwrap();

        let store = CredentialStore::file_only(tmp.clone());
        assert!(matches!(
            store.get_password("dbmng:conn:a"),
            Err(StorageError::Serde(_))
        ));
        assert!(matches!(
            store.set_password("dbmng:conn:a", "secret"),
            Err(StorageError::Serde(_))
        ));
        assert_eq!(fs::read_to_string(&tmp).unwrap(), original);
        let _ = fs::remove_file(tmp);
    }

    #[test]
    fn fallback_empty_file_is_treated_as_empty_map() {
        let tmp = std::env::temp_dir().join(format!("dbmng_empty_creds_{}.json", Uuid::new_v4()));
        fs::write(&tmp, "   \n").unwrap();

        let store = CredentialStore::file_only(tmp.clone());
        assert_eq!(store.get_password("missing").unwrap(), None);
        store.set_password("k", "v").unwrap();
        assert_eq!(store.get_password("k").unwrap(), Some("v".into()));
        let _ = fs::remove_file(tmp);
    }

    #[cfg(unix)]
    #[test]
    fn fallback_atomic_write_sets_0600_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!("dbmng_perm_creds_{}.json", Uuid::new_v4()));
        let store = CredentialStore::file_only(tmp.clone());
        store.set_password("k", "v").unwrap();

        let mode = fs::metadata(&tmp).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = fs::remove_file(tmp);
    }

    #[test]
    fn fallback_bare_relative_filename_works() {
        let filename = format!("dbmng_rel_creds_{}.json", Uuid::new_v4());
        let path = PathBuf::from(&filename);
        let store = CredentialStore::file_only(path.clone());
        let res = (|| -> Result<(), StorageError> {
            store.set_password("k", "v")?;
            assert_eq!(store.get_password("k")?, Some("v".into()));
            store.delete_password("k")?;
            Ok(())
        })();
        let _ = fs::remove_file(&path);
        res.unwrap();
    }
}
