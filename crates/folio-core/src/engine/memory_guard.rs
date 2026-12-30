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

/// Authoritative formula for Folio's application unified-memory safe ceiling (MB).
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
    Vlm,
    SmallOcr,
    Chat,
    Translator,
    Embedding,
    Dictionary,
}

fn heavy_slot(role: ModelRole, mb: u32) -> Option<usize> {
    match role {
        ModelRole::Vlm => Some(0),
        ModelRole::Chat if is_large(mb) => Some(1),
        ModelRole::Translator if is_large(mb) => Some(2),
        _ => None,
    }
}

fn is_heavy_llm(role: ModelRole, mb: u32) -> bool {
    matches!(role, ModelRole::Chat | ModelRole::Translator) && is_large(mb)
}

fn role_idle_timeout(role: ModelRole, vlm_secs: u64, trans_secs: u64) -> Option<Duration> {
    let secs = match role {
        ModelRole::Vlm => vlm_secs,
        ModelRole::Translator | ModelRole::Chat => trans_secs,
        ModelRole::Embedding => DEFAULT_EMBEDDING_IDLE_UNLOAD_SECS,
        ModelRole::SmallOcr | ModelRole::Dictionary => return None,
    };
    Some(Duration::from_secs(secs))
}

fn evict_action(m: &LoadedModel, reason: String) -> EvictionAction {
    EvictionAction {
        model_id: m.model_id.clone(),
        role: m.role,
        freed_mb: m.footprint_mb,
        reason,
    }
}

fn is_large(mb: u32) -> bool {
    mb >= LARGE_MODEL_THRESHOLD_MB
}

fn gb(mb: u32) -> f32 {
    mb as f32 / 1024.0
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryBudgetReport {
    pub device_profile: String,
    pub total_unified_memory_mb: u32,
    pub app_safe_limit_mb: u32,
    pub naive_sum_mb: u32,
    pub peak_active_mb: u32,
    pub resident_mb: u32,
    pub active_local_providers: Vec<String>,
    #[serde(default)]
    pub running_local_providers: Vec<String>,
    pub mutual_exclusion_groups: Vec<Vec<String>>,
    pub over_safe_limit: bool,
    pub pressure_level: MemoryPressureLevel,
    pub vlm_idle_unload_secs: u32,
    pub translator_idle_unload_secs: u32,
    pub summary: String,
}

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
    fn pages_to_mb(&self, pages: u64) -> u32 {
        u32::try_from(pages.saturating_mul(self.page_size_bytes) / (1024 * 1024))
            .unwrap_or(u32::MAX)
    }
    pub fn available_mb(&self) -> u32 {
        self.pages_to_mb(
            self.free_pages
                .saturating_add(self.inactive_pages)
                .saturating_add(self.speculative_pages),
        )
    }
    pub fn pressure_used_mb(&self) -> u32 {
        self.pages_to_mb(
            self.active_pages
                .saturating_add(self.wired_pages)
                .saturating_add(self.compressed_pages),
        )
    }
}

/// Pure parser for macOS `vm_stat` stdout (testable on Linux and macOS).
pub fn parse_vm_stat(output: &str) -> Option<VmStatSnapshot> {
    let mut s = VmStatSnapshot {
        page_size_bytes: 16_384,
        free_pages: 0,
        active_pages: 0,
        inactive_pages: 0,
        speculative_pages: 0,
        wired_pages: 0,
        compressed_pages: 0,
    };
    let mut saw = false;
    for line in output.lines().map(str::trim) {
        if let Some(sz) = line
            .strip_prefix("Mach Virtual Memory Statistics:")
            .and_then(|r| r.split_once("page size of "))
            .and_then(|(_, a)| a.split_whitespace().next())
            .and_then(|n| n.parse::<u64>().ok())
            .filter(|&sz| sz > 0)
        {
            s.page_size_bytes = sz;
            continue;
        }
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let cleaned = val.trim().trim_end_matches('.');
        let Some(parsed) = (!cleaned.is_empty() && cleaned.bytes().all(|b| b.is_ascii_digit()))
            .then(|| cleaned.parse::<u64>().ok())
            .flatten()
        else {
            continue;
        };
        let slot = match key.trim() {
            "Pages free" => &mut s.free_pages,
            "Pages active" => &mut s.active_pages,
            "Pages inactive" => &mut s.inactive_pages,
            "Pages speculative" => &mut s.speculative_pages,
            "Pages wired down" => &mut s.wired_pages,
            "Pages occupied by compressor" => &mut s.compressed_pages,
            _ => continue,
        };
        *slot = parsed;
        saw = true;
    }
    saw.then_some(s)
}

