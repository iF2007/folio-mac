use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::core::db::{DbError, DbHandle};

pub const DEK_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("主密钥（DEK）长度无效: 期望 {DEK_LEN} 字节，实际 {0} 字节")]
    InvalidDekLength(usize),
    #[error("密文 Nonce 长度无效: 期望 {NONCE_LEN} 字节，实际 {0} 字节")]
    InvalidNonceLength(usize),
    #[error("密钥加密失败")]
    EncryptFailed,
    #[error("密钥解密失败（可能密文被篡改或主密钥不匹配）")]
    DecryptFailed,
    #[error("主密钥存储错误: {0}")]
    DekStore(String),
    #[error("数据库错误: {0}")]
    Db(#[from] DbError),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
}

/// Safe metadata status returned to the frontend (never contains plaintext secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyStatus {
    pub key_id: String,
    pub configured: bool,
}

/// Storage backend for the single 256-bit Data Encryption Key (DEK).
pub trait DekStore: Send + Sync {
    fn load_or_create_dek(&self) -> Result<[u8; DEK_LEN], SecretError>;
}

/// Generate a cryptographically secure random 256-bit DEK.
pub fn generate_dek() -> [u8; DEK_LEN] {
    let mut dek = [0u8; DEK_LEN];
    rand::rng().fill(&mut dek);
    dek
}

/// Generate a cryptographically secure random 96-bit AES-GCM nonce.
pub fn generate_nonce() -> [u8; NONCE_LEN] {
    let mut nonce = [0u8; NONCE_LEN];
    rand::rng().fill(&mut nonce);
    nonce
}

/// Encrypt plaintext bytes with AES-256-GCM using the given DEK.
pub fn encrypt_value(dek: &[u8; DEK_LEN], plaintext: &[u8]) -> Result<(Vec<u8>, Vec<u8>), SecretError> {
    let key = Key::<Aes256Gcm>::from(*dek);
    let cipher = Aes256Gcm::new(&key);
    let nonce_bytes = generate_nonce();
    let nonce = Nonce::from(nonce_bytes);
    let ciphertext = cipher
        .encrypt(&nonce, plaintext)
        .map_err(|_| SecretError::EncryptFailed)?;
    Ok((nonce_bytes.to_vec(), ciphertext))
}

/// Decrypt AES-256-GCM ciphertext using the given DEK and nonce.
pub fn decrypt_value(
    dek: &[u8; DEK_LEN],
    nonce_bytes: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, SecretError> {
    let nonce_arr: [u8; NONCE_LEN] = nonce_bytes
        .try_into()
        .map_err(|_| SecretError::InvalidNonceLength(nonce_bytes.len()))?;
    let key = Key::<Aes256Gcm>::from(*dek);
    let cipher = Aes256Gcm::new(&key);
    let nonce = Nonce::from(nonce_arr);
    cipher
        .decrypt(&nonce, ciphertext)
        .map_err(|_| SecretError::DecryptFailed)
}

/// In-memory DEK store for unit tests.
#[derive(Clone)]
pub struct InMemoryDekStore {
    inner: Arc<Mutex<Option<[u8; DEK_LEN]>>>,
}

impl InMemoryDekStore {
    pub fn new_random() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Some(generate_dek()))),
        }
    }

    pub fn from_dek(dek: [u8; DEK_LEN]) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Some(dek))),
        }
    }
}

impl DekStore for InMemoryDekStore {
    fn load_or_create_dek(&self) -> Result<[u8; DEK_LEN], SecretError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SecretError::DekStore("锁已损坏".to_string()))?;
        if let Some(dek) = *guard {
            return Ok(dek);
        }
        let dek = generate_dek();
        *guard = Some(dek);
        Ok(dek)
    }
}

/// Restricted-permission (`0600` on Unix) file-backed DEK store for dev/ad-hoc builds and Linux tests.
#[derive(Debug, Clone)]
pub struct FileDekStore {
    path: PathBuf,
}

