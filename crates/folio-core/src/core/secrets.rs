use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aes_gcm::aead::{Aead, KeyInit, Payload};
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
    #[error("密钥标识不能为空")]
    EmptyKeyId,
    #[error("密钥值不能为空")]
    EmptySecret,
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

    /// Read the current key without creating or replacing one.
    fn load_dek(&self) -> Result<Option<[u8; DEK_LEN]>, SecretError> {
        Ok(None)
    }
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

/// Encrypt plaintext bytes with AES-256-GCM using the given DEK and `key_id` as AAD.
pub fn encrypt_value(
    dek: &[u8; DEK_LEN],
    key_id: &str,
    plaintext: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), SecretError> {
    let key = Key::<Aes256Gcm>::from(*dek);
    let cipher = Aes256Gcm::new(&key);
    let nonce_bytes = generate_nonce();
    let nonce = Nonce::from(nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: key_id.as_bytes(),
            },
        )
        .map_err(|_| SecretError::EncryptFailed)?;
    Ok((nonce_bytes.to_vec(), ciphertext))
}

/// Decrypt AES-256-GCM ciphertext using the given DEK, `key_id` AAD, and nonce.
pub fn decrypt_value(
    dek: &[u8; DEK_LEN],
    key_id: &str,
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
        .decrypt(
            &nonce,
            Payload {
                msg: ciphertext,
                aad: key_id.as_bytes(),
            },
        )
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
    fn load_dek(&self) -> Result<Option<[u8; DEK_LEN]>, SecretError> {
        self.inner
            .lock()
            .map(|guard| *guard)
            .map_err(|_| SecretError::DekStore("锁已损坏".into()))
    }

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

fn read_existing_dek(path: &Path) -> Result<[u8; DEK_LEN], SecretError> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(SecretError::DekStore(format!(
            "拒绝读取符号链接主密钥文件: {}",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if (mode & 0o077) != 0 {
            let perms = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(path, perms)?;
        }
    }

    let raw = std::fs::read(path)?;
    if raw.len() != DEK_LEN {
        return Err(SecretError::InvalidDekLength(raw.len()));
    }
    let mut dek = [0u8; DEK_LEN];
    dek.copy_from_slice(&raw);
    Ok(dek)
}

fn ensure_parent_dir_private(parent: &Path) -> Result<(), std::io::Error> {
    if parent.as_os_str().is_empty() || parent.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(parent)
    }
}

impl DekStore for FileDekStore {
    fn load_dek(&self) -> Result<Option<[u8; DEK_LEN]>, SecretError> {
        match read_existing_dek(&self.path) {
            Ok(dek) => Ok(Some(dek)),
            Err(SecretError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn load_or_create_dek(&self) -> Result<[u8; DEK_LEN], SecretError> {
        if let Some(dek) = self.load_dek()? {
            return Ok(dek);
        }

        if let Some(parent) = self.path.parent() {
            ensure_parent_dir_private(parent)?;
        }

        let dek = generate_dek();

        // Write fully to a uniquely named 0600 temp file in the same directory,
        // fsync it, then atomically publish via hard_link so concurrent callers
        // never overwrite the winner or observe a partial/empty DEK file.
        let file_name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("master.dek");
        let parent_dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        let nonce_suffix = u64::from_le_bytes(generate_nonce()[..8].try_into().unwrap());
        let tmp_path = parent_dir.join(format!(
            ".{file_name}.tmp.{}.{:016x}",
            std::process::id(),
            nonce_suffix
        ));

        let create_result = {
            use std::io::Write;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&tmp_path)?;
            let write_res = file.write_all(&dek).and_then(|()| file.sync_all());
            #[cfg(unix)]
            let perm_res = {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))
            };
            #[cfg(not(unix))]
            let perm_res: Result<(), std::io::Error> = Ok(());
            write_res.and(perm_res)
        };

        if let Err(err) = create_result {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }

        match std::fs::hard_link(&tmp_path, &self.path) {
            Ok(()) => {
                let _ = std::fs::remove_file(&tmp_path);
                Ok(dek)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = std::fs::remove_file(&tmp_path);
                read_existing_dek(&self.path)
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_path);
                Err(e.into())
            }
        }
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
    fn read_dek(&self, create: bool) -> Result<Option<[u8; DEK_LEN]>, SecretError> {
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
                Ok(Some(dek))
            }
            Err(keyring_core::Error::NoEntry) if create => {
                let dek = generate_dek();
                entry
                    .set_secret(&dek)
                    .map_err(|e| SecretError::DekStore(e.to_string()))?;
                Ok(Some(dek))
            }
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(SecretError::DekStore(e.to_string())),
        }
    }
}

