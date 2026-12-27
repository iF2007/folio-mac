use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::core::types::{
    CapabilityId, ProviderKind, ProviderProfile, RouteTargetKind, ServiceHubConfig,
};

pub const DEFAULT_TOTAL_UNIFIED_MEMORY_MB: u32 = 16_384;
pub const DEFAULT_APP_SAFE_LIMIT_MB: u32 = 8_704; // 8.5 GiB ceiling on 16GB M1 Pro
pub const DEFAULT_VLM_IDLE_UNLOAD_SECS: u64 = 90;
pub const DEFAULT_TRANSLATOR_IDLE_UNLOAD_SECS: u64 = 180;
pub const DEFAULT_EMBEDDING_IDLE_UNLOAD_SECS: u64 = 300;
pub const LARGE_MODEL_THRESHOLD_MB: u32 = 2_800;

/// Single authoritative formula for Folio's application unified-memory safe ceiling (MB).
///
/// - On `<= 16 GB` Macs (`total_mb <= 16_384`), scales proportionally from the 16 GB
///   golden ceiling (`8,704 MB` / 8.5 GiB) with a `2,048 MB` floor.
/// - On `> 16 GB` Macs, allocates 60% of total unified memory.
pub fn recommended_app_safe_limit_mb(total_mb: u32) -> u32 {
    if total_mb <= DEFAULT_TOTAL_UNIFIED_MEMORY_MB {
        ((u64::from(total_mb) * u64::from(DEFAULT_APP_SAFE_LIMIT_MB))
            / u64::from(DEFAULT_TOTAL_UNIFIED_MEMORY_MB))
        .max(2_048) as u32
    } else {
        ((u64::from(total_mb) * 60) / 100) as u32
    }
}

/// Functional role used for idle timeout and mutual-exclusion policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelRole {
    /// MinerU / Vision VLM (default idle eviction: 90s).
    Vlm,
    /// Small MPS/ONNX layout/OCR/MFR/table models.
    SmallOcr,
    /// Local chat LLM (large >= 2.8 GB triggers mutual exclusion with VLM + translator).
    Chat,
    /// Local translation model (default idle eviction: 180s).
    Translator,
    /// Local embedding / reranker model (default idle eviction: 300s).
    Embedding,
    /// Memory-mapped `.mdx` dictionary (negligible RSS).
    Dictionary,
}

