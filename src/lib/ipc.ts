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
export type ViewMode = 'split' | 'reflow' | 'original' | 'pip'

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
  async getNativePdfAvailable(): Promise<boolean> {
    assertTauri()
    return invoke<boolean>('get_native_pdf_available')
  },
  async listBooks(): Promise<BookRecord[]> {
    assertTauri()
    return invoke<BookRecord[]>('list_books')
  },
  async importBook(filePath: string): Promise<BookRecord> {
    assertTauri()
    return invoke<BookRecord>('import_book', { filePath })
  },
  async deleteBook(bookId: string): Promise<boolean> {
    assertTauri()
    return invoke<boolean>('delete_book', { bookId })
  },
  async updateBookProgress(bookId: string, lastPageIdx: number): Promise<void> {
    assertTauri()
    return invoke<void>('update_book_progress', { bookId, lastPageIdx })
  },
  async getBookBlocks(bookId: string, pageIdx?: number | null): Promise<ParsedBlockRow[]> {
    assertTauri()
    return invoke<ParsedBlockRow[]>('get_book_blocks', { bookId, pageIdx: pageIdx ?? null })
  },
  async listPageSnapshots(bookId: string, pageIdx: number): Promise<SnapshotMeta[]> {
    assertTauri()
    return invoke<SnapshotMeta[]>('list_page_snapshots', { bookId, pageIdx })
  },
  async getSnapshotPayload(
    bookId: string,
    pageIdx: number,
    tier: string,
    engineId: string,
  ): Promise<string | null> {
    assertTauri()
    return invoke<string | null>('get_snapshot_payload', { bookId, pageIdx, tier, engineId })
  },
  async getPdfPageInfo(bookId: string, pageIdx: number): Promise<PdfPageInfo> {
    assertTauri()
    return invoke<PdfPageInfo>('get_pdf_page_info', { bookId, pageIdx })
  },
  async getBookToc(bookId: string): Promise<PdfTocEntry[]> {
    assertTauri()
    return invoke<PdfTocEntry[]>('get_book_toc', { bookId })
  },
  async indexPageBlocks(bookId: string, pageIdx: number, blocks: ParsedBlockRow[]): Promise<number> {
    assertTauri()
    return invoke<number>('index_page_blocks', { bookId, pageIdx, blocks })
  },
  async testProviderConnection(providerId: string): Promise<string[]> {
    assertTauri()
    return invoke<string[]>('test_provider_connection', { providerId })
  },
  async listConversations(bookId?: string | null): Promise<ConversationRecord[]> {
    assertTauri()
    return invoke<ConversationRecord[]>('list_conversations', { bookId: bookId ?? null })
  },
  async listMessages(conversationId: string): Promise<MessageRecord[]> {
    assertTauri()
    return invoke<MessageRecord[]>('list_messages', { conversationId })
  },
  async deleteConversation(conversationId: string): Promise<boolean> {
    assertTauri()
    return invoke<boolean>('delete_conversation', { conversationId })
  },
  async listEmbeddingSpaces(): Promise<EmbeddingSpaceSummary[]> {
    assertTauri()
    return invoke<EmbeddingSpaceSummary[]>('list_embedding_spaces')
  },
  async askCompanion(args: AskCompanionArgs): Promise<CompanionReply> {
    assertTauri()
    return invoke<CompanionReply>('ask_companion', { args })
  },
  async translateBlocks(
    bookId: string | null,
    blocks: TranslateBlockInput[],
    sourceLang: string,
    targetLang: string,
    glossaryHash?: string | null,
  ): Promise<TranslateBlockResult[]> {
    assertTauri()
    return invoke<TranslateBlockResult[]>('translate_blocks', {
      bookId,
      blocks,
      sourceLang,
      targetLang,
      glossaryHash: glossaryHash ?? null,
    })
  },
  async listExcerpts(bookId?: string | null): Promise<ExcerptRecord[]> {
    assertTauri()
    return invoke<ExcerptRecord[]>('list_excerpts', { bookId: bookId ?? null })
  },
  async saveExcerpt(excerpt: ExcerptRecord): Promise<ExcerptRecord> {
    assertTauri()
    return invoke<ExcerptRecord>('save_excerpt', { excerpt })
  },
  async deleteExcerpt(excerptId: string): Promise<boolean> {
    assertTauri()
    return invoke<boolean>('delete_excerpt', { excerptId })
  },
  async exportExcerptsMarkdown(bookId?: string | null): Promise<string> {
    assertTauri()
    return invoke<string>('export_excerpts_markdown', { bookId: bookId ?? null })
  },
  async listDictionaries(): Promise<DictionaryRecord[]> {
    assertTauri()
    return invoke<DictionaryRecord[]>('list_dictionaries')
  },
  async addDictionary(filePath: string): Promise<DictionaryRecord> {
    assertTauri()
    return invoke<DictionaryRecord>('add_dictionary', { filePath })
  },
  async removeDictionary(dictId: string): Promise<boolean> {
    assertTauri()
    return invoke<boolean>('remove_dictionary', { dictId })
  },
  async lookupWord(word: string): Promise<DictLookupHit | null> {
    assertTauri()
    return invoke<DictLookupHit | null>('lookup_word', { word })
  },
  async reparsePage(
    bookId: string,
    pageIdx: number,
    tier: ParseTier,
    parseMode?: ParseMode | null,
    providerId?: string | null,
  ): Promise<ReparsePageResult> {
    assertTauri()
    return invoke<ReparsePageResult>('reparse_page', {
      bookId,
      pageIdx,
      tier,
      parseMode: parseMode ?? null,
      providerId: providerId ?? null,
    })
  },
  async parseBenchmarkLog(rawLog: string): Promise<StageTiming[]> {
    assertTauri()
    return invoke<StageTiming[]>('parse_benchmark_log', { rawLog })
  },
  async compareBenchmarkReports(
    reports: BackendBenchmarkReport[],
    safeLimitMb?: number | null,
  ): Promise<BenchmarkComparison> {
    assertTauri()
    return invoke<BenchmarkComparison>('compare_benchmark_reports', {
      reports,
      safeLimitMb: safeLimitMb ?? null,
    })
  },
  async exportBackup(outputPath: string): Promise<BackupManifest> {
    assertTauri()
    return invoke<BackupManifest>('export_backup', { outputPath })
  },
  async restoreBackup(zipPath: string): Promise<BackupManifest> {
    assertTauri()
    return invoke<BackupManifest>('restore_backup', { zipPath })
  },
  async getMcpConfig(): Promise<McpServerConfig> {
    assertTauri()
    return invoke<McpServerConfig>('get_mcp_config')
  },
  async setMcpConfig(config: McpServerConfig): Promise<McpServerConfig> {
    assertTauri()
    return invoke<McpServerConfig>('set_mcp_config', { config })
  },
}

