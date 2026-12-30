use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

pub const CURRENT_SCHEMA_VERSION: i64 = 4;
pub const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024; // 64 MiB decompression cap
const MMAP_SIZE_BYTES: i64 = 268_435_456; // 256 MB
const CACHE_SIZE_KIB: i64 = -65_536; // 64 MB (negative = KiB)
const READ_CACHE_SIZE_KIB: i64 = -32_768; // 32 MB read-only WAL pool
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_text: Option<String>,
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

enum DbCommand {
    Run(DbTask),
    Close(oneshot::Sender<()>),
}

/// Single-writer Tokio actor + dedicated read-only WAL connection wrapping SQLite 3.
#[derive(Clone)]
pub struct DbHandle {
    tx: mpsc::Sender<DbCommand>,
    read_conn: Option<Arc<Mutex<Option<Connection>>>>,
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
        let handle = Self::from_connection(conn, None)?;
        let ro = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        ro.execute_batch(&format!(
            "PRAGMA query_only = ON;
             PRAGMA mmap_size = {MMAP_SIZE_BYTES};
             PRAGMA cache_size = {READ_CACHE_SIZE_KIB};
             PRAGMA temp_store = MEMORY;
             PRAGMA busy_timeout = {BUSY_TIMEOUT_MS};"
        ))?;
        Ok(Self {
            tx: handle.tx,
            read_conn: Some(Arc::new(Mutex::new(Some(ro)))),
        })
    }

    pub fn open_in_memory() -> Result<Self, DbError> {
        Self::from_connection(Connection::open_in_memory()?, None)
    }

    fn from_connection(
        mut conn: Connection,
        read_conn: Option<Arc<Mutex<Option<Connection>>>>,
    ) -> Result<Self, DbError> {
        configure_pragmas(&conn)?;
        run_migrations(&mut conn)?;
        let (tx, mut rx) = mpsc::channel::<DbCommand>(256);
        std::thread::Builder::new()
            .name("folio-db-writer".into())
            .spawn(move || {
                while let Some(cmd) = rx.blocking_recv() {
                    match cmd {
                        DbCommand::Run(task) => task(&mut conn),
                        DbCommand::Close(ack) => {
                            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
                            drop(conn);
                            let _ = ack.send(());
                            break;
                        }
                    }
                }
            })?;
        Ok(Self { tx, read_conn })
    }

    /// Checkpoint WAL, drop both SQLite connections, and stop the writer thread.
    pub async fn close(&self) {
        if let Some(rc) = &self.read_conn {
            *rc.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        let (ack_tx, ack_rx) = oneshot::channel();
        if self.tx.send(DbCommand::Close(ack_tx)).await.is_ok() {
            let _ = ack_rx.await;
        }
    }

    /// Run a read-only closure on the dedicated WAL read connection.
    pub(crate) async fn call_read<F, T>(&self, f: F) -> Result<T, DbError>
    where
        F: FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
        T: Send + 'static,
    {
        let Some(rc) = self.read_conn.clone() else {
            return self.call(move |conn| f(conn)).await;
        };
        tokio::task::spawn_blocking(move || {
            let guard = rc.lock().unwrap_or_else(|e| e.into_inner());
            f(guard.as_ref().ok_or(DbError::ChannelClosed)?)
        })
        .await
        .map_err(|e| DbError::ActorPanic(e.to_string()))?
    }

    /// Keep related queries on one WAL snapshot while the writer can still commit.
    pub(crate) async fn call_read_snapshot<F, T>(&self, f: F) -> Result<T, DbError>
    where
        F: FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
        T: Send + 'static,
    {
        self.call_read(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let result = f(&tx)?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }

    /// Execute a closure on the dedicated SQLite actor thread (panic-isolated).
    pub async fn call<F, T>(&self, f: F) -> Result<T, DbError>
    where
        F: FnOnce(&mut Connection) -> Result<T, DbError> + Send + 'static,
        T: Send + 'static,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        let task: DbTask = Box::new(move |conn| {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(conn)))
                .unwrap_or_else(|payload| {
                    let msg = payload
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_string())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "未知 panic".into());
                    Err(DbError::ActorPanic(msg))
                });
            let _ = reply_tx.send(res);
        });
        self.tx
            .send(DbCommand::Run(task))
            .await
            .map_err(|_| DbError::ChannelClosed)?;
        reply_rx.await.map_err(|_| DbError::ChannelClosed)?
    }
}

macro_rules! map_row {
    ($r:expr, $T:ident { $($idx:expr => $field:ident),* $(,)? }) => {
        Ok($T { $($field: $r.get($idx)?,)* })
    };
}

macro_rules! del_fn {
    ($name:ident, $sql:literal) => {
        pub async fn $name(&self, id: String) -> Result<bool, DbError> {
            self.call(move |conn| Ok(conn.prepare_cached($sql)?.execute([id])? > 0))
                .await
        }
    };
}

macro_rules! exec_fn {
    ($name:ident($arg:ident: $ty:ty), $sql:literal, |$p:ident| $params:expr) => {
        pub async fn $name(&self, $arg: $ty) -> Result<(), DbError> {
            let $p = $arg;
            self.exec_cached($sql, $params).await
        }
    };
}

