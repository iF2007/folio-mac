use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use rusqlite::params;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::core::db::{unix_now_ms, DbError, DbHandle, ParseSnapshotRecord};
use crate::core::types::{ParseTier, ParsedDocument};

/// Default concurrency cap matching `MINERU_MAX_CONCURRENT_WINDOWS = 1` on 16GB M1 Pro.
pub const DEFAULT_MAX_CONCURRENT_JOBS: usize = 1;

/// Priority tiers from most urgent (`P0Interactive`) to background (`P3BackgroundIndex`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobPriority {
    P0Interactive = 0,
    P1VisiblePage = 1,
    P2AdjacentPreload = 2,
    P3BackgroundIndex = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    FlashPreIndex,
    StandardRefine,
    AdvancedRefine,
    Translation,
    Embedding,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Canceled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSpec {
    pub book_id: String,
    pub page_idx: Option<u32>,
    pub priority: JobPriority,
    pub kind: JobKind,
    pub tier: Option<ParseTier>,
    pub engine_id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSnapshot {
    pub id: String,
    pub book_id: String,
    pub page_idx: Option<u32>,
    pub priority: JobPriority,
    pub kind: JobKind,
    pub tier: Option<ParseTier>,
    pub engine_id: String,
    pub label: String,
    pub status: JobStatus,
    pub error: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub seq: u64,
}

#[derive(Debug, Clone)]
pub struct JobHandle {
    pub id: String,
    pub cancel_token: CancellationToken,
}

struct JobEntry {
    snapshot: JobSnapshot,
    cancel_token: CancellationToken,
}

struct SchedulerInner {
    next_seq: u64,
    max_concurrent: usize,
    paused: bool,
    preload_radius: u32,
    active_book_id: Option<String>,
    visible_pages: HashSet<u32>,
    jobs: HashMap<String, JobEntry>,
}

/// Single viewport-preempting job scheduler enforcing bounded concurrency
/// (`MAX_CONCURRENT_WINDOWS = 1` default on 16GB M1 Pro).
#[derive(Clone)]
pub struct PriorityScheduler {
    inner: Arc<Mutex<SchedulerInner>>,
    notify: Arc<Notify>,
}

impl Default for PriorityScheduler {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CONCURRENT_JOBS)
    }
}

