use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

pub const CURRENT_SCHEMA_VERSION: i64 = 1;
pub const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024; // 64 MiB decompression cap
const MMAP_SIZE_BYTES: i64 = 268_435_456; // 256 MB
const CACHE_SIZE_KIB: i64 = -65_536; // 64 MB (negative = KiB)
const BUSY_TIMEOUT_MS: i64 = 5_000;
const ZSTD_LEVEL: i32 = 3;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("SQLite 错误: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("JSON 序列化/解析失败: {0}")]
    Json(String),
    #[error("Zstd 压缩/解压失败: {0}")]
    Compression(String),
    #[error("数据库线程异常: {0}")]
    ActorPanic(String),
    #[error("数据库写入通道已关闭")]
    ChannelClosed,
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaMigration {
    pub version: i64,
    pub name: String,
    pub applied_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbPragmaStatus {
    pub journal_mode: String,
    pub mmap_size: i64,
    pub cache_size: i64,
    pub foreign_keys: i64,
    pub busy_timeout: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseSnapshotRecord {
    pub book_id: String,
    pub page_idx: u32,
    pub tier: String,
    pub engine_id: String,
    pub schema_version: String,
    pub payload_json: Vec<u8>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedBlockRow {
    pub id: String,
    pub book_id: String,
    pub page_idx: u32,
    pub block_index: u32,
    pub block_type: String,
    pub bbox_json: String,
    pub text: String,
    pub tokenized_text: String,
    pub content_html: Option<String>,
    pub latex: Option<String>,
    pub image_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingRecord {
    pub block_id: String,
    pub embedding_model_id: String,
    pub dim: u32,
    pub space_version: u32,
    pub f16_blob: Vec<u8>,
    pub bin_blob: Vec<u8>,
}

type DbTask = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

/// Single-writer Tokio actor wrapping bundled SQLite 3 (WAL + FTS5 + mmap).
///
/// All mutations and queries are serialized on a dedicated blocking thread,
/// eliminating `SQLITE_BUSY` contention under concurrent async tasks.
#[derive(Clone)]
pub struct DbHandle {
    tx: mpsc::Sender<DbTask>,
}

impl DbHandle {
    /// Open or create a file-backed SQLite database, apply PRAGMAs, and run migrations.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, DbError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(&path)?;
        Self::from_connection(conn)
    }

    /// Open an in-memory SQLite database (useful for unit tests).
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(mut conn: Connection) -> Result<Self, DbError> {
        configure_pragmas(&conn)?;
        run_migrations(&mut conn)?;

        let (tx, mut rx) = mpsc::channel::<DbTask>(256);
        std::thread::Builder::new()
            .name("folio-db-writer".to_string())
            .spawn(move || {
                while let Some(task) = rx.blocking_recv() {
                    task(&mut conn);
                }
            })?;

        Ok(Self { tx })
    }

    /// Execute a closure on the dedicated SQLite actor thread and await its result.
    pub async fn call<F, T>(&self, f: F) -> Result<T, DbError>
    where
        F: FnOnce(&mut Connection) -> Result<T, DbError> + Send + 'static,
        T: Send + 'static,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        let task: DbTask = Box::new(move |conn| {
            let res = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(conn))) {
                Ok(inner) => inner,
                Err(payload) => {
                    let msg = payload
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_string())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "未知 panic".to_string());
                    Err(DbError::ActorPanic(msg))
                }
            };
            let _ = reply_tx.send(res);
        });
        self.tx
            .send(task)
            .await
            .map_err(|_| DbError::ChannelClosed)?;
        reply_rx.await.map_err(|_| DbError::ChannelClosed)?
    }

    pub async fn pragma_status(&self) -> Result<DbPragmaStatus, DbError> {
        self.call(|conn| {
            let journal_mode: String =
                conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
            let mmap_size: i64 = conn.query_row("PRAGMA mmap_size", [], |r| r.get(0))?;
            let cache_size: i64 = conn.query_row("PRAGMA cache_size", [], |r| r.get(0))?;
            let foreign_keys: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
            let busy_timeout: i64 = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
            Ok(DbPragmaStatus {
                journal_mode,
                mmap_size,
                cache_size,
                foreign_keys,
                busy_timeout,
            })
        })
        .await
    }

    pub async fn applied_migrations(&self) -> Result<Vec<SchemaMigration>, DbError> {
        self.call(|conn| {
            let mut stmt = conn.prepare(
                "SELECT version, name, applied_at FROM schema_migrations ORDER BY version ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(SchemaMigration {
                    version: row.get(0)?,
                    name: row.get(1)?,
                    applied_at: row.get(2)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn set_setting(&self, key: String, value_json: String) -> Result<(), DbError> {
        let now = unix_now_ms();
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO settings (key, value_json, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                params![key, value_json, now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn get_setting(&self, key: String) -> Result<Option<String>, DbError> {
        self.call(move |conn| {
            let val = conn
                .query_row(
                    "SELECT value_json FROM settings WHERE key = ?1",
                    params![key],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(val)
        })
        .await
    }

    pub async fn put_secret(
        &self,
        key_id: String,
        nonce: Vec<u8>,
        ciphertext: Vec<u8>,
    ) -> Result<(), DbError> {
        let now = unix_now_ms();
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO secrets (key_id, nonce, ciphertext, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(key_id) DO UPDATE SET
                   nonce = excluded.nonce,
                   ciphertext = excluded.ciphertext,
                   updated_at = excluded.updated_at",
                params![key_id, nonce, ciphertext, now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn get_secret(&self, key_id: String) -> Result<Option<(Vec<u8>, Vec<u8>)>, DbError> {
        self.call(move |conn| {
            let row = conn
                .query_row(
                    "SELECT nonce, ciphertext FROM secrets WHERE key_id = ?1",
                    params![key_id],
                    |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?)),
                )
                .optional()?;
            Ok(row)
        })
        .await
    }

    pub async fn delete_secret(&self, key_id: String) -> Result<bool, DbError> {
        self.call(move |conn| {
            let affected = conn.execute("DELETE FROM secrets WHERE key_id = ?1", params![key_id])?;
            Ok(affected > 0)
        })
        .await
    }

    pub async fn list_secret_ids(&self) -> Result<Vec<String>, DbError> {
        self.call(|conn| {
            let mut stmt = conn.prepare("SELECT key_id FROM secrets ORDER BY key_id ASC")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    /// Store a `zstd`-compressed `middle_json` snapshot keyed by `(book_id, page_idx, tier, engine_id)`.
    pub async fn put_parse_snapshot(&self, record: ParseSnapshotRecord) -> Result<usize, DbError> {
        let compressed = compress_zstd(&record.payload_json)?;
        let comp_len = compressed.len();
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO parse_snapshots (book_id, page_idx, tier, engine_id, schema_version, payload_zstd, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(book_id, page_idx, tier, engine_id) DO UPDATE SET
                   schema_version = excluded.schema_version,
                   payload_zstd = excluded.payload_zstd,
                   updated_at = excluded.updated_at",
                params![
                    record.book_id,
                    record.page_idx,
                    record.tier,
                    record.engine_id,
                    record.schema_version,
                    compressed,
                    record.updated_at,
                ],
            )?;
            Ok(comp_len)
        })
        .await
    }

    /// Load and decompress a `middle_json` snapshot.
    pub async fn get_parse_snapshot(
        &self,
        book_id: String,
        page_idx: u32,
        tier: String,
        engine_id: String,
    ) -> Result<Option<ParseSnapshotRecord>, DbError> {
        let row = self
            .call(move |conn| {
                let res = conn
                    .query_row(
                        "SELECT schema_version, payload_zstd, updated_at
                         FROM parse_snapshots
                         WHERE book_id = ?1 AND page_idx = ?2 AND tier = ?3 AND engine_id = ?4",
                        params![book_id, page_idx, tier, engine_id],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, Vec<u8>>(1)?,
                                r.get::<_, i64>(2)?,
                            ))
                        },
                    )
                    .optional()?;
                Ok(res.map(|(schema_version, compressed, updated_at)| {
                    (book_id, page_idx, tier, engine_id, schema_version, compressed, updated_at)
                }))
            })
            .await?;

        match row {
            Some((book_id, page_idx, tier, engine_id, schema_version, compressed, updated_at)) => {
                let payload_json = decompress_zstd(&compressed)?;
                Ok(Some(ParseSnapshotRecord {
                    book_id,
                    page_idx,
                    tier,
                    engine_id,
                    schema_version,
                    payload_json,
                    updated_at,
                }))
            }
            None => Ok(None),
        }
    }
}

/// Compress bytes using Zstandard (level 3 default) with content checksum enabled.
pub fn compress_zstd(raw: &[u8]) -> Result<Vec<u8>, DbError> {
    use std::io::Write;
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), ZSTD_LEVEL)
        .map_err(|e| DbError::Compression(e.to_string()))?;
    encoder
        .include_checksum(true)
        .map_err(|e| DbError::Compression(e.to_string()))?;
    encoder
        .write_all(raw)
        .map_err(|e| DbError::Compression(e.to_string()))?;
    encoder
        .finish()
        .map_err(|e| DbError::Compression(e.to_string()))
}

/// Decompress Zstandard bytes with a strict [`MAX_SNAPSHOT_BYTES`] output limit.
pub fn decompress_zstd(compressed: &[u8]) -> Result<Vec<u8>, DbError> {
    use std::io::Read;
    let decoder = zstd::stream::read::Decoder::new(compressed)
        .map_err(|e| DbError::Compression(e.to_string()))?;
    let mut limited = decoder.take((MAX_SNAPSHOT_BYTES as u64) + 1);
    let mut out = Vec::new();
    limited
        .read_to_end(&mut out)
        .map_err(|e| DbError::Compression(e.to_string()))?;
    if out.len() > MAX_SNAPSHOT_BYTES {
        return Err(DbError::Compression(format!(
            "解压结果超过上限（{MAX_SNAPSHOT_BYTES} 字节）"
        )));
    }
    Ok(out)
}

/// Fast SIMD JSON deserialization via `sonic-rs` (NEON-accelerated on Apple Silicon).
pub fn from_json_fast<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T, DbError> {
    sonic_rs::from_slice(bytes).map_err(|e| DbError::Json(e.to_string()))
}

/// Fast SIMD JSON serialization via `sonic-rs`.
pub fn to_json_fast<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, DbError> {
    sonic_rs::to_vec(value).map_err(|e| DbError::Json(e.to_string()))
}

pub fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn configure_pragmas(conn: &Connection) -> Result<(), DbError> {
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA mmap_size = {MMAP_SIZE_BYTES};
         PRAGMA cache_size = {CACHE_SIZE_KIB};
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = {BUSY_TIMEOUT_MS};"
    ))?;
    Ok(())
}

fn run_migrations(conn: &mut Connection) -> Result<(), DbError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at INTEGER NOT NULL
        );",
    )?;

    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )?;

    if current < 1 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_V1_SQL)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            params![1_i64, "initial_schema_v1", unix_now_ms()],
        )?;
        tx.commit()?;
    }

    Ok(())
}

