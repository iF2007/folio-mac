use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use rusqlite::params;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::core::db::{unix_now_ms, DbError, DbHandle};
use crate::core::types::{ParseTier, ParsedDocument};
use crate::engine::rag::tokenize_for_fts;

/// Default concurrency cap matching `MINERU_MAX_CONCURRENT_WINDOWS = 1` on 16GB M1 Pro.
pub const DEFAULT_MAX_CONCURRENT_JOBS: usize = 1;

/// Sentinel `page_idx` used when persisting a single document-level `middle_json`
/// snapshot for a multi-page document (avoids O(N^2) duplication per page).
pub const DOC_SNAPSHOT_PAGE_IDX: u32 = u32::MAX;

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

/// RAII lease holding a scheduler concurrency slot until the worker truly finishes
/// winding down (even after `cancel()` or `cancel_book()` fires).
pub struct JobLease {
    scheduler: PriorityScheduler,
    pub snapshot: JobSnapshot,
    pub cancel_token: CancellationToken,
    released: bool,
}

impl JobLease {
    pub fn mark_completed(mut self) -> bool {
        self.released = true;
        self.scheduler.mark_completed(&self.snapshot.id)
    }

    pub fn mark_failed(mut self, error: impl Into<String>) -> bool {
        self.released = true;
        self.scheduler.mark_failed(&self.snapshot.id, error)
    }

    pub fn release(mut self) -> bool {
        self.released = true;
        self.scheduler.release_slot(&self.snapshot.id)
    }
}

