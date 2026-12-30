/** Centralized Simplified Chinese UI copy (Quiet Atelier guidelines). */
import {
  normalizeParseTier,
  type CapabilityId,
  type ModelSource,
  type ParseMode,
  type ParseTier,
  type PresetId,
  type PurposeGroup,
  type PypiMirror,
  type ReasoningLevel,
  type ViewMode,
} from './ipc'

export type NavSection = 'library' | 'reader' | 'excerpts' | 'settings'
export type ServiceHubTab = 'overview' | 'routing' | 'providers' | 'typography' | 'advanced'

export const APP_TITLE = 'Folio'
export const NAV_ITEMS: ReadonlyArray<{ id: NavSection; label: string }> = [
  { id: 'library', label: '资源库' },
  { id: 'reader', label: '阅读' },
  { id: 'excerpts', label: '摘录' },
  { id: 'settings', label: '设置' },
]
export const THEME_LABELS = { dark: '深色', light: '浅色', system: '跟随系统' } as const
export const FONT_LABELS = { sans: '无衬线', serif: '衬线' } as const
export const VIEW_MODE_LABELS: Record<ViewMode, string> = { original: '原版', split: '分屏', pip: '画中画', reflow: '重排' }

export const TIER_META: Record<ParseTier, { short: string; label: string; note: string }> = {
  flash: { short: 'flash', label: 'flash · 极速预览', note: '快速建索引，公式保留原图。' },
  basic: { short: 'basic', label: 'basic · 本地小模型', note: '本地小模型解析文字与表格。' },
  standard: { short: 'standard', label: 'standard · 均衡精排', note: '默认档：小模型 + 1.2B VLM 精排公式与复杂版面。' },
  advanced: { short: 'advanced', label: 'advanced · 全量视觉', note: '全量 VLM 解析复杂版面。' },
}
export const getTierMeta = (tier: string | null | undefined) => TIER_META[normalizeParseTier(tier)]

export const MODE_META: Record<ParseMode, { label: string; note: string }> = {
  auto: { label: '自动', note: '优先读取文档已有文字。' },
  txt: { label: '文本提取', note: '' },
  ocr: { label: '图像识别', note: '从页面图像识别内容。' },
}

export const PREVIEW_MODE_NOTICE = '网页预览。请在桌面版导入文档和保存更改。'
export const STATUS_COPY = {
  offlineLockOn: '离线锁已开',
  offlineLockOff: '离线锁已关',
  offlineLockToggle: '切换离线锁',
  offlineBlocked: (host: string) => `离线锁已开启，无法连接 ${host}。`,
  desktopDisconnected: PREVIEW_MODE_NOTICE,
} as const

export const SECTION_EMPTY_STATES: Record<NavSection, { heading: string; description: string; actionLabel: string }> = {
  library: { heading: '资源库', description: '可拖入 PDF、EPUB 或图片。', actionLabel: '导入文档' },
  reader: { heading: '阅读', description: '', actionLabel: '打开资源库' },
  excerpts: { heading: '摘录', description: '阅读时选中文字，点「摘录」。', actionLabel: '前往阅读' },
  settings: { heading: '服务与模型', description: '', actionLabel: '查看预设' },
}

export const SERVICE_HUB_COPY = {
  heading: '服务与模型',
  presetsTitle: '场景预设',
  routingTitle: '能力路由',
  poolTitle: '引擎与供应商',
  memoryTitle: '内存与运行状态',
  modelSourceTitle: '本地模型下载源',
  pypiMirrorTitle: 'PyPI 安装镜像',
  modelDirLabel: '模型目录',
  revealInFinder: '在访达中查看',
  saveConfig: '保存配置',
  saveKey: '保存密钥',
  deleteKey: '删除密钥',
  downloadModel: '下载模型',
  redownloadModel: '重新下载',
  deleteModel: '删除模型',
  deleteModelConfirmTitle: '删除本地模型',
  deleteModelConfirmAction: '确认删除',
  deleteModelExternalCopyNotice: '已删除 Folio 中的模型。外部目录还有副本。',
  externalOnlyModelHint: '当前模型位于外部 ~/.mineru/models，需在外部目录手动清理。',
  externalRuntimeHint: 'Folio 可下载该权重，但需在外部启动对应本地推理服务后连接。',
  unsupportedModelDownload: '暂不支持应用内下载',
  downloadOvisOcr3: '下载 OvisOCR 3.0',
  noPresetPackHint: '由对应服务下载模型。',
  cancelDownload: '取消下载',
  testConnection: '测试连接',
  checkLocalVlmReady: '检查就绪',
  fetchModels: '拉取模型列表',
  switchPreset: '切换预设',
  followChat: '跟随主问答',
  disabled: '已关闭',
  neverEscalate: '绝不静默上传云端',
  localVlmOcrSummaryTitle: '本地 OCR',
  localVlmOcrSummaryBody: '按需启动，免密钥。',
  localVlmOcrAdvancedEndpoint: '自定义服务地址（留空由 Folio 启动）',
  installed: '本地已有',
  notInstalled: '未下载',
  clearThinkingLabel: '启用 clear_thinking',
  clearThinkingHint: '发送新问题时省略历史思考内容。',
  providerPinLabel: 'OpenRouter 供应商固定',
  providerPinPlaceholder: '例如：Anthropic, Google',
  apiKeyPlaceholder: '输入 API Key',
  baseUrlLabel: '接口地址',
  protocolLabel: '协议',
  memoryNote: '按当前设置估算本地模型的内存用量。',
  memoryWarning: '预计内存用量超过预算。',
  localModeNoRemote: '模型下载已设为仅使用本地文件。',
  modelscopeMissingRepo: 'ModelScope 暂无此模型镜像仓库，请切换至 hf-mirror 或 Hugging Face。',
  switchToHfMirror: '切换到 hf-mirror',
  translationTargetLangLabel: '默认翻译目标语言',
  translationTargetLangHint: '自动模式默认中英互译。',
  previewModeHint: PREVIEW_MODE_NOTICE,
  addCustomCloudGateway: '添加自定义云端网关',
  deleteCustomCloudGateway: '删除此网关',
  reasoningLevelLabel: '推理强度',
  reasoningLevelDefault: '由服务决定',
  reasoningLevelHint: '可用强度取决于模型。',
} as const