impl DbHandle {
    async fn exec_cached<P: rusqlite::Params + Send + 'static>(
        &self,
        sql: &'static str,
        p: P,
    ) -> Result<(), DbError> {
        self.call(move |conn| {
            conn.prepare_cached(sql)?.execute(p)?;
            Ok(())
        })
        .await
    }
    async fn query_opt<
        T: Send + 'static,
        P: rusqlite::Params + Send + 'static,
        F: FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T> + Send + 'static,
    >(
        &self,
        sql: &'static str,
        p: P,
        map: F,
    ) -> Result<Option<T>, DbError> {
        self.call_read(move |conn| {
            conn.prepare_cached(sql)?
                .query_row(p, map)
                .optional()
                .map_err(DbError::from)
        })
        .await
    }
    async fn query_by_param<
        T: Send + 'static,
        P: rusqlite::Params + Send + 'static,
        F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T> + Send + 'static,
    >(
        &self,
        sql: &'static str,
        p: P,
        map: F,
    ) -> Result<Vec<T>, DbError> {
        self.call_read(move |conn| {
            conn.prepare_cached(sql)?
                .query_map(p, map)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(DbError::from)
        })
        .await
    }
    pub async fn pragma_status(&self) -> Result<DbPragmaStatus, DbError> {
        self.call(|conn| {
            Ok(DbPragmaStatus {
                journal_mode: conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?,
                mmap_size: conn.query_row("PRAGMA mmap_size", [], |r| r.get(0))?,
                cache_size: conn.query_row("PRAGMA cache_size", [], |r| r.get(0))?,
                foreign_keys: conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?,
                busy_timeout: conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?,
            })
        })
        .await
    }
    pub async fn applied_migrations(&self) -> Result<Vec<SchemaMigration>, DbError> {
        self.query_by_param(
            "SELECT version, name, applied_at FROM schema_migrations ORDER BY version ASC",
            [],
            |r| map_row!(r, SchemaMigration { 0 => version, 1 => name, 2 => applied_at }),
        )
        .await
    }
    pub async fn set_setting(&self, key: String, value_json: String) -> Result<(), DbError> {
        self.exec_cached("INSERT INTO settings (key, value_json, updated_at) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at", (key, value_json, unix_now_ms())).await
    }
    pub async fn get_setting(&self, key: String) -> Result<Option<String>, DbError> {
        self.query_opt(
            "SELECT value_json FROM settings WHERE key = ?1",
            [key],
            |r| r.get(0),
        )
        .await
    }
    pub async fn put_secret(
        &self,
        key_id: String,
        nonce: Vec<u8>,
        ciphertext: Vec<u8>,
    ) -> Result<(), DbError> {
        self.exec_cached("INSERT INTO secrets (key_id, nonce, ciphertext, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(key_id) DO UPDATE SET nonce = excluded.nonce, ciphertext = excluded.ciphertext, updated_at = excluded.updated_at", (key_id, nonce, ciphertext, unix_now_ms())).await
    }
    pub async fn get_secret(&self, key_id: String) -> Result<Option<(Vec<u8>, Vec<u8>)>, DbError> {
        self.query_opt(
            "SELECT nonce, ciphertext FROM secrets WHERE key_id = ?1",
            [key_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .await
    }
    del_fn!(delete_secret, "DELETE FROM secrets WHERE key_id = ?1");
    pub async fn list_secret_ids(&self) -> Result<Vec<String>, DbError> {
        self.query_by_param("SELECT key_id FROM secrets ORDER BY key_id ASC", [], |r| {
            r.get(0)
        })
        .await
    }
    /// Store a `zstd`-compressed `middle_json` snapshot.
    pub async fn put_parse_snapshot(&self, r: ParseSnapshotRecord) -> Result<usize, DbError> {
        let compressed = compress_zstd(&r.payload_json)?;
        let len = compressed.len();
        self.exec_cached(
            "INSERT INTO parse_snapshots (book_id, page_idx, tier, engine_id, schema_version, payload_zstd, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(book_id, page_idx, tier, engine_id) DO UPDATE SET schema_version = excluded.schema_version, payload_zstd = excluded.payload_zstd, updated_at = excluded.updated_at",
            (r.book_id, r.page_idx, r.tier, r.engine_id, r.schema_version, compressed, r.updated_at),
        ).await?;
        Ok(len)
    }
    /// Load and decompress a `middle_json` snapshot (`"mistral"` falls back to `"mistral_ocr"`).
    pub async fn get_parse_snapshot(
        &self,
        book_id: String,
        page_idx: u32,
        tier: String,
        engine_id: String,
    ) -> Result<Option<ParseSnapshotRecord>, DbError> {
        let found = self.call_read(move |conn| {
            let mut stmt = conn.prepare_cached("SELECT schema_version, payload_zstd, updated_at FROM parse_snapshots WHERE book_id = ?1 AND page_idx = ?2 AND tier = ?3 AND engine_id = ?4")?;
            let alts = if engine_id == "mistral" { vec!["mistral", "mistral_ocr"] } else { vec![engine_id.as_str()] };
            for eng in alts {
                if let Some((schema_version, payload_json, updated_at)) = stmt.query_row(params![book_id, page_idx, tier, eng], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()? {
                    return Ok(Some(ParseSnapshotRecord { book_id, page_idx, tier, engine_id: eng.into(), schema_version, payload_json, updated_at }));
                }
            }
            Ok(None)
        }).await?;
        found
            .map(|mut rec| {
                rec.payload_json = decompress_zstd(&rec.payload_json)?;
                Ok(rec)
            })
            .transpose()
    }
    exec_fn!(upsert_book(b: BookRecord), "INSERT INTO books (id, title, authors_json, file_path, file_sha256, file_format, page_count, last_page_idx, parse_tier, parse_mode, engine_id, added_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) ON CONFLICT(id) DO UPDATE SET title = excluded.title, authors_json = excluded.authors_json, file_path = excluded.file_path, file_sha256 = excluded.file_sha256, file_format = excluded.file_format, page_count = excluded.page_count, last_page_idx = excluded.last_page_idx, parse_tier = excluded.parse_tier, parse_mode = excluded.parse_mode, engine_id = excluded.engine_id, updated_at = excluded.updated_at", |b| (b.id, b.title, b.authors_json, b.file_path, b.file_sha256, b.file_format, b.page_count, b.last_page_idx, b.parse_tier, b.parse_mode, b.engine_id, b.added_at, b.updated_at));
    pub async fn list_books(&self) -> Result<Vec<BookRecord>, DbError> {
        self.query_by_param("SELECT id, title, authors_json, file_path, file_sha256, file_format, page_count, last_page_idx, parse_tier, parse_mode, engine_id, added_at, updated_at FROM books ORDER BY updated_at DESC", [], parse_book_rows).await
    }
    pub async fn get_book(&self, book_id: String) -> Result<Option<BookRecord>, DbError> {
        self.query_opt("SELECT id, title, authors_json, file_path, file_sha256, file_format, page_count, last_page_idx, parse_tier, parse_mode, engine_id, added_at, updated_at FROM books WHERE id = ?1", [book_id], parse_book_rows).await
    }
    pub async fn delete_book(&self, book_id: String) -> Result<bool, DbError> {
        self.call(move |conn| {
            let tx = conn.transaction()?;
            for sql in [
                "DELETE FROM blocks_fts WHERE rowid IN (SELECT rowid FROM blocks WHERE book_id = ?1)",
                "DELETE FROM blocks_trigram WHERE rowid IN (SELECT rowid FROM blocks WHERE book_id = ?1)",
                "DELETE FROM translations WHERE book_id = ?1",
                "DELETE FROM tasks WHERE book_id = ?1",
            ] { tx.execute(sql, [&book_id])?; }
            let affected = tx.execute("DELETE FROM books WHERE id = ?1", [&book_id])?;
            tx.commit()?;
            Ok(affected > 0)
        }).await
    }
    pub async fn update_book_progress(
        &self,
        book_id: String,
        last_page_idx: u32,
    ) -> Result<(), DbError> {
        self.exec_cached(
            "UPDATE books SET last_page_idx = ?2, updated_at = ?3 WHERE id = ?1",
            (book_id, last_page_idx, unix_now_ms()),
        )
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
        match page_count {
            Some(pc) => self.exec_cached("UPDATE books SET parse_tier = ?2, parse_mode = ?3, engine_id = ?4, page_count = ?5, updated_at = ?6 WHERE id = ?1", (book_id, parse_tier, parse_mode, engine_id, pc, now)).await,
            None => self.exec_cached("UPDATE books SET parse_tier = ?2, parse_mode = ?3, engine_id = ?4, updated_at = ?5 WHERE id = ?1", (book_id, parse_tier, parse_mode, engine_id, now)).await,
        }
    }
    pub async fn list_page_snapshots_for_page(
        &self,
        book_id: String,
        page_idx: u32,
    ) -> Result<Vec<SnapshotMeta>, DbError> {
        self.query_by_param("SELECT book_id, page_idx, tier, engine_id, schema_version, updated_at FROM parse_snapshots WHERE book_id = ?1 AND page_idx = ?2 ORDER BY updated_at DESC", (book_id, page_idx), |r| map_row!(r, SnapshotMeta { 0 => book_id, 1 => page_idx, 2 => tier, 3 => engine_id, 4 => schema_version, 5 => updated_at })).await
    }
    pub async fn replace_page_blocks(
        &self,
        book_id: String,
        page_idx: u32,
        blocks: Vec<ParsedBlockRow>,
    ) -> Result<(), DbError> {
        self.replace_book_blocks_batch(book_id, vec![(page_idx, blocks)])
            .await
    }
    pub async fn replace_book_blocks_batch(
        &self,
        book_id: String,
        pages: Vec<(u32, Vec<ParsedBlockRow>)>,
    ) -> Result<(), DbError> {
        if pages.is_empty() {
            return Ok(());
        }
        self.call(move |conn| {
            let tx = conn.transaction()?;
            replace_book_blocks_tx(&tx, &book_id, &pages)?;
            tx.commit()?;
            Ok(())
        })
        .await
    }
    pub async fn list_indexed_pages(&self, book_id: String) -> Result<Vec<u32>, DbError> {
        self.query_by_param("SELECT page_idx FROM blocks WHERE book_id = ?1 UNION SELECT page_idx FROM parse_snapshots WHERE book_id = ?1 ORDER BY 1 ASC", [book_id], |r| r.get(0)).await
    }
    async fn query_blocks(
        &self,
        book_id: String,
        page_idx: Option<u32>,
        slim: bool,
    ) -> Result<Vec<ParsedBlockRow>, DbError> {
        macro_rules! sel { ($tok:expr, $wh:expr, $p:expr) => { self.query_by_param(concat!("SELECT id, book_id, page_idx, block_index, block_type, bbox_json, text, ", $tok, ", content_html, latex, image_path, level, rotation_deg FROM blocks WHERE book_id = ?1 ", $wh), $p, map_block_row).await }; }
        match (slim, page_idx) {
            (false, Some(p)) => sel!(
                "tokenized_text",
                "AND page_idx = ?2 ORDER BY block_index ASC",
                (book_id, p)
            ),
            (false, None) => sel!(
                "tokenized_text",
                "ORDER BY page_idx ASC, block_index ASC",
                [book_id]
            ),
            (true, Some(p)) => sel!(
                "'' AS tokenized_text",
                "AND page_idx = ?2 ORDER BY block_index ASC",
                (book_id, p)
            ),
            (true, None) => sel!(
                "'' AS tokenized_text",
                "ORDER BY page_idx ASC, block_index ASC",
                [book_id]
            ),
        }
    }
    pub async fn list_book_blocks(
        &self,
        book_id: String,
        page_idx: Option<u32>,
    ) -> Result<Vec<ParsedBlockRow>, DbError> {
        self.query_blocks(book_id, page_idx, false).await
    }
    /// UI-focused block query omitting `tokenized_text` to avoid copying duplicate FTS blobs over IPC.
    pub async fn list_book_blocks_slim(
        &self,
        book_id: String,
        page_idx: Option<u32>,
    ) -> Result<Vec<ParsedBlockRow>, DbError> {
        self.query_blocks(book_id, page_idx, true).await
    }
    pub async fn get_blocks_by_ids(
        &self,
        block_ids: Vec<String>,
    ) -> Result<Vec<ParsedBlockRow>, DbError> {
        if block_ids.is_empty() {
            return Ok(Vec::new());
        }
        self.call_read(move |conn| get_blocks_by_ids_conn(conn, &block_ids))
            .await
    }
    pub async fn search_blocks_fts(
        &self,
        book_id: Option<String>,
        query: String,
        limit: usize,
    ) -> Result<Vec<SearchHit>, DbError> {
        self.call_read(move |conn| query_fts_conn(conn, true, book_id.as_deref(), &query, limit))
            .await
    }
    pub async fn search_blocks_trigram(
        &self,
        book_id: Option<String>,
        query: String,
        limit: usize,
    ) -> Result<Vec<SearchHit>, DbError> {
        self.call_read(move |conn| query_fts_conn(conn, false, book_id.as_deref(), &query, limit))
            .await
    }
    pub async fn put_embeddings(&self, records: Vec<EmbeddingRecord>) -> Result<(), DbError> {
        let now = unix_now_ms();
        self.call(move |conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare_cached("INSERT INTO embeddings (block_id, embedding_model_id, dim, space_version, f16_blob, bin_blob, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(block_id, embedding_model_id, dim, space_version) DO UPDATE SET f16_blob = excluded.f16_blob, bin_blob = excluded.bin_blob, created_at = excluded.created_at")?;
                for r in records { stmt.execute(params![r.block_id, r.embedding_model_id, r.dim, r.space_version, r.f16_blob, r.bin_blob, now])?; }
            }
            tx.commit()?;
            Ok(())
        }).await
    }
    pub async fn list_embedding_spaces(&self) -> Result<Vec<(String, u32, u32, u64)>, DbError> {
        self.query_by_param("SELECT embedding_model_id, dim, space_version, COUNT(*) FROM embeddings GROUP BY embedding_model_id, dim, space_version", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)?.max(0) as u64))).await
    }
    exec_fn!(upsert_conversation(c: ConversationRecord), "INSERT INTO conversations (id, book_id, title, provider_id, model_id, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(id) DO UPDATE SET title = excluded.title, provider_id = excluded.provider_id, model_id = excluded.model_id, updated_at = excluded.updated_at", |c| (c.id, c.book_id, c.title, c.provider_id, c.model_id, c.created_at, c.updated_at));
    pub async fn list_conversations(
        &self,
        book_id: Option<String>,
    ) -> Result<Vec<ConversationRecord>, DbError> {
        match book_id {
            Some(bid) => self.query_by_param("SELECT id, book_id, title, provider_id, model_id, created_at, updated_at FROM conversations WHERE book_id = ?1 ORDER BY updated_at DESC", [bid], map_conversation_row).await,
            None => self.query_by_param("SELECT id, book_id, title, provider_id, model_id, created_at, updated_at FROM conversations ORDER BY updated_at DESC", [], map_conversation_row).await,
        }
    }
    pub async fn get_conversation(
        &self,
        conv_id: String,
    ) -> Result<Option<ConversationRecord>, DbError> {
        self.query_opt("SELECT id, book_id, title, provider_id, model_id, created_at, updated_at FROM conversations WHERE id = ?1", [conv_id], map_conversation_row).await
    }
    del_fn!(
        delete_conversation,
        "DELETE FROM conversations WHERE id = ?1"
    );
    pub async fn insert_message(&self, m: MessageRecord) -> Result<(), DbError> {
        self.call(move |conn| {
            conn.prepare_cached("INSERT INTO messages (id, conversation_id, role, content, selected_text, reasoning_content, citations_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")?
                .execute((&m.id, &m.conversation_id, &m.role, &m.content, &m.selected_text, &m.reasoning_content, &m.citations_json, m.created_at))?;
            conn.prepare_cached("UPDATE conversations SET updated_at = ?2 WHERE id = ?1")?.execute((&m.conversation_id, m.created_at))?;
            Ok(())
        }).await
    }
    pub async fn list_messages(
        &self,
        conversation_id: String,
    ) -> Result<Vec<MessageRecord>, DbError> {
        self.query_by_param("SELECT id, conversation_id, role, content, selected_text, reasoning_content, citations_json, created_at FROM messages WHERE conversation_id = ?1 ORDER BY created_at ASC", [conversation_id], |r| map_row!(r, MessageRecord { 0 => id, 1 => conversation_id, 2 => role, 3 => content, 4 => selected_text, 5 => reasoning_content, 6 => citations_json, 7 => created_at })).await
    }
    pub async fn get_translation(
        &self,
        cache_key: String,
    ) -> Result<Option<TranslationCacheRecord>, DbError> {
        self.query_opt("SELECT cache_key, book_id, page_idx, block_id, model_id, source_lang, target_lang, glossary_hash, source_text, translated_text, shield_fallback, updated_at FROM translations WHERE cache_key = ?1", [cache_key], |r| Ok(TranslationCacheRecord { cache_key: r.get(0)?, book_id: r.get(1)?, page_idx: r.get(2)?, block_id: r.get(3)?, model_id: r.get(4)?, source_lang: r.get(5)?, target_lang: r.get(6)?, glossary_hash: r.get(7)?, source_text: r.get(8)?, translated_text: r.get(9)?, shield_fallback: r.get::<_, i64>(10)? != 0, updated_at: r.get(11)? })).await
    }
    exec_fn!(put_translation(r: TranslationCacheRecord), "INSERT INTO translations (cache_key, book_id, page_idx, block_id, model_id, source_lang, target_lang, glossary_hash, source_text, translated_text, shield_fallback, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) ON CONFLICT(cache_key) DO UPDATE SET source_lang = excluded.source_lang, target_lang = excluded.target_lang, translated_text = excluded.translated_text, shield_fallback = excluded.shield_fallback, updated_at = excluded.updated_at", |r| (r.cache_key, r.book_id, r.page_idx, r.block_id, r.model_id, r.source_lang, r.target_lang, r.glossary_hash, r.source_text, r.translated_text, i64::from(r.shield_fallback), r.updated_at));
    exec_fn!(upsert_excerpt(e: ExcerptRecord), "INSERT INTO excerpts (id, book_id, page_idx, block_id, bbox_json, quote_text, note_text, color, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) ON CONFLICT(id) DO UPDATE SET quote_text = excluded.quote_text, note_text = excluded.note_text, color = excluded.color, updated_at = excluded.updated_at", |e| (e.id, e.book_id, e.page_idx, e.block_id, e.bbox_json, e.quote_text, e.note_text, e.color, e.created_at, e.updated_at));
    pub async fn list_excerpts(
        &self,
        book_id: Option<String>,
    ) -> Result<Vec<ExcerptRecord>, DbError> {
        match book_id {
            Some(bid) => self.query_by_param("SELECT id, book_id, page_idx, block_id, bbox_json, quote_text, note_text, color, created_at, updated_at FROM excerpts WHERE book_id = ?1 ORDER BY page_idx ASC, created_at DESC", [bid], map_excerpt_row).await,
            None => self.query_by_param("SELECT id, book_id, page_idx, block_id, bbox_json, quote_text, note_text, color, created_at, updated_at FROM excerpts ORDER BY updated_at DESC", [], map_excerpt_row).await,
        }
    }
    del_fn!(delete_excerpt, "DELETE FROM excerpts WHERE id = ?1");
    pub async fn upsert_dictionary(
        &self,
        d: DictionaryRecord,
    ) -> Result<DictionaryRecord, DbError> {
        self.call(move |conn| {
            conn.prepare_cached(
                "INSERT INTO dictionaries (id, name, file_path, format_version, entry_count, enabled, priority, added_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT(file_path) DO UPDATE SET
                 name = excluded.name, format_version = excluded.format_version, entry_count = excluded.entry_count,
                 enabled = excluded.enabled, priority = excluded.priority
                 RETURNING id, name, file_path, format_version, entry_count, enabled, priority, added_at",
            )?.query_row(
                params![d.id, d.name, d.file_path, d.format_version, d.entry_count as i64, d.enabled, d.priority, d.added_at],
                map_dictionary_row,
            ).map_err(DbError::from)
        }).await
    }
    pub async fn list_dictionaries(&self) -> Result<Vec<DictionaryRecord>, DbError> {
        self.query_by_param("SELECT id, name, file_path, format_version, entry_count, enabled, priority, added_at FROM dictionaries ORDER BY priority DESC, added_at ASC", [], map_dictionary_row).await
    }
    del_fn!(delete_dictionary, "DELETE FROM dictionaries WHERE id = ?1");
}

