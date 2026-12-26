use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::core::db::unix_now_ms;

/// Hard upper bound for a single restored file (256 MiB) and total backup (1 GiB).
pub const MAX_BACKUP_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_BACKUP_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;
pub const MAX_BACKUP_ENTRIES: usize = 10_000;

#[derive(Debug, Error)]
pub enum BackupError {
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("SQLite 错误: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("ZIP 错误: {0}")]
    Zip(String),
    #[error("备份路径越界: {0}")]
    PathTraversal(String),
    #[error("备份大小超过安全上限")]
    SizeLimitExceeded,
    #[error("备份缺少 manifest.json 或版本不兼容")]
    InvalidManifest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub schema_version: u32,
    pub app: String,
    pub created_at_ms: i64,
    pub secrets_stripped: bool,
    pub file_count: usize,
}

/// Export a clean SQLite backup snapshot + library assets into a `.zip` archive.
///
/// Explicitly strips ALL rows from `secrets` and never includes `master.dek` or
/// plaintext/encrypted API keys.
pub fn export_library_backup(
    db_path: &Path,
    asset_root: &Path,
    output_zip: &Path,
) -> Result<BackupManifest, BackupError> {
    let tmp_db = output_zip.with_extension("folio_backup_tmp.db");
    if tmp_db.exists() {
        let _ = std::fs::remove_file(&tmp_db);
    }

    // Create a consistent SQLite snapshot via VACUUM INTO, then delete secrets rows.
    let src_conn = Connection::open(db_path)?;
    let escaped = tmp_db.to_string_lossy().replace('\'', "''");
    src_conn.execute_batch(&format!("VACUUM INTO '{escaped}';"))?;
    drop(src_conn);

    let snap_conn = Connection::open(&tmp_db)?;
    let _ = snap_conn.execute("DELETE FROM secrets;", []);
    snap_conn.execute_batch("VACUUM;")?;
    drop(snap_conn);

    if let Some(parent) = output_zip.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let out_file = File::create(output_zip)?;
    let mut zip = ZipWriter::new(out_file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let mut file_count = 0usize;
    zip.start_file("folio.db", opts)
        .map_err(|e| BackupError::Zip(e.to_string()))?;
    let mut snap_file = File::open(&tmp_db)?;
    std::io::copy(&mut snap_file, &mut zip)?;
    file_count += 1;
    let _ = std::fs::remove_file(&tmp_db);

    if asset_root.is_dir() {
        let mut stack = vec![asset_root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                let path = entry.path();
                let meta = std::fs::symlink_metadata(&path)?;
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                    continue;
                }
                let file_name = entry.file_name().to_string_lossy().to_string();
                if file_name == "master.dek" || file_name.ends_with(".dek") || file_name.ends_with(".part") {
                    continue;
                }
                let rel = path
                    .strip_prefix(asset_root)
                    .map_err(|_| BackupError::PathTraversal(path.display().to_string()))?;
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let archive_path = format!("library/{rel_str}");
                zip.start_file(archive_path, opts)
                    .map_err(|e| BackupError::Zip(e.to_string()))?;
                let mut f = File::open(&path)?;
                std::io::copy(&mut f, &mut zip)?;
                file_count += 1;
            }
        }
    }

    let manifest = BackupManifest {
        schema_version: 1,
        app: "folio-mac".to_string(),
        created_at_ms: unix_now_ms(),
        secrets_stripped: true,
        file_count,
    };
    let manifest_json =
        serde_json::to_vec_pretty(&manifest).map_err(|e| BackupError::Zip(e.to_string()))?;
    zip.start_file("manifest.json", opts)
        .map_err(|e| BackupError::Zip(e.to_string()))?;
    zip.write_all(&manifest_json)?;
    zip.finish().map_err(|e| BackupError::Zip(e.to_string()))?;

    Ok(manifest)
}

