import { invoke } from '@tauri-apps/api/core'
import type { ThemeMode } from './theme'

export type CapabilityId =
  | 'ocr'
  | 'chat'
  | 'vision_qa'
  | 'translation'
  | 'embedding'
  | 'reranker'
  | 'dictionary'
  | 'postprocess'

export type PresetId = 'local_offline' | 'hybrid_fast' | 'cloud_lite' | 'custom'
export type ModelSource = 'huggingface' | 'hf_mirror' | 'modelscope' | 'local'
export type ParseTier = 'flash' | 'basic' | 'standard' | 'advanced'
export type ParseMode = 'auto' | 'txt' | 'ocr'
export type FallbackPolicy = 'never_escalate_to_cloud' | 'ask_before_cloud'
export type RouteTargetKind = 'local' | 'cloud' | 'follow_chat' | 'disabled'
export type MemoryPressureLevel = 'normal' | 'warning' | 'critical'

export interface CapabilityRoute {
  capability: CapabilityId
  enabled: boolean
  target: RouteTargetKind
  provider_id?: string | null
  model_id?: string | null
  fallback_policy: FallbackPolicy
}

export interface MemoryBudget {
  device_profile: string
  total_unified_memory_mb: number
  app_safe_limit_mb: number
  estimated_active_mb: number
  vlm_idle_unload_secs: number
  processing_window_size: number
  max_concurrent_windows: number
  llama_parallel: number
  pdf_render_dpi: number
  auto_upscale: boolean
}

export interface MemoryBudgetReport {
  device_profile: string
  total_unified_memory_mb: number
  app_safe_limit_mb: number
  naive_sum_mb: number
  peak_active_mb: number
  resident_mb: number
  active_local_providers: string[]
  mutual_exclusion_groups: string[][]
  over_safe_limit: boolean
  pressure_level: MemoryPressureLevel
  vlm_idle_unload_secs: number
  translator_idle_unload_secs: number
  summary: string
}

export interface ProviderOverride {
  base_url?: string
  clear_thinking_enabled?: boolean
  provider_pin?: string
}

export interface ServiceHubConfig {
  preset: PresetId
  offline_lock: boolean
  model_dir: string
  model_source: ModelSource
  default_parse_tier: ParseTier
  default_parse_mode: ParseMode
  image_analysis_enabled: boolean
  citation_validation_enabled: boolean
  latex_shield_enabled: boolean
  fallback_policy: FallbackPolicy
  memory_budget: MemoryBudget
  routes: CapabilityRoute[]
  provider_overrides?: Record<string, ProviderOverride>
}

export interface ReaderTypography {
  font_family: string
  font_size_px: number
  line_height: number
  measure_ch: number
  preload_pages: number
  original_dark_invert: boolean
  view_mode: 'split' | 'reflow' | 'original' | 'pip'
}

export interface AppSettings {
  theme: ThemeMode
  locale: string
  typography: ReaderTypography
  service_hub: ServiceHubConfig
}

export interface AppInfo {
  name: string
  version: string
  platform: string
  arch: string
  target_baseline: string
  active_cloud_count: number
  offline_lock: boolean
}

export interface ProviderProfile {
  id: string
  name: string
  kind: 'local' | 'cloud'
  region: 'local' | 'cn' | 'us' | 'custom'
  protocol: string
  base_url: string
  rerank_url?: string | null
  capabilities: CapabilityId[]
  default_models: string[]
  secret_key_id?: string | null
  requires_api_key: boolean
  estimated_memory_mb: number
  supports_clear_thinking: boolean
  rejects_thinking_disabled: boolean
  supports_provider_pin: boolean
  notes: string
}

export interface KeyStatus {
  key_id: string
  configured: boolean
}

export interface PresetBundle {
  local_offline: ServiceHubConfig
  hybrid_fast: ServiceHubConfig
  cloud_lite: ServiceHubConfig
}

export interface ModelFileSpec {
  filename: string
  size_bytes?: number | null
  sha256?: string | null
}

export interface ModelEntry {
  id: string
  display_name: string
  purpose: string
  hf_repo: string
  modelscope_repo?: string | null
  file_count?: number | null
  total_size_bytes?: number | null
  default_files: ModelFileSpec[]
  notes: string
}