export const CAPABILITY_SHORT_LABELS: Record<CapabilityId, string> = {
  ocr: 'OCR', chat: '问答', vision_qa: '视觉', translation: '翻译',
  embedding: '向量', reranker: '重排', dictionary: '词典', postprocess: '后处理',
}
export const PURPOSE_GROUP_META: ReadonlyArray<{ id: PurposeGroup; label: string; shortLabel: string; capabilities: ReadonlyArray<CapabilityId> }> = [
  { id: 'ocr', label: '文档解析与 OCR', shortLabel: '文档解析', capabilities: ['ocr'] },
  { id: 'llm', label: '问答、视觉与翻译', shortLabel: '问答与翻译', capabilities: ['chat', 'vision_qa', 'translation', 'postprocess'] },
  { id: 'semantic', label: '语义向量与重排', shortLabel: '向量与重排', capabilities: ['embedding', 'reranker'] },
  { id: 'dictionary', label: '离线词典', shortLabel: '词典', capabilities: ['dictionary'] },
]
export const REASONING_LEVEL_META: Record<ReasoningLevel, { label: string }> = {
  off: { label: 'off · 关闭思考' },
  low: { label: 'low · 轻量推理' },
  medium: { label: 'medium · 均衡推理' },
  high: { label: 'high · 深度推理' },
  xhigh: { label: 'xhigh · 超高推理' },
  max: { label: 'max · 极限推理' },
}
export const PRESET_META: ReadonlyArray<{ id: PresetId; label: string; description: string }> = [
  { id: 'local_offline', label: '本地离线', description: '使用本地模型，开启离线锁。' },
  { id: 'hybrid_fast', label: '本地优先', description: '解析和问答优先使用本地模型，关闭离线锁。' },
  { id: 'cloud_lite', label: '云端优先', description: '解析、问答和翻译改用云端，关闭离线锁。' },
  { id: 'custom', label: '自定义', description: '分别选择各项功能使用的服务。' },
]
export const PRESET_LABELS = Object.fromEntries(PRESET_META.map((p) => [p.id, p.label])) as Record<PresetId, string>
export const MODEL_SOURCE_META: ReadonlyArray<{ id: ModelSource; label: string; endpoint: string }> = [
  { id: 'huggingface', label: 'Hugging Face', endpoint: 'huggingface.co' },
  { id: 'hf_mirror', label: 'hf-mirror', endpoint: 'hf-mirror.com' },
  { id: 'modelscope', label: 'ModelScope', endpoint: 'modelscope.cn' },
  { id: 'local', label: '仅本地文件', endpoint: 'file://' },
]
export const TRANSLATION_TARGET_LANGS: ReadonlyArray<{ code: string; label: string }> = [
  { code: 'auto', label: '自动（中↔英）' }, { code: 'zh-CN', label: '简体中文' }, { code: 'zh-TW', label: '繁體中文' },
  { code: 'en', label: 'English' }, { code: 'ja', label: '日本語' }, { code: 'ko', label: '한국어' },
  { code: 'fr', label: 'Français' }, { code: 'de', label: 'Deutsch' }, { code: 'es', label: 'Español' }, { code: 'ru', label: 'Русский' },
]
export const PYPI_MIRROR_META: ReadonlyArray<{ id: PypiMirror; label: string; host: string; indexUrl: string }> = [
  { id: 'aliyun', label: '阿里云', host: 'mirrors.aliyun.com', indexUrl: 'https://mirrors.aliyun.com/pypi/simple' },
  { id: 'tsinghua', label: '清华 TUNA', host: 'pypi.tuna.tsinghua.edu.cn', indexUrl: 'https://pypi.tuna.tsinghua.edu.cn/simple' },
  { id: 'official', label: 'PyPI 官方', host: 'pypi.org', indexUrl: 'https://pypi.org/simple' },
]
export const CAPABILITY_META: Record<CapabilityId, { label: string; note: string }> = {
  ocr: { label: 'OCR / 文档解析', note: '' },
  chat: { label: '伴读主问答', note: '' },
  vision_qa: { label: '视觉框选问答', note: '需使用支持图片的模型。' },
  translation: { label: '交错双语翻译', note: '' },
  embedding: { label: '语义向量', note: '用于检索已有向量索引。' },
  reranker: { label: '语义重排', note: '调整伴读检索结果的顺序。' },
  dictionary: { label: '快速查词', note: '使用已添加的本地词典。' },
  postprocess: { label: '文档后处理', note: '此处仅保存配置。' },
}
export const SERVICE_HUB_TABS: ReadonlyArray<{ id: ServiceHubTab; label: string }> = [
  { id: 'overview', label: '预设与概览' }, { id: 'providers', label: '引擎与供应商' },
  { id: 'routing', label: '能力路由' }, { id: 'typography', label: '阅读与排版' }, { id: 'advanced', label: '高级与工具' },
]

