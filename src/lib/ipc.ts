import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { FALLBACK_OCR_ENGINE_DESCRIPTORS } from './ocrEngines'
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

export type PurposeGroup = 'ocr' | 'llm' | 'semantic' | 'dictionary'

export type ReasoningLevel = 'off' | 'low' | 'medium' | 'high' | 'xhigh' | 'max'

export const REASONING_LEVELS: readonly ReasoningLevel[] = [
  'off',
  'low',
  'medium',
  'high',
  'xhigh',
  'max',
]

export const CUSTOM_CLOUD_ID_PREFIX = 'custom_cloud_'

export function isCustomCloudGatewayId(providerId: string | null | undefined): boolean {
  return Boolean(providerId && providerId.startsWith(CUSTOM_CLOUD_ID_PREFIX))
}

export type PresetId = 'local_offline' | 'hybrid_fast' | 'cloud_lite' | 'custom'
export type ModelSource = 'huggingface' | 'hf_mirror' | 'modelscope' | 'local'
export type PypiMirror = 'aliyun' | 'tsinghua' | 'official'
export type ProxyMode = 'direct' | 'system' | 'custom'
export type CustomProxyProtocol = 'http' | 'socks5'
export type CustomGatewayProtocol = 'chat_completions' | 'responses'
export type ProviderProtocol =
  | 'mineru_local_v1'
  | 'local_vlm_ocr'
  | 'openai_compat'
  | 'anthropic_messages'
  | 'ollama'
  | 'local_mdx'
  | 'mineru_cloud_v4'
  | 'structured_ocr_api'
  | 'google_translate_free'
  | (string & {})

export const PROXY_PASSWORD_SECRET_ID = 'proxy_password'

export interface ProxyConfig {
  mode: ProxyMode
  protocol: CustomProxyProtocol
  host: string
  port: number
  username?: string | null
}
export type ParseTier = 'flash' | 'basic' | 'standard' | 'advanced'
export const PARSE_TIERS: readonly ParseTier[] = ['flash', 'basic', 'standard', 'advanced']

/** Normalize current or legacy (`medium`/`high`/`xhigh`) parse tier names to the canonical 4-tier set. */
export function normalizeParseTier(raw: string | null | undefined): ParseTier {
  switch ((raw ?? '').trim().toLowerCase()) {
    case 'flash':
      return 'flash'
    case 'basic':
    case 'medium':
      return 'basic'
    case 'standard':
    case 'high':
      return 'standard'
    case 'advanced':
    case 'xhigh':
      return 'advanced'
    default:
      return 'standard'
  }
}

const LEGACY_MINERU_MODEL_IDS: Record<string, string> = {
  'mineru-4.5-medium': 'MinerU-4.5-basic',
  'mineru-4.5-high': 'MinerU-4.5-standard',
  'mineru-4.5-xhigh': 'MinerU-4.5-advanced',
}

/** Migrate legacy MinerU 4.5 model IDs (`high`/`medium`/`xhigh`) to canonical names. */
export function migrateLegacyModelId(modelId: string): string {
  const mapped = LEGACY_MINERU_MODEL_IDS[modelId.trim().toLowerCase()]
  return mapped ?? modelId
}

const MINERU_MODEL_IDS = new Set([
  'MinerU-4.5_models_onnx',
  'MinerU-4.5_models_torch',
  'MinerU2.5-Pro-2605-1.2B-GGUF',
  'MinerU2.5-Pro-2605-1.2B',
])

export function isMineruModelId(modelId: string): boolean {
  return MINERU_MODEL_IDS.has(modelId) || modelId.startsWith('MinerU')
}

export const OVIS_OCR3_PROVIDER_ID = 'ovis_ocr3'
export const OVIS_OCR3_MODEL_HUB_ID = 'OvisOCR3-GGUF'

const OVIS_OCR3_MODEL_RE = /^(?:moomkzm9(?:$|[-_.])|ovisocr3?(?:$|[-_.]))/i

export function isOvisOcrModelId(modelId: string): boolean {
  return OVIS_OCR3_MODEL_RE.test(modelId.trim())
}