export interface ModelCatalogStatus {
  entry: ModelEntry
  installed: boolean
  local_path: string
  resolved_sample_url?: string | null
  mirror_env: [string, string][]
}

export interface DownloadOutcome {
  target_path: string
  bytes_written: number
  sha256: string
}

export interface JobSnapshot {
  id: string
  book_id: string
  page_idx?: number | null
  priority: 'p0_interactive' | 'p1_visible_page' | 'p2_adjacent_preload' | 'p3_background_index'
  kind: string
  tier?: ParseTier | null
  engine_id: string
  label: string
  status: 'queued' | 'running' | 'completed' | 'failed' | 'canceled'
  error?: string | null
  created_at_ms: number
  updated_at_ms: number
  seq: number
}

export interface MinerUHealthStatus {
  reachable: boolean
  status: string
  version?: string | null
  device?: string | null
  endpoint: string
}

export function isTauriRuntime(): boolean {
  return (
    typeof window !== 'undefined' &&
    '__TAURI_INTERNALS__' in window &&
    Boolean((window as Record<string, unknown>).__TAURI_INTERNALS__)
  )
}

function assertTauri(): void {
  if (!isTauriRuntime()) {
    throw new Error('当前在浏览器预览模式运行，桌面安全库未连接。')
  }
}

export const ipc = {
  async getAppInfo(): Promise<AppInfo> {
    assertTauri()
    return invoke<AppInfo>('get_app_info')
  },
  async getSettings(): Promise<AppSettings> {
    assertTauri()
    return invoke<AppSettings>('get_settings')
  },
  async saveSettings(settings: AppSettings): Promise<AppSettings> {
    assertTauri()
    return invoke<AppSettings>('save_settings', { settings })
  },
  async setOfflineLock(locked: boolean): Promise<boolean> {
    assertTauri()
    return invoke<boolean>('set_offline_lock', { locked })
  },
  async getPresets(): Promise<PresetBundle> {
    assertTauri()
    return invoke<PresetBundle>('get_presets')
  },
  async listProviders(): Promise<ProviderProfile[]> {
    assertTauri()
    return invoke<ProviderProfile[]>('list_providers')
  },
  async getSecretStatus(keyIds: string[]): Promise<KeyStatus[]> {
    assertTauri()
    return invoke<KeyStatus[]>('get_secret_status', { keyIds })
  },
  async setSecret(keyId: string, value: string): Promise<KeyStatus> {
    assertTauri()
    return invoke<KeyStatus>('set_secret', { keyId, value })
  },
  async deleteSecret(keyId: string): Promise<boolean> {
    assertTauri()
    return invoke<boolean>('delete_secret', { keyId })
  },
  async getMemoryBudget(): Promise<MemoryBudgetReport> {
    assertTauri()
    return invoke<MemoryBudgetReport>('get_memory_budget')
  },
  async listModelCatalog(): Promise<ModelCatalogStatus[]> {
    assertTauri()
    return invoke<ModelCatalogStatus[]>('list_model_catalog')
  },
  async setModelSource(source: ModelSource): Promise<ServiceHubConfig> {
    assertTauri()
    return invoke<ServiceHubConfig>('set_model_source', { source })
  },
  async downloadModel(modelId: string, filename: string): Promise<DownloadOutcome> {
    assertTauri()
    return invoke<DownloadOutcome>('download_model', { modelId, filename })
  },
  async listParseJobs(): Promise<JobSnapshot[]> {
    assertTauri()
    return invoke<JobSnapshot[]>('list_parse_jobs')
  },
  async cancelParseJob(jobId: string): Promise<boolean> {
    assertTauri()
    return invoke<boolean>('cancel_parse_job', { jobId })
  },
  async updateViewportPriority(bookId: string, visiblePages: number[]): Promise<void> {
    assertTauri()
    return invoke<void>('update_viewport_priority', { bookId, visiblePages })
  },
  async checkMineruHealth(): Promise<MinerUHealthStatus> {
    assertTauri()
    return invoke<MinerUHealthStatus>('check_mineru_health')
  },
}
