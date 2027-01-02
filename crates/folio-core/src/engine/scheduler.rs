use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use rusqlite::params;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::core::db::{replace_book_blocks_tx, unix_now_ms, DbError, DbHandle, ParsedBlockRow};
use crate::core::types::{ParseTier, ParsedDocument};
use crate::engine::rag::tokenize_for_fts;

pub const DEFAULT_MAX_CONCURRENT_JOBS: usize = 1;
const MAX_FINISHED_JOBS: usize = 256;
pub const DOC_SNAPSHOT_PAGE_IDX: u32 = u32::MAX;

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
    preload_radius: u32,
    active_book_id: Option<String>,
    visible_pages: HashSet<u32>,
    in_flight: HashSet<String>,
    finished_order: VecDeque<String>,
    jobs: HashMap<String, JobEntry>,
}

impl SchedulerInner {
    fn page_running(&self, book: &str, page: Option<u32>) -> bool {
        page.is_some()
            && self
                .in_flight
                .iter()
                .filter_map(|id| self.jobs.get(id))
                .any(|entry| entry.snapshot.book_id == book && entry.snapshot.page_idx == page)
    }

    fn is_terminal(s: JobStatus) -> bool {
        matches!(
            s,
            JobStatus::Completed | JobStatus::Failed | JobStatus::Canceled
        )
    }
    fn record_finished(&mut self, job_id: String) {
        self.finished_order.push_back(job_id);
        while self.finished_order.len() > MAX_FINISHED_JOBS {
            let Some(oldest) = self.finished_order.pop_front() else {
                break;
            };
            if !self.in_flight.contains(&oldest)
                && self
                    .jobs
                    .get(&oldest)
                    .is_some_and(|e| Self::is_terminal(e.snapshot.status))
            {
                self.jobs.remove(&oldest);
            }
        }
    }
    fn claim_entry(&mut self, id: &str, now: i64) -> Option<(JobSnapshot, CancellationToken)> {
        self.in_flight.insert(id.to_string());
        let e = self.jobs.get_mut(id)?;
        (e.snapshot.status, e.snapshot.updated_at_ms) = (JobStatus::Running, now);
        Some((e.snapshot.clone(), e.cancel_token.clone()))
    }
}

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
                preload_radius: 2,
                active_book_id: None,
                visible_pages: HashSet::new(),
                in_flight: HashSet::new(),
                finished_order: VecDeque::new(),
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

    pub fn submit(&self, spec: JobSpec) -> JobHandle {
        let (mut inner, now) = (self.lock_inner(), unix_now_ms());
        if let Some(ex) = inner.jobs.values_mut().find(|e| {
            matches!(e.snapshot.status, JobStatus::Queued | JobStatus::Running)
                && !e.cancel_token.is_cancelled()
                && e.snapshot.book_id == spec.book_id
                && e.snapshot.page_idx == spec.page_idx
                && e.snapshot.tier == spec.tier
                && e.snapshot.engine_id == spec.engine_id
                && (spec.page_idx.is_some() || e.snapshot.kind == spec.kind)
        }) {
            let upgraded =
                ex.snapshot.status == JobStatus::Queued && spec.priority < ex.snapshot.priority;
            if upgraded {
                ex.snapshot.priority = spec.priority;
                ex.snapshot.updated_at_ms = now;
            }
            let h = JobHandle {
                id: ex.snapshot.id.clone(),
                cancel_token: ex.cancel_token.clone(),
            };
            drop(inner);
            if upgraded {
                self.notify.notify_waiters();
            }
            return h;
        }
        let seq = inner.next_seq;
        inner.next_seq += 1;
        let (id, cancel_token) = (format!("job-{seq}"), CancellationToken::new());
        inner.jobs.insert(
            id.clone(),
            JobEntry {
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
            },
        );
        drop(inner);
        self.notify.notify_one();
        JobHandle { id, cancel_token }
    }

    pub fn update_viewport(&self, book_id: &str, visible_pages: &[u32]) {
        let (mut inner, now) = (self.lock_inner(), unix_now_ms());
        inner.active_book_id = Some(book_id.into());
        inner.visible_pages = visible_pages.iter().copied().collect();
        let SchedulerInner {
            jobs,
            visible_pages: vis,
            preload_radius,
            ..
        } = &mut *inner;
        let radius = *preload_radius;
        for e in jobs.values_mut() {
            if e.snapshot.status != JobStatus::Queued
                || e.snapshot.priority == JobPriority::P0Interactive
            {
                continue;
            }
            let Some(page) = e.snapshot.page_idx else {
                continue;
            };
            let next = if e.snapshot.book_id != book_id {
                e.snapshot.priority.max(JobPriority::P3BackgroundIndex)
            } else {
                page_priority(page, vis, false, radius)
            };
            if e.snapshot.priority != next {
                e.snapshot.priority = next;
                e.snapshot.updated_at_ms = now;
            }
        }
        drop(inner);
        self.notify.notify_waiters();
    }

    pub fn try_claim_next(&self) -> Option<(JobSnapshot, CancellationToken)> {
        let mut inner = self.lock_inner();
        if inner.in_flight.len() >= inner.max_concurrent {
            return None;
        }
        let best_id = inner
            .jobs
            .values()
            .filter(|e| {
                e.snapshot.status == JobStatus::Queued
                    && !e.cancel_token.is_cancelled()
                    && !inner.page_running(&e.snapshot.book_id, e.snapshot.page_idx)
            })
            .min_by_key(|e| (e.snapshot.priority, e.snapshot.kind as u8, e.snapshot.seq))
            .map(|e| e.snapshot.id.clone())?;
        inner.claim_entry(&best_id, unix_now_ms())
    }

    pub fn try_claim_next_leased(&self) -> Option<JobLease> {
        let (snapshot, cancel_token) = self.try_claim_next()?;
        Some(JobLease {
            scheduler: self.clone(),
            snapshot,
            cancel_token,
            released: false,
        })
    }

    pub fn claim_contiguous_pending_pages(
        &self,
        book_id: &str,
        engine_id: &str,
        tier: ParseTier,
        start_page: u32,
        max_pages: usize,
    ) -> Vec<JobLease> {
        if max_pages == 0 {
            return Vec::new();
        }
        let mut inner = self.lock_inner();
        let mut cands: Vec<(u32, JobPriority, u64, String)> = inner
            .jobs
            .values()
            .filter_map(|e| {
                let s = &e.snapshot;
                let p = s.page_idx?;
                (s.status == JobStatus::Queued
                    && !e.cancel_token.is_cancelled()
                    && s.book_id == book_id
                    && s.engine_id == engine_id
                    && s.tier == Some(tier)
                    && s.priority > JobPriority::P1VisiblePage
                    && !inner.page_running(book_id, s.page_idx)
                    && p >= start_page)
                    .then(|| (p, s.priority, s.seq, s.id.clone()))
            })
            .collect();
        cands.sort_unstable();
        let (now, mut expected, mut leases) = (unix_now_ms(), start_page, Vec::new());
        for (page, _, _, id) in cands {
            if leases.len() >= max_pages || page > expected {
                break;
            }
            if page < expected {
                continue;
            }
            if let Some((snapshot, cancel_token)) = inner.claim_entry(&id, now) {
                leases.push(JobLease {
                    scheduler: self.clone(),
                    snapshot,
                    cancel_token,
                    released: false,
                });
            }
            expected = page.saturating_add(1);
        }
        leases
    }

    pub async fn claim_next_leased(&self) -> JobLease {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(lease) = self.try_claim_next_leased() {
                return lease;
            }
            notified.await;
        }
    }

    pub fn release_slot(&self, job_id: &str) -> bool {
        let mut inner = self.lock_inner();
        let removed = inner.in_flight.remove(job_id);
        if removed {
            if let Some(entry) = inner.jobs.get_mut(job_id) {
                if entry.snapshot.status == JobStatus::Running {
                    entry.snapshot.status = JobStatus::Canceled;
                    entry.snapshot.updated_at_ms = unix_now_ms();
                    entry.cancel_token.cancel();
                }
            }
            inner.record_finished(job_id.into());
        }
        drop(inner);
        if removed {
            self.notify.notify_waiters();
        }
        removed
    }

    fn finish_job(&self, job_id: &str, error: Option<String>) -> bool {
        let mut inner = self.lock_inner();
        let released = inner.in_flight.remove(job_id);
        let ok = match inner.jobs.get_mut(job_id) {
            Some(e) if e.snapshot.status == JobStatus::Canceled => false,
            Some(e) => {
                e.snapshot.status = if error.is_some() {
                    JobStatus::Failed
                } else {
                    JobStatus::Completed
                };
                if error.is_some() {
                    e.snapshot.error = error;
                }
                e.snapshot.updated_at_ms = unix_now_ms();
                true
            }
            None => false,
        };
        if ok || released {
            inner.record_finished(job_id.into());
        }
        drop(inner);
        if ok || released {
            self.notify.notify_waiters();
        }
        ok
    }

    pub fn mark_completed(&self, job_id: &str) -> bool {
        self.finish_job(job_id, None)
    }
    pub fn mark_failed(&self, job_id: &str, error: impl Into<String>) -> bool {
        self.finish_job(job_id, Some(error.into()))
    }

    fn cancel_matching(&self, pred: impl Fn(&JobSnapshot) -> bool) -> usize {
        let (mut inner, now, mut done, mut count) =
            (self.lock_inner(), unix_now_ms(), Vec::new(), 0);
        let SchedulerInner {
            jobs, in_flight, ..
        } = &mut *inner;
        for e in jobs.values_mut() {
            if pred(&e.snapshot)
                && matches!(e.snapshot.status, JobStatus::Queued | JobStatus::Running)
            {
                (e.snapshot.status, e.snapshot.updated_at_ms) = (JobStatus::Canceled, now);
                e.cancel_token.cancel();
                // Keep `in_flight` slot occupied until the winding-down worker releases it.
                if !in_flight.contains(&e.snapshot.id) {
                    done.push(e.snapshot.id.clone());
                }
                count += 1;
            }
        }
        for id in done {
            inner.record_finished(id);
        }
        drop(inner);
        if count > 0 {
            self.notify.notify_waiters();
        }
        count
    }

    pub fn cancel(&self, job_id: &str) -> bool {
        self.cancel_matching(|s| s.id == job_id) > 0
    }
    pub fn cancel_book(&self, book_id: &str) -> usize {
        self.cancel_matching(|s| s.book_id == book_id)
    }
    pub fn cancel_page_jobs(&self, book_id: &str, page_idx: u32) -> usize {
        self.cancel_matching(|s| s.book_id == book_id && s.page_idx == Some(page_idx))
    }
    pub fn cancel_ocr_jobs(&self) -> usize {
        self.cancel_matching(|s| {
            matches!(
                s.kind,
                JobKind::FlashPreIndex | JobKind::StandardRefine | JobKind::AdvancedRefine
            )
        })
    }

    pub fn list_jobs(&self) -> Vec<JobSnapshot> {
        let mut out: Vec<JobSnapshot> = self
            .lock_inner()
            .jobs
            .values()
            .map(|e| e.snapshot.clone())
            .collect();
        out.sort_by_key(|s| {
            (
                match s.status {
                    JobStatus::Running => 0_u8,
                    JobStatus::Queued => 1,
                    JobStatus::Failed => 2,
                    JobStatus::Completed => 3,
                    JobStatus::Canceled => 4,
                },
                s.priority,
                s.seq,
            )
        });
        out
    }
}