impl PriorityScheduler {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(SchedulerInner {
                next_seq: 1,
                max_concurrent: max_concurrent.max(1),
                paused: false,
                preload_radius: 2,
                active_book_id: None,
                visible_pages: HashSet::new(),
                jobs: HashMap::new(),
            })),
            notify: Arc::new(Notify::new()),
        }
    }

    pub fn max_concurrent(&self) -> usize {
        self.inner.lock().unwrap().max_concurrent
    }

    pub fn set_preload_radius(&self, radius: u32) {
        self.inner.lock().unwrap().preload_radius = radius;
    }

    pub fn pause(&self) {
        self.inner.lock().unwrap().paused = true;
    }

    pub fn resume(&self) {
        self.inner.lock().unwrap().paused = false;
        self.notify.notify_waiters();
    }

    pub fn is_paused(&self) -> bool {
        self.inner.lock().unwrap().paused
    }

    pub fn running_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap()
            .jobs
            .values()
            .filter(|e| e.snapshot.status == JobStatus::Running)
            .count()
    }

    pub fn submit(&self, spec: JobSpec) -> JobHandle {
        let mut inner = self.inner.lock().unwrap();
        let seq = inner.next_seq;
        inner.next_seq += 1;
        let id = format!("job-{seq}");
        let now = unix_now_ms();
        let cancel_token = CancellationToken::new();

        let entry = JobEntry {
            snapshot: JobSnapshot {
                id: id.clone(),
                book_id: spec.book_id,
                page_idx: spec.page_idx,
                priority: spec.priority,
                kind: spec.kind,
                tier: spec.tier,
                engine_id: spec.engine_id,
                label: spec.label,
                status: JobStatus::Queued,
                error: None,
                created_at_ms: now,
                updated_at_ms: now,
                seq,
            },
            cancel_token: cancel_token.clone(),
        };
        inner.jobs.insert(id.clone(), entry);
        drop(inner);
        self.notify.notify_one();
        JobHandle { id, cancel_token }
    }

    /// Dynamically reprioritize queued jobs based on the currently visible pages.
    ///
    /// - Visible pages on `book_id` are promoted to `P1VisiblePage`.
    /// - Pages within `±preload_radius` (default 2) are placed in `P2AdjacentPreload`.
    /// - Off-screen `P1`/`P2` queued jobs are demoted to `P3BackgroundIndex`.
    /// - `P0Interactive` jobs are never demoted.
    pub fn update_viewport(&self, book_id: &str, visible_pages: &[u32]) {
        let mut inner = self.inner.lock().unwrap();
        inner.active_book_id = Some(book_id.to_string());
        inner.visible_pages = visible_pages.iter().copied().collect();
        let now = unix_now_ms();
        let SchedulerInner {
            jobs,
            visible_pages: vis_set,
            preload_radius,
            ..
        } = &mut *inner;
        let radius = *preload_radius;

        for entry in jobs.values_mut() {
            if entry.snapshot.status != JobStatus::Queued {
                continue;
            }
            if entry.snapshot.priority == JobPriority::P0Interactive {
                continue;
            }
            let Some(page) = entry.snapshot.page_idx else {
                continue;
            };
            if entry.snapshot.book_id != book_id {
                if entry.snapshot.priority < JobPriority::P3BackgroundIndex {
                    entry.snapshot.priority = JobPriority::P3BackgroundIndex;
                    entry.snapshot.updated_at_ms = now;
                }
                continue;
            }

            let is_visible = vis_set.contains(&page);
            let is_adjacent = !is_visible && vis_set.iter().any(|&vp| vp.abs_diff(page) <= radius);

            let new_prio = if is_visible {
                JobPriority::P1VisiblePage
            } else if is_adjacent {
                JobPriority::P2AdjacentPreload
            } else {
                JobPriority::P3BackgroundIndex
            };

            if entry.snapshot.priority != new_prio {
                entry.snapshot.priority = new_prio;
                entry.snapshot.updated_at_ms = now;
            }
        }
        drop(inner);
        self.notify.notify_waiters();
    }

    /// Pop the highest-priority queued job if under `max_concurrent` and not paused.
    ///
    /// Tie-breaking: lower `JobPriority` first, then `FlashPreIndex` before refine
    /// jobs on the same priority, then FIFO (`seq`).
    pub fn try_claim_next(&self) -> Option<(JobSnapshot, CancellationToken)> {
        let mut inner = self.inner.lock().unwrap();
        if inner.paused {
            return None;
        }
        let running = inner
            .jobs
            .values()
            .filter(|e| e.snapshot.status == JobStatus::Running)
            .count();
        if running >= inner.max_concurrent {
            return None;
        }

        let best_id = inner
            .jobs
            .values()
            .filter(|e| e.snapshot.status == JobStatus::Queued && !e.cancel_token.is_cancelled())
            .min_by_key(|e| {
                let kind_rank = match e.snapshot.kind {
                    JobKind::FlashPreIndex => 0_u8,
                    JobKind::StandardRefine => 1,
                    JobKind::AdvancedRefine => 2,
                    JobKind::Translation => 3,
                    JobKind::Embedding => 4,
                    JobKind::Custom => 5,
                };
                (e.snapshot.priority, kind_rank, e.snapshot.seq)
            })
            .map(|e| e.snapshot.id.clone())?;

        let entry = inner.jobs.get_mut(&best_id)?;
        entry.snapshot.status = JobStatus::Running;
        entry.snapshot.updated_at_ms = unix_now_ms();
        Some((entry.snapshot.clone(), entry.cancel_token.clone()))
    }

    /// Wait until a job becomes claimable or a cancellation wakes the scheduler.
    pub async fn claim_next(&self) -> (JobSnapshot, CancellationToken) {
        loop {
            let notified = self.notify.notified();
            if let Some(job) = self.try_claim_next() {
                return job;
            }
            notified.await;
        }
    }

    pub fn mark_completed(&self, job_id: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(entry) = inner.jobs.get_mut(job_id) else {
            return false;
        };
        if entry.snapshot.status == JobStatus::Canceled {
            return false;
        }
        entry.snapshot.status = JobStatus::Completed;
        entry.snapshot.updated_at_ms = unix_now_ms();
        drop(inner);
        self.notify.notify_waiters();
        true
    }

    pub fn mark_failed(&self, job_id: &str, error: impl Into<String>) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(entry) = inner.jobs.get_mut(job_id) else {
            return false;
        };
        if entry.snapshot.status == JobStatus::Canceled {
            return false;
        }
        entry.snapshot.status = JobStatus::Failed;
        entry.snapshot.error = Some(error.into());
        entry.snapshot.updated_at_ms = unix_now_ms();
        drop(inner);
        self.notify.notify_waiters();
        true
    }

    pub fn cancel(&self, job_id: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(entry) = inner.jobs.get_mut(job_id) else {
            return false;
        };
        if matches!(
            entry.snapshot.status,
            JobStatus::Completed | JobStatus::Failed | JobStatus::Canceled
        ) {
            return false;
        }
        entry.snapshot.status = JobStatus::Canceled;
        entry.snapshot.updated_at_ms = unix_now_ms();
        entry.cancel_token.cancel();
        drop(inner);
        self.notify.notify_waiters();
        true
    }

    pub fn cancel_book(&self, book_id: &str) -> usize {
        let mut inner = self.inner.lock().unwrap();
        let now = unix_now_ms();
        let mut count = 0;
        for entry in inner.jobs.values_mut() {
            if entry.snapshot.book_id == book_id
                && matches!(entry.snapshot.status, JobStatus::Queued | JobStatus::Running)
            {
                entry.snapshot.status = JobStatus::Canceled;
                entry.snapshot.updated_at_ms = now;
                entry.cancel_token.cancel();
                count += 1;
            }
        }
        drop(inner);
        if count > 0 {
            self.notify.notify_waiters();
        }
        count
    }

    pub fn get_job(&self, job_id: &str) -> Option<JobSnapshot> {
        self.inner
            .lock()
            .unwrap()
            .jobs
            .get(job_id)
            .map(|e| e.snapshot.clone())
    }

    pub fn list_jobs(&self) -> Vec<JobSnapshot> {
        let inner = self.inner.lock().unwrap();
        let mut out: Vec<JobSnapshot> = inner.jobs.values().map(|e| e.snapshot.clone()).collect();
        out.sort_by_key(|s| {
            let status_rank = match s.status {
                JobStatus::Running => 0_u8,
                JobStatus::Queued => 1,
                JobStatus::Failed => 2,
                JobStatus::Completed => 3,
                JobStatus::Canceled => 4,
            };
            (status_rank, s.priority, s.seq)
        });
        out
    }

    pub fn clear_finished(&self) -> usize {
        let mut inner = self.inner.lock().unwrap();
        let before = inner.jobs.len();
        inner.jobs.retain(|_, e| {
            matches!(e.snapshot.status, JobStatus::Queued | JobStatus::Running)
        });
        before - inner.jobs.len()
    }
}