export const OCR_ONLY_MODEL_RE =
  /(?:^|[-_/])ocr(?:$|[-_/])|mineru-4\.5|paddleocr|prebuilt-layout|moomkzm9|ovisocr|^(?:vlm|pipeline|auto|scan|parse|agentic|r-1|r-1-mini)$/i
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

export interface CustomCloudGateway {
  id: string
  name: string
  protocol: ProviderProtocol
  base_url: string
  capabilities: CapabilityId[]
  default_models: string[]
  notes: string
  secret_key_id?: string
}

export interface ProviderOverride {
  base_url?: string
  clear_thinking_enabled?: boolean
  provider_pin?: string
  api_protocol?: CustomGatewayProtocol | null
  default_model?: string | null
  custom_headers?: Record<string, string>
  extra_body?: Record<string, unknown> | null
  reasoning_level?: ReasoningLevel
}

export interface ServiceHubConfig {
  preset: PresetId
  offline_lock: boolean
  model_dir: string
  model_source: ModelSource
  pypi_mirror?: PypiMirror
  translation_target_lang?: string
  default_parse_tier: ParseTier
  default_parse_mode: ParseMode
  image_analysis_enabled: boolean
  citation_validation_enabled: boolean
  latex_shield_enabled: boolean
  fallback_policy: FallbackPolicy
  memory_budget: MemoryBudget
  routes: CapabilityRoute[]
  provider_overrides?: Record<string, ProviderOverride>
  custom_cloud_gateways?: CustomCloudGateway[]
}

/** Merge a scene preset template while preserving user-level directory, mirrors, target language, custom gateways, and provider overrides. */
export function applyPresetToConfig(
  current: ServiceHubConfig,
  template: ServiceHubConfig,
  presetId: PresetId,
): ServiceHubConfig {
  return {
    ...template,
    model_dir: current.model_dir,
    model_source: current.model_source,
    pypi_mirror: current.pypi_mirror ?? template.pypi_mirror ?? 'aliyun',
    translation_target_lang:
      current.translation_target_lang ?? template.translation_target_lang ?? 'auto',
    provider_overrides: current.provider_overrides,
    custom_cloud_gateways: current.custom_cloud_gateways,
    preset: presetId,
  }
}

export function compareProviderNames(a: { name: string }, b: { name: string }): number {
  return a.name.localeCompare(b.name, 'en', { sensitivity: 'base' })
}

export function effectiveCustomCloudSecretKeyId(gw: CustomCloudGateway): string {
  const explicit = gw.secret_key_id?.trim()
  return explicit || `${gw.id}_api_key`
}

export function customCloudGatewayToProvider(gw: CustomCloudGateway): ProviderProfile {
  return {
    id: gw.id,
    name: gw.name,
    kind: 'cloud',
    region: 'custom',
    protocol: gw.protocol || 'openai_compat',
    base_url: gw.base_url,
    rerank_url: null,
    capabilities: [...gw.capabilities],
    default_models: [...gw.default_models],
    secret_key_id: effectiveCustomCloudSecretKeyId(gw),
    requires_api_key: true,
    estimated_memory_mb: 0,
    supports_clear_thinking: false,
    rejects_thinking_disabled: false,
    supports_provider_pin: false,
    notes: gw.notes,
  }
}

/**
 * Merge built-in providers with user-configured `custom_cloud_gateways`, deduplicating by ID
 * so edits/additions/deletions reflect immediately in UI state.
 */
export function resolveProvidersWithCustomGateways(
  baseProviders: ReadonlyArray<ProviderProfile>,
  customGateways?: ReadonlyArray<CustomCloudGateway>,
): ProviderProfile[] {
  const builtIn = baseProviders.filter((p) => !isCustomCloudGatewayId(p.id))
  const custom = (customGateways ?? [])
    .map(customCloudGatewayToProvider)
    .sort(compareProviderNames)
  return [...builtIn, ...custom]
}

