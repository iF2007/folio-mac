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
    #[serde(default)]
    pub level: Option<u8>,
    #[serde(default)]
    pub rotation_deg: f32,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookRecord {
    pub id: String,
    pub title: String,
    pub authors_json: String,
    pub file_path: String,
    pub file_sha256: String,
    pub file_format: String,
    pub page_count: u32,
    pub last_page_idx: u32,
    pub parse_tier: String,
    pub parse_mode: String,
    pub engine_id: Option<String>,
    pub added_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotMeta {
    pub book_id: String,
    pub page_idx: u32,
    pub tier: String,
    pub engine_id: String,
    pub schema_version: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationRecord {
    pub id: String,
    pub book_id: Option<String>,
    pub title: String,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRecord {
    pub id: String,
    pub conversation_id: String,
    pub role: String,
    pub content: String,
    pub reasoning_content: Option<String>,
    pub citations_json: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationCacheRecord {
    pub cache_key: String,
    pub book_id: Option<String>,
    pub page_idx: Option<u32>,
    pub block_id: Option<String>,
    pub model_id: String,
    pub source_lang: String,
    pub target_lang: String,
    pub glossary_hash: String,
    pub source_text: String,
    pub translated_text: String,
    pub shield_fallback: bool,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcerptRecord {
    pub id: String,
    pub book_id: String,
    pub page_idx: u32,
    pub block_id: Option<String>,
    pub bbox_json: String,
    pub quote_text: String,
    pub note_text: String,
    pub color: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictionaryRecord {
    pub id: String,
    pub name: String,
    pub file_path: String,
    pub format_version: String,
    pub entry_count: u64,
    pub enabled: bool,
    pub priority: i32,
    pub added_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub block_id: String,
    pub book_id: String,
    pub page_idx: u32,
    pub score: f64,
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
            let journal_mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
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
            let affected =
                conn.execute("DELETE FROM secrets WHERE key_id = ?1", params![key_id])?;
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
                    (
                        book_id,
                        page_idx,
                        tier,
                        engine_id,
                        schema_version,
                        compressed,
                        updated_at,
                    )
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

    // ---- Books ----

    pub async fn upsert_book(&self, book: BookRecord) -> Result<(), DbError> {
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO books (id, title, authors_json, file_path, file_sha256, file_format, page_count, last_page_idx, parse_tier, parse_mode, engine_id, added_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(id) DO UPDATE SET
                   title = excluded.title,
                   authors_json = excluded.authors_json,
                   file_path = excluded.file_path,
                   file_sha256 = excluded.file_sha256,
                   file_format = excluded.file_format,
                   page_count = excluded.page_count,
                   last_page_idx = excluded.last_page_idx,
                   parse_tier = excluded.parse_tier,
                   parse_mode = excluded.parse_mode,
                   engine_id = excluded.engine_id,
                   updated_at = excluded.updated_at",
                params![
                    book.id,
                    book.title,
                    book.authors_json,
                    book.file_path,
                    book.file_sha256,
                    book.file_format,
                    book.page_count,
                    book.last_page_idx,
                    book.parse_tier,
                    book.parse_mode,
                    book.engine_id,
                    book.added_at,
                    book.updated_at,
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_books(&self) -> Result<Vec<BookRecord>, DbError> {
        self.call(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, title, authors_json, file_path, file_sha256, file_format, page_count, last_page_idx, parse_tier, parse_mode, engine_id, added_at, updated_at
                 FROM books ORDER BY updated_at DESC",
            )?;
            let rows = stmt.query_map([], map_book_row)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn get_book(&self, book_id: String) -> Result<Option<BookRecord>, DbError> {
        self.call(move |conn| {
            conn.query_row(
                "SELECT id, title, authors_json, file_path, file_sha256, file_format, page_count, last_page_idx, parse_tier, parse_mode, engine_id, added_at, updated_at
                 FROM books WHERE id = ?1",
                params![book_id],
                map_book_row,
            )
            .optional()
            .map_err(DbError::from)
        })
        .await
    }

    pub async fn delete_book(&self, book_id: String) -> Result<bool, DbError> {
        self.call(move |conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM blocks_fts WHERE book_id = ?1",
                params![book_id],
            )?;
            tx.execute(
                "DELETE FROM blocks_trigram WHERE book_id = ?1",
                params![book_id],
            )?;
            tx.execute(
                "DELETE FROM translations WHERE book_id = ?1",
                params![book_id],
            )?;
            tx.execute("DELETE FROM tasks WHERE book_id = ?1", params![book_id])?;
            let affected = tx.execute("DELETE FROM books WHERE id = ?1", params![book_id])?;
            tx.commit()?;
            Ok(affected > 0)
        })
        .await
    }

    pub async fn update_book_progress(
        &self,
        book_id: String,
        last_page_idx: u32,
    ) -> Result<(), DbError> {
        let now = unix_now_ms();
        self.call(move |conn| {
            conn.execute(
                "UPDATE books SET last_page_idx = ?2, updated_at = ?3 WHERE id = ?1",
                params![book_id, last_page_idx, now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn update_book_parse_meta(
        &self,
        book_id: String,
        parse_tier: String,
        parse_mode: String,
        engine_id: Option<String>,
        page_count: Option<u32>,
    ) -> Result<(), DbError> {
        let now = unix_now_ms();
        self.call(move |conn| {
            if let Some(pc) = page_count {
                conn.execute(
                    "UPDATE books SET parse_tier = ?2, parse_mode = ?3, engine_id = ?4, page_count = ?5, updated_at = ?6 WHERE id = ?1",
                    params![book_id, parse_tier, parse_mode, engine_id, pc, now],
                )?;
            } else {
                conn.execute(
                    "UPDATE books SET parse_tier = ?2, parse_mode = ?3, engine_id = ?4, updated_at = ?5 WHERE id = ?1",
                    params![book_id, parse_tier, parse_mode, engine_id, now],
                )?;
            }
            Ok(())
        })
        .await
    }

    // ---- Blocks & Snapshots ----

    pub async fn list_page_snapshots_for_page(
        &self,
        book_id: String,
        page_idx: u32,
    ) -> Result<Vec<SnapshotMeta>, DbError> {
        self.call(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT book_id, page_idx, tier, engine_id, schema_version, updated_at
                 FROM parse_snapshots WHERE book_id = ?1 AND page_idx = ?2
                 ORDER BY updated_at DESC",
            )?;
            let rows = stmt.query_map(params![book_id, page_idx], |r| {
                Ok(SnapshotMeta {
                    book_id: r.get(0)?,
                    page_idx: r.get(1)?,
                    tier: r.get(2)?,
                    engine_id: r.get(3)?,
                    schema_version: r.get(4)?,
                    updated_at: r.get(5)?,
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

    pub async fn replace_page_blocks(
        &self,
        book_id: String,
        page_idx: u32,
        blocks: Vec<ParsedBlockRow>,
    ) -> Result<(), DbError> {
        self.call(move |conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM blocks_fts WHERE book_id = ?1 AND page_idx = ?2",
                params![book_id, page_idx],
            )?;
            tx.execute(
                "DELETE FROM blocks_trigram WHERE book_id = ?1 AND page_idx = ?2",
                params![book_id, page_idx],
            )?;
            tx.execute(
                "DELETE FROM blocks WHERE book_id = ?1 AND page_idx = ?2",
                params![book_id, page_idx],
            )?;
            for b in blocks {
                tx.execute(
                    "INSERT INTO blocks (id, book_id, page_idx, block_index, block_type, bbox_json, text, tokenized_text, content_html, latex, image_path, level, rotation_deg)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        b.id,
                        b.book_id,
                        b.page_idx,
                        b.block_index,
                        b.block_type,
                        b.bbox_json,
                        b.text,
                        b.tokenized_text,
                        b.content_html,
                        b.latex,
                        b.image_path,
                        b.level.map(i64::from),
                        b.rotation_deg,
                    ],
                )?;
                if !b.tokenized_text.trim().is_empty() {
                    tx.execute(
                        "INSERT INTO blocks_fts (block_id, book_id, page_idx, content) VALUES (?1, ?2, ?3, ?4)",
                        params![b.id, b.book_id, b.page_idx, b.tokenized_text],
                    )?;
                }
                if !b.text.trim().is_empty() {
                    tx.execute(
                        "INSERT INTO blocks_trigram (block_id, book_id, page_idx, content) VALUES (?1, ?2, ?3, ?4)",
                        params![b.id, b.book_id, b.page_idx, b.text],
                    )?;
                }
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    /// Page indexes that already have blocks or a parse snapshot.
    pub async fn list_indexed_pages(&self, book_id: String) -> Result<Vec<u32>, DbError> {
        self.call(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT page_idx FROM blocks WHERE book_id = ?1
                 UNION
                 SELECT page_idx FROM parse_snapshots WHERE book_id = ?1
                 ORDER BY 1 ASC",
            )?;
            let rows = stmt.query_map(params![book_id], |r| r.get::<_, u32>(0))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn list_book_blocks(
        &self,
        book_id: String,
        page_idx: Option<u32>,
    ) -> Result<Vec<ParsedBlockRow>, DbError> {
        self.call(move |conn| {
            let mut out = Vec::new();
            if let Some(p) = page_idx {
                let mut stmt = conn.prepare(
                    "SELECT id, book_id, page_idx, block_index, block_type, bbox_json, text, tokenized_text, content_html, latex, image_path, level, rotation_deg
                     FROM blocks WHERE book_id = ?1 AND page_idx = ?2 ORDER BY block_index ASC",
                )?;
                let rows = stmt.query_map(params![book_id, p], map_block_row)?;
                for r in rows {
                    out.push(r?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, book_id, page_idx, block_index, block_type, bbox_json, text, tokenized_text, content_html, latex, image_path, level, rotation_deg
                     FROM blocks WHERE book_id = ?1 ORDER BY page_idx ASC, block_index ASC",
                )?;
                let rows = stmt.query_map(params![book_id], map_block_row)?;
                for r in rows {
                    out.push(r?);
                }
            }
            Ok(out)
        })
        .await
    }

    pub async fn get_blocks_by_ids(
        &self,
        block_ids: Vec<String>,
    ) -> Result<Vec<ParsedBlockRow>, DbError> {
        if block_ids.is_empty() {
            return Ok(Vec::new());
        }
        const CHUNK_SIZE: usize = 500;
        self.call(move |conn| {
            let mut out = Vec::with_capacity(block_ids.len());
            for chunk in block_ids.chunks(CHUNK_SIZE) {
                let placeholders = vec!["?"; chunk.len()].join(",");
                let sql = format!(
                    "SELECT id, book_id, page_idx, block_index, block_type, bbox_json, text, tokenized_text, content_html, latex, image_path, level, rotation_deg
                     FROM blocks WHERE id IN ({placeholders})"
                );
                let mut stmt = conn.prepare(&sql)?;
                let params_refs: Vec<&dyn rusqlite::ToSql> =
                    chunk.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
                let rows = stmt.query_map(params_refs.as_slice(), map_block_row)?;
                for r in rows {
                    out.push(r?);
                }
            }
            Ok(out)
        })
        .await
    }

    // ---- Search (FTS5 + Trigram) & Embeddings ----

    pub async fn search_blocks_fts(
        &self,
        book_id: Option<String>,
        query: String,
        limit: usize,
    ) -> Result<Vec<SearchHit>, DbError> {
        self.search_fts_table("blocks_fts", book_id, query, limit)
            .await
    }

    pub async fn search_blocks_trigram(
        &self,
        book_id: Option<String>,
        query: String,
        limit: usize,
    ) -> Result<Vec<SearchHit>, DbError> {
        self.search_fts_table("blocks_trigram", book_id, query, limit)
            .await
    }

    async fn search_fts_table(
        &self,
        table: &'static str,
        book_id: Option<String>,
        query: String,
        limit: usize,
    ) -> Result<Vec<SearchHit>, DbError> {
        let limit_i = limit.clamp(1, 200) as i64;
        self.call(move |conn| {
            let (sql, params_vec): (String, Vec<Box<dyn rusqlite::ToSql>>) =
                if let Some(bid) = book_id {
                    (
                        format!(
                            "SELECT block_id, book_id, page_idx, bm25({table}) AS rank
                         FROM {table} WHERE {table} MATCH ?1 AND book_id = ?2
                         ORDER BY rank ASC LIMIT ?3"
                        ),
                        vec![Box::new(query), Box::new(bid), Box::new(limit_i)],
                    )
                } else {
                    (
                        format!(
                            "SELECT block_id, book_id, page_idx, bm25({table}) AS rank
                         FROM {table} WHERE {table} MATCH ?1
                         ORDER BY rank ASC LIMIT ?2"
                        ),
                        vec![Box::new(query), Box::new(limit_i)],
                    )
                };
            let mut stmt = conn.prepare(&sql)?;
            let refs: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|b| b.as_ref()).collect();
            let rows = stmt.query_map(refs.as_slice(), |r| {
                Ok(SearchHit {
                    block_id: r.get(0)?,
                    book_id: r.get(1)?,
                    page_idx: r.get(2)?,
                    score: -r.get::<_, f64>(3)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn put_embeddings(&self, records: Vec<EmbeddingRecord>) -> Result<(), DbError> {
        let now = unix_now_ms();
        self.call(move |conn| {
            let tx = conn.transaction()?;
            for r in records {
                tx.execute(
                    "INSERT INTO embeddings (block_id, embedding_model_id, dim, space_version, f16_blob, bin_blob, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(block_id, embedding_model_id, dim, space_version) DO UPDATE SET
                       f16_blob = excluded.f16_blob,
                       bin_blob = excluded.bin_blob,
                       created_at = excluded.created_at",
                    params![
                        r.block_id,
                        r.embedding_model_id,
                        r.dim,
                        r.space_version,
                        r.f16_blob,
                        r.bin_blob,
                        now,
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn list_embeddings_for_book_space(
        &self,
        book_id: Option<String>,
        embedding_model_id: String,
        dim: u32,
        space_version: u32,
    ) -> Result<Vec<(EmbeddingRecord, String, u32)>, DbError> {
        self.call(move |conn| {
            let mut out = Vec::new();
            if let Some(bid) = book_id {
                let mut stmt = conn.prepare(
                    "SELECT e.block_id, e.embedding_model_id, e.dim, e.space_version, e.f16_blob, e.bin_blob, b.book_id, b.page_idx
                     FROM embeddings e JOIN blocks b ON b.id = e.block_id
                     WHERE b.book_id = ?1 AND e.embedding_model_id = ?2 AND e.dim = ?3 AND e.space_version = ?4",
                )?;
                let rows = stmt.query_map(params![bid, embedding_model_id, dim, space_version], map_embedding_join)?;
                for r in rows {
                    out.push(r?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT e.block_id, e.embedding_model_id, e.dim, e.space_version, e.f16_blob, e.bin_blob, b.book_id, b.page_idx
                     FROM embeddings e JOIN blocks b ON b.id = e.block_id
                     WHERE e.embedding_model_id = ?1 AND e.dim = ?2 AND e.space_version = ?3",
                )?;
                let rows = stmt.query_map(params![embedding_model_id, dim, space_version], map_embedding_join)?;
                for r in rows {
                    out.push(r?);
                }
            }
            Ok(out)
        })
        .await
    }

    pub async fn list_embedding_spaces(&self) -> Result<Vec<(String, u32, u32, u64)>, DbError> {
        self.call(|conn| {
            let mut stmt = conn.prepare(
                "SELECT embedding_model_id, dim, space_version, COUNT(*)
                 FROM embeddings GROUP BY embedding_model_id, dim, space_version",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, i64>(3)?.max(0) as u64,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    // ---- Conversations & Messages ----

    pub async fn upsert_conversation(&self, conv: ConversationRecord) -> Result<(), DbError> {
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO conversations (id, book_id, title, provider_id, model_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                   title = excluded.title,
                   provider_id = excluded.provider_id,
                   model_id = excluded.model_id,
                   updated_at = excluded.updated_at",
                params![
                    conv.id,
                    conv.book_id,
                    conv.title,
                    conv.provider_id,
                    conv.model_id,
                    conv.created_at,
                    conv.updated_at,
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_conversations(
        &self,
        book_id: Option<String>,
    ) -> Result<Vec<ConversationRecord>, DbError> {
        self.call(move |conn| {
            let mut out = Vec::new();
            if let Some(bid) = book_id {
                let mut stmt = conn.prepare(
                    "SELECT id, book_id, title, provider_id, model_id, created_at, updated_at
                     FROM conversations WHERE book_id = ?1 ORDER BY updated_at DESC",
                )?;
                let rows = stmt.query_map(params![bid], map_conversation_row)?;
                for r in rows {
                    out.push(r?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, book_id, title, provider_id, model_id, created_at, updated_at
                     FROM conversations ORDER BY updated_at DESC",
                )?;
                let rows = stmt.query_map([], map_conversation_row)?;
                for r in rows {
                    out.push(r?);
                }
            }
            Ok(out)
        })
        .await
    }

    pub async fn get_conversation(
        &self,
        conv_id: String,
    ) -> Result<Option<ConversationRecord>, DbError> {
        self.call(move |conn| {
            conn.query_row(
                "SELECT id, book_id, title, provider_id, model_id, created_at, updated_at
                 FROM conversations WHERE id = ?1",
                params![conv_id],
                map_conversation_row,
            )
            .optional()
            .map_err(DbError::from)
        })
        .await
    }

    pub async fn delete_conversation(&self, conv_id: String) -> Result<bool, DbError> {
        self.call(move |conn| {
            let affected =
                conn.execute("DELETE FROM conversations WHERE id = ?1", params![conv_id])?;
            Ok(affected > 0)
        })
        .await
    }

    pub async fn insert_message(&self, msg: MessageRecord) -> Result<(), DbError> {
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO messages (id, conversation_id, role, content, reasoning_content, citations_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    msg.id,
                    msg.conversation_id,
                    msg.role,
                    msg.content,
                    msg.reasoning_content,
                    msg.citations_json,
                    msg.created_at,
                ],
            )?;
            conn.execute(
                "UPDATE conversations SET updated_at = ?2 WHERE id = ?1",
                params![msg.conversation_id, msg.created_at],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_messages(
        &self,
        conversation_id: String,
    ) -> Result<Vec<MessageRecord>, DbError> {
        self.call(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, conversation_id, role, content, reasoning_content, citations_json, created_at
                 FROM messages WHERE conversation_id = ?1 ORDER BY created_at ASC",
            )?;
            let rows = stmt.query_map(params![conversation_id], |r| {
                Ok(MessageRecord {
                    id: r.get(0)?,
                    conversation_id: r.get(1)?,
                    role: r.get(2)?,
                    content: r.get(3)?,
                    reasoning_content: r.get(4)?,
                    citations_json: r.get(5)?,
                    created_at: r.get(6)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    // ---- Translation Cache ----

    pub async fn get_translation(
        &self,
        cache_key: String,
    ) -> Result<Option<TranslationCacheRecord>, DbError> {
        self.call(move |conn| {
            conn.query_row(
                "SELECT cache_key, book_id, page_idx, block_id, model_id, source_lang, target_lang, glossary_hash, source_text, translated_text, shield_fallback, updated_at
                 FROM translations WHERE cache_key = ?1",
                params![cache_key],
                |r| {
                    Ok(TranslationCacheRecord {
                        cache_key: r.get(0)?,
                        book_id: r.get(1)?,
                        page_idx: r.get(2)?,
                        block_id: r.get(3)?,
                        model_id: r.get(4)?,
                        source_lang: r.get(5)?,
                        target_lang: r.get(6)?,
                        glossary_hash: r.get(7)?,
                        source_text: r.get(8)?,
                        translated_text: r.get(9)?,
                        shield_fallback: r.get::<_, i64>(10)? != 0,
                        updated_at: r.get(11)?,
                    })
                },
            )
            .optional()
            .map_err(DbError::from)
        })
        .await
    }

    pub async fn put_translation(&self, rec: TranslationCacheRecord) -> Result<(), DbError> {
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO translations (cache_key, book_id, page_idx, block_id, model_id, source_lang, target_lang, glossary_hash, source_text, translated_text, shield_fallback, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(cache_key) DO UPDATE SET
                   translated_text = excluded.translated_text,
                   shield_fallback = excluded.shield_fallback,
                   updated_at = excluded.updated_at",
                params![
                    rec.cache_key,
                    rec.book_id,
                    rec.page_idx,
                    rec.block_id,
                    rec.model_id,
                    rec.source_lang,
                    rec.target_lang,
                    rec.glossary_hash,
                    rec.source_text,
                    rec.translated_text,
                    if rec.shield_fallback { 1_i64 } else { 0_i64 },
                    rec.updated_at,
                ],
            )?;
            Ok(())
        })
        .await
    }

    // ---- Excerpts ----

    pub async fn upsert_excerpt(&self, exc: ExcerptRecord) -> Result<(), DbError> {
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO excerpts (id, book_id, page_idx, block_id, bbox_json, quote_text, note_text, color, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(id) DO UPDATE SET
                   quote_text = excluded.quote_text,
                   note_text = excluded.note_text,
                   color = excluded.color,
                   updated_at = excluded.updated_at",
                params![
                    exc.id,
                    exc.book_id,
                    exc.page_idx,
                    exc.block_id,
                    exc.bbox_json,
                    exc.quote_text,
                    exc.note_text,
                    exc.color,
                    exc.created_at,
                    exc.updated_at,
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_excerpts(
        &self,
        book_id: Option<String>,
    ) -> Result<Vec<ExcerptRecord>, DbError> {
        self.call(move |conn| {
            let mut out = Vec::new();
            if let Some(bid) = book_id {
                let mut stmt = conn.prepare(
                    "SELECT id, book_id, page_idx, block_id, bbox_json, quote_text, note_text, color, created_at, updated_at
                     FROM excerpts WHERE book_id = ?1 ORDER BY page_idx ASC, created_at DESC",
                )?;
                let rows = stmt.query_map(params![bid], map_excerpt_row)?;
                for r in rows {
                    out.push(r?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, book_id, page_idx, block_id, bbox_json, quote_text, note_text, color, created_at, updated_at
                     FROM excerpts ORDER BY updated_at DESC",
                )?;
                let rows = stmt.query_map([], map_excerpt_row)?;
                for r in rows {
                    out.push(r?);
                }
            }
            Ok(out)
        })
        .await
    }

    pub async fn delete_excerpt(&self, excerpt_id: String) -> Result<bool, DbError> {
        self.call(move |conn| {
            let affected =
                conn.execute("DELETE FROM excerpts WHERE id = ?1", params![excerpt_id])?;
            Ok(affected > 0)
        })
        .await
    }

    // ---- Dictionaries ----

    pub async fn upsert_dictionary(&self, dict: DictionaryRecord) -> Result<(), DbError> {
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO dictionaries (id, name, file_path, format_version, entry_count, enabled, priority, added_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(file_path) DO UPDATE SET
                   name = excluded.name,
                   format_version = excluded.format_version,
                   entry_count = excluded.entry_count,
                   enabled = excluded.enabled,
                   priority = excluded.priority",
                params![
                    dict.id,
                    dict.name,
                    dict.file_path,
                    dict.format_version,
                    dict.entry_count as i64,
                    if dict.enabled { 1_i64 } else { 0_i64 },
                    dict.priority,
                    dict.added_at,
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_dictionaries(&self) -> Result<Vec<DictionaryRecord>, DbError> {
        self.call(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, name, file_path, format_version, entry_count, enabled, priority, added_at
                 FROM dictionaries ORDER BY priority DESC, added_at ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(DictionaryRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    file_path: r.get(2)?,
                    format_version: r.get(3)?,
                    entry_count: r.get::<_, i64>(4)?.max(0) as u64,
                    enabled: r.get::<_, i64>(5)? != 0,
                    priority: r.get(6)?,
                    added_at: r.get(7)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn delete_dictionary(&self, dict_id: String) -> Result<bool, DbError> {
        self.call(move |conn| {
            let affected =
                conn.execute("DELETE FROM dictionaries WHERE id = ?1", params![dict_id])?;
            Ok(affected > 0)
        })
        .await
    }
}

fn map_book_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<BookRecord> {
    Ok(BookRecord {
        id: r.get(0)?,
        title: r.get(1)?,
        authors_json: r.get(2)?,
        file_path: r.get(3)?,
        file_sha256: r.get(4)?,
        file_format: r.get(5)?,
        page_count: r.get(6)?,
        last_page_idx: r.get(7)?,
        parse_tier: r.get(8)?,
        parse_mode: r.get(9)?,
        engine_id: r.get(10)?,
        added_at: r.get(11)?,
        updated_at: r.get(12)?,
    })
}

fn map_block_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ParsedBlockRow> {
    let level_opt: Option<i64> = r.get(11)?;
    Ok(ParsedBlockRow {
        id: r.get(0)?,
        book_id: r.get(1)?,
        page_idx: r.get(2)?,
        block_index: r.get(3)?,
        block_type: r.get(4)?,
        bbox_json: r.get(5)?,
        text: r.get(6)?,
        tokenized_text: r.get(7)?,
        content_html: r.get(8)?,
        latex: r.get(9)?,
        image_path: r.get(10)?,
        level: level_opt.and_then(|v| u8::try_from(v).ok()),
        rotation_deg: r.get::<_, Option<f64>>(12)?.unwrap_or(0.0) as f32,
    })
}

fn map_embedding_join(r: &rusqlite::Row<'_>) -> rusqlite::Result<(EmbeddingRecord, String, u32)> {
    Ok((
        EmbeddingRecord {
            block_id: r.get(0)?,
            embedding_model_id: r.get(1)?,
            dim: r.get(2)?,
            space_version: r.get(3)?,
            f16_blob: r.get(4)?,
            bin_blob: r.get(5)?,
        },
        r.get(6)?,
        r.get(7)?,
    ))
}

fn map_conversation_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ConversationRecord> {
    Ok(ConversationRecord {
        id: r.get(0)?,
        book_id: r.get(1)?,
        title: r.get(2)?,
        provider_id: r.get(3)?,
        model_id: r.get(4)?,
        created_at: r.get(5)?,
        updated_at: r.get(6)?,
    })
}

fn map_excerpt_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ExcerptRecord> {
    Ok(ExcerptRecord {
        id: r.get(0)?,
        book_id: r.get(1)?,
        page_idx: r.get(2)?,
        block_id: r.get(3)?,
        bbox_json: r.get(4)?,
        quote_text: r.get(5)?,
        note_text: r.get(6)?,
        color: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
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

    ensure_block_column(conn, "level", "INTEGER")?;
    ensure_block_column(conn, "rotation_deg", "REAL NOT NULL DEFAULT 0.0")?;

    Ok(())
}

fn ensure_block_column(conn: &Connection, col: &str, sql_type: &str) -> Result<(), DbError> {
    let mut stmt = conn.prepare("PRAGMA table_info(blocks)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !cols.iter().any(|c| c == col) {
        conn.execute(
            &format!("ALTER TABLE blocks ADD COLUMN {col} {sql_type}"),
            [],
        )?;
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
    parse_tier TEXT NOT NULL DEFAULT 'high',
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
            assert!(
                tables.contains(&expected.to_string()),
                "missing table: {expected}"
            );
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
                tier: "high".into(),
                engine_id: "mineru_local".into(),
                schema_version: "2.0".into(),
                payload_json: raw_bytes.clone(),
                updated_at: now,
            })
            .await
            .unwrap();
        assert!(
            comp_len < raw_bytes.len(),
            "expected zstd compression shrinkage"
        );

        let loaded = db
            .get_parse_snapshot("bk1".into(), 0, "high".into(), "mineru_local".into())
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
                h.set_setting(format!("k_{i}"), format!("{{\"v\":{i}}}"))
                    .await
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
        assert!(
            bomb.len() < 1024 * 1024,
            "zero-filled test frame should compress tightly"
        );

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
            db.get_setting("after_panic".into())
                .await
                .unwrap()
                .as_deref(),
            Some("\"ok\"")
        );
    }

    #[tokio::test]
    async fn db_blocks_preserve_level_rotation_chunk_in_clause_and_delete_book_cleans_all() {
        let db = DbHandle::open_in_memory().unwrap();
        db.upsert_book(BookRecord {
            id: "bk_meta".into(),
            title: "Meta".into(),
            authors_json: "[]".into(),
            file_path: "/tmp/meta.pdf".into(),
            file_sha256: "d".repeat(64),
            file_format: "pdf".into(),
            page_count: 1,
            last_page_idx: 0,
            parse_tier: "high".into(),
            parse_mode: "auto".into(),
            engine_id: Some("mineru_local".into()),
            added_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();

        let mut blocks = Vec::with_capacity(550);
        for i in 0..550_u32 {
            blocks.push(ParsedBlockRow {
                id: format!("bk_meta-p0-b{i}"),
                book_id: "bk_meta".into(),
                page_idx: 0,
                block_index: i,
                block_type: if i == 0 {
                    "paragraph_title".into()
                } else {
                    "text".into()
                },
                bbox_json: "{\"x0\":0.1,\"y0\":0.1,\"x1\":0.9,\"y1\":0.2}".into(),
                text: format!("block {i}"),
                tokenized_text: format!("block {i}"),
                content_html: None,
                latex: None,
                image_path: None,
                level: (i == 0).then_some(2),
                rotation_deg: if i == 0 { 90.0 } else { 0.0 },
            });
        }
        let ids: Vec<String> = blocks.iter().map(|b| b.id.clone()).collect();
        db.replace_page_blocks("bk_meta".into(), 0, blocks)
            .await
            .unwrap();

        let fetched = db.get_blocks_by_ids(ids).await.unwrap();
        assert_eq!(fetched.len(), 550);
        let first = fetched.iter().find(|b| b.block_index == 0).unwrap();
        assert_eq!(first.level, Some(2));
        assert!((first.rotation_deg - 90.0).abs() < 1e-4);

        db.put_translation(TranslationCacheRecord {
            cache_key: "ck1".into(),
            book_id: Some("bk_meta".into()),
            page_idx: Some(0),
            block_id: Some("bk_meta-p0-b0".into()),
            model_id: "m".into(),
            source_lang: "en".into(),
            target_lang: "zh".into(),
            glossary_hash: "".into(),
            source_text: "s".into(),
            translated_text: "t".into(),
            shield_fallback: false,
            updated_at: 1,
        })
        .await
        .unwrap();
        db.call(|conn| {
            conn.execute(
                "INSERT INTO tasks (id, kind, book_id, status, created_at, updated_at) VALUES ('t1', 'parse', 'bk_meta', 'queued', 1, 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();

        assert!(db.delete_book("bk_meta".into()).await.unwrap());
        let (tr_cnt, task_cnt): (i64, i64) = db
            .call(|conn| {
                let tr = conn.query_row(
                    "SELECT COUNT(*) FROM translations WHERE book_id = 'bk_meta'",
                    [],
                    |r| r.get(0),
                )?;
                let tk = conn.query_row(
                    "SELECT COUNT(*) FROM tasks WHERE book_id = 'bk_meta'",
                    [],
                    |r| r.get(0),
                )?;
                Ok((tr, tk))
            })
            .await
            .unwrap();
        assert_eq!((tr_cnt, task_cnt), (0, 0));
    }
}
