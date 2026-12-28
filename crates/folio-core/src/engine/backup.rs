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
    #[error("备份缺少有效的 folio.db 数据库文件")]
    MissingDatabase,
}

fn is_excluded_backup_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "master.dek" || lower.ends_with(".dek") || lower.ends_with(".part")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub schema_version: u32,
    pub app: String,
    pub created_at_ms: i64,
    pub secrets_stripped: bool,
    pub file_count: usize,
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn is_sensitive_custom_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower == "authorization"
        || lower == "proxy-authorization"
        || lower == "cookie"
        || lower == "set-cookie"
        || lower.contains("api-key")
        || lower.contains("apikey")
        || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("passwd")
        || lower.contains("password")
        || lower.contains("credential")
        || lower.contains("auth")
        || lower.ends_with("-key")
        || lower.ends_with("_key")
}

/// Scrub sensitive credentials from an exported `settings` JSON blob (in particular
/// `app_settings_v1`): removes sensitive `custom_headers` entries under
/// `service_hub.provider_overrides` and strips any legacy plaintext `proxy.password`.
pub fn scrub_settings_json_for_backup(raw_json: &str) -> Option<String> {
    let mut val: serde_json::Value = serde_json::from_str(raw_json).ok()?;
    let mut changed = false;

    if let Some(overrides) = val
        .get_mut("service_hub")
        .and_then(|sh| sh.get_mut("provider_overrides"))
        .and_then(|ov| ov.as_object_mut())
    {
        for override_val in overrides.values_mut() {
            if let Some(headers) = override_val
                .get_mut("custom_headers")
                .and_then(|h| h.as_object_mut())
            {
                let before = headers.len();
                headers.retain(|k, _| !is_sensitive_custom_header(k));
                if headers.len() != before {
                    changed = true;
                }
            }
        }
    }

    if let Some(proxy_obj) = val.get_mut("proxy").and_then(|p| p.as_object_mut()) {
        let before = proxy_obj.len();
        proxy_obj.retain(|k, _| !k.eq_ignore_ascii_case("password"));
        if proxy_obj.len() != before {
            changed = true;
        }
    }

    if changed {
        serde_json::to_string(&val).ok()
    } else {
        None
    }
}

fn scrub_exported_settings_table(conn: &Connection) -> Result<(), BackupError> {
    let mut stmt = conn.prepare("SELECT key, value_json FROM settings;")?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    for (key, value_json) in rows {
        if let Some(scrubbed) = scrub_settings_json_for_backup(&value_json) {
            conn.execute(
                "UPDATE settings SET value_json = ?1 WHERE key = ?2;",
                rusqlite::params![scrubbed, key],
            )?;
        }
    }
    Ok(())
}