const MIGRATION_V1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS books (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    authors_json TEXT NOT NULL DEFAULT '[]',
    file_path TEXT NOT NULL,
    file_sha256 TEXT NOT NULL,
    file_format TEXT NOT NULL DEFAULT 'pdf',
    page_count INTEGER NOT NULL DEFAULT 0,
    last_page_idx INTEGER NOT NULL DEFAULT 0,
    parse_tier TEXT NOT NULL DEFAULT 'standard',
    parse_mode TEXT NOT NULL DEFAULT 'auto',
    engine_id TEXT,
    added_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS parse_snapshots (
    book_id TEXT NOT NULL,
    page_idx INTEGER NOT NULL,
    tier TEXT NOT NULL,
    engine_id TEXT NOT NULL,
    schema_version TEXT NOT NULL,
    payload_zstd BLOB NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (book_id, page_idx, tier, engine_id),
    FOREIGN KEY (book_id) REFERENCES books(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS blocks (
    id TEXT PRIMARY KEY,
    book_id TEXT NOT NULL,
    page_idx INTEGER NOT NULL,
    block_index INTEGER NOT NULL,
    block_type TEXT NOT NULL,
    bbox_json TEXT NOT NULL,
    text TEXT NOT NULL DEFAULT '',
    tokenized_text TEXT NOT NULL DEFAULT '',
    content_html TEXT,
    latex TEXT,
    image_path TEXT,
    level INTEGER,
    rotation_deg REAL NOT NULL DEFAULT 0.0,
    FOREIGN KEY (book_id) REFERENCES books(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_blocks_book_page ON blocks(book_id, page_idx, block_index);

-- FTS5 unicode61 index (fed by jieba-rs tokenized_text in Phase 3)
CREATE VIRTUAL TABLE IF NOT EXISTS blocks_fts USING fts5(
    block_id UNINDEXED,
    book_id UNINDEXED,
    page_idx UNINDEXED,
    content,
    tokenize = 'unicode61'
);

-- FTS5 trigram index for CJK substrings, formulas, and symbol queries
CREATE VIRTUAL TABLE IF NOT EXISTS blocks_trigram USING fts5(
    block_id UNINDEXED,
    book_id UNINDEXED,
    page_idx UNINDEXED,
    content,
    tokenize = 'trigram'
);

-- Vector embeddings with strict semantic space keying (Audit #5)
CREATE TABLE IF NOT EXISTS embeddings (
    block_id TEXT NOT NULL,
    embedding_model_id TEXT NOT NULL,
    dim INTEGER NOT NULL,
    space_version INTEGER NOT NULL,
    f16_blob BLOB NOT NULL,
    bin_blob BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (block_id, embedding_model_id, dim, space_version),
    FOREIGN KEY (block_id) REFERENCES blocks(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_embeddings_space ON embeddings(embedding_model_id, dim, space_version);

CREATE TABLE IF NOT EXISTS conversations (
    id TEXT PRIMARY KEY,
    book_id TEXT,
    title TEXT NOT NULL,
    provider_id TEXT,
    model_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    FOREIGN KEY (book_id) REFERENCES books(id) ON DELETE SET NULL
);

CREATE TABLE IF NOT EXISTS messages (
    id TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    reasoning_content TEXT,
    citations_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    FOREIGN KEY (conversation_id) REFERENCES conversations(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_messages_conv ON messages(conversation_id, created_at);

-- Hash-keyed bilingual translation cache
CREATE TABLE IF NOT EXISTS translations (
    cache_key TEXT PRIMARY KEY,
    book_id TEXT,
    page_idx INTEGER,
    block_id TEXT,
    model_id TEXT NOT NULL,
    source_lang TEXT NOT NULL,
    target_lang TEXT NOT NULL,
    glossary_hash TEXT NOT NULL DEFAULT '',
    source_text TEXT NOT NULL,
    translated_text TEXT NOT NULL,
    shield_fallback INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS excerpts (
    id TEXT PRIMARY KEY,
    book_id TEXT NOT NULL,
    page_idx INTEGER NOT NULL,
    block_id TEXT,
    bbox_json TEXT NOT NULL,
    quote_text TEXT NOT NULL,
    note_text TEXT NOT NULL DEFAULT '',
    color TEXT NOT NULL DEFAULT 'amber',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    FOREIGN KEY (book_id) REFERENCES books(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_excerpts_book ON excerpts(book_id, page_idx);

CREATE TABLE IF NOT EXISTS dictionaries (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    file_path TEXT NOT NULL UNIQUE,
    format_version TEXT NOT NULL,
    entry_count INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    priority INTEGER NOT NULL DEFAULT 0,
    added_at INTEGER NOT NULL
);

-- Encrypted API keys only (single DEK held in Keychain or 0600 dev file)
CREATE TABLE IF NOT EXISTS secrets (
    key_id TEXT PRIMARY KEY,
    nonce BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    book_id TEXT,
    page_idx INTEGER,
    priority INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    error_message TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status, priority DESC, created_at ASC);
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn db_pragmas_and_migrations_configured_properly() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("db_test_{}", uuid::Uuid::new_v4()));
        let db_path = dir.join("folio.db");

        let db = DbHandle::open(&db_path).unwrap();
        let pragmas = db.pragma_status().await.unwrap();
        assert_eq!(pragmas.journal_mode.to_lowercase(), "wal");
        assert_eq!(pragmas.mmap_size, MMAP_SIZE_BYTES);
        assert_eq!(pragmas.cache_size, CACHE_SIZE_KIB);
        assert_eq!(pragmas.foreign_keys, 1);
        assert_eq!(pragmas.busy_timeout, BUSY_TIMEOUT_MS);

        let migrations = db.applied_migrations().await.unwrap();
        assert_eq!(migrations.len(), 1);
        assert_eq!(migrations[0].version, CURRENT_SCHEMA_VERSION);

        // Verify all 14 core tables exist
        let tables: Vec<String> = db
            .call(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
                )?;
                let rows = stmt.query_map([], |r| r.get(0))?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap();

        for expected in [
            "books",
            "parse_snapshots",
            "blocks",
            "blocks_fts",
            "blocks_trigram",
            "embeddings",
            "conversations",
            "messages",
            "translations",
            "excerpts",
            "dictionaries",
            "secrets",
            "settings",
            "tasks",
            "schema_migrations",
        ] {
            assert!(tables.contains(&expected.to_string()), "missing table: {expected}");
        }

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn fts5_unicode61_and_trigram_work() {
        let db = DbHandle::open_in_memory().unwrap();
        db.call(|conn| {
            conn.execute(
                "INSERT INTO blocks_fts (block_id, book_id, page_idx, content) VALUES ('b1', 'bk1', 0, '梯度 下降 算法 优化')",
                [],
            )?;
            conn.execute(
                "INSERT INTO blocks_trigram (block_id, book_id, page_idx, content) VALUES ('b1', 'bk1', 0, '注意力和梯度下降算法优化')",
                [],
            )?;
            let fts_hits: i64 = conn.query_row(
                "SELECT COUNT(*) FROM blocks_fts WHERE blocks_fts MATCH '梯度'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(fts_hits, 1);
            let tri_hits: i64 = conn.query_row(
                "SELECT COUNT(*) FROM blocks_trigram WHERE blocks_trigram MATCH '梯度下降'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(tri_hits, 1);
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn parse_snapshot_zstd_and_sonic_round_trip() {
        let db = DbHandle::open_in_memory().unwrap();
        let now = unix_now_ms();
        db.call(move |conn| {
            conn.execute(
                "INSERT INTO books (id, title, file_path, file_sha256, added_at, updated_at)
                 VALUES ('bk1', 'Test Book', '/tmp/test.pdf', 'abc123', ?1, ?1)",
                params![now],
            )?;
            Ok(())
        })
        .await
        .unwrap();

        let payload = json!({
            "schema": "docvortex.middle",
            "schema_version": "2.0",
            "pages": [{
                "page_idx": 0,
                "blocks": [{ "type": "text", "bbox": [0.1, 0.2, 0.9, 0.4], "content": "反复出现的中文学术段落。".repeat(40) }]
            }]
        });
        let raw_bytes = to_json_fast(&payload).unwrap();
        let comp_len = db
            .put_parse_snapshot(ParseSnapshotRecord {
                book_id: "bk1".into(),
                page_idx: 0,
                tier: "standard".into(),
                engine_id: "mineru_local".into(),
                schema_version: "2.0".into(),
                payload_json: raw_bytes.clone(),
                updated_at: now,
            })
            .await
            .unwrap();
        assert!(comp_len < raw_bytes.len(), "expected zstd compression shrinkage");

        let loaded = db
            .get_parse_snapshot("bk1".into(), 0, "standard".into(), "mineru_local".into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.payload_json, raw_bytes);
        let parsed: serde_json::Value = from_json_fast(&loaded.payload_json).unwrap();
        assert_eq!(parsed["schema"], "docvortex.middle");
    }

    #[tokio::test]
    async fn single_writer_handles_concurrent_writes_without_errors() {
        let db = DbHandle::open_in_memory().unwrap();
        let mut handles = Vec::new();
        for i in 0..32 {
            let h = db.clone();
            handles.push(tokio::spawn(async move {
                h.set_setting(format!("k_{i}"), format!("{{\"v\":{i}}}")).await
            }));
        }
        for handle in handles {
            handle.await.unwrap().unwrap();
        }
        let val = db.get_setting("k_17".into()).await.unwrap();
        assert_eq!(val.as_deref(), Some("{\"v\":17}"));
    }

    #[test]
    fn zstd_enables_checksum_and_rejects_bitflip() {
        let orig = br#"{"hello":"world","secret_field":12345}"#;
        let mut compressed = compress_zstd(orig).unwrap();
        assert_eq!(decompress_zstd(&compressed).unwrap(), orig);

        // Frame header descriptor is byte 4 after 4-byte zstd magic number; bit 2 (0x04) is checksum flag.
        assert_ne!(
            compressed[4] & 0x04,
            0,
            "zstd frame must include content checksum flag"
        );

        // Flip one bit in the payload / checksum tail.
        let last = compressed.len() - 1;
        compressed[last] ^= 0x01;
        assert!(matches!(
            decompress_zstd(&compressed),
            Err(DbError::Compression(_))
        ));
    }

    #[test]
    fn zstd_rejects_oversized_decompressed_frame() {
        use std::io::Write;
        // Compress 65 MiB of zeros (larger than MAX_SNAPSHOT_BYTES) via streaming encoder.
        let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 1).unwrap();
        let chunk = vec![0u8; 1024 * 1024];
        for _ in 0..65 {
            encoder.write_all(&chunk).unwrap();
        }
        let bomb = encoder.finish().unwrap();
        assert!(bomb.len() < 1024 * 1024, "zero-filled test frame should compress tightly");

        assert!(matches!(
            decompress_zstd(&bomb),
            Err(DbError::Compression(_))
        ));
    }

    #[tokio::test]
    async fn db_handle_survives_actor_closure_panic() {
        let db = DbHandle::open_in_memory().unwrap();
        let panic_res: Result<(), DbError> = db
            .call(|_conn| {
                panic!("simulated actor panic");
            })
            .await;
        assert!(
            matches!(panic_res, Err(DbError::ActorPanic(ref msg)) if msg.contains("simulated actor panic")),
            "expected ActorPanic, got {panic_res:?}"
        );

        // Subsequent calls must continue working on the same actor thread.
        db.set_setting("after_panic".into(), "\"ok\"".into())
            .await
            .unwrap();
        assert_eq!(
            db.get_setting("after_panic".into()).await.unwrap().as_deref(),
            Some("\"ok\"")
        );
    }
}