fn page_priority(page: u32, vis: &HashSet<u32>, empty: bool, radius: u32) -> JobPriority {
    if vis.contains(&page) || (empty && page == 0) {
        JobPriority::P1VisiblePage
    } else if vis.iter().any(|&vp| vp.abs_diff(page) <= radius) {
        JobPriority::P2AdjacentPreload
    } else {
        JobPriority::P3BackgroundIndex
    }
}

fn submit_page_pass(
    scheduler: &PriorityScheduler,
    book_id: &str,
    pages: impl Iterator<Item = u32>,
    visible_pages: &[u32],
    tier: ParseTier,
    engine_id: &str,
    refine_label: bool,
) -> Vec<JobHandle> {
    let (vis, radius) = (
        visible_pages.iter().copied().collect(),
        scheduler.lock_inner().preload_radius,
    );
    let kind = match tier {
        ParseTier::Flash => JobKind::FlashPreIndex,
        ParseTier::Advanced => JobKind::AdvancedRefine,
        _ => JobKind::StandardRefine,
    };
    pages
        .map(|page| {
            let label = if tier == ParseTier::Flash {
                format!("第 {} 页预索引（预览·待精排）", page + 1)
            } else if refine_label {
                format!("第 {} 页精排（{}）", page + 1, tier.as_str())
            } else {
                format!("第 {} 页解析（{}）", page + 1, tier.as_str())
            };
            scheduler.submit(JobSpec {
                book_id: book_id.into(),
                page_idx: Some(page),
                priority: page_priority(page, &vis, visible_pages.is_empty(), radius),
                kind,
                tier: Some(tier),
                engine_id: engine_id.into(),
                label,
            })
        })
        .collect()
}