/// Export a clean SQLite backup snapshot + library assets into a `.zip` archive.
///
/// Explicitly strips ALL rows from `secrets`, scrubs sensitive `custom_headers`
/// and any legacy `proxy.password` in `settings`, and never includes `master.dek`
/// or plaintext/encrypted API keys.
pub fn export_library_backup(
    db_path: &Path,
    asset_root: &Path,
    output_zip: &Path,
) -> Result<BackupManifest, BackupError> {
    if let Some(parent) = output_zip.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp_name = format!(".folio_backup_{}.db", uuid::Uuid::new_v4());
    let tmp_db = output_zip
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.join(&tmp_name))
        .unwrap_or_else(|| PathBuf::from(&tmp_name));
    let _tmp_guard = TempFileGuard(tmp_db.clone());

    // Create a consistent SQLite snapshot via VACUUM INTO, then delete secrets rows
    // and scrub sensitive headers/passwords from settings JSON.
    let src_conn = Connection::open(db_path)?;
    src_conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let escaped = tmp_db.to_string_lossy().replace('\'', "''");
    src_conn.execute_batch(&format!("VACUUM INTO '{escaped}';"))?;
    drop(src_conn);

    let snap_conn = Connection::open(&tmp_db)?;
    snap_conn.execute("DELETE FROM secrets;", [])?;
    scrub_exported_settings_table(&snap_conn)?;
    snap_conn.execute_batch("VACUUM;")?;
    drop(snap_conn);

    let out_file = File::create(output_zip)?;
    let mut zip = ZipWriter::new(out_file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let mut file_count = 0usize;
    zip.start_file("folio.db", opts)
        .map_err(|e| BackupError::Zip(e.to_string()))?;
    let mut snap_file = File::open(&tmp_db)?;
    std::io::copy(&mut snap_file, &mut zip)?;
    file_count += 1;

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
                if is_excluded_backup_filename(&file_name) {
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

/// Extract and validate a backup archive into a clean staging directory without touching
/// any live SQLite WAL database files. Strips `secrets` rows and propagates errors loudly.
pub fn restore_library_backup_staged(
    zip_path: &Path,
    stage_dir: &Path,
) -> Result<BackupManifest, BackupError> {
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

    std::fs::create_dir_all(stage_dir)?;
    let mut total_bytes = 0_u64;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| BackupError::Zip(e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| BackupError::Zip(e.to_string()))?
            .into_owned();
        if entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170000) == 0o120000)
        {
            return Err(BackupError::PathTraversal(name));
        }
        if name == "manifest.json" || name.ends_with('/') {
            continue;
        }
        let lower_name = name.to_ascii_lowercase();
        if lower_name == "master.dek"
            || lower_name.ends_with(".dek")
            || lower_name.ends_with(".part")
        {
            continue;
        }
        let rel = validate_relative_backup_path(&name)?;
        if rel
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_excluded_backup_filename)
        {
            continue;
        }
        if name != "folio.db" && !rel.starts_with("library") {
            continue;
        }

        let out_path = stage_dir.join(&rel);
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

    let restored_db = stage_dir.join("folio.db");
    let db_meta =
        std::fs::symlink_metadata(&restored_db).map_err(|_| BackupError::MissingDatabase)?;
    if !db_meta.is_file() || db_meta.len() == 0 {
        return Err(BackupError::MissingDatabase);
    }
    let conn = Connection::open(&restored_db)?;
    conn.execute("DELETE FROM secrets;", [])?;
    scrub_exported_settings_table(&conn)?;
    conn.execute_batch("VACUUM;")?;

    Ok(manifest)
}

/// Restore a backup archive into `target_dir` by extracting and validating into a sibling
/// staging directory first, then moving `folio.db` and `library/*` into place.
/// Callers holding a live WAL `DbHandle` should close/checkpoint it before calling this
/// (or use [`restore_library_backup_staged`] directly for controlled swaps).
pub fn restore_library_backup(
    zip_path: &Path,
    target_dir: &Path,
) -> Result<BackupManifest, BackupError> {
    std::fs::create_dir_all(target_dir)?;
    let stage_dir = target_dir.join(format!(".restore_stage_{}", uuid::Uuid::new_v4()));
    let _stage_guard = TempDirGuard(stage_dir.clone());
    let manifest = restore_library_backup_staged(zip_path, &stage_dir)?;

    let staged_db = stage_dir.join("folio.db");
    if staged_db.is_file() {
        // Remove stale WAL/SHM sidecars if replacing an inactive DB file.
        for suffix in ["-wal", "-shm"] {
            let sidecar = target_dir.join(format!("folio.db{suffix}"));
            if sidecar.exists() {
                let _ = std::fs::remove_file(&sidecar);
            }
        }
        std::fs::rename(&staged_db, target_dir.join("folio.db"))?;
    }

    let staged_lib = stage_dir.join("library");
    if staged_lib.is_dir() {
        let dest_lib = target_dir.join("library");
        copy_dir_atomic(&staged_lib, &dest_lib)?;
    }

    Ok(manifest)
}