impl FileDekStore {
    pub fn new<P: AsRef<Path>>(path: P) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl DekStore for FileDekStore {
    fn load_or_create_dek(&self) -> Result<[u8; DEK_LEN], SecretError> {
        if self.path.exists() {
            let raw = std::fs::read(&self.path)?;
            if raw.len() != DEK_LEN {
                return Err(SecretError::InvalidDekLength(raw.len()));
            }
            let mut dek = [0u8; DEK_LEN];
            dek.copy_from_slice(&raw);
            return Ok(dek);
        }

        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        let dek = generate_dek();
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(&self.path)?;
            file.write_all(&dek)?;
            file.sync_all()?;
            // Explicitly enforce 0600 regardless of process umask.
            let perms = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(&self.path, perms)?;
        }
        #[cfg(not(unix))]
        {
            std::fs::write(&self.path, dek)?;
        }

        Ok(dek)
    }
}

/// macOS Keychain-backed single-DEK store using `keyring-core` + `apple-native-keyring-store`
/// (`keychain` feature, avoiding ad-hoc `-34018` entitlement failures from `protected`).
#[cfg(target_os = "macos")]
pub struct KeychainDekStore {
    service: String,
    account: String,
}

#[cfg(target_os = "macos")]
impl KeychainDekStore {
    pub fn new(service: impl Into<String>, account: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            account: account.into(),
        }
    }
}

#[cfg(target_os = "macos")]
impl DekStore for KeychainDekStore {
    fn load_or_create_dek(&self) -> Result<[u8; DEK_LEN], SecretError> {
        use keyring_core::Entry;

        let raw_store = apple_native_keyring_store::keychain::Store::new()
            .map_err(|e| SecretError::DekStore(e.to_string()))?;
        let store: Arc<keyring_core::CredentialStore> = raw_store;
        let entry = Entry::new_in_store(&store, &self.service, &self.account)
            .map_err(|e| SecretError::DekStore(e.to_string()))?;

        match entry.get_secret() {
            Ok(bytes) => {
                if bytes.len() != DEK_LEN {
                    return Err(SecretError::InvalidDekLength(bytes.len()));
                }
                let mut dek = [0u8; DEK_LEN];
                dek.copy_from_slice(&bytes);
                Ok(dek)
            }
            Err(keyring_core::Error::NoEntry) => {
                let dek = generate_dek();
                entry
                    .set_secret(&dek)
                    .map_err(|e| SecretError::DekStore(e.to_string()))?;
                Ok(dek)
            }
            Err(e) => Err(SecretError::DekStore(e.to_string())),
        }
    }
}

/// Envelope-encrypted API key vault backed by SQLite `secrets` table + a single DEK.
///
/// Plaintext API keys are never logged or returned in `Debug` output.
pub struct SecretVault {
    db: DbHandle,
    dek: [u8; DEK_LEN],
}

impl std::fmt::Debug for SecretVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretVault")
            .field("dek", &"[REDACTED]")
            .finish()
    }
}

impl SecretVault {
    pub fn open(db: DbHandle, dek_store: &dyn DekStore) -> Result<Self, SecretError> {
        let dek = dek_store.load_or_create_dek()?;
        Ok(Self { db, dek })
    }

    pub async fn set_key(&self, key_id: &str, plaintext: &str) -> Result<(), SecretError> {
        let (nonce, ciphertext) = encrypt_value(&self.dek, plaintext.as_bytes())?;
        self.db
            .put_secret(key_id.to_string(), nonce, ciphertext)
            .await?;
        Ok(())
    }

    pub async fn get_key(&self, key_id: &str) -> Result<Option<String>, SecretError> {
        let Some((nonce, ciphertext)) = self.db.get_secret(key_id.to_string()).await? else {
            return Ok(None);
        };
        let plain = decrypt_value(&self.dek, &nonce, &ciphertext)?;
        String::from_utf8(plain)
            .map(Some)
            .map_err(|_| SecretError::DecryptFailed)
    }

    pub async fn delete_key(&self, key_id: &str) -> Result<bool, SecretError> {
        Ok(self.db.delete_secret(key_id.to_string()).await?)
    }