impl Drop for JobLease {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            self.scheduler.release_slot(&self.snapshot.id);
        }
    }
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
    /// Jobs currently holding a worker concurrency slot.
    /// Entries stay here after `cancel()` / `cancel_book()` until the winding-down
    /// worker releases its slot via `mark_completed`, `mark_failed`, `release_slot`,
    /// or dropping its `JobLease`.
    in_flight: HashSet<String>,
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
                in_flight: HashSet::new(),
                jobs: HashMap::new(),
            })),
            notify: Arc::new(Notify::new()),
        }
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, SchedulerInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn max_concurrent(&self) -> usize {
        self.lock_inner().max_concurrent
    }

    pub fn set_preload_radius(&self, radius: u32) {
        self.lock_inner().preload_radius = radius;
    }

    pub fn pause(&self) {
        self.lock_inner().paused = true;
    }

    pub fn resume(&self) {
        self.lock_inner().paused = false;
        self.notify.notify_waiters();
    }

    pub fn is_paused(&self) -> bool {
        self.lock_inner().paused
    }

    /// Number of active worker concurrency slots (including canceled jobs still winding down).
    pub fn running_count(&self) -> usize {
        self.lock_inner().in_flight.len()
    }

    pub fn submit(&self, spec: JobSpec) -> JobHandle {
        let mut inner = self.lock_inner();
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
        let mut inner = self.lock_inner();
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
        let mut inner = self.lock_inner();
        if inner.paused {
            return None;
        }
        if inner.in_flight.len() >= inner.max_concurrent {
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

        inner.in_flight.insert(best_id.clone());
        let entry = inner.jobs.get_mut(&best_id)?;
        entry.snapshot.status = JobStatus::Running;
        entry.snapshot.updated_at_ms = unix_now_ms();
        Some((entry.snapshot.clone(), entry.cancel_token.clone()))
    }

    /// Claim the highest-priority job wrapped in an RAII [`JobLease`] that guarantees
    /// slot release even if the worker panics or returns early after cancellation.
    pub fn try_claim_next_leased(&self) -> Option<JobLease> {
        let (snapshot, cancel_token) = self.try_claim_next()?;
        Some(JobLease {
            scheduler: self.clone(),
            snapshot,
            cancel_token,
            released: false,
        })
    }

    /// Wait until a job becomes claimable or a cancellation wakes the scheduler.
    ///
    /// Pins and enables `notify.notified()` before calling `try_claim_next()` so
    /// concurrent `notify_waiters()` calls cannot be lost between unlock and await.
    pub async fn claim_next(&self) -> (JobSnapshot, CancellationToken) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(job) = self.try_claim_next() {
                return job;
            }
            notified.await;
        }
    }

    /// Wait until a job becomes claimable and return it wrapped in a [`JobLease`].
    pub async fn claim_next_leased(&self) -> JobLease {
        let (snapshot, cancel_token) = self.claim_next().await;
        JobLease {
            scheduler: self.clone(),
            snapshot,
            cancel_token,
            released: false,
        }
    }

    /// Explicitly release a worker's concurrency slot (e.g., after a canceled job finishes unwinding).
    pub fn release_slot(&self, job_id: &str) -> bool {
        let mut inner = self.lock_inner();
        let removed = inner.in_flight.remove(job_id);
        drop(inner);
        if removed {
            self.notify.notify_waiters();
        }
        removed
    }

    pub fn mark_completed(&self, job_id: &str) -> bool {
        let mut inner = self.lock_inner();
        let released = inner.in_flight.remove(job_id);
        let Some(entry) = inner.jobs.get_mut(job_id) else {
            drop(inner);
            if released {
                self.notify.notify_waiters();
            }
            return false;
        };
        if entry.snapshot.status == JobStatus::Canceled {
            drop(inner);
            if released {
                self.notify.notify_waiters();
            }
            return false;
        }
        entry.snapshot.status = JobStatus::Completed;
        entry.snapshot.updated_at_ms = unix_now_ms();
        drop(inner);
        self.notify.notify_waiters();
        true
    }

    pub fn mark_failed(&self, job_id: &str, error: impl Into<String>) -> bool {
        let mut inner = self.lock_inner();
        let released = inner.in_flight.remove(job_id);
        let Some(entry) = inner.jobs.get_mut(job_id) else {
            drop(inner);
            if released {
                self.notify.notify_waiters();
            }
            return false;
        };
        if entry.snapshot.status == JobStatus::Canceled {
            drop(inner);
            if released {
                self.notify.notify_waiters();
            }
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
        let mut inner = self.lock_inner();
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
        // Keep `in_flight` slot occupied until the winding-down worker explicitly releases it.
        drop(inner);
        self.notify.notify_waiters();
        true
    }

    pub fn cancel_book(&self, book_id: &str) -> usize {
        let mut inner = self.lock_inner();
        let now = unix_now_ms();
        let mut count = 0;
        for entry in inner.jobs.values_mut() {
            if entry.snapshot.book_id == book_id
                && matches!(
                    entry.snapshot.status,
                    JobStatus::Queued | JobStatus::Running
                )
            {
                entry.snapshot.status = JobStatus::Canceled;
                entry.snapshot.updated_at_ms = now;
                entry.cancel_token.cancel();
                count += 1;
            }
        }
        // Keep any `in_flight` slots occupied until winding-down workers finish.
        drop(inner);
        if count > 0 {
            self.notify.notify_waiters();
        }
        count
    }

    pub fn get_job(&self, job_id: &str) -> Option<JobSnapshot> {
        self.lock_inner()
            .jobs
            .get(job_id)
            .map(|e| e.snapshot.clone())
    }

    pub fn list_jobs(&self) -> Vec<JobSnapshot> {
        let inner = self.lock_inner();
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
        let mut inner = self.lock_inner();
        let before = inner.jobs.len();
        let in_flight = inner.in_flight.clone();
        inner.jobs.retain(|id, e| {
            in_flight.contains(id)
                || matches!(e.snapshot.status, JobStatus::Queued | JobStatus::Running)
        });
        before - inner.jobs.len()
    }
}