/// Orchestrate Flash-then-Refine import scheduling:
/// 1. Enqueues a `P1` `FlashPreIndex` job for instant preview (`预览·待精排`).
/// 2. Enqueues `Standard`/`Advanced` refine jobs prioritized by viewport:
///    visible -> `P1VisiblePage`, adjacent (`±2`) -> `P2AdjacentPreload`, rest -> `P3BackgroundIndex`.
pub fn enqueue_flash_then_refine(
    scheduler: &PriorityScheduler,
    book_id: &str,
    page_count: u32,
    visible_pages: &[u32],
    refine_tier: ParseTier,
    engine_id: &str,
) -> Vec<JobHandle> {
    let mut handles = Vec::new();
    let vis_set: HashSet<u32> = visible_pages.iter().copied().collect();
    let radius = scheduler.inner.lock().unwrap().preload_radius;

    // Step 1: Fast Flash pre-index for immediate preview.
    for page in 0..page_count {
        if vis_set.contains(&page) || (visible_pages.is_empty() && page == 0) {
            handles.push(scheduler.submit(JobSpec {
                book_id: book_id.to_string(),
                page_idx: Some(page),
                priority: JobPriority::P1VisiblePage,
                kind: JobKind::FlashPreIndex,
                tier: Some(ParseTier::Flash),
                engine_id: engine_id.to_string(),
                label: format!("第 {} 页预索引（预览·待精排）", page + 1),
            }));
        }
    }

    // Step 2: Refine jobs preempted by visible viewport.
    let refine_kind = match refine_tier {
        ParseTier::Advanced => JobKind::AdvancedRefine,
        _ => JobKind::StandardRefine,
    };
    for page in 0..page_count {
        let priority = if vis_set.contains(&page) {
            JobPriority::P1VisiblePage
        } else if vis_set.iter().any(|&vp| vp.abs_diff(page) <= radius) {
            JobPriority::P2AdjacentPreload
        } else {
            JobPriority::P3BackgroundIndex
        };
        let tier_label = match refine_tier {
            ParseTier::Flash => "flash",
            ParseTier::Basic => "basic",
            ParseTier::Standard => "standard",
            ParseTier::Advanced => "advanced",
        };
        handles.push(scheduler.submit(JobSpec {
            book_id: book_id.to_string(),
            page_idx: Some(page),
            priority,
            kind: refine_kind,
            tier: Some(refine_tier),
            engine_id: engine_id.to_string(),
            label: format!("第 {} 页精排（{tier_label}）", page + 1),
        }));
    }

    handles
}