/// Restore a backup archive into `target_dir`, refusing zip-slip, symlinks, `.dek`
/// files, oversized payloads, and invalid manifests. Strips `secrets` rows on restore.
pub fn restore_library_backup(zip_path: &Path, target_dir: &Path) -> Result<BackupManifest, BackupError> {
    let file = File::open(zip_path)?;
    let mut archive = ZipArchive::new(file).map_err(|e| BackupError::Zip(e.to_string()))?;
    if archive.len() > MAX_BACKUP_ENTRIES {
        return Err(BackupError::SizeLimitExceeded);
    }

    let manifest: BackupManifest = {
        let mut mf = archive
            .by_name("manifest.json")
            .map_err(|_| BackupError::InvalidManifest)?;
        let mut raw = Vec::new();
        (&mut mf).take(64 * 1024).read_to_end(&mut raw)?;
        let parsed: BackupManifest =
            serde_json::from_slice(&raw).map_err(|_| BackupError::InvalidManifest)?;
        if parsed.app != "folio-mac" || parsed.schema_version != 1 {
            return Err(BackupError::InvalidManifest);
        }
        parsed
    };

    std::fs::create_dir_all(target_dir)?;
    let mut total_bytes = 0_u64;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| BackupError::Zip(e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| BackupError::Zip(e.to_string()))?
            .into_owned();
        if entry.is_symlink() {
            return Err(BackupError::PathTraversal(name));
        }
        if name == "manifest.json" || name.ends_with('/') {
            continue;
        }
        if name.ends_with(".dek") || name == "master.dek" {
            continue;
        }
        let rel = validate_relative_backup_path(&name)?;
        if name != "folio.db" && !rel.starts_with("library") {
            continue;
        }

        let out_path = target_dir.join(&rel);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out_file = File::create(&out_path)?;
        let mut limited = (&mut entry).take(MAX_BACKUP_ENTRY_BYTES + 1);
        let written = std::io::copy(&mut limited, &mut out_file)?;
        if written > MAX_BACKUP_ENTRY_BYTES {
            let _ = std::fs::remove_file(&out_path);
            return Err(BackupError::SizeLimitExceeded);
        }
        total_bytes = total_bytes
            .checked_add(written)
            .ok_or(BackupError::SizeLimitExceeded)?;
        if total_bytes > MAX_BACKUP_TOTAL_BYTES {
            let _ = std::fs::remove_file(&out_path);
            return Err(BackupError::SizeLimitExceeded);
        }
    }

    let restored_db = target_dir.join("folio.db");
    if restored_db.is_file() {
        let conn = Connection::open(&restored_db)?;
        let _ = conn.execute("DELETE FROM secrets;", []);
    }

    Ok(manifest)
}

fn validate_relative_backup_path(name: &str) -> Result<PathBuf, BackupError> {
    let path = Path::new(name);
    if path.is_absolute() || name.contains('\\') || name.contains('\0') {
        return Err(BackupError::PathTraversal(name.to_string()));
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            _ => return Err(BackupError::PathTraversal(name.to_string())),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(BackupError::PathTraversal(name.to_string()));
    }
    Ok(clean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::db::DbHandle;

    #[tokio::test]
    async fn backup_and_restore_strip_secrets_and_dek_files() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("backup_test_{}", uuid::Uuid::new_v4()));
        let db_path = root.join("folio.db");
        let assets = root.join("library");
        std::fs::create_dir_all(assets.join("bk1")).unwrap();
        std::fs::write(assets.join("bk1/source.pdf"), b"%PDF-1.4 sample").unwrap();
        std::fs::write(assets.join("master.dek"), b"TOP-SECRET-DEK").unwrap();

        let db = DbHandle::open(&db_path).unwrap();
        db.put_secret("openai".into(), vec![1; 12], vec![2; 32])
            .await
            .unwrap();
        db.set_setting("theme".into(), "\"dark\"".into())
            .await
            .unwrap();
        drop(db);

        let zip_path = root.join("backup.zip");
        let manifest = export_library_backup(&db_path, &assets, &zip_path).unwrap();
        assert!(manifest.secrets_stripped);

        let restore_dir = root.join("restored");
        restore_library_backup(&zip_path, &restore_dir).unwrap();
        assert!(restore_dir.join("library/bk1/source.pdf").is_file());
        assert!(!restore_dir.join("library/master.dek").exists());

        let conn = Connection::open(restore_dir.join("folio.db")).unwrap();
        let secret_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM secrets", [], |r| r.get(0))
            .unwrap();
        assert_eq!(secret_count, 0, "backup must strip all secrets rows");
        let theme: String = conn
            .query_row("SELECT value_json FROM settings WHERE key='theme'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(theme, "\"dark\"");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_rejects_zip_slip_path() {
        assert!(matches!(
            validate_relative_backup_path("../etc/passwd"),
            Err(BackupError::PathTraversal(_))
        ));
        assert!(matches!(
            validate_relative_backup_path("/abs/path"),
            Err(BackupError::PathTraversal(_))
        ));
    }
}