/** Return true when OCR is enabled and routed to local MinerU. */
export function hasLocalMineruOcrRoute(hub: ServiceHubConfig): boolean {
  return hub.routes.some(
    (r) =>
      r.capability === 'ocr' &&
      r.enabled &&
      r.target === 'local' &&
      r.provider_id === 'mineru_local',
  )
}

/** Return true when OCR is enabled and routed to local OvisOCR 3.0 (`ovis_ocr3`). */
export function hasLocalOvisOcrRoute(hub: ServiceHubConfig): boolean {
  return hub.routes.some(
    (r) =>
      r.capability === 'ocr' &&
      r.enabled &&
      r.target === 'local' &&
      r.provider_id === OVIS_OCR3_PROVIDER_ID,
  )
}

/** Return true when OCR is enabled and routed to a Folio-managed local OCR engine (MinerU or OvisOCR 3.0). */
export function hasLocalManagedOcrRoute(hub: ServiceHubConfig): boolean {
  return hasLocalMineruOcrRoute(hub) || hasLocalOvisOcrRoute(hub)
}

/**
 * Update `default_parse_tier` and keep local MinerU OCR route's `model_id` synchronized
 * (`MinerU-4.5-<tier>`) so routing matrix and backend launch config never drift.
 */
export function withSyncedParseTier(hub: ServiceHubConfig, tier: ParseTier): ServiceHubConfig {
  const canonicalTier = normalizeParseTier(tier)
  return {
    ...hub,
    default_parse_tier: canonicalTier,
    routes: hub.routes.map((r) =>
      r.capability === 'ocr' && r.target === 'local' && r.provider_id === 'mineru_local'
        ? { ...r, model_id: `MinerU-4.5-${canonicalTier}` }
        : r,
    ),
  }
}

export interface ReaderTypography {
  font_family: 'sans' | 'serif'
  font_size_px: number
  line_height: number
  measure_ch: number
  preload_pages: number
  original_dark_invert: boolean
  view_mode: ViewMode
}

export const DEFAULT_TYPOGRAPHY: ReaderTypography = {
  font_family: 'sans',
  font_size_px: 16,
  line_height: 1.75,
  measure_ch: 68,
  preload_pages: 2,
  original_dark_invert: false,
  view_mode: 'split',
}

/** Count currently enabled capabilities that route to cloud providers (including follow_chat). */
export function computeActiveCloudCount(config: ServiceHubConfig): number {
  const chatIsCloud = config.routes.some(
    (r) => r.capability === 'chat' && r.enabled && r.target === 'cloud',
  )
  return config.routes.filter((r) => {
    if (!r.enabled) return false
    if (r.target === 'cloud') return true
    if (r.target === 'follow_chat') return chatIsCloud
    return false
  }).length
}

/** Trim non-alphanumeric/CJK edge punctuation from a lookup phrase (optionally capped to maxWords). */
export function cleanLookupPhrase(raw: string, maxWords?: number): string {
  const trimmed = raw
    .trim()
    .replace(/^[^A-Za-z0-9\u4e00-\u9fa5]+|[^A-Za-z0-9\u4e00-\u9fa5]+$/g, '')
  if (!maxWords) return trimmed
  const words = trimmed.split(/\s+/).filter(Boolean)
  return words.length <= maxWords ? trimmed : words.slice(0, maxWords).join(' ')
}

export type MinerUSetupChoice = 'local' | 'later'
export type MinerUPackChoice = 'recommended' | 'small_only' | 'later'

export interface SetupPreferences {
  completed: boolean
  deferred: boolean
  auto_start_mineru: boolean
  mineru_choice: MinerUSetupChoice
  pack_choice: MinerUPackChoice
}

export interface AppSettings {
  theme: ThemeMode
  locale: string
  typography: ReaderTypography
  service_hub: ServiceHubConfig
  setup?: SetupPreferences
  proxy?: ProxyConfig
}

export interface SetupDownloadItem {
  model_id: string
  filename: string
  size_bytes?: number | null
  installed: boolean
}