fn map_dictionary_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DictionaryRecord> {
    Ok(DictionaryRecord {
        id: r.get(0)?,
        name: r.get(1)?,
        file_path: r.get(2)?,
        format_version: r.get(3)?,
        entry_count: r.get::<_, i64>(4)?.max(0) as u64,
        enabled: r.get(5)?,
        priority: r.get(6)?,
        added_at: r.get(7)?,
    })
}

/// Shared transactional helper replacing `blocks`, `blocks_fts`, and `blocks_trigram`
/// keeping FTS5 `rowid` aligned with `blocks.rowid` for O(log N) deletes and joins.
pub(crate) fn replace_book_blocks_tx(
    tx: &rusqlite::Transaction<'_>,
    book_id: &str,
    pages: &[(u32, Vec<ParsedBlockRow>)],
) -> Result<(), DbError> {
    let mut del_fts = tx.prepare_cached(
        "DELETE FROM blocks_fts WHERE rowid IN (SELECT rowid FROM blocks WHERE book_id = ?1 AND page_idx = ?2)",
    )?;
    let mut del_tri = tx.prepare_cached(
        "DELETE FROM blocks_trigram WHERE rowid IN (SELECT rowid FROM blocks WHERE book_id = ?1 AND page_idx = ?2)",
    )?;
    let mut del_blk =
        tx.prepare_cached("DELETE FROM blocks WHERE book_id = ?1 AND page_idx = ?2")?;
    let mut ins_blk = tx.prepare_cached(
        "INSERT INTO blocks (id, book_id, page_idx, block_index, block_type, bbox_json, text, tokenized_text, content_html, latex, image_path, level, rotation_deg)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )?;
    let mut ins_fts = tx.prepare_cached(
        "INSERT INTO blocks_fts (rowid, block_id, book_id, page_idx, content) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut ins_tri = tx.prepare_cached(
        "INSERT INTO blocks_trigram (rowid, block_id, book_id, page_idx, content) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;

    for (page_idx, blocks) in pages {
        del_fts.execute(params![book_id, page_idx])?;
        del_tri.execute(params![book_id, page_idx])?;
        del_blk.execute(params![book_id, page_idx])?;

        for b in blocks {
            ins_blk.execute(params![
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
            ])?;
            let rowid = tx.last_insert_rowid();
            if !b.tokenized_text.trim().is_empty() {
                ins_fts.execute(params![
                    rowid,
                    b.id,
                    b.book_id,
                    b.page_idx,
                    b.tokenized_text
                ])?;
            }
            if !b.text.trim().is_empty() {
                ins_tri.execute(params![rowid, b.id, b.book_id, b.page_idx, b.text])?;
            }
        }
    }
    Ok(())
}

fn parse_book_rows(r: &rusqlite::Row<'_>) -> rusqlite::Result<BookRecord> {
    map_row!(r, BookRecord { 0 => id, 1 => title, 2 => authors_json, 3 => file_path, 4 => file_sha256, 5 => file_format, 6 => page_count, 7 => last_page_idx, 8 => parse_tier, 9 => parse_mode, 10 => engine_id, 11 => added_at, 12 => updated_at })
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

pub(crate) fn query_in_chunks<T>(
    conn: &Connection,
    prefix: &str,
    ids: &[&str],
    fixed_params: &[&dyn rusqlite::ToSql],
    mut map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, DbError> {
    let mut out = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(500) {
        let mut sql = String::with_capacity(prefix.len() + chunk.len() * 2 + 1);
        sql.push_str(prefix);
        for i in 0..chunk.len() {
            if i > 0 {
                sql.push(',');
            }
            sql.push('?');
        }
        sql.push(')');
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut vals: Vec<&dyn rusqlite::ToSql> =
            Vec::with_capacity(fixed_params.len() + chunk.len());
        vals.extend_from_slice(fixed_params);
        vals.extend(chunk.iter().map(|s| s as &dyn rusqlite::ToSql));
        for r in stmt.query_map(vals.as_slice(), &mut map)? {
            out.push(r?);
        }
    }
    Ok(out)
}

pub(crate) fn query_fts_conn(
    conn: &Connection,
    is_fts: bool,
    book_id: Option<&str>,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, DbError> {
    let limit_i = limit.clamp(1, 200) as i64;
    let sql = match (is_fts, book_id.is_some()) {
        (true, true) => "SELECT f.block_id, f.book_id, f.page_idx, bm25(blocks_fts) AS rank FROM blocks_fts f JOIN blocks b ON b.rowid = f.rowid WHERE blocks_fts MATCH ?1 AND b.book_id = ?2 ORDER BY rank ASC LIMIT ?3",
        (true, false) => "SELECT block_id, book_id, page_idx, bm25(blocks_fts) AS rank FROM blocks_fts WHERE blocks_fts MATCH ?1 ORDER BY rank ASC LIMIT ?2",
        (false, true) => "SELECT f.block_id, f.book_id, f.page_idx, bm25(blocks_trigram) AS rank FROM blocks_trigram f JOIN blocks b ON b.rowid = f.rowid WHERE blocks_trigram MATCH ?1 AND b.book_id = ?2 ORDER BY rank ASC LIMIT ?3",
        (false, false) => "SELECT block_id, book_id, page_idx, bm25(blocks_trigram) AS rank FROM blocks_trigram WHERE blocks_trigram MATCH ?1 ORDER BY rank ASC LIMIT ?2",
    };
    let map_hit = |r: &rusqlite::Row<'_>| {
        Ok(SearchHit {
            block_id: r.get(0)?,
            book_id: r.get(1)?,
            page_idx: r.get(2)?,
            score: -r.get::<_, f64>(3)?,
        })
    };
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = match book_id {
        Some(bid) => stmt.query_map(params![query, bid, limit_i], map_hit)?,
        None => stmt.query_map(params![query, limit_i], map_hit)?,
    };
    rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
}

fn get_blocks_by_ids_conn(
    conn: &Connection,
    block_ids: &[String],
) -> Result<Vec<ParsedBlockRow>, DbError> {
    let refs: Vec<&str> = block_ids.iter().map(String::as_str).collect();
    query_in_chunks(
        conn,
        "SELECT id, book_id, page_idx, block_index, block_type, bbox_json, text, tokenized_text, content_html, latex, image_path, level, rotation_deg FROM blocks WHERE id IN (",
        &refs,
        &[],
        map_block_row,
    )
}

pub(crate) type EmbeddingBinRow = (String, Vec<u8>, String, u32);

/// Stage-1 compact binary-only embedding scan (`bin_blob` is 16x smaller than `f16_blob`).
pub(crate) fn list_embedding_bins_conn(
    conn: &Connection,
    book_id: Option<&str>,
    embedding_model_id: &str,
    dim: u32,
    space_version: u32,
) -> Result<Vec<EmbeddingBinRow>, DbError> {
    let map_bin = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?));
    let sql = if book_id.is_some() {
        "SELECT e.block_id, e.bin_blob, b.book_id, b.page_idx FROM embeddings e JOIN blocks b ON b.id = e.block_id WHERE b.book_id = ?1 AND e.embedding_model_id = ?2 AND e.dim = ?3 AND e.space_version = ?4"
    } else {
        "SELECT e.block_id, e.bin_blob, b.book_id, b.page_idx FROM embeddings e JOIN blocks b ON b.id = e.block_id WHERE e.embedding_model_id = ?1 AND e.dim = ?2 AND e.space_version = ?3"
    };
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = match book_id {
        Some(bid) => stmt.query_map(
            params![bid, embedding_model_id, dim, space_version],
            map_bin,
        )?,
        None => stmt.query_map(params![embedding_model_id, dim, space_version], map_bin)?,
    };
    rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
}

/// Stage-2 on-demand `f16_blob` fetch for only the coarse top-K candidates.
pub(crate) fn get_embedding_f16_by_ids_conn(
    conn: &Connection,
    block_ids: &[&str],
    embedding_model_id: &str,
    dim: u32,
    space_version: u32,
) -> Result<std::collections::HashMap<String, Vec<u8>>, DbError> {
    Ok(query_in_chunks(
        conn,
        "SELECT block_id, f16_blob FROM embeddings WHERE embedding_model_id = ? AND dim = ? AND space_version = ? AND block_id IN (",
        block_ids,
        &[&embedding_model_id, &dim, &space_version],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)),
    )?
    .into_iter()
    .collect())
}