export interface NormalizedRect {
  x0: number
  y0: number
  x1: number
  y1: number
}

export interface BookRecord {
  id: string
  title: string
  authors_json: string
  file_path: string
  file_sha256: string
  file_format: string
  page_count: number
  last_page_idx: number
  parse_tier: string
  parse_mode: string
  engine_id?: string | null
  added_at: number
  updated_at: number
}

export interface ParsedBlockRow {
  id: string
  book_id: string
  page_idx: number
  block_index: number
  block_type: string
  bbox_json: string
  text: string
  tokenized_text: string
  content_html?: string | null
  latex?: string | null
  image_path?: string | null
}

export interface SnapshotMeta {
  book_id: string
  page_idx: number
  tier: string
  engine_id: string
  schema_version: string
  updated_at: number
}

export interface PdfPageInfo {
  page_idx: number
  width_pt: number
  height_pt: number
  rotation_deg: number
}

export interface PdfTocEntry {
  title: string
  page_idx?: number | null
  level: number
  children?: PdfTocEntry[]
}

export interface CitationCandidate {
  ref_id: number
  block_id: string
  book_id: string
  page_idx: number
  snippet: string
  bbox_json: string
  score: number
}

export interface CompanionReply {
  conversation_id: string
  message_id: string
  content: string
  reasoning_content?: string | null
  citations: CitationCandidate[]
  valid_refs: number[]
  invalid_refs: number[]
  model: string
}

export interface AskCompanionArgs {
  book_id?: string | null
  conversation_id?: string | null
  question: string
  selected_text?: string | null
  image_base64?: string | null
  image_media_type?: string | null
  provider_id?: string | null
  model_id?: string | null
  thinking_mode?: 'default' | 'enabled' | 'disabled'
}

export interface ConversationRecord {
  id: string
  book_id?: string | null
  title: string
  provider_id?: string | null
  model_id?: string | null
  created_at: number
  updated_at: number
}

export interface MessageRecord {
  id: string
  conversation_id: string
  role: string
  content: string
  reasoning_content?: string | null
  citations_json: string
  created_at: number
}

export interface TranslateBlockInput {
  block_id: string
  page_idx: number
  text: string
}

export interface TranslateBlockResult {
  block_id: string
  source_text: string
  translated_text: string
  from_cache: boolean
  shield_fallback: boolean
}

export interface ExcerptRecord {
  id: string
  book_id: string
  page_idx: number
  block_id?: string | null
  bbox_json: string
  quote_text: string
  note_text: string
  color: string
  created_at: number
  updated_at: number
}

export interface DictionaryRecord {
  id: string
  name: string
  file_path: string
  format_version: string
  entry_count: number
  enabled: boolean
  priority: number
  added_at: number
}

export interface DictLookupHit {
  word: string
  resolved_word: string
  dict_name: string
  html: string
}

export interface EmbeddingSpaceSummary {
  model_id: string
  dim: number
  space_version: number
  count: number
}

export interface ReparsePageResult {
  blocks: ParsedBlockRow[]
  snapshots: SnapshotMeta[]
  engine_id: string
  tier: ParseTier
}

export interface StageTiming {
  stage: string
  duration_ms: number
}

export interface BackendBenchmarkReport {
  backend_id: string
  model_label: string
  quant: string
  pages_tested: number
  total_ms: number
  pages_per_minute: number
  ttft_ms: number
  peak_unified_memory_mb: number
  stages: StageTiming[]
}

export interface BenchmarkComparison {
  baseline_device: string
  reports: BackendBenchmarkReport[]
  recommended_backend_id?: string | null
  reason: string
}

export interface BackupManifest {
  schema_version: number
  app: string
  created_at_ms: number
  secrets_stripped: boolean
  file_count: number
}

export interface McpServerConfig {
  enabled: boolean
  bind_addr: string
  read_only: boolean
}