export interface LocalRuntimeStatus {
  mineru_api_found: boolean
  mineru_api_path?: string | null
  mineru_version?: string | null
  mineru_version_ok: boolean
  python_found: boolean
  python_version?: string | null
  python_path?: string | null
  python_ok: boolean
  uv_found: boolean
  uv_path?: string | null
  onnx_ready: boolean
  torch_ready: boolean
  gguf_ready: boolean
  mlx_ready: boolean
  small_backend: string
  vlm_engine: string
  default_tier: string
  required_models: string[]
  missing_models: string[]
  downloads: SetupDownloadItem[]
  runtime_ready: boolean
  install_hint: string
}

export interface SetupStatus {
  runtime: LocalRuntimeStatus
  setup: SetupPreferences
  mineru_reachable: boolean
  local_ocr: boolean
  show_setup: boolean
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
  protocol: ProviderProtocol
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

export type LocalInferenceSupport = 'managed_local' | 'external_runtime' | 'unsupported'

export interface DeleteModelOutcome {
  model_id: string
  removed_paths: string[]
  freed_bytes: number
  external_copy_present: boolean
}

export interface OcrParseProfileOption {
  tier: ParseTier
  id: string
  short_label: string
  label: string
  description: string
}

export interface OcrEngineDescriptor {
  provider_id: string
  display_name: string
  supports_parse_tier: boolean
  parse_profiles: OcrParseProfileOption[]
  default_tier: ParseTier
  supports_parse_mode: boolean
  supported_parse_modes: ParseMode[]
  supports_image_analysis: boolean
  supports_pdf_dpi: boolean
  allowed_dpi_values: number[]
  supports_mineru_window_tuning: boolean
  manages_local_process: boolean
  runtime_summary: string
}

export interface ModelCatalogStatus {
  entry: ModelEntry
  installed: boolean
  local_path: string
  resolved_sample_url?: string | null
  mirror_env: [string, string][]
  downloadable?: boolean
  local_inference_support?: LocalInferenceSupport
  unsupported_reason?: string | null
  provider_ids?: string[]
  deletable?: boolean
  installed_size_bytes?: number | null
}

export interface DownloadOutcome {
  target_path: string
  bytes_written: number
  sha256: string
}

export interface HfRepoFile {
  filename: string
  size_bytes?: number | null
}

export interface HfModelPreview {
  repo: string
  series_match: boolean
  files: HfRepoFile[]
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

export type MineruInstallStage =
  | 'creating_venv'
  | 'installing_packages'
  | 'verifying'
  | 'done'
  | 'canceled'
  | 'failed'

export interface MineruInstallProgressEvent {
  stage: MineruInstallStage
  message: string
  line?: string | null
}

export interface ModelDownloadProgressEvent {
  model_id: string
  filename: string
  downloaded_bytes: number
  total_bytes?: number | null
}

export interface CompanionStreamEvent {
  conversation_id: string
  kind: 'delta' | 'reasoning_delta' | 'done' | 'error'
  text?: string | null
  finish_reason?: string | null
}

export function isTauriRuntime(): boolean {
  return (
    typeof window !== 'undefined' &&
    '__TAURI_INTERNALS__' in window &&
    Boolean((window as Record<string, unknown>).__TAURI_INTERNALS__)
  )
}

function invokeTauri<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauriRuntime()) {
    return Promise.reject(new Error('当前在浏览器预览模式运行，桌面安全库未连接。'))
  }
  return invoke<T>(command, args)
}

export function ipcErrorMessage(err: unknown, fallback: string): string {
  if (err instanceof Error && err.message.trim()) return err.message
  if (typeof err === 'string' && err.trim()) return err
  return fallback
}