fn map_conversation_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ConversationRecord> {
    map_row!(r, ConversationRecord { 0 => id, 1 => book_id, 2 => title, 3 => provider_id, 4 => model_id, 5 => created_at, 6 => updated_at })
}

fn map_excerpt_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ExcerptRecord> {
    map_row!(r, ExcerptRecord { 0 => id, 1 => book_id, 2 => page_idx, 3 => block_id, 4 => bbox_json, 5 => quote_text, 6 => note_text, 7 => color, 8 => created_at, 9 => updated_at })
}

fn zstd_err(e: impl std::fmt::Display) -> DbError {
    DbError::Compression(e.to_string())
}

/// Compress bytes using Zstandard (level 3 default) with content checksum enabled.
pub fn compress_zstd(raw: &[u8]) -> Result<Vec<u8>, DbError> {
    use std::io::Write;
    let mut enc = zstd::stream::write::Encoder::new(Vec::new(), ZSTD_LEVEL).map_err(zstd_err)?;
    enc.include_checksum(true).map_err(zstd_err)?;
    enc.write_all(raw).map_err(zstd_err)?;
    enc.finish().map_err(zstd_err)
}

/// Decompress Zstandard bytes with a strict [`MAX_SNAPSHOT_BYTES`] output limit.
pub fn decompress_zstd(compressed: &[u8]) -> Result<Vec<u8>, DbError> {
    use std::io::Read;
    let dec = zstd::stream::read::Decoder::new(compressed).map_err(zstd_err)?;
    let mut out = Vec::new();
    dec.take((MAX_SNAPSHOT_BYTES as u64) + 1)
        .read_to_end(&mut out)
        .map_err(zstd_err)?;
    if out.len() > MAX_SNAPSHOT_BYTES {
        return Err(zstd_err(format!(
            "解压结果超过上限（{MAX_SNAPSHOT_BYTES} 字节）"
        )));
    }
    Ok(out)
}