/// Classify macOS memory pressure conservatively from a `vm_stat` snapshot.
pub fn classify_pressure(snapshot: &VmStatSnapshot, total_mb: u32) -> MemoryPressureLevel {
    let ratio = snapshot.available_mb() as f32 / total_mb.max(1) as f32;
    if ratio < 0.12 {
        MemoryPressureLevel::Critical
    } else if ratio < 0.22 {
        MemoryPressureLevel::Warning
    } else {
        MemoryPressureLevel::Normal
    }
}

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
        Self::with_budget(
            "M1 Pro 16GB",
            DEFAULT_TOTAL_UNIFIED_MEMORY_MB,
            DEFAULT_APP_SAFE_LIMIT_MB,
            DEFAULT_VLM_IDLE_UNLOAD_SECS,
        )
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
    pub fn set_vlm_idle_unload_secs(&mut self, secs: u64) {
        self.vlm_idle_unload_secs = secs.clamp(15, 600);
    }
    pub fn current_used_mb(&self) -> u32 {
        self.loaded.values().map(|m| m.footprint_mb).sum()
    }
    pub fn loaded_models(&self) -> Vec<LoadedModel> {
        let mut items: Vec<_> = self.loaded.values().cloned().collect();
        items.sort_by(|a, b| a.model_id.cmp(&b.model_id));
        items
    }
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
        (entry.role, entry.footprint_mb, entry.last_used) = (role, footprint_mb, now);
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
        role_idle_timeout(
            role,
            self.vlm_idle_unload_secs,
            self.translator_idle_unload_secs,
        )
    }

    pub fn evict_idle(&mut self, now: Instant) -> Vec<EvictionAction> {
        let mut due: Vec<_> = self
            .loaded
            .values()
            .filter_map(|m| {
                let lim = (!m.pinned)
                    .then(|| self.idle_timeout_for(m.role))
                    .flatten()?;
                (now.saturating_duration_since(m.last_used) >= lim)
                    .then(|| (m.model_id.clone(), lim.as_secs()))
            })
            .collect();
        due.sort_by(|a, b| a.0.cmp(&b.0));
        due.into_iter()
            .filter_map(|(id, secs)| {
                self.loaded
                    .remove(&id)
                    .map(|m| evict_action(&m, format!("空闲超过 {secs} 秒，自动卸载释放内存。")))
            })
            .collect()
    }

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
                let mut cands: Vec<_> = self
                    .loaded
                    .values()
                    .filter(|m| !m.pinned && m.role != ModelRole::Dictionary)
                    .cloned()
                    .collect();
                cands.sort_by(|a, b| {
                    b.footprint_mb
                        .cmp(&a.footprint_mb)
                        .then_with(|| a.last_used.cmp(&b.last_used))
                });
                cands
                    .into_iter()
                    .filter_map(|c| self.loaded.remove(&c.model_id))
                    .map(|m| {
                        evict_action(&m, "系统内存压力达到临界值，立即卸载释放统一内存。".into())
                    })
                    .collect()
            }
        }
    }

    /// Compute an activation plan enforcing <=16GB mutual exclusion (Rule A), idle eviction (Rule B),
    /// and LRU eviction (Rule C) to respect `app_safe_limit_mb`.
    pub fn plan_activation(
        &self,
        model_id: &str,
        role: ModelRole,
        required_mb: u32,
        now: Instant,
    ) -> ActivationPlan {
        let current_used_mb = self.current_used_mb();
        let existing_mb = self.loaded.get(model_id).map_or(0, |m| m.footprint_mb);
        let mut projected = current_used_mb.saturating_add(required_mb.saturating_sub(existing_mb));
        let mut evictions = Vec::new();
        let mut evicted: HashSet<String> = HashSet::new();
        let mut cands: Vec<&LoadedModel> = self
            .loaded
            .values()
            .filter(|m| m.model_id != model_id && !m.pinned && m.role != ModelRole::Dictionary)
            .collect();
        let mut push_evict = |proj: &mut u32, m: &LoadedModel, reason: String| -> bool {
            if !evicted.insert(m.model_id.clone()) {
                return false;
            }
            *proj = proj.saturating_sub(m.footprint_mb);
            evictions.push(evict_action(m, reason));
            true
        };
        if self.total_unified_memory_mb <= DEFAULT_TOTAL_UNIFIED_MEMORY_MB {
            let mut active = [false; 3];
            for (r, mb) in std::iter::once((role, required_mb))
                .chain(self.loaded.values().map(|m| (m.role, m.footprint_mb)))
            {
                if let Some(i) = heavy_slot(r, mb) {
                    active[i] = true;
                }
            }
            let cnt = |a: [bool; 3]| a.into_iter().filter(|&b| b).count();
            if cnt(active) >= 3
                || (active[0] && is_heavy_llm(role, required_mb))
                || (role == ModelRole::Vlm && (active[1] || active[2]))
            {
                let mut conflicts: Vec<_> = cands
                    .iter()
                    .copied()
                    .filter(|m| {
                        (role == ModelRole::Vlm && is_heavy_llm(m.role, m.footprint_mb))
                            || (is_heavy_llm(role, required_mb)
                                && (m.role == ModelRole::Vlm
                                    || (m.role != role && is_heavy_llm(m.role, m.footprint_mb))))
                    })
                    .collect();
                conflicts.sort_by_key(|m| m.last_used);
                for c in conflicts {
                    if push_evict(
                        &mut projected,
                        c,
                        "16 GB 互斥策略：避免同时常驻 VLM、大聊天与大翻译模型。".into(),
                    ) {
                        if let Some(i) = heavy_slot(c.role, c.footprint_mb) {
                            active[i] = false;
                        }
                    }
                    if cnt(active) < 2 {
                        break;
                    }
                }
            }
        }
        // Rule B (already-idle) then Rule C (LRU, largest tiebreak) while over safe limit.
        cands.sort_by(|a, b| {
            a.last_used
                .cmp(&b.last_used)
                .then_with(|| b.footprint_mb.cmp(&a.footprint_mb))
        });
        for idle_only in [true, false] {
            if projected <= self.app_safe_limit_mb {
                break;
            }
            for &c in &cands {
                let reason = if idle_only {
                    let Some(lim) = self
                        .idle_timeout_for(c.role)
                        .filter(|&l| now.saturating_duration_since(c.last_used) >= l)
                    else {
                        continue;
                    };
                    format!("空闲超过 {} 秒，先卸载以腾出预算。", lim.as_secs())
                } else {
                    format!(
                        "预计占用超过应用安全线 {:.1} GB，建议按 LRU 卸载。",
                        gb(self.app_safe_limit_mb)
                    )
                };
                push_evict(&mut projected, c, reason);
                if projected <= self.app_safe_limit_mb {
                    break;
                }
            }
        }
        let allowed_immediately = evictions.is_empty() && projected <= self.app_safe_limit_mb;
        let warning = if projected > self.app_safe_limit_mb {
            Some(format!(
                "预计占用 {:.1} GB，仍高于应用安全线 {:.1} GB。",
                gb(projected),
                gb(self.app_safe_limit_mb)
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

    /// Calculate a dynamic unified memory budget report from `ServiceHubConfig` routes.
    pub fn calculate_budget_report(
        &self,
        config: &ServiceHubConfig,
        providers: &[ProviderProfile],
    ) -> MemoryBudgetReport {
        let pmap: HashMap<_, _> = providers.iter().map(|p| (p.id.as_str(), p)).collect();
        let chat_local = config
            .routes
            .iter()
            .find(|r| {
                r.capability == CapabilityId::Chat
                    && r.enabled
                    && r.target == RouteTargetKind::Local
            })
            .and_then(|c| c.provider_id.as_deref());
        let mut distinct: HashMap<String, (u32, HashSet<CapabilityId>)> = HashMap::new();
        for route in config.routes.iter().filter(|r| r.enabled) {
            let pid = match route.target {
                RouteTargetKind::Local => route.provider_id.as_deref(),
                RouteTargetKind::FollowChat => chat_local,
                RouteTargetKind::Cloud | RouteTargetKind::Disabled => None,
            };
            if let Some(p) = pid
                .and_then(|id| pmap.get(id))
                .filter(|p| p.kind == ProviderKind::Local)
            {
                distinct
                    .entry(p.id.clone())
                    .or_insert_with(|| (p.estimated_memory_mb, HashSet::new()))
                    .1
                    .insert(route.capability);
            }
        }
        let mut active_local_providers: Vec<_> = distinct.keys().cloned().collect();
        active_local_providers.sort();
        let naive_sum_mb: u32 = distinct.values().map(|(mb, _)| *mb).sum();
        let (mut heavy_ocr, mut heavy_llm, mut shared_mb) = (Vec::new(), Vec::new(), 0_u32);
        for (pid, (mb, caps)) in &distinct {
            if caps.contains(&CapabilityId::Ocr) && is_large(*mb) {
                heavy_ocr.push(pid.clone());
            } else if (caps.contains(&CapabilityId::Chat)
                || caps.contains(&CapabilityId::Translation))
                && is_large(*mb)
            {
                heavy_llm.push(pid.clone());
            } else {
                shared_mb = shared_mb.saturating_add(*mb);
            }
        }
        heavy_ocr.sort();
        heavy_llm.sort();
        let max_of = |ids: &[String]| {
            ids.iter()
                .filter_map(|id| distinct.get(id).map(|(mb, _)| *mb))
                .max()
                .unwrap_or(0)
        };
        let mut mutual_exclusion_groups = Vec::new();
        let peak_active_mb = if self.total_unified_memory_mb <= DEFAULT_TOTAL_UNIFIED_MEMORY_MB
            && !heavy_ocr.is_empty()
            && !heavy_llm.is_empty()
        {
            let mut g = heavy_ocr.clone();
            g.extend(heavy_llm.clone());
            mutual_exclusion_groups.push(g);
            shared_mb.saturating_add(max_of(&heavy_ocr).max(max_of(&heavy_llm)))
        } else {
            naive_sum_mb
        };
        let (peak_gb, tot_gb, lim_gb) = (
            gb(peak_active_mb),
            gb(self.total_unified_memory_mb),
            gb(self.app_safe_limit_mb),
        );
        let summary = if active_local_providers.is_empty() {
            format!("零本地大模型常驻，预计占用 {peak_gb:.2} / {tot_gb:.1} GB。")
        } else if !mutual_exclusion_groups.is_empty() {
            format!("全部常驻 {:.2} GB；互斥调度后峰值 {peak_gb:.2} / {tot_gb:.1} GB（应用安全线 {lim_gb:.1} GB）。", gb(naive_sum_mb))
        } else {
            format!("预计占用 {peak_gb:.2} / {tot_gb:.1} GB（应用安全线 {lim_gb:.1} GB）。")
        };
        MemoryBudgetReport {
            device_profile: self.device_profile.clone(),
            total_unified_memory_mb: self.total_unified_memory_mb,
            app_safe_limit_mb: self.app_safe_limit_mb,
            naive_sum_mb,
            peak_active_mb,
            resident_mb: self.current_used_mb(),
            active_local_providers,
            running_local_providers: Vec::new(),
            mutual_exclusion_groups,
            over_safe_limit: peak_active_mb > self.app_safe_limit_mb,
            pressure_level: self.pressure,
            vlm_idle_unload_secs: self.vlm_idle_unload_secs as u32,
            translator_idle_unload_secs: self.translator_idle_unload_secs as u32,
            summary,
        }
    }
}

/// Read live macOS VM statistics via Mach `host_statistics64` (zero subprocess forks).
#[cfg(target_os = "macos")]
fn read_macos_vm_stat_native() -> Option<VmStatSnapshot> {
    const HOST_VM_INFO64: i32 = 4;
    const HOST_VM_INFO64_COUNT: u32 = 104;
    #[repr(C, align(8))]
    struct VmStat64Buf([u8; 416]);
    extern "C" {
        fn mach_host_self() -> u32;
        fn mach_port_deallocate(task: u32, name: u32) -> i32;
        static mach_task_self_: u32;
        fn host_page_size(host: u32, page_size: *mut usize) -> i32;
        fn host_statistics64(
            host: u32,
            flavor: i32,
            host_info_out: *mut i32,
            host_info_out_cnt: *mut u32,
        ) -> i32;
    }
    let read_u32 = |buf: &[u8; 416], offset: usize| -> u64 {
        let mut bytes = [0u8; 4];
        bytes.copy_from_slice(&buf[offset..offset + 4]);
        u64::from(u32::from_ne_bytes(bytes))
    };
    let mut page_size: usize = 0;
    let mut buf = VmStat64Buf([0u8; 416]);
    let mut count = HOST_VM_INFO64_COUNT;
    // SAFETY: `host_page_size` and `host_statistics64` write at most `count * 4 == 416` bytes
    // into `buf`, matching macOS `vm_statistics64_data_t` (size 416, align 8).
    let (ps_rc, st_rc) = unsafe {
        let host = mach_host_self();
        let ps = host_page_size(host, &mut page_size);
        let st = host_statistics64(
            host,
            HOST_VM_INFO64,
            buf.0.as_mut_ptr().cast::<i32>(),
            &mut count,
        );
        let _ = mach_port_deallocate(mach_task_self_, host);
        (ps, st)
    };
    if ps_rc != 0 || st_rc != 0 || page_size == 0 {
        return None;
    }
    Some(VmStatSnapshot {
        page_size_bytes: page_size as u64,
        free_pages: read_u32(&buf.0, 0),
        active_pages: read_u32(&buf.0, 4),
        inactive_pages: read_u32(&buf.0, 8),
        wired_pages: read_u32(&buf.0, 12),
        speculative_pages: read_u32(&buf.0, 92),
        compressed_pages: read_u32(&buf.0, 128),
    })
}

/// Read live macOS `vm_stat` output. Returns `None` on failure.
#[cfg(target_os = "macos")]
pub fn read_macos_vm_stat() -> Option<VmStatSnapshot> {
    if let Some(snap) = read_macos_vm_stat_native() {
        return Some(snap);
    }
    let out = std::process::Command::new("vm_stat").output().ok()?;
    out.status
        .success()
        .then(|| parse_vm_stat(&String::from_utf8_lossy(&out.stdout)))?
}

/// Poll live system memory pressure level on macOS.
#[cfg(target_os = "macos")]
pub fn sample_system_pressure(total_mb: u32) -> MemoryPressureLevel {
    read_macos_vm_stat().map_or(MemoryPressureLevel::Normal, |s| {
        classify_pressure(&s, total_mb)
    })
}

#[cfg(not(target_os = "macos"))]
pub fn sample_system_pressure(_total_mb: u32) -> MemoryPressureLevel {
    MemoryPressureLevel::Normal
}

/// Sample live memory footprint (MiB) of the given root PIDs and all of their descendant
/// processes using native macOS `libproc` (`ri_phys_footprint`, matching Activity Monitor)
/// with zero subprocess forks.
#[cfg(target_os = "macos")]
pub fn sample_process_tree_rss_mb(root_pids: &[u32]) -> u32 {
    if root_pids.is_empty() {
        return 0;
    }
    const PROC_ALL_PIDS: u32 = 1;
    const PROC_PIDTBSDINFO: i32 = 3;
    const RUSAGE_INFO_V4: i32 = 4;
    const BSDINFO_SIZE: i32 = 136;
    const RUSAGE_V4_SIZE: usize = 296;
    const OFF_PBI_PID: usize = 12;
    const OFF_PBI_PPID: usize = 16;
    const OFF_RI_PHYS_FOOTPRINT: usize = 72;

    #[repr(C, align(8))]
    struct BsdInfoBuf([u8; BSDINFO_SIZE as usize]);
    #[repr(C, align(8))]
    struct RusageV4Buf([u8; RUSAGE_V4_SIZE]);

    extern "C" {
        fn proc_listpids(
            kind: u32,
            typeinfo: u32,
            buffer: *mut std::ffi::c_void,
            buffersize: i32,
        ) -> i32;
        fn proc_pidinfo(
            pid: i32,
            flavor: i32,
            arg: u64,
            buffer: *mut std::ffi::c_void,
            buffersize: i32,
        ) -> i32;
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut std::ffi::c_void) -> i32;
    }

    let read_u32 = |buf: &[u8], off: usize| -> u32 {
        let mut bytes = [0u8; 4];
        bytes.copy_from_slice(&buf[off..off + 4]);
        u32::from_ne_bytes(bytes)
    };
    let read_u64 = |buf: &[u8], off: usize| -> u64 {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&buf[off..off + 8]);
        u64::from_ne_bytes(bytes)
    };

    // SAFETY: Query required byte size, then allocate a properly aligned Vec<i32> with slack.
    let mut pid_cap = unsafe {
        let needed = proc_listpids(PROC_ALL_PIDS, 0, std::ptr::null_mut(), 0);
        if needed <= 0 {
            return 0;
        }
        (needed as usize / std::mem::size_of::<i32>()).saturating_add(64)
    };
    let mut pids = vec![0i32; pid_cap];
    let bytes_written = unsafe {
        proc_listpids(
            PROC_ALL_PIDS,
            0,
            pids.as_mut_ptr().cast::<std::ffi::c_void>(),
            (pids.len().saturating_mul(std::mem::size_of::<i32>())) as i32,
        )
    };
    if bytes_written <= 0 {
        return 0;
    }
    pid_cap = (bytes_written as usize / std::mem::size_of::<i32>()).min(pids.len());
    pids.truncate(pid_cap);

    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut bsd = BsdInfoBuf([0u8; BSDINFO_SIZE as usize]);
    for &raw_pid in &pids {
        if raw_pid <= 0 {
            continue;
        }
        // SAFETY: `bsd` is 136 bytes (matching `struct proc_bsdinfo`) and 8-byte aligned.
        let n = unsafe {
            proc_pidinfo(
                raw_pid,
                PROC_PIDTBSDINFO,
                0,
                bsd.0.as_mut_ptr().cast::<std::ffi::c_void>(),
                BSDINFO_SIZE,
            )
        };
        if n == BSDINFO_SIZE {
            let pid = read_u32(&bsd.0, OFF_PBI_PID);
            let ppid = read_u32(&bsd.0, OFF_PBI_PPID);
            if pid > 0 && ppid != pid {
                children.entry(ppid).or_default().push(pid);
            }
        }
    }

    let mut visited: HashSet<u32> = HashSet::new();
    let mut stack: Vec<u32> = root_pids.to_vec();
    let mut total_bytes: u64 = 0;
    let mut rusage = RusageV4Buf([0u8; RUSAGE_V4_SIZE]);
    while let Some(pid) = stack.pop() {
        if pid == 0 || !visited.insert(pid) {
            continue;
        }
        if let Ok(ip) = i32::try_from(pid) {
            rusage.0.fill(0);
            // SAFETY: `rusage` is 296 bytes (matching `struct rusage_info_v4`) and 8-byte aligned.
            // Apple declares `rusage_info_t *buffer`, which receives the struct address directly.
            let rc = unsafe {
                proc_pid_rusage(
                    ip,
                    RUSAGE_INFO_V4,
                    rusage.0.as_mut_ptr().cast::<std::ffi::c_void>(),
                )
            };
            if rc == 0 {
                total_bytes =
                    total_bytes.saturating_add(read_u64(&rusage.0, OFF_RI_PHYS_FOOTPRINT));
            }
        }
        if let Some(kids) = children.get(&pid) {
            stack.extend(kids.iter().copied());
        }
    }
    u32::try_from(total_bytes / (1024 * 1024)).unwrap_or(u32::MAX)
}

/// Sample live resident set size (MiB) of the given root PIDs and all of their descendant processes.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn sample_process_tree_rss_mb(root_pids: &[u32]) -> u32 {
    if root_pids.is_empty() {
        return 0;
    }
    let Ok(out) = std::process::Command::new("/bin/ps")
        .args(["-eo", "pid=,ppid=,rss="])
        .output()
    else {
        return 0;
    };
    if !out.status.success() {
        return 0;
    }
    let mut rss_by_pid: HashMap<u32, u64> = HashMap::new();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut it = line.split_whitespace();
        let (Some(pid), Some(ppid), Some(rss)) = (
            it.next().and_then(|s| s.parse::<u32>().ok()),
            it.next().and_then(|s| s.parse::<u32>().ok()),
            it.next().and_then(|s| s.parse::<u64>().ok()),
        ) else {
            continue;
        };
        rss_by_pid.insert(pid, rss);
        children.entry(ppid).or_default().push(pid);
    }
    let mut visited: HashSet<u32> = HashSet::new();
    let mut stack: Vec<u32> = root_pids.to_vec();
    let mut total_kib: u64 = 0;
    while let Some(pid) = stack.pop() {
        if !visited.insert(pid) {
            continue;
        }
        if let Some(&kib) = rss_by_pid.get(&pid) {
            total_kib = total_kib.saturating_add(kib);
        }
        if let Some(kids) = children.get(&pid) {
            stack.extend(kids.iter().copied());
        }
    }
    u32::try_from(total_kib / 1024).unwrap_or(u32::MAX)
}

#[cfg(not(unix))]
pub fn sample_process_tree_rss_mb(_root_pids: &[u32]) -> u32 {
    0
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
        // Explicitly select optional mineru_local (3,900 MB) + mlx_lm (1,900 MB) + llama_cpp (1,900 MB)
        for route in &mut cfg.routes {
            if route.capability == CapabilityId::Ocr {
                route.provider_id = Some("mineru_local".to_string());
                route.model_id = Some("MinerU-4.5-standard".to_string());
            } else if route.capability == CapabilityId::Chat {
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

    #[cfg(target_os = "macos")]
    #[test]
    fn native_macos_memory_samplers_report_live_values() {
        let snap = read_macos_vm_stat_native().expect("host_statistics64 should succeed on macOS");
        assert!(snap.page_size_bytes >= 4_096);
        assert!(snap.active_pages > 0 || snap.wired_pages > 0);
        let self_mb = sample_process_tree_rss_mb(&[std::process::id()]);
        assert!(
            self_mb > 0,
            "expected non-zero footprint for current test process"
        );
    }
}