export const ipc = {
  getAppInfo: () => invokeTauri<AppInfo>('get_app_info'),
  getSettings: () => invokeTauri<AppSettings>('get_settings'),
  saveSettings: (settings: AppSettings) => invokeTauri<AppSettings>('save_settings', { settings }),
  setOfflineLock: (locked: boolean) => invokeTauri<boolean>('set_offline_lock', { locked }),
  getPresets: () => invokeTauri<PresetBundle>('get_presets'),
  listProviders: () => invokeTauri<ProviderProfile[]>('list_providers'),
  getSecretStatus: (keyIds: string[]) => invokeTauri<KeyStatus[]>('get_secret_status', { keyIds }),
  setSecret: (keyId: string, value: string) => invokeTauri<KeyStatus>('set_secret', { keyId, value }),
  deleteSecret: (keyId: string) => invokeTauri<boolean>('delete_secret', { keyId }),
  getMemoryBudget: () => invokeTauri<MemoryBudgetReport>('get_memory_budget'),
  listModelCatalog: () => invokeTauri<ModelCatalogStatus[]>('list_model_catalog'),
  listOcrEngineDescriptors: (): Promise<OcrEngineDescriptor[]> =>
    isTauriRuntime()
      ? invokeTauri<OcrEngineDescriptor[]>('list_ocr_engine_descriptors')
      : Promise.resolve([...FALLBACK_OCR_ENGINE_DESCRIPTORS]),
  setModelSource: (source: ModelSource) => invokeTauri<ServiceHubConfig>('set_model_source', { source }),
  setPypiMirror: (mirror: PypiMirror) => invokeTauri<ServiceHubConfig>('set_pypi_mirror', { mirror }),
  openModelDir: () => invokeTauri<string>('open_model_dir'),
  revealModelInFinder: (modelId: string) =>
    invokeTauri<string>('reveal_model_in_finder', { modelId }),
  installMineru: () => invokeTauri<SetupStatus>('install_mineru'),
  cancelMineruInstall: () => invokeTauri<boolean>('cancel_mineru_install'),
  downloadModel: (modelId: string, filename: string, force?: boolean) =>
    force
      ? invokeTauri<DownloadOutcome>('download_model', { modelId, filename, force: true })
      : invokeTauri<DownloadOutcome>('download_model', { modelId, filename }),
  deleteModel: (modelId: string): Promise<DeleteModelOutcome> =>
    isTauriRuntime()
      ? invokeTauri<DeleteModelOutcome>('delete_model', { modelId })
      : Promise.resolve({
          model_id: modelId,
          removed_paths: [],
          freed_bytes: 0,
          external_copy_present: false,
        }),
  previewHfModelVariant: (catalogModelId: string, repo: string) =>
    invokeTauri<HfModelPreview>('preview_hf_model_variant', { catalogModelId, repo }),
  downloadHfModelFile: (catalogModelId: string, repo: string, filename: string, confirmed: boolean) =>
    invokeTauri<DownloadOutcome>('download_hf_model_file', {
      catalogModelId,
      repo,
      filename,
      confirmed,
    }),
  cancelModelDownload: (modelId: string, filename: string) =>
    invokeTauri<boolean>('cancel_model_download', { modelId, filename }),
  listParseJobs: () => invokeTauri<JobSnapshot[]>('list_parse_jobs'),
  cancelParseJob: (jobId: string) => invokeTauri<boolean>('cancel_parse_job', { jobId }),
  updateViewportPriority: (bookId: string, visiblePages: number[]) =>
    invokeTauri<void>('update_viewport_priority', { bookId, visiblePages }),
  getSetupStatus: (packChoice?: MinerUPackChoice) =>
    invokeTauri<SetupStatus>(
      'get_setup_status',
      packChoice ? { packChoice } : undefined,
    ),
  checkMineruHealth: () => invokeTauri<MinerUHealthStatus>('check_mineru_health'),
  startMineru: () => invokeTauri<MinerUHealthStatus>('start_mineru'),
  stopMineru: () => invokeTauri<void>('stop_mineru'),
  getNativePdfAvailable: () => invokeTauri<boolean>('get_native_pdf_available'),
  listBooks: () => invokeTauri<BookRecord[]>('list_books'),
  importBook: (filePath: string) => invokeTauri<BookRecord>('import_book', { filePath }),
  deleteBook: (bookId: string) => invokeTauri<boolean>('delete_book', { bookId }),
  updateBookProgress: (bookId: string, lastPageIdx: number) =>
    invokeTauri<void>('update_book_progress', { bookId, lastPageIdx }),
  getBookNativeBlocks: (bookId: string) =>
    invokeTauri<ParsedBlockRow[]>('get_book_native_blocks', { bookId }),
  getBookBlocks: (bookId: string, pageIdx?: number | null) =>
    invokeTauri<ParsedBlockRow[]>('get_book_blocks', { bookId, pageIdx: pageIdx ?? null }),
  listPageSnapshots: (bookId: string, pageIdx: number) =>
    invokeTauri<SnapshotMeta[]>('list_page_snapshots', { bookId, pageIdx }),
  getSnapshotPayload: (bookId: string, pageIdx: number, tier: string, engineId: string) =>
    invokeTauri<string | null>('get_snapshot_payload', { bookId, pageIdx, tier, engineId }),
  getPdfPageInfo: (bookId: string, pageIdx: number) =>
    invokeTauri<PdfPageInfo>('get_pdf_page_info', { bookId, pageIdx }),
  getBookToc: (bookId: string) => invokeTauri<PdfTocEntry[]>('get_book_toc', { bookId }),
  getEpubChapter: (bookId: string, pageIdx: number) =>
    invokeTauri<EpubChapterPayload>('get_epub_chapter', { bookId, pageIdx }),
  indexPageBlocks: (bookId: string, pageIdx: number, blocks: ParsedBlockRow[]) =>
    invokeTauri<number>('index_page_blocks', { bookId, pageIdx, blocks }),
  testProviderConnection: (
    providerId: string,
    baseUrl?: string | null,
    options?: {
      apiProtocol?: CustomGatewayProtocol | null
      customHeaders?: Record<string, string> | null
      extraBody?: Record<string, unknown> | null
    },
  ) =>
    invokeTauri<string[]>('test_provider_connection', {
      providerId,
      baseUrl: baseUrl ?? null,
      apiProtocol: options?.apiProtocol ?? null,
      customHeaders: options?.customHeaders ?? null,
      extraBody: options?.extraBody ?? null,
    }),
  checkChatReadiness: () => invokeTauri<ChatReadinessStatus>('check_chat_readiness'),
  listConversations: (bookId?: string | null) =>
    invokeTauri<ConversationRecord[]>('list_conversations', { bookId: bookId ?? null }),
  listMessages: (conversationId: string) =>
    invokeTauri<MessageRecord[]>('list_messages', { conversationId }),
  deleteConversation: (conversationId: string) =>
    invokeTauri<boolean>('delete_conversation', { conversationId }),
  listEmbeddingSpaces: () => invokeTauri<EmbeddingSpaceSummary[]>('list_embedding_spaces'),
  askCompanion: (args: AskCompanionArgs) => invokeTauri<CompanionReply>('ask_companion', { args }),
  translateBlocks: (
    bookId: string | null,
    blocks: TranslateBlockInput[],
    sourceLang: string,
    targetLang: string,
    glossaryHash?: string | null,
  ) =>
    invokeTauri<TranslateBlockResult[]>('translate_blocks', {
      bookId,
      blocks,
      sourceLang,
      targetLang,
      glossaryHash: glossaryHash ?? null,
    }),
  listExcerpts: (bookId?: string | null) =>
    invokeTauri<ExcerptRecord[]>('list_excerpts', { bookId: bookId ?? null }),
  saveExcerpt: (excerpt: ExcerptRecord) => invokeTauri<ExcerptRecord>('save_excerpt', { excerpt }),
  deleteExcerpt: (excerptId: string) => invokeTauri<boolean>('delete_excerpt', { excerptId }),
  exportExcerptsMarkdown: (bookId?: string | null) =>
    invokeTauri<string>('export_excerpts_markdown', { bookId: bookId ?? null }),
  exportExcerptsToFile: (bookId: string | null, outputPath: string) =>
    invokeTauri<number>('export_excerpts_to_file', { bookId, outputPath }),
  listDictionaries: () => invokeTauri<DictionaryRecord[]>('list_dictionaries'),
  addDictionary: (filePath: string) => invokeTauri<DictionaryRecord>('add_dictionary', { filePath }),
  removeDictionary: (dictId: string) => invokeTauri<boolean>('remove_dictionary', { dictId }),
  lookupWord: (word: string) => invokeTauri<DictLookupHit | null>('lookup_word', { word }),
  reparsePage: (
    bookId: string,
    pageIdx: number,
    tier: ParseTier,
    parseMode?: ParseMode | null,
    providerId?: string | null,
  ) =>
    invokeTauri<ReparsePageResult>('reparse_page', {
      bookId,
      pageIdx,
      tier,
      parseMode: parseMode ?? null,
      providerId: providerId ?? null,
    }),
  parseBenchmarkLog: (rawLog: string) => invokeTauri<StageTiming[]>('parse_benchmark_log', { rawLog }),
  compareBenchmarkReports: (reports: BackendBenchmarkReport[], safeLimitMb?: number | null) =>
    invokeTauri<BenchmarkComparison>('compare_benchmark_reports', {
      reports,
      safeLimitMb: safeLimitMb ?? null,
    }),
  exportBackup: (outputPath: string) => invokeTauri<BackupManifest>('export_backup', { outputPath }),
  restoreBackup: (zipPath: string) => invokeTauri<BackupManifest>('restore_backup', { zipPath }),
  getMcpConfig: () => invokeTauri<McpServerConfig>('get_mcp_config'),
  setMcpConfig: (config: McpServerConfig) => invokeTauri<McpServerConfig>('set_mcp_config', { config }),
}