pub fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn configure_pragmas(conn: &Connection) -> Result<(), DbError> {
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA temp_store = MEMORY;
         PRAGMA mmap_size = {MMAP_SIZE_BYTES};
         PRAGMA cache_size = {CACHE_SIZE_KIB};
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = {BUSY_TIMEOUT_MS};"
    ))?;
    Ok(())
}

fn apply_migration(
    conn: &mut Connection,
    current: i64,
    version: i64,
    name: &str,
    sql: &str,
) -> Result<(), DbError> {
    if current >= version {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute_batch(sql)?;
    tx.execute(
        "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
        params![version, name, unix_now_ms()],
    )?;
    tx.commit()?;
    Ok(())
}

fn run_migrations(conn: &mut Connection) -> Result<(), DbError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    )?;
    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )?;
    apply_migration(conn, current, 1, "initial_schema_v1", MIGRATION_V1_SQL)?;
    let tier_case = |col: &str| {
        format!("CASE LOWER(TRIM({col})) WHEN 'flash' THEN 'flash' WHEN 'basic' THEN 'basic' WHEN 'medium' THEN 'basic' WHEN 'standard' THEN 'standard' WHEN 'high' THEN 'standard' WHEN 'advanced' THEN 'advanced' WHEN 'xhigh' THEN 'advanced' ELSE {col} END")
    };
    let valid = "('flash', 'basic', 'medium', 'standard', 'high', 'advanced', 'xhigh')";
    let (book_case, snap_case) = (tier_case("parse_tier"), tier_case("tier"));
    let v2_sql = format!(
        "UPDATE books SET parse_tier = {book_case} WHERE LOWER(TRIM(parse_tier)) IN {valid};
         DELETE FROM parse_snapshots WHERE rowid IN (SELECT rowid FROM (SELECT rowid, ROW_NUMBER() OVER (PARTITION BY book_id, page_idx, engine_id, {snap_case} ORDER BY updated_at DESC, CASE WHEN tier = {snap_case} THEN 1 ELSE 0 END DESC, rowid DESC) AS rn FROM parse_snapshots) WHERE rn > 1);
         UPDATE parse_snapshots SET tier = {snap_case} WHERE LOWER(TRIM(tier)) IN {valid};"
    );
    apply_migration(conn, current, 2, "normalize_parse_tiers_v2", &v2_sql)?;
    apply_migration(
        conn,
        current,
        3,
        "add_book_lookup_indexes_v3",
        "CREATE INDEX IF NOT EXISTS idx_conversations_book_updated ON conversations(book_id, updated_at DESC);
         CREATE INDEX IF NOT EXISTS idx_translations_book ON translations(book_id);
         CREATE INDEX IF NOT EXISTS idx_tasks_book ON tasks(book_id);",
    )?;
    apply_migration(
        conn,
        current,
        4,
        "align_fts_rowids_and_covering_indexes_v4",
        "DELETE FROM blocks_fts;
         DELETE FROM blocks_trigram;
         INSERT INTO blocks_fts (rowid, block_id, book_id, page_idx, content) SELECT rowid, id, book_id, page_idx, tokenized_text FROM blocks WHERE TRIM(tokenized_text) != '';
         INSERT INTO blocks_trigram (rowid, block_id, book_id, page_idx, content) SELECT rowid, id, book_id, page_idx, text FROM blocks WHERE TRIM(text) != '';
         CREATE INDEX IF NOT EXISTS idx_embeddings_space_block ON embeddings(embedding_model_id, dim, space_version, block_id);",
    )?;
    ensure_table_column(conn, "blocks", "level", "INTEGER")?;
    ensure_table_column(conn, "blocks", "rotation_deg", "REAL NOT NULL DEFAULT 0.0")?;
    ensure_table_column(conn, "messages", "selected_text", "TEXT")
}