/// Orchestrate Flash-then-Refine import scheduling:
/// 1. Enqueues `FlashPreIndex` for every page so background pages stay searchable
///    even when a higher MinerU tier is unavailable.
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
    let radius = scheduler.lock_inner().preload_radius;

    let page_priority = |page: u32| {
        if vis_set.contains(&page) || (visible_pages.is_empty() && page == 0) {
            JobPriority::P1VisiblePage
        } else if vis_set.iter().any(|&vp| vp.abs_diff(page) <= radius) {
            JobPriority::P2AdjacentPreload
        } else {
            JobPriority::P3BackgroundIndex
        }
    };

    // Step 1: Fast Flash pre-index for every page.
    for page in 0..page_count {
        handles.push(scheduler.submit(JobSpec {
            book_id: book_id.to_string(),
            page_idx: Some(page),
            priority: page_priority(page),
            kind: JobKind::FlashPreIndex,
            tier: Some(ParseTier::Flash),
            engine_id: engine_id.to_string(),
            label: format!("第 {} 页预索引（预览·待精排）", page + 1),
        }));
    }

    if refine_tier == ParseTier::Flash {
        return handles;
    }

    // Step 2: Refine jobs preempted by visible viewport.
    let refine_kind = match refine_tier {
        ParseTier::Advanced => JobKind::AdvancedRefine,
        _ => JobKind::StandardRefine,
    };
    for page in 0..page_count {
        let tier_label = refine_tier.as_str();
        handles.push(scheduler.submit(JobSpec {
            book_id: book_id.to_string(),
            page_idx: Some(page),
            priority: page_priority(page),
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
///
/// Performs Jieba tokenization, JSON serialization, and zstd compression outside the
/// SQLite actor/transaction, then writes all pages and snapshot in a single transaction
/// with `prepare_cached` statements.
pub async fn persist_parsed_document(
    db: &DbHandle,
    doc: &ParsedDocument,
    raw_middle_json: &[u8],
) -> Result<usize, DbError> {
    let now = unix_now_ms();
    let compressed_snapshot = if !doc.pages.is_empty() && !raw_middle_json.is_empty() {
        let snapshot_page_idx = if doc.pages.len() == 1 {
            doc.pages[0].page_idx
        } else {
            DOC_SNAPSHOT_PAGE_IDX
        };
        Some((
            snapshot_page_idx,
            doc.tier.as_str().to_string(),
            doc.engine_id.clone(),
            doc.schema_version.clone(),
            crate::core::db::compress_zstd(raw_middle_json)?,
        ))
    } else {
        None
    };

    let total_blocks: usize = doc.pages.iter().map(|p| p.blocks.len()).sum();
    let page_indices: Vec<u32> = doc.pages.iter().map(|p| p.page_idx).collect();
    let mut prepared = Vec::with_capacity(total_blocks);

    for page in &doc.pages {
        for blk in &page.blocks {
            let bbox_json =
                serde_json::to_string(&blk.bbox).map_err(|e| DbError::Json(e.to_string()))?;
            let has_text = !blk.text.trim().is_empty();
            let tokenized = if has_text {
                tokenize_for_fts(&blk.text)
            } else {
                String::new()
            };
            prepared.push((
                page.page_idx,
                blk.clone(),
                blk.block_type.as_str(),
                bbox_json,
                tokenized,
                has_text,
            ));
        }
    }

    let book_id = doc.doc_id.clone();
    db.call(move |conn| {
        let tx = conn.transaction()?;
        {
            if let Some((snapshot_page_idx, tier, engine_id, schema_version, compressed)) =
                compressed_snapshot
            {
                tx.prepare_cached(
                    "INSERT INTO parse_snapshots (book_id, page_idx, tier, engine_id, schema_version, payload_zstd, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(book_id, page_idx, tier, engine_id) DO UPDATE SET
                       schema_version = excluded.schema_version,
                       payload_zstd = excluded.payload_zstd,
                       updated_at = excluded.updated_at",
                )?
                .execute(params![
                    book_id,
                    snapshot_page_idx,
                    tier,
                    engine_id,
                    schema_version,
                    compressed,
                    now,
                ])?;
            }

            let mut del_fts =
                tx.prepare_cached("DELETE FROM blocks_fts WHERE book_id = ?1 AND page_idx = ?2")?;
            let mut del_tri = tx.prepare_cached(
                "DELETE FROM blocks_trigram WHERE book_id = ?1 AND page_idx = ?2",
            )?;
            let mut del_blk =
                tx.prepare_cached("DELETE FROM blocks WHERE book_id = ?1 AND page_idx = ?2")?;
            for page_idx in page_indices {
                del_fts.execute(params![book_id, page_idx])?;
                del_tri.execute(params![book_id, page_idx])?;
                del_blk.execute(params![book_id, page_idx])?;
            }

            let mut ins_blk = tx.prepare_cached(
                "INSERT INTO blocks (
                    id, book_id, page_idx, block_index, block_type, bbox_json,
                    text, tokenized_text, content_html, latex, image_path, level, rotation_deg
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            )?;
            let mut ins_fts = tx.prepare_cached(
                "INSERT INTO blocks_fts (block_id, book_id, page_idx, content) VALUES (?1, ?2, ?3, ?4)",
            )?;
            let mut ins_tri = tx.prepare_cached(
                "INSERT INTO blocks_trigram (block_id, book_id, page_idx, content) VALUES (?1, ?2, ?3, ?4)",
            )?;

            for (page_idx, blk, block_type, bbox_json, tokenized, has_text) in &prepared {
                ins_blk.execute(params![
                    blk.id,
                    book_id,
                    page_idx,
                    blk.index,
                    block_type,
                    bbox_json,
                    blk.text,
                    tokenized,
                    blk.content_html,
                    blk.latex,
                    blk.image_path,
                    blk.level.map(i64::from),
                    blk.rotation_deg,
                ])?;
                if *has_text {
                    if !tokenized.trim().is_empty() {
                        ins_fts.execute(params![blk.id, book_id, page_idx, tokenized])?;
                    }
                    ins_tri.execute(params![blk.id, book_id, page_idx, blk.text])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    })
    .await?;

    Ok(total_blocks)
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
        assert!(
            sched.try_claim_next().is_none(),
            "cap = 1 must block second concurrent job"
        );

        assert!(sched.mark_completed(&claimed1.id));
        assert_eq!(sched.running_count(), 0);
        let (claimed2, _) = sched
            .try_claim_next()
            .expect("second job claimed after finish");
        assert_ne!(claimed1.id, claimed2.id);
    }

    #[test]
    fn viewport_preemption_promotes_visible_and_demotes_offscreen() {
        let sched = PriorityScheduler::new(1);
        let handles = enqueue_flash_then_refine(
            &sched,
            "book-1",
            8,
            &[0],
            ParseTier::Standard,
            "mineru_local",
        );
        assert!(!handles.is_empty());

        // First claim MUST be FlashPreIndex on visible page 0
        let (first, _) = sched.try_claim_next().unwrap();
        assert_eq!(first.kind, JobKind::FlashPreIndex);
        assert_eq!(first.page_idx, Some(0));
        sched.mark_completed(&first.id);

        // User jumps to page 6 -> page 6 promoted to P1, pages 4,5,7 adjacent P2, page 0 demoted to P3
        sched.update_viewport("book-1", &[6]);

        let (second, _) = sched.try_claim_next().unwrap();
        assert_eq!(second.kind, JobKind::FlashPreIndex);
        assert_eq!(second.page_idx, Some(6));
        assert_eq!(second.priority, JobPriority::P1VisiblePage);
        sched.mark_completed(&second.id);

        let (third, _) = sched.try_claim_next().unwrap();
        assert_eq!(third.kind, JobKind::StandardRefine);
        assert_eq!(third.page_idx, Some(6));
        assert_eq!(third.priority, JobPriority::P1VisiblePage);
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

    #[test]
    fn cancel_retains_slot_until_winding_down_worker_releases() {
        let sched = PriorityScheduler::new(1);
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
            book_id: "b2".into(),
            page_idx: Some(0),
            priority: JobPriority::P1VisiblePage,
            kind: JobKind::StandardRefine,
            tier: Some(ParseTier::Standard),
            engine_id: "mineru_local".into(),
            label: "p0".into(),
        });

        let lease1 = sched.try_claim_next_leased().expect("job-1 claimed");
        assert_eq!(sched.running_count(), 1);
        assert!(sched.cancel(&lease1.snapshot.id));
        assert!(lease1.cancel_token.is_cancelled());
        assert_eq!(
            sched.running_count(),
            1,
            "slot must remain occupied while winding down"
        );
        assert!(
            sched.try_claim_next_leased().is_none(),
            "job-2 must NOT start while canceled job-1 still holds slot"
        );
        // clear_finished must not evict an in-flight canceled job snapshot.
        assert_eq!(sched.clear_finished(), 0);

        // Once the worker unwinds and drops its lease, slot frees and job-2 runs.
        drop(lease1);
        assert_eq!(sched.running_count(), 0);
        let lease2 = sched
            .try_claim_next_leased()
            .expect("job-2 claimed after release");
        assert_eq!(lease2.snapshot.book_id, "b2");
        assert!(lease2.mark_completed());
        assert_eq!(sched.running_count(), 0);
    }

    #[tokio::test]
    async fn concurrent_cancel_book_and_submit_never_exceeds_max_concurrent_one() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let sched = PriorityScheduler::new(1);
        let active = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicUsize::new(0));

        let mut workers = Vec::new();
        for _ in 0..4 {
            let s = sched.clone();
            let a = active.clone();
            let m = max_seen.clone();
            let d = done.clone();
            workers.push(tokio::spawn(async move {
                loop {
                    let Some(lease) = s.try_claim_next_leased() else {
                        if d.load(Ordering::SeqCst) >= 24 {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                        continue;
                    };
                    let cur = a.fetch_add(1, Ordering::SeqCst) + 1;
                    m.fetch_max(cur, Ordering::SeqCst);
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                    a.fetch_sub(1, Ordering::SeqCst);
                    let _ = lease.mark_completed();
                    d.fetch_add(1, Ordering::SeqCst);
                }
            }));
        }

        for i in 0..24_u32 {
            let book = if i % 2 == 0 { "b-a" } else { "b-b" };
            sched.submit(JobSpec {
                book_id: book.into(),
                page_idx: Some(i),
                priority: JobPriority::P1VisiblePage,
                kind: JobKind::StandardRefine,
                tier: Some(ParseTier::Standard),
                engine_id: "mineru_local".into(),
                label: format!("p{i}"),
            });
            if i % 3 == 0 {
                let canceled = sched.cancel_book("b-a");
                done.fetch_add(canceled, Ordering::SeqCst);
            }
            tokio::task::yield_now().await;
        }
        // Finish cleanly by bumping done so idle workers exit.
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        done.store(100, Ordering::SeqCst);
        for w in workers {
            w.await.unwrap();
        }
        assert!(
            max_seen.load(Ordering::SeqCst) <= 1,
            "max_observed_concurrent exceeded 1: {}",
            max_seen.load(Ordering::SeqCst)
        );
    }

    #[tokio::test]
    async fn persist_parsed_document_stores_snapshot_once_for_multipage_doc() {
        let db = DbHandle::open_in_memory().unwrap();
        db.call(|conn| {
            conn.execute(
                "INSERT INTO books (id, title, file_path, file_sha256, added_at, updated_at)
                 VALUES ('book-mp', 'Multi', '/tmp/m.pdf', 'xyz', 0, 0)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();

        let make_page = |p: u32| ParsedPage {
            page_idx: p,
            width_pt: Some(612.0),
            height_pt: Some(792.0),
            blocks: vec![DocumentBlock {
                id: format!("book-mp-p{p}-b0"),
                page_idx: p,
                index: 0,
                block_type: BlockType::Text,
                bbox: NormalizedRect::new(0.1, 0.1, 0.9, 0.2).unwrap(),
                content_html: None,
                text: format!("Page {p} content"),
                latex: None,
                image_path: None,
                level: None,
                rotation_deg: 0.0,
                spans: Vec::new(),
            }],
        };

        let doc = ParsedDocument {
            schema_version: "docvortex.middle 2.0".into(),
            doc_id: "book-mp".into(),
            tier: ParseTier::Standard,
            parse_mode: crate::core::types::ParseMode::Auto,
            engine_id: "mineru_local".into(),
            pages: vec![make_page(0), make_page(1), make_page(2)],
        };

        let raw = br#"{"schema":"docvortex.middle","pages":[0,1,2]}"#;
        let stored = persist_parsed_document(&db, &doc, raw).await.unwrap();
        assert_eq!(stored, 3);

        let snap_count: i64 = db
            .call(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM parse_snapshots WHERE book_id = 'book-mp'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(
            snap_count, 1,
            "must store raw_middle_json once per document, not per page"
        );

        let snap = db
            .get_parse_snapshot(
                "book-mp".into(),
                DOC_SNAPSHOT_PAGE_IDX,
                "standard".into(),
                "mineru_local".into(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(snap.payload_json, raw);
    }

    #[tokio::test]
    async fn persist_parsed_document_tokenizes_cjk_for_short_fts_queries() {
        let db = DbHandle::open_in_memory().unwrap();
        db.upsert_book(crate::core::db::BookRecord {
            id: "book-cjk".into(),
            title: "CJK".into(),
            authors_json: "[]".into(),
            file_path: "/tmp/cjk.pdf".into(),
            file_sha256: "b".repeat(64),
            file_format: "pdf".into(),
            page_count: 1,
            last_page_idx: 0,
            parse_tier: "standard".into(),
            parse_mode: "auto".into(),
            engine_id: Some("mineru_local".into()),
            added_at: 0,
            updated_at: 0,
        })
        .await
        .unwrap();

        let doc = ParsedDocument {
            schema_version: "docvortex.middle 2.0".into(),
            doc_id: "book-cjk".into(),
            tier: ParseTier::Standard,
            parse_mode: crate::core::types::ParseMode::Auto,
            engine_id: "mineru_local".into(),
            pages: vec![ParsedPage {
                page_idx: 0,
                width_pt: Some(612.0),
                height_pt: Some(792.0),
                blocks: vec![DocumentBlock {
                    id: "book-cjk-p0-b0".into(),
                    page_idx: 0,
                    index: 0,
                    block_type: BlockType::Text,
                    bbox: NormalizedRect::new(0.1, 0.1, 0.9, 0.2).unwrap(),
                    content_html: None,
                    text: "深度学习与注意力机制优化可以降低信息熵".into(),
                    latex: None,
                    image_path: None,
                    level: None,
                    rotation_deg: 0.0,
                    spans: Vec::new(),
                }],
            }],
        };

        persist_parsed_document(&db, &doc, br#"{}"#).await.unwrap();
        let rows = db
            .list_book_blocks("book-cjk".into(), Some(0))
            .await
            .unwrap();
        assert!(rows[0].tokenized_text.contains(' '));
        assert!(rows[0].tokenized_text.contains("注意力"));

        for short_q in ["深度", "注意", "优化"] {
            let hits =
                crate::engine::rag::hybrid_retrieve(&db, Some("book-cjk".into()), short_q, None, 5)
                    .await
                    .unwrap();
            assert_eq!(
                hits.len(),
                1,
                "expected 2-char CJK query '{short_q}' to hit via FTS5"
            );
            assert_eq!(hits[0].block_id, "book-cjk-p0-b0");
        }
    }

    #[test]
    fn enqueue_flash_only_submits_single_round_and_empty_visible_prioritizes_page_zero() {
        let sched = PriorityScheduler::new(1);
        let flash_handles =
            enqueue_flash_then_refine(&sched, "b-flash", 4, &[], ParseTier::Flash, "mineru_local");
        assert_eq!(flash_handles.len(), 4);
        assert!(flash_handles
            .iter()
            .all(|h| sched.get_job(&h.id).unwrap().kind == JobKind::FlashPreIndex));

        let sched2 = PriorityScheduler::new(1);
        let refine_handles = enqueue_flash_then_refine(
            &sched2,
            "b-std",
            3,
            &[],
            ParseTier::Standard,
            "mineru_local",
        );
        assert_eq!(refine_handles.len(), 6);
        let p0_refine = refine_handles
            .iter()
            .map(|h| sched2.get_job(&h.id).unwrap())
            .find(|j| j.kind == JobKind::StandardRefine && j.page_idx == Some(0))
            .unwrap();
        assert_eq!(p0_refine.priority, JobPriority::P1VisiblePage);
    }
}