export const SETUP_COPY = {
  title: '配置 MinerU',
  description: '安装 MinerU 并下载模型后，可使用它解析文档。',
  stepPython: '1. 检查 Python',
  stepMineru: '2. 安装 MinerU',
  stepModels: '3. 下载模型',
  mineruReady: '已找到 MinerU',
  mineruMissing: '未找到 MinerU',
  mineruVersion: (version: string) => `当前版本 ${version}`,
  mineruIncompatible: '请升级到 MinerU 4.5.6 后继续。',
  mineruUpgrade: '可升级到 MinerU 4.5.6。',
  pythonReady: '已找到可用的 Python',
  pythonMissing: '未找到受支持的 Python',
  pythonOld: '当前 Python 版本不能安装 MinerU。需要 3.11 到 3.14，推荐 3.12。',
  pythonDetected: (version: string | null | undefined, path: string | null | undefined) => `已检测到：Python ${version ?? '未知'}${path ? `（${path}）` : ''}`,
  pythonHint: '安装 Python 3.12 后重新检查。',
  uvMissing: '未找到 uv，将使用 python3 创建虚拟环境',
  modelsReady: '所选模型已就绪',
  modelsMissing: '还缺模型',
  pypiMirror: 'PyPI 镜像源',
  installNow: '安装 MinerU',
  reinstallNow: '重新安装 MinerU',
  installing: '正在安装 MinerU…',
  cancelInstall: '取消安装',
  canceling: '正在取消…',
  installCanceled: '已取消 MinerU 安装。',
  installBlockedPython: '请先安装 Python 3.11–3.14，再使用应用内安装。',
  installOffline: '离线锁已开启，无法联网安装 MinerU。',
  installHintLabel: '手动安装命令',
  copyCommand: '复制命令',
  copied: '已复制安装命令',
  copyFailed: '复制失败，请手动选中命令。',
  afterInstall: '安装完成后重新检查。',
  downloadBlocked: '先安装 MinerU，再下载模型。',
  downloadBlockedVersion: '当前 MinerU 版本过旧（需 4.5.0 及以上），请先升级再下载模型。',
  downloadSource: '模型下载源',
  cancelDownload: '取消下载',
  downloadCanceled: '已取消模型下载。',
  closeBlockedInstall: 'MinerU 正在安装中，请先点击「取消安装」再关闭窗口。',
  closeBlockedDownload: '模型正在下载中，请先点击「取消下载」再关闭窗口。',
  recheck: '重新检查',
  recommended: '常用模型包',
  recommendedNote: '约 1.7 GB，适合公式和复杂版面。',
  smallOnly: '仅小模型',
  smallOnlyNote: '约 433 MB，可使用预览和基础档。',
  later: '稍后配置',
  laterNote: '可稍后在设置中继续。',
  download: '下载所选模型',
  start: '启动 MinerU',
  continue: '开始使用',
  downloading: '正在下载',
  downloadingCount: (done: number, total: number) => `正在下载 ${done} / ${total}`,
  pendingFiles: (count: number, size: string) => (size ? `待下载 ${count} 个文件，合计 ${size}` : `待下载 ${count} 个文件`),
  offline: '离线锁已开启，无法下载模型。',
  stillMissing: '下载结束，但仍有模型未就绪。请重新检查后再试。',
} as const

export const LOCAL_MODEL_PREP_HINTS: Record<string, string> = {
  ovis_ocr3: '解析时按需加载本地模型。',
  mineru_local: '下载后可启动 MinerU。',
  llama_cpp: '下载后请通过 llama-server 加载模型。',
}
export const MODEL_VARIANT_HINTS = {
  mineruSmall: '默认选择 ONNX 版。',
  mineruPack: '标准和高级档需要视觉模型。',
  ovisQuant: 'Q4 为默认，下载和内存用量较少。',
  hyMt3: '内存不足时可选占用较小的 Q4 版本。',
} as const