fn ensure_table_column(
    conn: &Connection,
    table: &str,
    col: &str,
    sql_type: &str,
) -> Result<(), DbError> {
    let exists = conn
        .prepare(&format!("PRAGMA table_info({table})"))?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .any(|c| c == col);
    if !exists {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {col} {sql_type}"),
            [],
        )?;
    }
    Ok(())
}

const MIGRATION_V1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS books (id TEXT PRIMARY KEY, title TEXT NOT NULL, authors_json TEXT NOT NULL DEFAULT '[]', file_path TEXT NOT NULL, file_sha256 TEXT NOT NULL, file_format TEXT NOT NULL DEFAULT 'pdf', page_count INTEGER NOT NULL DEFAULT 0, last_page_idx INTEGER NOT NULL DEFAULT 0, parse_tier TEXT NOT NULL DEFAULT 'standard', parse_mode TEXT NOT NULL DEFAULT 'auto', engine_id TEXT, added_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS parse_snapshots (book_id TEXT NOT NULL, page_idx INTEGER NOT NULL, tier TEXT NOT NULL, engine_id TEXT NOT NULL, schema_version TEXT NOT NULL, payload_zstd BLOB NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY (book_id, page_idx, tier, engine_id), FOREIGN KEY (book_id) REFERENCES books(id) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS blocks (id TEXT PRIMARY KEY, book_id TEXT NOT NULL, page_idx INTEGER NOT NULL, block_index INTEGER NOT NULL, block_type TEXT NOT NULL, bbox_json TEXT NOT NULL, text TEXT NOT NULL DEFAULT '', tokenized_text TEXT NOT NULL DEFAULT '', content_html TEXT, latex TEXT, image_path TEXT, level INTEGER, rotation_deg REAL NOT NULL DEFAULT 0.0, FOREIGN KEY (book_id) REFERENCES books(id) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS idx_blocks_book_page ON blocks(book_id, page_idx, block_index);
CREATE VIRTUAL TABLE IF NOT EXISTS blocks_fts USING fts5(block_id UNINDEXED, book_id UNINDEXED, page_idx UNINDEXED, content, tokenize = 'unicode61');
CREATE VIRTUAL TABLE IF NOT EXISTS blocks_trigram USING fts5(block_id UNINDEXED, book_id UNINDEXED, page_idx UNINDEXED, content, tokenize = 'trigram');
CREATE TABLE IF NOT EXISTS embeddings (block_id TEXT NOT NULL, embedding_model_id TEXT NOT NULL, dim INTEGER NOT NULL, space_version INTEGER NOT NULL, f16_blob BLOB NOT NULL, bin_blob BLOB NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY (block_id, embedding_model_id, dim, space_version), FOREIGN KEY (block_id) REFERENCES blocks(id) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS idx_embeddings_space ON embeddings(embedding_model_id, dim, space_version);
CREATE TABLE IF NOT EXISTS conversations (id TEXT PRIMARY KEY, book_id TEXT, title TEXT NOT NULL, provider_id TEXT, model_id TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, FOREIGN KEY (book_id) REFERENCES books(id) ON DELETE SET NULL);
CREATE TABLE IF NOT EXISTS messages (id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL, role TEXT NOT NULL, content TEXT NOT NULL, selected_text TEXT, reasoning_content TEXT, citations_json TEXT NOT NULL DEFAULT '[]', created_at INTEGER NOT NULL, FOREIGN KEY (conversation_id) REFERENCES conversations(id) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS idx_messages_conv ON messages(conversation_id, created_at);
CREATE TABLE IF NOT EXISTS translations (cache_key TEXT PRIMARY KEY, book_id TEXT, page_idx INTEGER, block_id TEXT, model_id TEXT NOT NULL, source_lang TEXT NOT NULL, target_lang TEXT NOT NULL, glossary_hash TEXT NOT NULL DEFAULT '', source_text TEXT NOT NULL, translated_text TEXT NOT NULL, shield_fallback INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS excerpts (id TEXT PRIMARY KEY, book_id TEXT NOT NULL, page_idx INTEGER NOT NULL, block_id TEXT, bbox_json TEXT NOT NULL, quote_text TEXT NOT NULL, note_text TEXT NOT NULL DEFAULT '', color TEXT NOT NULL DEFAULT 'amber', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, FOREIGN KEY (book_id) REFERENCES books(id) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS idx_excerpts_book ON excerpts(book_id, page_idx);
CREATE TABLE IF NOT EXISTS dictionaries (id TEXT PRIMARY KEY, name TEXT NOT NULL, file_path TEXT NOT NULL UNIQUE, format_version TEXT NOT NULL, entry_count INTEGER NOT NULL DEFAULT 0, enabled INTEGER NOT NULL DEFAULT 1, priority INTEGER NOT NULL DEFAULT 0, added_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS secrets (key_id TEXT PRIMARY KEY, nonce BLOB NOT NULL, ciphertext BLOB NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value_json TEXT NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS tasks (id TEXT PRIMARY KEY, kind TEXT NOT NULL, book_id TEXT, page_idx INTEGER, priority INTEGER NOT NULL DEFAULT 0, status TEXT NOT NULL, payload_json TEXT NOT NULL DEFAULT '{}', error_message TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status, priority DESC, created_at ASC);
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn dictionary_upsert_returns_persisted_identity_and_updated_fields() {
        let db = DbHandle::open_in_memory().unwrap();
        let original = DictionaryRecord {
            id: "original".into(),
            name: "Original".into(),
            file_path: "dictionary.mdx".into(),
            format_version: "2.0".into(),
            entry_count: 32,
            enabled: true,
            priority: 0,
            added_at: 100,
        };
        assert_eq!(
            db.upsert_dictionary(original.clone()).await.unwrap(),
            original
        );
        let updated = db
            .upsert_dictionary(DictionaryRecord {
                id: "replacement".into(),
                name: "Renamed".into(),
                priority: 10,
                added_at: 200,
                ..original
            })
            .await
            .unwrap();
        assert_eq!((updated.id.as_str(), updated.added_at), ("original", 100));
        assert_eq!((updated.name.as_str(), updated.priority), ("Renamed", 10));
        assert_eq!(db.list_dictionaries().await.unwrap(), vec![updated.clone()]);
        assert!(db.delete_dictionary(updated.id).await.unwrap());
        assert!(db.list_dictionaries().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn read_snapshot_pins_values_across_writer_commit() {
        let path = std::env::temp_dir().join(format!("folio_read_{}.db", uuid::Uuid::new_v4()));
        let db = DbHandle::open(&path).unwrap();
        let (seen, first_read) = oneshot::channel();
        let (committed, updated) = std::sync::mpsc::channel();
        db.set_setting("sample".into(), "1".into()).await.unwrap();
        let reader = tokio::spawn({
            let db = db.clone();
            async move {
                db.call_read_snapshot(move |conn| {
                    let read = || {
                        conn.query_row(
                            "SELECT value_json FROM settings WHERE key = 'sample'",
                            [],
                            |r| r.get::<_, String>(0),
                        )
                    };
                    let before = read()?;
                    seen.send(()).unwrap();
                    updated
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                    Ok((before, read()?))
                })
                .await
                .unwrap()
            }
        });
        first_read.await.unwrap();
        db.set_setting("sample".into(), "2".into()).await.unwrap();
        committed.send(()).unwrap();
        let pair = reader.await.unwrap();
        assert_eq!((pair.0.as_str(), pair.1.as_str()), ("1", "1"));
        assert_eq!(
            db.get_setting("sample".into()).await.unwrap().as_deref(),
            Some("2")
        );
        db.close().await;
        std::fs::remove_file(path).unwrap();
    }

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
        assert_eq!(migrations.len(), 4);
        assert_eq!(migrations.last().unwrap().version, CURRENT_SCHEMA_VERSION);

        let (temp_store, indexes): (i64, Vec<String>) = db
            .call(|conn| {
                let ts: i64 = conn.query_row("PRAGMA temp_store", [], |r| r.get(0))?;
                let mut stmt = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_%' ORDER BY name",
                )?;
                let rows = stmt.query_map([], |r| r.get(0))?;
                let idxs = rows.collect::<Result<Vec<String>, _>>()?;
                Ok((ts, idxs))
            })
            .await
            .unwrap();
        assert_eq!(temp_store, 2, "PRAGMA temp_store must be MEMORY (2)");
        for expected_idx in [
            "idx_conversations_book_updated",
            "idx_translations_book",
            "idx_tasks_book",
        ] {
            assert!(
                indexes.contains(&expected_idx.to_string()),
                "missing v3 index: {expected_idx}"
            );
        }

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
        let raw_bytes = serde_json::to_vec(&payload).unwrap();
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
        assert!(
            comp_len < raw_bytes.len(),
            "expected zstd compression shrinkage"
        );

        let loaded = db
            .get_parse_snapshot("bk1".into(), 0, "standard".into(), "mineru_local".into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.payload_json, raw_bytes);
        let parsed: serde_json::Value = serde_json::from_slice(&loaded.payload_json).unwrap();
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
            parse_tier: "standard".into(),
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

    #[tokio::test]
    async fn migration_v2_normalizes_legacy_tiers_and_resolves_snapshot_conflicts_by_updated_at() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("db_mig_v2_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("legacy.db");

        // Build a v1 database containing legacy tier strings and PK conflicts.
        {
            let conn = Connection::open(&db_path).unwrap();
            configure_pragmas(&conn).unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
            )
            .unwrap();
            conn.execute_batch(MIGRATION_V1_SQL).unwrap();
            conn.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (1, 'initial_schema_v1', 1)",
                [],
            )
            .unwrap();
            for (id, tier) in [("b1", "medium"), ("b2", "high"), ("b3", "xhigh")] {
                conn.execute(
                    "INSERT INTO books (id, title, file_path, file_sha256, parse_tier, added_at, updated_at)
                     VALUES (?1, ?1, '/tmp/a.pdf', 'abc', ?2, 1, 1)",
                    params![id, tier],
                )
                .unwrap();
            }
            let z_old_win = compress_zstd(br#"{"winner":"old_high_newer"}"#).unwrap();
            let z_new_lose = compress_zstd(br#"{"winner":"existing_standard_older"}"#).unwrap();
            let z_old_lose = compress_zstd(br#"{"winner":"old_medium_older"}"#).unwrap();
            let z_new_win = compress_zstd(br#"{"winner":"existing_basic_newer"}"#).unwrap();
            let z_mistral = compress_zstd(br#"{"winner":"legacy_mistral_ocr"}"#).unwrap();

            // Conflict 1: legacy `high` (updated_at=200) beats existing `standard` (updated_at=100)
            conn.execute(
                "INSERT INTO parse_snapshots (book_id, page_idx, tier, engine_id, schema_version, payload_zstd, updated_at)
                 VALUES ('b2', 0, 'high', 'mineru_local', '2.0', ?1, 200)",
                params![z_old_win],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO parse_snapshots (book_id, page_idx, tier, engine_id, schema_version, payload_zstd, updated_at)
                 VALUES ('b2', 0, 'standard', 'mineru_local', '2.0', ?1, 100)",
                params![z_new_lose],
            )
            .unwrap();

            // Conflict 2: existing `basic` (updated_at=300) beats legacy `medium` (updated_at=150)
            conn.execute(
                "INSERT INTO parse_snapshots (book_id, page_idx, tier, engine_id, schema_version, payload_zstd, updated_at)
                 VALUES ('b1', 0, 'medium', 'mineru_local', '2.0', ?1, 150)",
                params![z_old_lose],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO parse_snapshots (book_id, page_idx, tier, engine_id, schema_version, payload_zstd, updated_at)
                 VALUES ('b1', 0, 'basic', 'mineru_local', '2.0', ?1, 300)",
                params![z_new_win],
            )
            .unwrap();

            // Legacy `xhigh` + legacy `mistral_ocr` engine_id
            conn.execute(
                "INSERT INTO parse_snapshots (book_id, page_idx, tier, engine_id, schema_version, payload_zstd, updated_at)
                 VALUES ('b3', 0, 'xhigh', 'mistral_ocr', 'mistral-ocr-4-1', ?1, 50)",
                params![z_mistral],
            )
            .unwrap();
        }

        // Opening via DbHandle triggers v2 migration.
        let db = DbHandle::open(&db_path).unwrap();
        assert_eq!(
            db.get_book("b1".into()).await.unwrap().unwrap().parse_tier,
            "basic"
        );
        assert_eq!(
            db.get_book("b2".into()).await.unwrap().unwrap().parse_tier,
            "standard"
        );
        assert_eq!(
            db.get_book("b3".into()).await.unwrap().unwrap().parse_tier,
            "advanced"
        );

        let s_b2 = db
            .get_parse_snapshot("b2".into(), 0, "standard".into(), "mineru_local".into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(s_b2.updated_at, 200);
        assert_eq!(s_b2.payload_json, br#"{"winner":"old_high_newer"}"#);

        let s_b1 = db
            .get_parse_snapshot("b1".into(), 0, "basic".into(), "mineru_local".into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(s_b1.updated_at, 300);
        assert_eq!(s_b1.payload_json, br#"{"winner":"existing_basic_newer"}"#);

        // Querying engine_id="mistral" transparently reads legacy "mistral_ocr" snapshot.
        let s_b3 = db
            .get_parse_snapshot("b3".into(), 0, "advanced".into(), "mistral".into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(s_b3.payload_json, br#"{"winner":"legacy_mistral_ocr"}"#);

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn db_handle_close_releases_file_for_replacement_and_rejects_further_calls() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("db_close_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("folio.db");
        let replacement_path = dir.join("replacement.db");

        // Build a clean replacement database file.
        {
            let rep = DbHandle::open(&replacement_path).unwrap();
            rep.set_setting("origin".into(), "\"restored\"".into())
                .await
                .unwrap();
            rep.close().await;
        }

        let db = DbHandle::open(&db_path).unwrap();
        let cloned = db.clone();
        db.set_setting("origin".into(), "\"old\"".into())
            .await
            .unwrap();

        // Deterministically close even while `cloned` is still alive.
        db.close().await;
        // Second close must be idempotent and return immediately.
        cloned.close().await;

        assert!(matches!(
            db.get_setting("origin".into()).await,
            Err(DbError::ChannelClosed)
        ));
        assert!(matches!(
            cloned.get_setting("origin".into()).await,
            Err(DbError::ChannelClosed)
        ));

        // Safely replace the DB file (and remove any sidecars) without WAL corruption.
        for suffix in ["-wal", "-shm"] {
            let sidecar = dir.join(format!("folio.db{suffix}"));
            if sidecar.exists() {
                let _ = std::fs::remove_file(&sidecar);
            }
        }
        std::fs::rename(&replacement_path, &db_path).unwrap();

        let reopened = DbHandle::open(&db_path).unwrap();
        assert_eq!(
            reopened
                .get_setting("origin".into())
                .await
                .unwrap()
                .as_deref(),
            Some("\"restored\"")
        );
        reopened.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn migration_v2_handles_case_whitespace_variants_and_multi_variant_pk_collisions() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test_tmp")
            .join(format!("db_mig_v2_case_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("legacy_case.db");

        {
            let conn = Connection::open(&db_path).unwrap();
            configure_pragmas(&conn).unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
            )
            .unwrap();
            conn.execute_batch(MIGRATION_V1_SQL).unwrap();
            conn.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (1, 'initial_schema_v1', 1)",
                [],
            )
            .unwrap();

            for (id, tier) in [
                ("b_high", "High"),
                ("b_upper", "HIGH"),
                ("b_med", "Medium"),
                ("b_xhigh", "XHigh"),
                ("b_ws", " high "),
                ("b_flash", " FLASH "),
            ] {
                conn.execute(
                    "INSERT INTO books (id, title, file_path, file_sha256, parse_tier, added_at, updated_at)
                     VALUES (?1, ?1, '/tmp/a.pdf', 'abc', ?2, 1, 1)",
                    params![id, tier],
                )
                .unwrap();
            }

            // Multi-variant PK collision on same (book_id, page_idx, engine_id):
            // Case A: `'High'` (updated_at=500) beats `'high'` (300), `' high '` (400), and `'standard'` (200).
            for (tier, ts, tag) in [
                ("standard", 200_i64, "standard_200"),
                ("high", 300_i64, "high_300"),
                (" high ", 400_i64, "high_ws_400"),
                ("High", 500_i64, "High_500"),
            ] {
                let payload = compress_zstd(format!(r#"{{"tag":"{tag}"}}"#).as_bytes()).unwrap();
                conn.execute(
                    "INSERT INTO parse_snapshots (book_id, page_idx, tier, engine_id, schema_version, payload_zstd, updated_at)
                     VALUES ('b_high', 0, ?1, 'mineru_local', '2.0', ?2, ?3)",
                    params![tier, payload, ts],
                )
                .unwrap();
            }

            // Case B: tie on `updated_at=600` -> canonical lowercase `'standard'` wins over `'HIGH'` and `'High'`.
            for (tier, tag) in [
                ("High", "High_tie"),
                ("standard", "canonical_tie"),
                ("HIGH", "HIGH_tie"),
            ] {
                let payload = compress_zstd(format!(r#"{{"tag":"{tag}"}}"#).as_bytes()).unwrap();
                conn.execute(
                    "INSERT INTO parse_snapshots (book_id, page_idx, tier, engine_id, schema_version, payload_zstd, updated_at)
                     VALUES ('b_upper', 0, ?1, 'mineru_local', '2.0', ?2, 600)",
                    params![tier, payload],
                )
                .unwrap();
            }
        }

        let db = DbHandle::open(&db_path).unwrap();
        assert_eq!(
            db.get_book("b_high".into())
                .await
                .unwrap()
                .unwrap()
                .parse_tier,
            "standard"
        );
        assert_eq!(
            db.get_book("b_upper".into())
                .await
                .unwrap()
                .unwrap()
                .parse_tier,
            "standard"
        );
        assert_eq!(
            db.get_book("b_med".into())
                .await
                .unwrap()
                .unwrap()
                .parse_tier,
            "basic"
        );
        assert_eq!(
            db.get_book("b_xhigh".into())
                .await
                .unwrap()
                .unwrap()
                .parse_tier,
            "advanced"
        );
        assert_eq!(
            db.get_book("b_ws".into())
                .await
                .unwrap()
                .unwrap()
                .parse_tier,
            "standard"
        );
        assert_eq!(
            db.get_book("b_flash".into())
                .await
                .unwrap()
                .unwrap()
                .parse_tier,
            "flash"
        );

        let s_a = db
            .get_parse_snapshot("b_high".into(), 0, "standard".into(), "mineru_local".into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(s_a.updated_at, 500);
        assert_eq!(s_a.payload_json, br#"{"tag":"High_500"}"#);

        let s_b = db
            .get_parse_snapshot(
                "b_upper".into(),
                0,
                "standard".into(),
                "mineru_local".into(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(s_b.updated_at, 600);
        assert_eq!(s_b.payload_json, br#"{"tag":"canonical_tie"}"#);

        db.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn replace_book_blocks_batch_commits_multiple_pages_and_updates_fts_idempotently() {
        let db = DbHandle::open_in_memory().unwrap();
        db.upsert_book(BookRecord {
            id: "bk_epub".into(),
            title: "Batch EPUB".into(),
            authors_json: "[]".into(),
            file_path: "/tmp/batch.epub".into(),
            file_sha256: "e".repeat(64),
            file_format: "epub".into(),
            page_count: 3,
            last_page_idx: 0,
            parse_tier: "standard".into(),
            parse_mode: "auto".into(),
            engine_id: Some("epub_native".into()),
            added_at: 1,
            updated_at: 1,
        })
        .await
        .unwrap();

        let make_row = |page_idx: u32, idx: u32, text: &str| ParsedBlockRow {
            id: format!("bk_epub-p{page_idx}-b{idx}"),
            book_id: "bk_epub".into(),
            page_idx,
            block_index: idx,
            block_type: "text".into(),
            bbox_json: r#"{"x0":0.0,"y0":0.0,"x1":1.0,"y1":1.0}"#.into(),
            text: text.into(),
            tokenized_text: text.into(),
            content_html: None,
            latex: None,
            image_path: None,
            level: None,
            rotation_deg: 0.0,
        };

        // Empty batch is a clean no-op.
        db.replace_book_blocks_batch("bk_epub".into(), Vec::new())
            .await
            .unwrap();

        db.replace_book_blocks_batch(
            "bk_epub".into(),
            vec![
                (0, vec![make_row(0, 0, "第一章 注意力机制")]),
                (1, vec![make_row(1, 0, "第二章 反向传播算法")]),
                (2, vec![make_row(2, 0, "第三章 梯度下降优化")]),
            ],
        )
        .await
        .unwrap();

        assert_eq!(
            db.list_indexed_pages("bk_epub".into()).await.unwrap(),
            vec![0, 1, 2]
        );
        assert_eq!(
            db.list_book_blocks("bk_epub".into(), None)
                .await
                .unwrap()
                .len(),
            3
        );
        let hits = db
            .search_blocks_trigram(Some("bk_epub".into()), "反向传播".into(), 5)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].page_idx, 1);

        // Overwrite chapter 1 only; chapter 0 and 2 remain intact and old FTS text is purged.
        db.replace_book_blocks_batch(
            "bk_epub".into(),
            vec![(1, vec![make_row(1, 0, "第二章 残差连接结构")])],
        )
        .await
        .unwrap();

        assert!(db
            .search_blocks_trigram(Some("bk_epub".into()), "反向传播".into(), 5)
            .await
            .unwrap()
            .is_empty());
        let new_hits = db
            .search_blocks_trigram(Some("bk_epub".into()), "残差连接".into(), 5)
            .await
            .unwrap();
        assert_eq!(new_hits.len(), 1);
        assert_eq!(new_hits[0].page_idx, 1);
        assert_eq!(
            db.list_book_blocks("bk_epub".into(), None)
                .await
                .unwrap()
                .len(),
            3
        );
    }
}