pub fn enqueue_flash_then_refine(
    scheduler: &PriorityScheduler,
    book_id: &str,
    page_count: u32,
    visible_pages: &[u32],
    refine_tier: ParseTier,
    engine_id: &str,
) -> Vec<JobHandle> {
    let mut handles = submit_page_pass(
        scheduler,
        book_id,
        0..page_count,
        visible_pages,
        ParseTier::Flash,
        engine_id,
        false,
    );
    if refine_tier != ParseTier::Flash {
        handles.extend(submit_page_pass(
            scheduler,
            book_id,
            0..page_count,
            visible_pages,
            refine_tier,
            engine_id,
            true,
        ));
    }
    handles
}

pub fn enqueue_pages_smart(
    scheduler: &PriorityScheduler,
    book_id: &str,
    page_count: u32,
    visible_pages: &[u32],
    target_tier: ParseTier,
    engine_id: &str,
    is_pdf: bool,
) -> Vec<JobHandle> {
    enqueue_missing_pages(
        scheduler,
        book_id,
        page_count,
        visible_pages,
        target_tier,
        engine_id,
        is_pdf,
        |_, _| true,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn enqueue_missing_pages(
    scheduler: &PriorityScheduler,
    book_id: &str,
    page_count: u32,
    visible_pages: &[u32],
    target_tier: ParseTier,
    engine_id: &str,
    is_pdf: bool,
    missing: impl Fn(ParseTier, u32) -> bool,
) -> Vec<JobHandle> {
    let refine = is_pdf && engine_id == "mineru_local" && target_tier != ParseTier::Flash;
    [ParseTier::Flash, target_tier][usize::from(!refine)..]
        .iter()
        .flat_map(|&tier| {
            submit_page_pass(
                scheduler,
                book_id,
                (0..page_count).filter(|&page| missing(tier, page)),
                visible_pages,
                tier,
                engine_id,
                refine,
            )
        })
        .collect()
}

pub struct ParseCommit {
    pub cancel: CancellationToken,
    pub settings_key: String,
    pub requested_tier: ParseTier,
    pub manual: bool,
}

pub async fn persist_parsed_document(
    db: &DbHandle,
    doc: &ParsedDocument,
    raw_middle_json: &[u8],
) -> Result<usize, DbError> {
    Ok(persist_parse_result(db, doc, raw_middle_json, None)
        .await?
        .unwrap_or_default())
}

pub async fn persist_parse_result(
    db: &DbHandle,
    doc: &ParsedDocument,
    raw_middle_json: &[u8],
    check: Option<ParseCommit>,
) -> Result<Option<usize>, DbError> {
    if doc.pages.is_empty() && raw_middle_json.is_empty() {
        return Ok(Some(0));
    }
    let (now, book_id, tier, engine_id, schema_version, pages, raw) = (
        unix_now_ms(),
        doc.doc_id.clone(),
        doc.tier.as_str().to_string(),
        doc.engine_id.clone(),
        doc.schema_version.clone(),
        doc.pages.clone(),
        raw_middle_json.to_vec(),
    );
    let (compressed_snapshot, prepared_pages, total_blocks) =
        tokio::task::spawn_blocking(move || -> Result<_, DbError> {
            let snap = (!pages.is_empty() && !raw.is_empty())
                .then(|| {
                    let pidx = if pages.len() == 1 {
                        pages[0].page_idx
                    } else {
                        DOC_SNAPSHOT_PAGE_IDX
                    };
                    crate::core::db::compress_zstd(&raw)
                        .map(|z| (pidx, tier, engine_id, schema_version, z))
                })
                .transpose()?;
            let (mut total, mut prepared) = (0usize, Vec::with_capacity(pages.len()));
            for page in pages {
                let mut rows = Vec::with_capacity(page.blocks.len());
                for blk in page.blocks {
                    rows.push(ParsedBlockRow {
                        id: blk.id,
                        book_id: book_id.clone(),
                        page_idx: page.page_idx,
                        block_index: blk.index,
                        block_type: blk.block_type.as_str().into(),
                        bbox_json: serde_json::to_string(&blk.bbox)
                            .map_err(|e| DbError::Json(e.to_string()))?,
                        tokenized_text: if blk.text.trim().is_empty() {
                            String::new()
                        } else {
                            tokenize_for_fts(&blk.text)
                        },
                        text: blk.text,
                        content_html: blk.content_html,
                        latex: blk.latex,
                        image_path: blk.image_path,
                        level: blk.level,
                        rotation_deg: blk.rotation_deg,
                    });
                }
                total += rows.len();
                prepared.push((page.page_idx, rows));
            }
            Ok((snap, prepared, total))
        })
        .await
        .map_err(|e| DbError::ActorPanic(e.to_string()))??;
    let book_id = doc.doc_id.clone();
    db.call(move |conn| {
        let canceled = || check.as_ref().is_some_and(|c| c.cancel.is_cancelled());
        if canceled() {
            return Ok(None);
        }
        let tx = conn.transaction()?;
        if let Some(c) = check.as_ref() {
            let mut latest = tx.prepare_cached("SELECT EXISTS (SELECT 1 FROM tasks WHERE book_id = ?1 AND page_idx = ?2 AND kind = 'ocr_completion' AND status = 'manual' AND payload_json = ?3)")?;
            let meta = serde_json::to_string(&c.settings_key).map_err(|e| DbError::Json(e.to_string()))?;
            for (page, _) in &prepared_pages {
                if !c.manual && latest.query_row(params![book_id, page, meta], |r| r.get::<_, bool>(0))? {
                    return Ok(None);
                }
                let request = c.requested_tier.as_str();
                let id = format!("ocr-{book_id}-p{page}-{request}");
                tx.prepare_cached("INSERT INTO tasks (id, kind, book_id, page_idx, status, payload_json, created_at, updated_at) VALUES (?1, 'ocr_completion', ?2, ?3, ?4, ?5, ?6, ?6) ON CONFLICT(id) DO UPDATE SET status = excluded.status, payload_json = excluded.payload_json, updated_at = excluded.updated_at")?
                    .execute(params![id, book_id, page, if c.manual { "manual" } else { request }, meta, now])?;
            }
        }
        if let Some((pidx, tier, engine_id, schema_version, compressed)) = compressed_snapshot {
            tx.prepare_cached(
                "INSERT INTO parse_snapshots (book_id, page_idx, tier, engine_id, schema_version, payload_zstd, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(book_id, page_idx, tier, engine_id) DO UPDATE SET schema_version = excluded.schema_version, payload_zstd = excluded.payload_zstd, updated_at = excluded.updated_at",
            )?.execute(params![book_id, pidx, tier, engine_id, schema_version, compressed, now])?;
        }
        replace_book_blocks_tx(&tx, &book_id, &prepared_pages)?;
        if canceled() {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(total_blocks))
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{BlockType, DocumentBlock, NormalizedRect, ParsedPage};

    impl PriorityScheduler {
        fn set_max_concurrent(&self, limit: usize) {
            self.lock_inner().max_concurrent = limit.max(1);
            self.notify.notify_waiters();
        }
        fn running_count(&self) -> usize {
            self.lock_inner().in_flight.len()
        }
        fn get_job(&self, job_id: &str) -> Option<JobSnapshot> {
            self.lock_inner()
                .jobs
                .get(job_id)
                .map(|e| e.snapshot.clone())
        }
        fn clear_finished(&self) -> usize {
            let mut inner = self.lock_inner();
            let (before, in_flight) = (inner.jobs.len(), inner.in_flight.clone());
            inner.jobs.retain(|id, e| {
                in_flight.contains(id)
                    || matches!(e.snapshot.status, JobStatus::Queued | JobStatus::Running)
            });
            inner.finished_order.clear();
            before - inner.jobs.len()
        }
    }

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
    fn scheduler_set_max_concurrent_updates_cap_dynamically() {
        let sched = PriorityScheduler::default();
        assert_eq!(sched.max_concurrent(), DEFAULT_MAX_CONCURRENT_JOBS);

        for page in 0..3 {
            sched.submit(JobSpec {
                book_id: "b1".into(),
                page_idx: Some(page),
                priority: JobPriority::P1VisiblePage,
                kind: JobKind::StandardRefine,
                tier: Some(ParseTier::Standard),
                engine_id: "ovis_ocr3".into(),
                label: format!("p{page}"),
            });
        }

        let (j1, _) = sched.try_claim_next().unwrap();
        assert!(sched.try_claim_next().is_none());

        sched.set_max_concurrent(2);
        assert_eq!(sched.max_concurrent(), 2);
        let (j2, _) = sched.try_claim_next().expect("second slot unlocked");
        assert_eq!(sched.running_count(), 2);
        assert!(sched.try_claim_next().is_none());

        sched.set_max_concurrent(0); // clamps to 1
        assert_eq!(sched.max_concurrent(), 1);
        assert!(sched.mark_completed(&j1.id));
        assert!(sched.try_claim_next().is_none());
        assert!(sched.mark_completed(&j2.id));
        assert!(sched.try_claim_next().is_some());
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
        #[cfg(target_os = "macos")]
        assert!(rows[0].tokenized_text.contains("注意力"));
        #[cfg(not(target_os = "macos"))]
        assert!(rows[0].tokenized_text.contains("注意") && rows[0].tokenized_text.contains("意力"));

        for short_q in ["深度", "注意", "优化"] {
            let hits =
                crate::engine::rag::hybrid_retrieve(&db, Some("book-cjk".into()), short_q, 5)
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

    #[test]
    fn smart_enqueue_dedup_cancel_page_and_contiguous_batching() {
        let s_ovis = PriorityScheduler::new(1);
        let h_ovis = enqueue_pages_smart(
            &s_ovis,
            "b-o",
            3,
            &[0],
            ParseTier::Standard,
            "ovis_ocr3",
            true,
        );
        assert_eq!(h_ovis.len(), 3, "ovis_ocr3 PDF must enqueue single pass");
        let h_img = enqueue_pages_smart(
            &s_ovis,
            "b-i",
            1,
            &[0],
            ParseTier::Standard,
            "mineru_local",
            false,
        );
        assert_eq!(h_img.len(), 1, "non-PDF image must enqueue single pass");
        let h_mineru = enqueue_pages_smart(
            &s_ovis,
            "b-m",
            2,
            &[0],
            ParseTier::Standard,
            "mineru_local",
            true,
        );
        assert_eq!(h_mineru.len(), 4, "mineru_local PDF keeps Flash+Refine");

        // Deduplication upgrades priority without creating a duplicate job.
        let low = s_ovis.submit(JobSpec {
            book_id: "dup".into(),
            page_idx: Some(2),
            priority: JobPriority::P3BackgroundIndex,
            kind: JobKind::StandardRefine,
            tier: Some(ParseTier::Standard),
            engine_id: "ovis_ocr3".into(),
            label: "low".into(),
        });
        let high = s_ovis.submit(JobSpec {
            book_id: "dup".into(),
            page_idx: Some(2),
            priority: JobPriority::P0Interactive,
            kind: JobKind::StandardRefine,
            tier: Some(ParseTier::Standard),
            engine_id: "ovis_ocr3".into(),
            label: "high".into(),
        });
        assert_eq!(low.id, high.id);
        assert_eq!(
            s_ovis.get_job(&low.id).unwrap().priority,
            JobPriority::P0Interactive
        );

        // cancel_page_jobs cancels only the targeted page (queued or running).
        let s_pg = PriorityScheduler::new(1);
        for p in 0..3 {
            s_pg.submit(JobSpec {
                book_id: "bp".into(),
                page_idx: Some(p),
                priority: JobPriority::P1VisiblePage,
                kind: JobKind::StandardRefine,
                tier: Some(ParseTier::Standard),
                engine_id: "ovis_ocr3".into(),
                label: format!("p{p}"),
            });
        }
        let running = s_pg.try_claim_next_leased().unwrap();
        assert_eq!(running.snapshot.page_idx, Some(0));
        assert_eq!(s_pg.cancel_page_jobs("bp", 0), 1);
        assert!(running.cancel_token.is_cancelled());
        assert_eq!(s_pg.cancel_page_jobs("bp", 2), 1);
        drop(running);
        let rem = s_pg.try_claim_next_leased().unwrap();
        assert_eq!(rem.snapshot.page_idx, Some(1));
        assert!(rem.mark_completed());

        // claim_contiguous_pending_pages stops at gaps and respects max_pages even while 1 slot is held.
        let s_batch = PriorityScheduler::new(1);
        for p in [0, 1, 2, 3, 5, 6] {
            s_batch.submit(JobSpec {
                book_id: "bm".into(),
                page_idx: Some(p),
                priority: JobPriority::P3BackgroundIndex,
                kind: JobKind::StandardRefine,
                tier: Some(ParseTier::Standard),
                engine_id: "mineru_local".into(),
                label: format!("p{p}"),
            });
        }
        let first = s_batch.try_claim_next_leased().unwrap();
        assert_eq!(first.snapshot.page_idx, Some(0));
        let extra =
            s_batch.claim_contiguous_pending_pages("bm", "mineru_local", ParseTier::Standard, 1, 2);
        let pages: Vec<u32> = extra.iter().filter_map(|l| l.snapshot.page_idx).collect();
        assert_eq!(pages, vec![1, 2]);
        let next =
            s_batch.claim_contiguous_pending_pages("bm", "mineru_local", ParseTier::Standard, 3, 8);
        let next_pages: Vec<u32> = next.iter().filter_map(|l| l.snapshot.page_idx).collect();
        assert_eq!(next_pages, vec![3], "must stop at gap (missing page 4)");
        assert!(first.mark_completed());
        for l in extra.into_iter().chain(next) {
            assert!(l.mark_completed());
        }
        assert_eq!(s_batch.running_count(), 0);
    }
}