#[cfg(target_os = "macos")]
impl DekStore for KeychainDekStore {
    fn load_or_create_dek(&self) -> Result<[u8; DEK_LEN], SecretError> {
        self.read_dek(true)?.ok_or(SecretError::DecryptFailed)
    }

    fn load_dek(&self) -> Result<Option<[u8; DEK_LEN]>, SecretError> {
        self.read_dek(false)
    }
}

/// Envelope-encrypted API key vault backed by SQLite `secrets` table + a single DEK.
///
/// Plaintext API keys are never logged or returned in `Debug` output.
pub struct SecretVault {
    db: tokio::sync::RwLock<DbHandle>,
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
        Ok(Self {
            db: tokio::sync::RwLock::new(db),
            dek,
        })
    }

    pub async fn open_existing(
        db: DbHandle,
        dek_store: &dyn DekStore,
        ids: &[String],
    ) -> Result<Self, SecretError> {
        let dek = dek_store.load_dek()?.ok_or(SecretError::DecryptFailed)?;
        let vault = Self {
            db: tokio::sync::RwLock::new(db),
            dek,
        };
        for id in ids {
            match vault.get_key(id).await {
                Ok(Some(_)) => return Ok(vault),
                Err(e @ SecretError::Db(_)) => return Err(e),
                _ => {}
            }
        }
        Err(SecretError::DecryptFailed)
    }

    pub async fn replace_db(&self, new_db: DbHandle) {
        let mut guard = self.db.write().await;
        *guard = new_db;
    }

    async fn db_handle(&self) -> DbHandle {
        self.db.read().await.clone()
    }

    pub async fn set_key(&self, key_id: &str, plaintext: &str) -> Result<(), SecretError> {
        let key_id = key_id.trim();
        if key_id.is_empty() {
            return Err(SecretError::EmptyKeyId);
        }
        if plaintext.trim().is_empty() {
            return Err(SecretError::EmptySecret);
        }
        let (nonce, ciphertext) = encrypt_value(&self.dek, key_id, plaintext.as_bytes())?;
        self.db_handle()
            .await
            .put_secret(key_id.to_string(), nonce, ciphertext)
            .await?;
        Ok(())
    }

    pub async fn get_key(&self, key_id: &str) -> Result<Option<String>, SecretError> {
        let key_id = key_id.trim();
        let Some((nonce, ciphertext)) = self
            .db_handle()
            .await
            .get_secret(key_id.to_string())
            .await?
        else {
            return Ok(None);
        };
        let plain = decrypt_value(&self.dek, key_id, &nonce, &ciphertext)?;
        String::from_utf8(plain)
            .map(Some)
            .map_err(|_| SecretError::DecryptFailed)
    }

    pub async fn delete_key(&self, key_id: &str) -> Result<bool, SecretError> {
        let key_id = key_id.trim();
        Ok(self
            .db_handle()
            .await
            .delete_secret(key_id.to_string())
            .await?)
    }

    pub async fn has_key(&self, key_id: &str) -> Result<bool, SecretError> {
        let key_id = key_id.trim();
        Ok(self
            .db_handle()
            .await
            .get_secret(key_id.to_string())
            .await?
            .is_some())
    }

    pub async fn list_key_ids(&self) -> Result<Vec<String>, SecretError> {
        Ok(self.db_handle().await.list_secret_ids().await?)
    }

    pub async fn key_status(&self, key_ids: &[String]) -> Result<Vec<KeyStatus>, SecretError> {
        let stored = self.db_handle().await.list_secret_ids().await?;
        let map: HashMap<String, bool> = stored.into_iter().map(|id| (id, true)).collect();
        Ok(key_ids
            .iter()
            .map(|id| {
                let trimmed = id.trim();
                KeyStatus {
                    key_id: trimmed.to_string(),
                    configured: map.contains_key(trimmed),
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use std::collections::HashSet;
    use std::sync::Barrier;

    #[tokio::test]
    async fn secret_vault_round_trip_and_zero_plaintext_in_sqlite() {
        let db = DbHandle::open_in_memory().unwrap();
        let store = InMemoryDekStore::new_random();
        let vault = SecretVault::open(db.clone(), &store).unwrap();

        let api_key = "sk-test-super-secret-value-987654321";
        vault.set_key("deepseek", api_key).await.unwrap();

        assert!(vault.has_key("deepseek").await.unwrap());
        assert!(vault.has_key("  deepseek  ").await.unwrap());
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
        assert!(!raw_blob
            .windows(api_key.len())
            .any(|w| w == api_key.as_bytes()));

        // Debug must redact DEK
        let dbg = format!("{vault:?}");
        assert!(dbg.contains("REDACTED"));

        // Status query never exposes secret values and trims key_ids
        let statuses = vault
            .key_status(&[" deepseek ".into(), "openai".into()])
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

        assert!(vault.delete_key(" deepseek\t").await.unwrap());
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

    #[tokio::test]
    async fn secret_vault_rejects_cross_key_ciphertext_swap_via_aad() {
        let db = DbHandle::open_in_memory().unwrap();
        let store = InMemoryDekStore::new_random();
        let vault = SecretVault::open(db.clone(), &store).unwrap();

        vault
            .set_key("deepseek", "sk-deepseek-secret")
            .await
            .unwrap();

        // Copy (nonce, ciphertext) from deepseek row into openai row.
        db.call(|conn| {
            let (nonce, ct): (Vec<u8>, Vec<u8>) = conn.query_row(
                "SELECT nonce, ciphertext FROM secrets WHERE key_id = 'deepseek'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            conn.execute(
                "INSERT INTO secrets (key_id, nonce, ciphertext, updated_at) VALUES ('openai', ?1, ?2, 0)",
                params![nonce, ct],
            )?;
            Ok(())
        })
        .await
        .unwrap();

        assert!(matches!(
            vault.get_key("openai").await,
            Err(SecretError::DecryptFailed)
        ));
        assert_eq!(
            vault.get_key("deepseek").await.unwrap().as_deref(),
            Some("sk-deepseek-secret")
        );
    }

    #[tokio::test]
    async fn secret_vault_rejects_empty_and_whitespace_secrets() {
        let db = DbHandle::open_in_memory().unwrap();
        let store = InMemoryDekStore::new_random();
        let vault = SecretVault::open(db.clone(), &store).unwrap();

        assert!(matches!(
            vault.set_key("openai", "").await,
            Err(SecretError::EmptySecret)
        ));
        assert!(matches!(
            vault.set_key("openai", "   \t\n  ").await,
            Err(SecretError::EmptySecret)
        ));
        assert!(matches!(
            vault.set_key("   ", "sk-valid").await,
            Err(SecretError::EmptyKeyId)
        ));
        assert!(!vault.has_key("openai").await.unwrap());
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
            let parent_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                parent_mode & 0o077,
                0,
                "new DEK parent dir must be private (0700)"
            );
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "DEK file must have 0600 permissions");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn file_dek_store_tightens_loose_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("dek_perm_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("master.key");
        let expected = generate_dek();
        std::fs::write(&path, expected).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        let store = FileDekStore::new(&path);
        let loaded = store.load_or_create_dek().unwrap();
        assert_eq!(loaded, expected);
        let mode_after = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode_after, 0o600);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_dek_store_creation_race_yields_single_unique_dek() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("dek_race_{}", uuid::Uuid::new_v4()));
        let path = dir.join("master.key");

        let threads = 16;
        let barrier = Arc::new(Barrier::new(threads));
        let mut handles = Vec::new();
        for _ in 0..threads {
            let b = Arc::clone(&barrier);
            let p = path.clone();
            handles.push(std::thread::spawn(move || {
                let store = FileDekStore::new(p);
                b.wait();
                store.load_or_create_dek()
            }));
        }

        let mut unique = HashSet::new();
        for h in handles {
            let dek = h.join().unwrap().unwrap();
            unique.insert(dek);
        }
        assert_eq!(
            unique.len(),
            1,
            "all 16 threads must observe the exact same DEK"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