    pub async fn has_key(&self, key_id: &str) -> Result<bool, SecretError> {
        Ok(self.db.get_secret(key_id.to_string()).await?.is_some())
    }

    pub async fn list_key_ids(&self) -> Result<Vec<String>, SecretError> {
        Ok(self.db.list_secret_ids().await?)
    }

    pub async fn key_status(&self, key_ids: &[String]) -> Result<Vec<KeyStatus>, SecretError> {
        let stored = self.db.list_secret_ids().await?;
        let map: HashMap<String, bool> = stored.into_iter().map(|id| (id, true)).collect();
        Ok(key_ids
            .iter()
            .map(|id| KeyStatus {
                key_id: id.clone(),
                configured: map.contains_key(id),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    #[tokio::test]
    async fn secret_vault_round_trip_and_zero_plaintext_in_sqlite() {
        let db = DbHandle::open_in_memory().unwrap();
        let store = InMemoryDekStore::new_random();
        let vault = SecretVault::open(db.clone(), &store).unwrap();

        let api_key = "sk-test-super-secret-value-987654321";
        vault.set_key("deepseek", api_key).await.unwrap();

        assert!(vault.has_key("deepseek").await.unwrap());
        assert!(!vault.has_key("openai").await.unwrap());
        assert_eq!(
            vault.get_key("deepseek").await.unwrap().as_deref(),
            Some(api_key)
        );

        // Verify SQLite stores ONLY encrypted bytes, never plaintext
        let raw_blob: Vec<u8> = db
            .call(|conn| {
                Ok(conn.query_row(
                    "SELECT ciphertext FROM secrets WHERE key_id = ?1",
                    params!["deepseek"],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert!(!raw_blob.windows(api_key.len()).any(|w| w == api_key.as_bytes()));

        // Debug must redact DEK
        let dbg = format!("{vault:?}");
        assert!(dbg.contains("REDACTED"));

        // Status query never exposes secret values
        let statuses = vault
            .key_status(&["deepseek".into(), "openai".into()])
            .await
            .unwrap();
        assert_eq!(
            statuses,
            vec![
                KeyStatus {
                    key_id: "deepseek".into(),
                    configured: true
                },
                KeyStatus {
                    key_id: "openai".into(),
                    configured: false
                }
            ]
        );

        assert!(vault.delete_key("deepseek").await.unwrap());
        assert_eq!(vault.get_key("deepseek").await.unwrap(), None);
    }

    #[tokio::test]
    async fn secret_vault_rejects_wrong_dek_and_tampered_ciphertext() {
        let db = DbHandle::open_in_memory().unwrap();
        let store_a = InMemoryDekStore::new_random();
        let store_b = InMemoryDekStore::new_random();

        let vault_a = SecretVault::open(db.clone(), &store_a).unwrap();
        vault_a.set_key("anthropic", "sk-ant-secret").await.unwrap();

        let vault_b = SecretVault::open(db.clone(), &store_b).unwrap();
        assert!(matches!(
            vault_b.get_key("anthropic").await,
            Err(SecretError::DecryptFailed)
        ));

        // Tamper one byte of ciphertext in SQLite
        db.call(|conn| {
            let mut ct: Vec<u8> = conn.query_row(
                "SELECT ciphertext FROM secrets WHERE key_id = 'anthropic'",
                [],
                |r| r.get(0),
            )?;
            ct[0] ^= 0xFF;
            conn.execute(
                "UPDATE secrets SET ciphertext = ?1 WHERE key_id = 'anthropic'",
                params![ct],
            )?;
            Ok(())
        })
        .await
        .unwrap();

        assert!(matches!(
            vault_a.get_key("anthropic").await,
            Err(SecretError::DecryptFailed)
        ));
    }

    #[test]
    fn file_dek_store_persists_with_0600_perms() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("dek_test_{}", uuid::Uuid::new_v4()));
        let path = dir.join("master.key");
        let store = FileDekStore::new(&path);

        let dek1 = store.load_or_create_dek().unwrap();
        let dek2 = store.load_or_create_dek().unwrap();
        assert_eq!(dek1, dek2);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "DEK file must have 0600 permissions");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