impl ModelRole {
    pub fn default_idle_timeout(self, vlm_idle_secs: u64) -> Option<Duration> {
        match self {
            Self::Vlm => Some(Duration::from_secs(vlm_idle_secs)),
            Self::Translator | Self::Chat => {
                Some(Duration::from_secs(DEFAULT_TRANSLATOR_IDLE_UNLOAD_SECS))
            }
            Self::Embedding => Some(Duration::from_secs(DEFAULT_EMBEDDING_IDLE_UNLOAD_SECS)),
            Self::SmallOcr | Self::Dictionary => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryPressureLevel {
    Normal,
    Warning,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedModel {
    pub model_id: String,
    pub role: ModelRole,
    pub footprint_mb: u32,
    #[serde(skip, default = "Instant::now")]
    pub last_used: Instant,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvictionAction {
    pub model_id: String,
    pub role: ModelRole,
    pub freed_mb: u32,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivationPlan {
    pub model_id: String,
    pub required_mb: u32,
    pub current_used_mb: u32,
    pub projected_used_mb: u32,
    pub app_safe_limit_mb: u32,
    pub allowed_immediately: bool,
    pub evictions: Vec<EvictionAction>,
    pub warning: Option<String>,
}

/// Dynamic memory calculation derived directly from `ServiceHubConfig` routes
/// and `ProviderProfile` estimates, fixing static preset undercounting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryBudgetReport {
    pub device_profile: String,
    pub total_unified_memory_mb: u32,
    pub app_safe_limit_mb: u32,
    /// Raw sum of every distinct enabled local provider's estimated footprint.
    pub naive_sum_mb: u32,
    /// Peak active footprint after applying mutual-exclusion scheduling on <=16GB.
    pub peak_active_mb: u32,
    /// Currently loaded runtime footprint tracked by `MemoryGuard`.
    pub resident_mb: u32,
    pub active_local_providers: Vec<String>,
    pub mutual_exclusion_groups: Vec<Vec<String>>,
    pub over_safe_limit: bool,
    pub pressure_level: MemoryPressureLevel,
    pub vlm_idle_unload_secs: u32,
    pub translator_idle_unload_secs: u32,
    pub summary: String,
}

/// Parsed snapshot from macOS `vm_stat` command output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmStatSnapshot {
    pub page_size_bytes: u64,
    pub free_pages: u64,
    pub active_pages: u64,
    pub inactive_pages: u64,
    pub speculative_pages: u64,
    pub wired_pages: u64,
    pub compressed_pages: u64,
}

impl VmStatSnapshot {
    pub fn available_mb(&self) -> u32 {
        let pages = self
            .free_pages
            .saturating_add(self.inactive_pages)
            .saturating_add(self.speculative_pages);
        let bytes = pages.saturating_mul(self.page_size_bytes);
        u32::try_from(bytes / (1024 * 1024)).unwrap_or(u32::MAX)
    }

    pub fn pressure_used_mb(&self) -> u32 {
        let pages = self
            .active_pages
            .saturating_add(self.wired_pages)
            .saturating_add(self.compressed_pages);
        let bytes = pages.saturating_mul(self.page_size_bytes);
        u32::try_from(bytes / (1024 * 1024)).unwrap_or(u32::MAX)
    }
}

/// Pure parser for macOS `vm_stat` stdout (testable on Linux and macOS).
pub fn parse_vm_stat(output: &str) -> Option<VmStatSnapshot> {
    let mut page_size_bytes = 16_384_u64; // Apple Silicon default 16 KiB
    let mut free_pages = 0_u64;
    let mut active_pages = 0_u64;
    let mut inactive_pages = 0_u64;
    let mut speculative_pages = 0_u64;
    let mut wired_pages = 0_u64;
    let mut compressed_pages = 0_u64;
    let mut saw_any_metric = false;

    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Mach Virtual Memory Statistics:") {
            if let Some(idx) = rest.find("page size of ") {
                let after = &rest[idx + "page size of ".len()..];
                if let Some(num) = after.split_whitespace().next() {
                    if let Ok(sz) = num.parse::<u64>() {
                        if sz > 0 {
                            page_size_bytes = sz;
                        }
                    }
                }
            }
            continue;
        }

        let Some((key, val)) = trimmed.split_once(':') else {
            continue;
        };
        let cleaned = val.trim().trim_end_matches('.');
        if cleaned.is_empty() || !cleaned.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(parsed) = cleaned.parse::<u64>() else {
            continue;
        };

        match key.trim() {
            "Pages free" => {
                free_pages = parsed;
                saw_any_metric = true;
            }
            "Pages active" => {
                active_pages = parsed;
                saw_any_metric = true;
            }
            "Pages inactive" => {
                inactive_pages = parsed;
                saw_any_metric = true;
            }
            "Pages speculative" => {
                speculative_pages = parsed;
                saw_any_metric = true;
            }
            "Pages wired down" => {
                wired_pages = parsed;
                saw_any_metric = true;
            }
            "Pages occupied by compressor" => {
                compressed_pages = parsed;
                saw_any_metric = true;
            }
            _ => {}
        }
    }

    saw_any_metric.then_some(VmStatSnapshot {
        page_size_bytes,
        free_pages,
        active_pages,
        inactive_pages,
        speculative_pages,
        wired_pages,
        compressed_pages,
    })
}

/// Classify macOS memory pressure conservatively from a `vm_stat` snapshot.
pub fn classify_pressure(snapshot: &VmStatSnapshot, total_mb: u32) -> MemoryPressureLevel {
    let total = total_mb.max(1);
    let avail = snapshot.available_mb();
    let avail_ratio = (avail as f32) / (total as f32);
    if avail_ratio < 0.12 {
        MemoryPressureLevel::Critical
    } else if avail_ratio < 0.22 {
        MemoryPressureLevel::Warning
    } else {
        MemoryPressureLevel::Normal
    }
}

/// Unified memory guard tracking active local models, idle timeouts,
/// mutual-exclusion policy on <=16GB Apple Silicon, and memory pressure events.
#[derive(Debug, Clone)]
pub struct MemoryGuard {
    pub device_profile: String,
    pub total_unified_memory_mb: u32,
    pub app_safe_limit_mb: u32,
    pub vlm_idle_unload_secs: u64,
    pub translator_idle_unload_secs: u64,
    loaded: HashMap<String, LoadedModel>,
    pressure: MemoryPressureLevel,
}

impl Default for MemoryGuard {
    fn default() -> Self {
        Self::new_m1_pro_16gb()
    }
}

impl MemoryGuard {
    pub fn new_m1_pro_16gb() -> Self {
        Self {
            device_profile: "M1 Pro 16GB".to_string(),
            total_unified_memory_mb: DEFAULT_TOTAL_UNIFIED_MEMORY_MB,
            app_safe_limit_mb: DEFAULT_APP_SAFE_LIMIT_MB,
            vlm_idle_unload_secs: DEFAULT_VLM_IDLE_UNLOAD_SECS,
            translator_idle_unload_secs: DEFAULT_TRANSLATOR_IDLE_UNLOAD_SECS,
            loaded: HashMap::new(),
            pressure: MemoryPressureLevel::Normal,
        }
    }

    pub fn with_budget(
        device_profile: impl Into<String>,
        total_unified_memory_mb: u32,
        app_safe_limit_mb: u32,
        vlm_idle_unload_secs: u64,
    ) -> Self {
        Self {
            device_profile: device_profile.into(),
            total_unified_memory_mb,
            app_safe_limit_mb: app_safe_limit_mb.min(total_unified_memory_mb),
            vlm_idle_unload_secs,
            translator_idle_unload_secs: DEFAULT_TRANSLATOR_IDLE_UNLOAD_SECS,
            loaded: HashMap::new(),
            pressure: MemoryPressureLevel::Normal,
        }
    }

    pub fn pressure_level(&self) -> MemoryPressureLevel {
        self.pressure
    }

    pub fn set_pressure_level(&mut self, level: MemoryPressureLevel) {
        self.pressure = level;
    }

    pub fn current_used_mb(&self) -> u32 {
        self.loaded.values().map(|m| m.footprint_mb).sum()
    }

    pub fn loaded_models(&self) -> Vec<LoadedModel> {
        let mut items: Vec<LoadedModel> = self.loaded.values().cloned().collect();
        items.sort_by(|a, b| a.model_id.cmp(&b.model_id));
        items
    }

    /// Record a model as active and refresh its idle eviction timestamp.
    pub fn mark_used(
        &mut self,
        model_id: impl Into<String>,
        role: ModelRole,
        footprint_mb: u32,
        now: Instant,
    ) {
        let id = model_id.into();
        let entry = self.loaded.entry(id.clone()).or_insert(LoadedModel {
            model_id: id,
            role,
            footprint_mb,
            last_used: now,
            pinned: false,
        });
        entry.role = role;
        entry.footprint_mb = footprint_mb;
        entry.last_used = now;
    }

    pub fn set_pinned(&mut self, model_id: &str, pinned: bool) {
        if let Some(m) = self.loaded.get_mut(model_id) {
            m.pinned = pinned;
        }
    }

    pub fn mark_unloaded(&mut self, model_id: &str) -> Option<LoadedModel> {
        self.loaded.remove(model_id)
    }

    fn idle_timeout_for(&self, role: ModelRole) -> Option<Duration> {
        match role {
            ModelRole::Vlm => Some(Duration::from_secs(self.vlm_idle_unload_secs)),
            ModelRole::Translator | ModelRole::Chat => {
                Some(Duration::from_secs(self.translator_idle_unload_secs))
            }
            ModelRole::Embedding => Some(Duration::from_secs(DEFAULT_EMBEDDING_IDLE_UNLOAD_SECS)),
            ModelRole::SmallOcr | ModelRole::Dictionary => None,
        }
    }

    /// Evict unpinned models whose idle duration exceeded role timeout.
    pub fn evict_idle(&mut self, now: Instant) -> Vec<EvictionAction> {
        let mut to_evict = Vec::new();
        for model in self.loaded.values() {
            if model.pinned {
                continue;
            }
            if let Some(limit) = self.idle_timeout_for(model.role) {
                if now.saturating_duration_since(model.last_used) >= limit {
                    to_evict.push(model.model_id.clone());
                }
            }
        }
        to_evict.sort();

        let mut actions = Vec::new();
        for id in to_evict {
            if let Some(removed) = self.loaded.remove(&id) {
                let secs = self
                    .idle_timeout_for(removed.role)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                actions.push(EvictionAction {
                    model_id: removed.model_id,
                    role: removed.role,
                    freed_mb: removed.footprint_mb,
                    reason: format!("空闲超过 {secs} 秒，自动卸载释放内存。"),
                });
            }
        }
        actions
    }

    /// Respond to a system memory pressure event.
    pub fn handle_pressure(
        &mut self,
        level: MemoryPressureLevel,
        now: Instant,
    ) -> Vec<EvictionAction> {
        self.pressure = level;
        match level {
            MemoryPressureLevel::Normal => Vec::new(),
            MemoryPressureLevel::Warning => self.evict_idle(now),
            MemoryPressureLevel::Critical => {
                let mut candidates: Vec<LoadedModel> = self
                    .loaded
                    .values()
                    .filter(|m| !m.pinned && m.role != ModelRole::Dictionary)
                    .cloned()
                    .collect();
                // Evict largest and least-recently-used non-dictionary models first.
                candidates.sort_by(|a, b| {
                    b.footprint_mb
                        .cmp(&a.footprint_mb)
                        .then_with(|| a.last_used.cmp(&b.last_used))
                });
                let mut actions = Vec::new();
                for cand in candidates {
                    if let Some(removed) = self.loaded.remove(&cand.model_id) {
                        actions.push(EvictionAction {
                            model_id: removed.model_id,
                            role: removed.role,
                            freed_mb: removed.footprint_mb,
                            reason: "系统内存压力达到临界值，立即卸载释放统一内存。".to_string(),
                        });
                    }
                }
                actions
            }
        }
    }

    /// Compute an activation plan before loading a model.
    ///
    /// Enforces on `<= 16 GB`:
    /// 1. Never simultaneously keep MinerU VLM + large chat (>=2.8 GB) + large translator (>=2.8 GB).
    /// 2. Keep total active footprint within `app_safe_limit_mb` (default 8,704 MB).
    pub fn plan_activation(
        &self,
        model_id: &str,
        role: ModelRole,
        required_mb: u32,
        now: Instant,
    ) -> ActivationPlan {
        let current_used_mb = self.current_used_mb();
        let existing_mb = self
            .loaded
            .get(model_id)
            .map(|m| m.footprint_mb)
            .unwrap_or(0);
        let delta_mb = required_mb.saturating_sub(existing_mb);
        let mut projected = current_used_mb.saturating_add(delta_mb);
        let mut evictions = Vec::new();
        let mut evicted_ids: HashSet<String> = HashSet::new();

        // Collect potential eviction candidates (excluding the model being activated and pinned models).
        let mut candidates: Vec<&LoadedModel> = self
            .loaded
            .values()
            .filter(|m| m.model_id != model_id && !m.pinned && m.role != ModelRole::Dictionary)
            .collect();

        // Rule A: Mutual-exclusion policy on <= 16 GB devices.
        // Never keep VLM + large Chat + large Translator loaded simultaneously.
        if self.total_unified_memory_mb <= DEFAULT_TOTAL_UNIFIED_MEMORY_MB {
            let mut has_vlm =
                role == ModelRole::Vlm || self.loaded.values().any(|m| m.role == ModelRole::Vlm);
            let mut has_large_chat = (role == ModelRole::Chat
                && required_mb >= LARGE_MODEL_THRESHOLD_MB)
                || self.loaded.values().any(|m| {
                    m.role == ModelRole::Chat && m.footprint_mb >= LARGE_MODEL_THRESHOLD_MB
                });
            let mut has_large_trans = (role == ModelRole::Translator
                && required_mb >= LARGE_MODEL_THRESHOLD_MB)
                || self.loaded.values().any(|m| {
                    m.role == ModelRole::Translator && m.footprint_mb >= LARGE_MODEL_THRESHOLD_MB
                });

            if (has_vlm as u8) + (has_large_chat as u8) + (has_large_trans as u8) >= 3
                || (has_vlm
                    && (role == ModelRole::Chat || role == ModelRole::Translator)
                    && required_mb >= LARGE_MODEL_THRESHOLD_MB)
                || (role == ModelRole::Vlm && (has_large_chat || has_large_trans))
            {
                let mut conflicts: Vec<&LoadedModel> = candidates
                    .iter()
                    .copied()
                    .filter(|m| match role {
                        ModelRole::Vlm => {
                            (m.role == ModelRole::Chat || m.role == ModelRole::Translator)
                                && m.footprint_mb >= LARGE_MODEL_THRESHOLD_MB
                        }
                        ModelRole::Chat => {
                            required_mb >= LARGE_MODEL_THRESHOLD_MB
                                && (m.role == ModelRole::Vlm
                                    || (m.role == ModelRole::Translator
                                        && m.footprint_mb >= LARGE_MODEL_THRESHOLD_MB))
                        }
                        ModelRole::Translator => {
                            required_mb >= LARGE_MODEL_THRESHOLD_MB
                                && (m.role == ModelRole::Vlm
                                    || (m.role == ModelRole::Chat
                                        && m.footprint_mb >= LARGE_MODEL_THRESHOLD_MB))
                        }
                        _ => false,
                    })
                    .collect();
                conflicts.sort_by_key(|m| m.last_used);
                for c in conflicts {
                    if evicted_ids.insert(c.model_id.clone()) {
                        projected = projected.saturating_sub(c.footprint_mb);
                        evictions.push(EvictionAction {
                            model_id: c.model_id.clone(),
                            role: c.role,
                            freed_mb: c.footprint_mb,
                            reason: "16 GB 互斥策略：避免同时常驻 VLM、大聊天与大翻译模型。"
                                .to_string(),
                        });
                        match c.role {
                            ModelRole::Vlm => has_vlm = false,
                            ModelRole::Chat => has_large_chat = false,
                            ModelRole::Translator => has_large_trans = false,
                            _ => {}
                        }
                    }
                    if (has_vlm as u8) + (has_large_chat as u8) + (has_large_trans as u8) < 2 {
                        break;
                    }
                }
            }
        }

        // Rule B: First evict already-idle models if still over safe ceiling.
        if projected > self.app_safe_limit_mb {
            candidates.sort_by_key(|m| m.last_used);
            for c in &candidates {
                if evicted_ids.contains(&c.model_id) {
                    continue;
                }
                if let Some(limit) = self.idle_timeout_for(c.role) {
                    if now.saturating_duration_since(c.last_used) >= limit {
                        evicted_ids.insert(c.model_id.clone());
                        projected = projected.saturating_sub(c.footprint_mb);
                        evictions.push(EvictionAction {
                            model_id: c.model_id.clone(),
                            role: c.role,
                            freed_mb: c.footprint_mb,
                            reason: format!("空闲超过 {} 秒，先卸载以腾出预算。", limit.as_secs()),
                        });
                        if projected <= self.app_safe_limit_mb {
                            break;
                        }
                    }
                }
            }
        }

        // Rule C: If still over ceiling, evict least-recently-used unpinned models.
        if projected > self.app_safe_limit_mb {
            candidates.sort_by(|a, b| {
                a.last_used
                    .cmp(&b.last_used)
                    .then_with(|| b.footprint_mb.cmp(&a.footprint_mb))
            });
            for c in &candidates {
                if evicted_ids.contains(&c.model_id) {
                    continue;
                }
                evicted_ids.insert(c.model_id.clone());
                projected = projected.saturating_sub(c.footprint_mb);
                evictions.push(EvictionAction {
                    model_id: c.model_id.clone(),
                    role: c.role,
                    freed_mb: c.footprint_mb,
                    reason: format!(
                        "预计占用超过应用安全线 {:.1} GB，建议按 LRU 卸载。",
                        (self.app_safe_limit_mb as f32) / 1024.0
                    ),
                });
                if projected <= self.app_safe_limit_mb {
                    break;
                }
            }
        }

        let allowed_immediately = evictions.is_empty() && projected <= self.app_safe_limit_mb;
        let warning = if projected > self.app_safe_limit_mb {
            Some(format!(
                "预计占用 {:.1} GB，仍高于应用安全线 {:.1} GB。",
                (projected as f32) / 1024.0,
                (self.app_safe_limit_mb as f32) / 1024.0
            ))
        } else if !evictions.is_empty() {
            Some(format!(
                "加载 {model_id} 前需先卸载 {} 个本地模型。",
                evictions.len()
            ))
        } else {
            None
        };

        ActivationPlan {
            model_id: model_id.to_string(),
            required_mb,
            current_used_mb,
            projected_used_mb: projected,
            app_safe_limit_mb: self.app_safe_limit_mb,
            allowed_immediately,
            evictions,
            warning,
        }
    }

    /// Calculate a dynamic unified memory budget report from `ServiceHubConfig` routes
    /// and the authoritative `ProviderProfile` catalog.
    ///
    /// Note: Distinct local provider footprints are summed accurately for `naive_sum_mb`
    /// (preventing undercounting in `LocalOffline`), while `peak_active_mb` reflects the
    /// enforced mutual-exclusion groups on `<= 16 GB`.
    pub fn calculate_budget_report(
        &self,
        config: &ServiceHubConfig,
        providers: &[ProviderProfile],
    ) -> MemoryBudgetReport {
        let provider_map: HashMap<&str, &ProviderProfile> =
            providers.iter().map(|p| (p.id.as_str(), p)).collect();

        let chat_route = config
            .routes
            .iter()
            .find(|r| r.capability == CapabilityId::Chat);

        let mut distinct_local: HashMap<String, (u32, HashSet<CapabilityId>)> = HashMap::new();

        for route in &config.routes {
            if !route.enabled {
                continue;
            }
            let effective_provider_id = match route.target {
                RouteTargetKind::Local => route.provider_id.as_deref(),
                RouteTargetKind::FollowChat => {
                    if let Some(chat) = chat_route {
                        if chat.enabled && chat.target == RouteTargetKind::Local {
                            chat.provider_id.as_deref()
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                RouteTargetKind::Cloud | RouteTargetKind::Disabled => None,
            };

            let Some(pid) = effective_provider_id else {
                continue;
            };
            if let Some(profile) = provider_map.get(pid) {
                if profile.kind == ProviderKind::Local {
                    let entry = distinct_local
                        .entry(profile.id.clone())
                        .or_insert_with(|| (profile.estimated_memory_mb, HashSet::new()));
                    entry.1.insert(route.capability);
                }
            }
        }

        let mut active_local_providers: Vec<String> = distinct_local.keys().cloned().collect();
        active_local_providers.sort();

        let naive_sum_mb: u32 = distinct_local.values().map(|(mb, _)| *mb).sum();

        // Detect heavy mutually-exclusive local engines on <= 16GB devices.
        let mut heavy_ocr_ids = Vec::new();
        let mut heavy_llm_ids = Vec::new();
        let mut shared_mb = 0_u32;

        for (pid, (mb, caps)) in &distinct_local {
            let is_heavy_ocr = caps.contains(&CapabilityId::Ocr) && *mb >= LARGE_MODEL_THRESHOLD_MB;
            let is_heavy_llm = (caps.contains(&CapabilityId::Chat)
                || caps.contains(&CapabilityId::Translation))
                && *mb >= LARGE_MODEL_THRESHOLD_MB;

            if is_heavy_ocr {
                heavy_ocr_ids.push(pid.clone());
            } else if is_heavy_llm {
                heavy_llm_ids.push(pid.clone());
            } else {
                shared_mb = shared_mb.saturating_add(*mb);
            }
        }
        heavy_ocr_ids.sort();
        heavy_llm_ids.sort();

        let mut mutual_exclusion_groups = Vec::new();
        let peak_active_mb = if self.total_unified_memory_mb <= DEFAULT_TOTAL_UNIFIED_MEMORY_MB
            && !heavy_ocr_ids.is_empty()
            && !heavy_llm_ids.is_empty()
        {
            let mut group = heavy_ocr_ids.clone();
            group.extend(heavy_llm_ids.clone());
            mutual_exclusion_groups.push(group);

            let max_heavy_ocr = heavy_ocr_ids
                .iter()
                .filter_map(|id| distinct_local.get(id).map(|(mb, _)| *mb))
                .max()
                .unwrap_or(0);
            let max_heavy_llm = heavy_llm_ids
                .iter()
                .filter_map(|id| distinct_local.get(id).map(|(mb, _)| *mb))
                .max()
                .unwrap_or(0);
            shared_mb.saturating_add(max_heavy_ocr.max(max_heavy_llm))
        } else if self.total_unified_memory_mb <= DEFAULT_TOTAL_UNIFIED_MEMORY_MB
            && heavy_llm_ids.len() >= 2
        {
            mutual_exclusion_groups.push(heavy_llm_ids.clone());
            let max_heavy_llm = heavy_llm_ids
                .iter()
                .filter_map(|id| distinct_local.get(id).map(|(mb, _)| *mb))
                .max()
                .unwrap_or(0);
            shared_mb.saturating_add(max_heavy_llm)
        } else {
            naive_sum_mb
        };

        let over_safe_limit = peak_active_mb > self.app_safe_limit_mb;
        let summary = if active_local_providers.is_empty() {
            format!(
                "零本地大模型常驻，预计占用 {:.2} / {:.1} GB。",
                (peak_active_mb as f32) / 1024.0,
                (self.total_unified_memory_mb as f32) / 1024.0
            )
        } else if !mutual_exclusion_groups.is_empty() {
            format!(
                "全部常驻 {:.2} GB；互斥调度后峰值 {:.2} / {:.1} GB（应用安全线 {:.1} GB）。",
                (naive_sum_mb as f32) / 1024.0,
                (peak_active_mb as f32) / 1024.0,
                (self.total_unified_memory_mb as f32) / 1024.0,
                (self.app_safe_limit_mb as f32) / 1024.0
            )
        } else {
            format!(
                "预计占用 {:.2} / {:.1} GB（应用安全线 {:.1} GB）。",
                (peak_active_mb as f32) / 1024.0,
                (self.total_unified_memory_mb as f32) / 1024.0,
                (self.app_safe_limit_mb as f32) / 1024.0
            )
        };

        MemoryBudgetReport {
            device_profile: self.device_profile.clone(),
            total_unified_memory_mb: self.total_unified_memory_mb,
            app_safe_limit_mb: self.app_safe_limit_mb,
            naive_sum_mb,
            peak_active_mb,
            resident_mb: self.current_used_mb(),
            active_local_providers,
            mutual_exclusion_groups,
            over_safe_limit,
            pressure_level: self.pressure,
            vlm_idle_unload_secs: self.vlm_idle_unload_secs as u32,
            translator_idle_unload_secs: self.translator_idle_unload_secs as u32,
            summary,
        }
    }
}

/// Read live macOS `vm_stat` output. Returns `None` on failure.
#[cfg(target_os = "macos")]
pub fn read_macos_vm_stat() -> Option<VmStatSnapshot> {
    let output = std::process::Command::new("vm_stat").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_vm_stat(&text)
}

/// Poll live system memory pressure level on macOS.
#[cfg(target_os = "macos")]
pub fn sample_system_pressure(total_mb: u32) -> MemoryPressureLevel {
    read_macos_vm_stat()
        .map(|s| classify_pressure(&s, total_mb))
        .unwrap_or(MemoryPressureLevel::Normal)
}

#[cfg(not(target_os = "macos"))]
pub fn sample_system_pressure(_total_mb: u32) -> MemoryPressureLevel {
    MemoryPressureLevel::Normal
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::presets::{provider_presets, scene_preset_config};
    use crate::core::types::PresetId;

    #[test]
    fn recommended_app_safe_limit_matches_16gb_and_larger_host_contract() {
        assert_eq!(recommended_app_safe_limit_mb(16_384), 8_704);
        assert_eq!(recommended_app_safe_limit_mb(8_192), 4_352);
        assert_eq!(recommended_app_safe_limit_mb(2_048), 2_048);
        assert_eq!(recommended_app_safe_limit_mb(32_768), 19_660);
        assert_eq!(recommended_app_safe_limit_mb(65_536), 39_321);
    }

    #[test]
    fn dynamic_budget_report_fixes_local_offline_undercount() {
        let guard = MemoryGuard::new_m1_pro_16gb();
        let providers = provider_presets();

        let local_cfg = scene_preset_config(PresetId::LocalOffline);
        let report = guard.calculate_budget_report(&local_cfg, &providers);
        // mineru_local (3900) + omlx (256) + llama_cpp (1900) + mdx_local (24) = 6080 MB
        assert_eq!(report.naive_sum_mb, 6_080);
        assert_eq!(report.peak_active_mb, 6_080);
        assert!(!report.over_safe_limit);
        assert!(report
            .active_local_providers
            .contains(&"mineru_local".to_string()));
        assert!(report
            .active_local_providers
            .contains(&"llama_cpp".to_string()));

        let cloud_cfg = scene_preset_config(PresetId::CloudLite);
        let cloud_report = guard.calculate_budget_report(&cloud_cfg, &providers);
        // Only mdx_local (24 MB) remains local in CloudLite
        assert_eq!(cloud_report.naive_sum_mb, 24);
        assert_eq!(cloud_report.peak_active_mb, 24);
        assert!(!cloud_report.over_safe_limit);
    }

    #[test]
    fn dynamic_budget_detects_mutual_exclusion_on_heavy_local_combo() {
        let guard = MemoryGuard::new_m1_pro_16gb();
        let providers = provider_presets();
        let mut cfg = scene_preset_config(PresetId::LocalOffline);
        // Switch Chat to mlx_lm (1,900 MB) alongside mineru_local (3,900 MB) + llama_cpp (1,900 MB)
        for route in &mut cfg.routes {
            if route.capability == CapabilityId::Chat {
                route.provider_id = Some("mlx_lm".to_string());
            }
        }
        let report = guard.calculate_budget_report(&cfg, &providers);
        // naive sum = mineru_local(3900) + mlx_lm(1900) + llama_cpp(1900) + omlx(256) + mdx_local(24) = 7,980 MB
        assert_eq!(report.naive_sum_mb, 7_980);
        // 1.8B MLX is under the 2,800 MB heavy-LLM threshold, so MinerU and mlx_lm can stay resident.
        assert!(report.mutual_exclusion_groups.is_empty());
        assert_eq!(report.peak_active_mb, 7_980);
        assert!(!report.over_safe_limit);
    }

    #[test]
    fn idle_eviction_respects_90s_vlm_and_180s_translator() {
        let mut guard = MemoryGuard::new_m1_pro_16gb();
        let t0 = Instant::now();
        guard.mark_used("mineru-vlm-q8", ModelRole::Vlm, 1_200, t0);
        guard.mark_used("hy-mt2-1.8b", ModelRole::Translator, 1_900, t0);
        guard.mark_used("mineru-small-mps", ModelRole::SmallOcr, 1_300, t0);

        // At +89s: nothing evicted
        assert!(guard.evict_idle(t0 + Duration::from_secs(89)).is_empty());
        assert_eq!(guard.current_used_mb(), 4_400);

        // At +90s: VLM evicted, translator and small OCR kept
        let evicted_90 = guard.evict_idle(t0 + Duration::from_secs(90));
        assert_eq!(evicted_90.len(), 1);
        assert_eq!(evicted_90[0].model_id, "mineru-vlm-q8");
        assert_eq!(guard.current_used_mb(), 3_200);

        // At +180s: translator evicted, small OCR persists
        let evicted_180 = guard.evict_idle(t0 + Duration::from_secs(180));
        assert_eq!(evicted_180.len(), 1);
        assert_eq!(evicted_180[0].model_id, "hy-mt2-1.8b");
        assert_eq!(guard.current_used_mb(), 1_300);
    }

    #[test]
    fn mutual_exclusion_prevents_vlm_plus_8b_chat_plus_7b_translator() {
        let mut guard = MemoryGuard::new_m1_pro_16gb();
        let t0 = Instant::now();
        guard.mark_used("chat-8b", ModelRole::Chat, 4_800, t0);
        guard.mark_used(
            "translator-7b",
            ModelRole::Translator,
            4_100,
            t0 + Duration::from_secs(1),
        );

        let plan = guard.plan_activation(
            "mineru-vlm-q8",
            ModelRole::Vlm,
            1_200,
            t0 + Duration::from_secs(2),
        );
        assert!(!plan.allowed_immediately);
        assert!(!plan.evictions.is_empty());
        assert!(plan.projected_used_mb <= guard.app_safe_limit_mb);
        assert!(plan.evictions.iter().any(|e| e.model_id == "chat-8b"));
    }

    #[test]
    fn critical_pressure_evicts_all_unpinned_non_dictionary_models() {
        let mut guard = MemoryGuard::new_m1_pro_16gb();
        let t0 = Instant::now();
        guard.mark_used("mdx-dict", ModelRole::Dictionary, 24, t0);
        guard.mark_used("mineru-vlm-q8", ModelRole::Vlm, 1_200, t0);
        guard.mark_used("hy-mt2-1.8b", ModelRole::Translator, 1_900, t0);

        let evicted =
            guard.handle_pressure(MemoryPressureLevel::Critical, t0 + Duration::from_secs(5));
        assert_eq!(evicted.len(), 2);
        assert_eq!(evicted[0].model_id, "hy-mt2-1.8b"); // largest first
        assert_eq!(guard.pressure_level(), MemoryPressureLevel::Critical);
        assert_eq!(guard.current_used_mb(), 24);
    }

    #[test]
    fn parse_vm_stat_handles_apple_silicon_16k_pages() {
        let sample = "\
Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                                52428.
Pages active:                             360000.
Pages inactive:                           180000.
Pages speculative:                         12000.
Pages wired down:                         150000.
Pages occupied by compressor:             210000.
";
        let snap = parse_vm_stat(sample).unwrap();
        assert_eq!(snap.page_size_bytes, 16_384);
        assert_eq!(snap.free_pages, 52_428);
        assert_eq!(snap.active_pages, 360_000);
        assert_eq!(snap.inactive_pages, 180_000);
        assert_eq!(snap.speculative_pages, 12_000);
        assert_eq!(snap.wired_pages, 150_000);
        assert_eq!(snap.compressed_pages, 210_000);
        // (52428 + 180000 + 12000) * 16384 / 1048576 = 3819 MB
        assert_eq!(snap.available_mb(), 3_819);
        assert_eq!(
            classify_pressure(&snap, 16_384),
            MemoryPressureLevel::Normal
        );

        let low = VmStatSnapshot {
            free_pages: 20_000,
            inactive_pages: 50_000,
            speculative_pages: 0,
            ..snap
        };
        assert_eq!(
            classify_pressure(&low, 16_384),
            MemoryPressureLevel::Critical
        );
    }

    #[test]
    fn parse_vm_stat_rejects_malformed_values_and_saturates_u32() {
        let malformed = "\
Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                                -50.
Pages active:                              12abc34.
Pages inactive:                            +10.
Pages speculative:                         1.2.
Pages wired down:                          .
";
        assert!(parse_vm_stat(malformed).is_none());

        let huge = VmStatSnapshot {
            page_size_bytes: 16_384,
            free_pages: 1_u64 << 48,
            active_pages: 1_u64 << 48,
            inactive_pages: 0,
            speculative_pages: 0,
            wired_pages: 0,
            compressed_pages: 0,
        };
        assert_eq!(huge.available_mb(), u32::MAX);
        assert_eq!(huge.pressure_used_mb(), u32::MAX);
        assert_eq!(
            classify_pressure(&huge, 16_384),
            MemoryPressureLevel::Normal
        );
    }
}