fn copy_dir_atomic(src: &Path, dst: &Path) -> Result<(), BackupError> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let meta = std::fs::symlink_metadata(&from)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            copy_dir_atomic(&from, &to)?;
        } else {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if to.exists() {
                std::fs::remove_file(&to)?;
            }
            std::fs::rename(&from, &to)?;
        }
    }
    Ok(())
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
            .query_row(
                "SELECT value_json FROM settings WHERE key='theme'",
                [],
                |r| r.get(0),
            )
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

    #[test]
    fn restore_rejects_unix_mode_symlink_and_propagates_secrets_delete_error() {
        use std::io::Cursor;
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("backup_sym_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

        let manifest = BackupManifest {
            schema_version: 1,
            app: "folio-mac".into(),
            created_at_ms: 1,
            secrets_stripped: true,
            file_count: 1,
        };
        let mut sym_zip = Vec::new();
        {
            let mut zw = ZipWriter::new(Cursor::new(&mut sym_zip));
            zw.start_file("manifest.json", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&serde_json::to_vec(&manifest).unwrap())
                .unwrap();
            zw.add_symlink("library/evil", "/etc/passwd", SimpleFileOptions::default())
                .unwrap();
            zw.finish().unwrap();
        }
        let sym_path = root.join("sym.zip");
        std::fs::write(&sym_path, &sym_zip).unwrap();
        let err = restore_library_backup_staged(&sym_path, &root.join("stage1")).unwrap_err();
        assert!(matches!(err, BackupError::PathTraversal(_)));

        // DB without `secrets` table must fail loudly rather than claiming secrets_stripped=true.
        let bad_db = root.join("bad.db");
        {
            let conn = Connection::open(&bad_db).unwrap();
            conn.execute("CREATE TABLE other (id INTEGER)", []).unwrap();
        }
        let export_err =
            export_library_backup(&bad_db, &root.join("assets"), &root.join("bad.zip"))
                .unwrap_err();
        assert!(matches!(export_err, BackupError::Sqlite(_)));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn backup_and_restore_filter_uppercase_dek_and_require_folio_db() {
        use std::io::Cursor;
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("backup_case_db_{}", uuid::Uuid::new_v4()));
        let db_path = root.join("folio.db");
        let assets = root.join("library");
        std::fs::create_dir_all(assets.join("sub")).unwrap();
        std::fs::write(assets.join("MASTER.DEK"), b"UPPER-DEK").unwrap();
        std::fs::write(assets.join("sub/nested.DeK"), b"MIXED-DEK").unwrap();
        std::fs::write(assets.join("sub/temp.PART"), b"UPPER-PART").unwrap();
        std::fs::write(assets.join("sub/doc.pdf"), b"%PDF-1.7 ok").unwrap();

        let db = DbHandle::open(&db_path).unwrap();
        db.set_setting("k".into(), "\"v\"".into()).await.unwrap();
        db.close().await;

        let zip_path = root.join("case_backup.zip");
        export_library_backup(&db_path, &assets, &zip_path).unwrap();

        let restore_dir = root.join("restored");
        restore_library_backup(&zip_path, &restore_dir).unwrap();
        assert!(restore_dir.join("library/sub/doc.pdf").is_file());
        assert!(!restore_dir.join("library/MASTER.DEK").exists());
        assert!(!restore_dir.join("library/sub/nested.DeK").exists());
        assert!(!restore_dir.join("library/sub/temp.PART").exists());

        // Hand-crafted ZIP containing uppercase `.DEK` entries must also be skipped during restore.
        let manifest = BackupManifest {
            schema_version: 1,
            app: "folio-mac".into(),
            created_at_ms: 1,
            secrets_stripped: true,
            file_count: 3,
        };
        let db_bytes = std::fs::read(&db_path).unwrap();
        let mut crafted = Vec::new();
        {
            let mut zw = ZipWriter::new(Cursor::new(&mut crafted));
            zw.start_file("manifest.json", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&serde_json::to_vec(&manifest).unwrap())
                .unwrap();
            zw.start_file("folio.db", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&db_bytes).unwrap();
            zw.start_file("library/MASTER.DEK", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"SHOULD-NOT-EXTRACT").unwrap();
            zw.start_file("library/sub/key.DEK", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"SHOULD-NOT-EXTRACT").unwrap();
            zw.finish().unwrap();
        }
        let crafted_zip = root.join("crafted_dek.zip");
        std::fs::write(&crafted_zip, &crafted).unwrap();
        let stage_dek = root.join("stage_dek");
        restore_library_backup_staged(&crafted_zip, &stage_dek).unwrap();
        assert!(stage_dek.join("folio.db").is_file());
        assert!(!stage_dek.join("library/MASTER.DEK").exists());
        assert!(!stage_dek.join("library/sub/key.DEK").exists());

        // Backup missing `folio.db` must fail with `BackupError::MissingDatabase`.
        let mut no_db = Vec::new();
        {
            let mut zw = ZipWriter::new(Cursor::new(&mut no_db));
            zw.start_file("manifest.json", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&serde_json::to_vec(&manifest).unwrap())
                .unwrap();
            zw.start_file("library/only_asset.pdf", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"%PDF").unwrap();
            zw.finish().unwrap();
        }
        let no_db_zip = root.join("no_db.zip");
        std::fs::write(&no_db_zip, &no_db).unwrap();
        let err = restore_library_backup_staged(&no_db_zip, &root.join("stage_no_db")).unwrap_err();
        assert!(
            matches!(err, BackupError::MissingDatabase),
            "expected MissingDatabase, got {err:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