/**
 * Restart local `mineru-api` once if it is currently reachable, reusing existing health/stop/start IPCs.
 * Returns the latest health status, or `null` outside the Tauri desktop runtime.
 */
export async function restartMineruIfRunning(): Promise<MinerUHealthStatus | null> {
  if (!isTauriRuntime()) return null
  const health = await ipc.checkMineruHealth()
  if (!health.reachable) return health
  await ipc.stopMineru()
  return ipc.startMineru()
}

function hasTauriEventBridge(): boolean {
  if (!isTauriRuntime()) return false
  const internals = (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
  return (
    typeof internals === 'object' &&
    internals !== null &&
    typeof (internals as Record<string, unknown>).transformCallback === 'function'
  )
}

/** Subscribe to `"companion-stream"` events emitted by Tauri `ask_companion`. */
export async function listenCompanionStream(
  handler: (event: CompanionStreamEvent) => void,
): Promise<() => void> {
  if (!hasTauriEventBridge()) return () => {}
  return listen<CompanionStreamEvent>('companion-stream', (evt) => {
    handler(evt.payload)
  })
}

export interface ParseJobUpdatedEvent {
  book_id: string
  page_idx?: number | null
  status: string
  error?: string | null
}

export async function listenParseJobUpdated(
  handler: (event: ParseJobUpdatedEvent) => void,
): Promise<() => void> {
  if (!hasTauriEventBridge()) return () => {}
  return listen<ParseJobUpdatedEvent>('parse-job-updated', (evt) => {
    handler(evt.payload)
  })
}

export async function listenMineruInstallProgress(
  handler: (event: MineruInstallProgressEvent) => void,
): Promise<() => void> {
  if (!hasTauriEventBridge()) return () => {}
  return listen<MineruInstallProgressEvent>('mineru-install-progress', (evt) => {
    handler(evt.payload)
  })
}

export async function listenModelDownloadProgress(
  handler: (event: ModelDownloadProgressEvent) => void,
): Promise<() => void> {
  if (!hasTauriEventBridge()) return () => {}
  return listen<ModelDownloadProgressEvent>('model-download-progress', (evt) => {
    handler(evt.payload)
  })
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
  level?: number | null
  rotation_deg?: number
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

export interface EpubChapterPayload {
  index: number
  title: string
  html: string
  text: string
  page_count: number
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
  detected_source_lang?: string | null
  resolved_target_lang?: string | null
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

export interface ChatReadinessStatus {
  configured: boolean
  provider_id?: string | null
  model_id?: string | null
  has_cloud_key: boolean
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