/// Persist a parsed document's raw `middle_json` snapshot (`zstd` compressed)
/// and indexed blocks (`blocks`, `blocks_fts`, `blocks_trigram`) into SQLite.
pub async fn persist_parsed_document(
    db: &DbHandle,
    doc: &ParsedDocument,
    raw_middle_json: &[u8],
) -> Result<usize, DbError> {
    let tier_str = match doc.tier {
        ParseTier::Flash => "flash",
        ParseTier::Basic => "basic",
        ParseTier::Standard => "standard",
        ParseTier::Advanced => "advanced",
    };
    let now = unix_now_ms();
    let mut stored_blocks = 0_usize;

    for page in &doc.pages {
        db.put_parse_snapshot(ParseSnapshotRecord {
            book_id: doc.doc_id.clone(),
            page_idx: page.page_idx,
            tier: tier_str.to_string(),
            engine_id: doc.engine_id.clone(),
            schema_version: doc.schema_version.clone(),
            payload_json: raw_middle_json.to_vec(),
            updated_at: now,
        })
        .await?;

        let book_id = doc.doc_id.clone();
        let page_idx = page.page_idx;
        let blocks = page.blocks.clone();
        stored_blocks += blocks.len();

        db.call(move |conn| {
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

            for blk in &blocks {
                let block_type = serde_json::to_string(&blk.block_type)
                    .map_err(|e| DbError::Json(e.to_string()))?;
                let block_type = block_type.trim_matches('"');
                let bbox_json = serde_json::to_string(&blk.bbox)
                    .map_err(|e| DbError::Json(e.to_string()))?;

                tx.execute(
                    "INSERT INTO blocks (
                        id, book_id, page_idx, block_index, block_type, bbox_json,
                        text, tokenized_text, content_html, latex, image_path, level, rotation_deg
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        blk.id,
                        book_id,
                        page_idx,
                        blk.index,
                        block_type,
                        bbox_json,
                        blk.text,
                        blk.text,
                        blk.content_html,
                        blk.latex,
                        blk.image_path,
                        blk.level.map(i64::from),
                        blk.rotation_deg,
                    ],
                )?;

                if !blk.text.trim().is_empty() {
                    tx.execute(
                        "INSERT INTO blocks_fts (block_id, book_id, page_idx, content) VALUES (?1, ?2, ?3, ?4)",
                        params![blk.id, book_id, page_idx, blk.text],
                    )?;
                    tx.execute(
                        "INSERT INTO blocks_trigram (block_id, book_id, page_idx, content) VALUES (?1, ?2, ?3, ?4)",
                        params![blk.id, book_id, page_idx, blk.text],
                    )?;
                }
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
    }

    Ok(stored_blocks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{BlockType, DocumentBlock, NormalizedRect, ParsedPage};

    #[test]
    fn scheduler_enforces_concurrency_cap_of_one() {
        let sched = PriorityScheduler::default();
        assert_eq!(sched.max_concurrent(), 1);

        let _j1 = sched.submit(JobSpec {
            book_id: "b1".into(),
            page_idx: Some(0),
            priority: JobPriority::P1VisiblePage,
            kind: JobKind::StandardRefine,
            tier: Some(ParseTier::Standard),
            engine_id: "mineru_local".into(),
            label: "p0".into(),
        });
        let _j2 = sched.submit(JobSpec {
            book_id: "b1".into(),
            page_idx: Some(1),
            priority: JobPriority::P1VisiblePage,
            kind: JobKind::StandardRefine,
            tier: Some(ParseTier::Standard),
            engine_id: "mineru_local".into(),
            label: "p1".into(),
        });

        let (claimed1, _) = sched.try_claim_next().expect("first job claimed");
        assert_eq!(sched.running_count(), 1);
        assert!(sched.try_claim_next().is_none(), "cap = 1 must block second concurrent job");

        assert!(sched.mark_completed(&claimed1.id));
        assert_eq!(sched.running_count(), 0);
        let (claimed2, _) = sched.try_claim_next().expect("second job claimed after finish");
        assert_ne!(claimed1.id, claimed2.id);
    }

    #[test]
    fn viewport_preemption_promotes_visible_and_demotes_offscreen() {
        let sched = PriorityScheduler::new(1);
        let handles = enqueue_flash_then_refine(&sched, "book-1", 8, &[0], ParseTier::Standard, "mineru_local");
        assert!(!handles.is_empty());

        // First claim MUST be FlashPreIndex on visible page 0
        let (first, _) = sched.try_claim_next().unwrap();
        assert_eq!(first.kind, JobKind::FlashPreIndex);
        assert_eq!(first.page_idx, Some(0));
        sched.mark_completed(&first.id);

        // User jumps to page 6 -> page 6 promoted to P1, pages 4,5,7 adjacent P2, page 0 demoted to P3
        sched.update_viewport("book-1", &[6]);

        let (second, _) = sched.try_claim_next().unwrap();
        assert_eq!(second.kind, JobKind::StandardRefine);
        assert_eq!(second.page_idx, Some(6));
        assert_eq!(second.priority, JobPriority::P1VisiblePage);
        sched.mark_completed(&second.id);

        let (third, _) = sched.try_claim_next().unwrap();
        assert_eq!(third.priority, JobPriority::P2AdjacentPreload);
        assert!(matches!(third.page_idx, Some(4 | 5 | 7)));
    }

    #[test]
    fn cancellation_propagates_via_token_and_cancel_book() {
        let sched = PriorityScheduler::new(2);
        let h1 = sched.submit(JobSpec {
            book_id: "b1".into(),
            page_idx: Some(0),
            priority: JobPriority::P1VisiblePage,
            kind: JobKind::StandardRefine,
            tier: Some(ParseTier::Standard),
            engine_id: "mineru_local".into(),
            label: "b1-p0".into(),
        });
        let h2 = sched.submit(JobSpec {
            book_id: "b1".into(),
            page_idx: Some(1),
            priority: JobPriority::P2AdjacentPreload,
            kind: JobKind::StandardRefine,
            tier: Some(ParseTier::Standard),
            engine_id: "mineru_local".into(),
            label: "b1-p1".into(),
        });
        let h_other = sched.submit(JobSpec {
            book_id: "b2".into(),
            page_idx: Some(0),
            priority: JobPriority::P1VisiblePage,
            kind: JobKind::StandardRefine,
            tier: Some(ParseTier::Standard),
            engine_id: "mineru_local".into(),
            label: "b2-p0".into(),
        });

        assert!(sched.cancel(&h1.id));
        assert!(h1.cancel_token.is_cancelled());
        assert_eq!(sched.get_job(&h1.id).unwrap().status, JobStatus::Canceled);

        let canceled_count = sched.cancel_book("b1");
        assert_eq!(canceled_count, 1);
        assert!(h2.cancel_token.is_cancelled());
        assert!(!h_other.cancel_token.is_cancelled());
    }

    #[tokio::test]
    async fn persist_parsed_document_saves_zstd_snapshot_and_fts_rows() {
        let db = DbHandle::open_in_memory().unwrap();
        db.call(|conn| {
            conn.execute(
                "INSERT INTO books (id, title, file_path, file_sha256, added_at, updated_at)
                 VALUES ('book-sync', 'Test', '/tmp/a.pdf', 'abc', 0, 0)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();

        let doc = ParsedDocument {
            schema_version: "docvortex.middle 2.0".to_string(),
            doc_id: "book-sync".to_string(),
            tier: ParseTier::Flash,
            parse_mode: crate::core::types::ParseMode::Txt,
            engine_id: "mineru_local".to_string(),
            pages: vec![ParsedPage {
                page_idx: 0,
                width_pt: Some(612.0),
                height_pt: Some(792.0),
                blocks: vec![DocumentBlock {
                    id: "book-sync-p0-b0".to_string(),
                    page_idx: 0,
                    index: 0,
                    block_type: BlockType::Text,
                    bbox: NormalizedRect::new(0.1, 0.1, 0.9, 0.2).unwrap(),
                    content_html: None,
                    text: "Attention mechanism optimizes local study".to_string(),
                    latex: None,
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: Vec::new(),
                }],
            }],
        };

        let saved = persist_parsed_document(&db, &doc, br#"{"schema":"docvortex.middle"}"#)
            .await
            .unwrap();
        assert_eq!(saved, 1);

        let snap = db
            .get_parse_snapshot("book-sync".into(), 0, "flash".into(), "mineru_local".into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(snap.payload_json, br#"{"schema":"docvortex.middle"}"#);

        let fts_hits: i64 = db
            .call(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM blocks_fts WHERE blocks_fts MATCH 'Attention'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(fts_hits, 1);
    }
}
