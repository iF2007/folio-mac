/**
 * Centralized Simplified Chinese UI copy adhering strictly to Quiet Atelier guidelines:
 * - Concise verb+object actions (2-6 chars)
 * - Factual descriptions with numbers
 * - Zero defensive/apologetic/AI-fluff phrasing
 * - Zero excluded modules
 */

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

export const THEME_LABELS = {
  dark: '深色',
  light: '浅色',
  system: '跟随系统',
} as const

export const FONT_LABELS = {
  sans: '无衬线',
  serif: '衬线',
} as const

export const VIEW_MODE_LABELS: Record<ViewMode, string> = {
  original: '原版',
  split: '分屏',
  pip: '画中画',
  reflow: '重排',
}

export const TIER_META: Record<ParseTier, { short: string; label: string; note: string }> = {
  flash: { short: 'flash', label: 'flash · 极速预览', note: '快速建索引，公式保留原图。' },
  basic: { short: 'basic', label: 'basic · 本地小模型', note: '本地小模型解析文字与表格。' },
  standard: {
    short: 'standard',
    label: 'standard · 均衡精排',
    note: '默认档：小模型 + 1.2B VLM 精排公式与复杂版面。',
  },
  advanced: { short: 'advanced', label: 'advanced · 全量视觉', note: '全量 VLM 解析复杂版面。' },
}

export function getTierMeta(tier: string | null | undefined): { short: string; label: string; note: string } {
  return TIER_META[normalizeParseTier(tier)]
}

export const MODE_META: Record<ParseMode, { label: string; note: string }> = {
  auto: { label: 'auto · 自动', note: '有文本层优先直读，扫描页走 OCR。' },
  txt: { label: 'txt · 文本', note: '仅提取 PDF 内嵌文本层。' },
  ocr: { label: 'ocr · 强制识别', note: '忽略内嵌文本层，逐页图像识别。' },
}

export const PREVIEW_MODE_NOTICE = '浏览器预览模式：桌面安全库未连接，数据仅保存在内存。'

export const STATUS_COPY = {
  activeCloudBadge: (count: number) => `云端 ${count} 项`,
  offlineLockOn: '离线锁已开',
  offlineLockOff: '离线锁已关',
  offlineLockToggle: '切换严格离线锁',
  offlineBlocked: (host: string) => `严格离线锁已开启，已阻止请求 ${host}。`,
  baselineBadge: 'M1 Pro 16GB',
  desktopDisconnected: PREVIEW_MODE_NOTICE,
} as const

export const SECTION_EMPTY_STATES: Record<
  NavSection,
  { heading: string; description: string; actionLabel: string; details: string[] }
> = {
  library: {
    heading: '资源库',
    description: '尚未导入文档。拖入 PDF / EPUB / 图片或点击导入；导入后先以预览档建索引，再精排当前页。',
    actionLabel: '导入文档',
    details: [
      '解析引擎：支持 MinerU 4.5.6、OvisOCR 3.0 本地 Metal 及云端结构化 OCR',
      '滑动窗口：16 页 · 并发窗口：1',
      '默认下载源：Hugging Face（支持切换 hf-mirror / ModelScope）· 阿里云 PyPI 镜像',
    ],
  },
  reader: {
    heading: '阅读',
    description: '当前无打开文档。从资源库选择文档后启用原版与重排分屏、双向高亮及画中画核对。',
    actionLabel: '打开资源库',
    details: [
      '默认排版：无衬线 · 16 px · 行高 1.75 · 栏宽 68 ch',
      '预载策略：前后 2 页，原版暗色反相默认关闭',
      '快捷键：Cmd+O 导入 · Cmd+F 搜索 · Cmd+\\ 切分屏 · Cmd+L 伴读',
    ],
  },
  excerpts: {
    heading: '摘录',
    description: '尚无摘录记录。在阅读视图中划词并点击「摘录」，条目将绑定页码与归一化坐标。',
    actionLabel: '前往阅读',
    details: [
      '高亮色：琥珀金（五方联动高亮专用）',
      '导出格式：Markdown（含引用与备注）',
      '本地存储：SQLite WAL + FTS5 检索',
    ],
  },
  settings: {
    heading: '服务与模型',
    description: '8 项能力均支持本地与云端独立切换，统一收纳于预设、路由、引擎与排版分页。',
    actionLabel: '查看预设',
    details: [
      '本地小模型：ONNX（433 MB）+ llama.cpp Metal Q8_0',
      '内存安全线按本机统一内存计算，VLM 空闲 90 秒卸载',
      '密钥托管：AES-256-GCM 密文存储，单主密钥（DEK）隔离',
    ],
  },
}

export const SERVICE_HUB_COPY = {
  heading: '服务与模型',
  subtitle: '8 项能力统一管理，本地与云端按需组合。',
  presetsTitle: '场景预设',
  routingTitle: '能力路由矩阵（8 项）',
  poolTitle: '引擎与供应商池',
  memoryTitle: '统一内存预算',
  modelSourceTitle: '本地模型下载源',
  pypiMirrorTitle: 'PyPI 安装镜像',
  modelDirLabel: '默认模型下载路径（只读）',
  revealInFinder: '在访达中查看',
  saveConfig: '保存配置',
  saveKey: '保存密钥',
  deleteKey: '删除密钥',
  downloadModel: '下载模型',
  redownloadModel: '重新下载',
  deleteModel: '删除模型',
  deleteModelConfirmTitle: '删除本地模型',
  deleteModelConfirmAction: '确认删除',
  deleteModelExternalCopyNotice:
    '已清理 Folio 模型目录；检测到外部 ~/.mineru/models 仍有副本，未触碰外部目录。',
  externalOnlyModelHint: '当前模型位于外部 ~/.mineru/models，需在外部目录手动清理。',
  externalRuntimeHint: 'Folio 可下载该权重，但需在外部启动对应本地推理服务后连接。',
  unsupportedModelDownload: '暂不支持应用内下载',
  downloadOvisOcr3: '一键下载 OvisOCR 3.0（703 MB）',
  noPresetPackHint: '由对应运行时按需拉取（无独立预置包）',
  cancelDownload: '取消下载',
  testConnection: '测试连接',
  checkLocalVlmReady: '检查就绪',
  fetchModels: '拉取模型列表',
  enableOfflineLock: '开启离线锁',
  disableOfflineLock: '关闭离线锁',
  switchPreset: '切换预设',
  followChat: '跟随主问答',
  disabled: '已关闭',
  neverEscalate: '绝不静默上传云端',
  keyConfigured: '已存密钥',
  keyMissing: '未存密钥',
  noApiKeyRequired: '免 API Key',
  localRuntime: '本地引擎',
  cloudProvider: '云端服务',
  localVlmOcrSummaryTitle: '本地 Metal 视觉 OCR（自动托管）',
  localVlmOcrSummaryBody:
    '离线可用、免 API Key，首次解析时自动按需拉起本机 llama-server Metal，空闲 90 秒自动卸载。',
  localVlmOcrAdvancedEndpoint: '高级：自定义服务地址（留空或保持默认即由 Folio 自动托管）',
  ovisOcr3Ready: 'OvisOCR 3.0：已就绪',
  ovisOcr3NeedDownload: 'OvisOCR 3.0：待下载模型',
  ovisOcr3Checking: 'OvisOCR 3.0：待检测',
  installed: '已安装',
  notInstalled: '未下载',
  clearThinkingLabel: '启用 clear_thinking',
  clearThinkingHint: '裁剪历史思考文本，降低重复 token 计费。GLM-5.3/5.4 不接受 disabled。',
  providerPinLabel: 'OpenRouter 供应商固定',
  providerPinPlaceholder: '例如：Anthropic, Google',
  apiKeyPlaceholder: '输入 API Key（仅加密写入本地安全库）',
  baseUrlLabel: '接口地址',
  protocolLabel: '协议',
  memoryNote: '安全线按本机统一内存计算；VLM 空闲 90 秒卸载，翻译空闲 180 秒卸载。',
  memoryWarning: '当前峰值超过安全线，将触发互斥卸载。',
  localModeNoRemote: '当前为本地离线模式，拒绝发起网络下载。',
  hfMirrorEnvHint: '自动注入 HF_ENDPOINT=https://hf-mirror.com 与 HF_HUB_DISABLE_XET=1。',
  modelscopeMissingRepo: 'ModelScope 暂无此模型镜像仓库，请切换至 hf-mirror 或 Hugging Face。',
  switchToHfMirror: '切换到 hf-mirror',
  translationTargetLangLabel: '默认翻译目标语言',
  translationTargetLangHint: '自动模式会自动探测源语言并默认执行中英互译；也可显式指定固定目标语言。',
  previewModeHint: PREVIEW_MODE_NOTICE,
  addCustomCloudGateway: '添加自定义云端网关',
  deleteCustomCloudGateway: '删除此网关',
  reasoningLevelLabel: '推理强度（Reasoning Level）',
  reasoningLevelDefault: '默认（不注入）',
  reasoningLevelHint:
    '控制发送给本地网关的 reasoning_effort 与 chat_template_kwargs.enable_thinking；选默认则完全不注入。',
} as const

export const CAPABILITY_SHORT_LABELS: Record<CapabilityId, string> = {
  ocr: 'OCR',
  chat: '问答',
  vision_qa: '视觉',
  translation: '翻译',
  embedding: '向量',
  reranker: '重排',
  dictionary: '词典',
  postprocess: '后处理',
}

export const PURPOSE_GROUP_META: ReadonlyArray<{
  id: PurposeGroup
  label: string
  shortLabel: string
  capabilities: ReadonlyArray<CapabilityId>
}> = [
  { id: 'ocr', label: '文档解析与 OCR', shortLabel: '文档解析', capabilities: ['ocr'] },
  {
    id: 'llm',
    label: '问答、视觉与翻译',
    shortLabel: '问答与翻译',
    capabilities: ['chat', 'vision_qa', 'translation', 'postprocess'],
  },
  {
    id: 'semantic',
    label: '语义向量与重排',
    shortLabel: '向量与重排',
    capabilities: ['embedding', 'reranker'],
  },
  { id: 'dictionary', label: '离线词典', shortLabel: '词典', capabilities: ['dictionary'] },
]

export const REASONING_LEVEL_META: Record<ReasoningLevel, { label: string; note: string }> = {
  off: { label: 'off · 关闭思考', note: '注入 reasoning_effort=none 与 enable_thinking=false' },
  low: { label: 'low · 轻量推理', note: '注入 reasoning_effort=low 与 enable_thinking=true' },
  medium: { label: 'medium · 均衡推理', note: '注入 reasoning_effort=medium 与 enable_thinking=true' },
  high: { label: 'high · 深度推理', note: '注入 reasoning_effort=high 与 enable_thinking=true' },
  xhigh: { label: 'xhigh · 超高推理', note: '注入 reasoning_effort=xhigh 与 enable_thinking=true' },
  max: { label: 'max · 极限推理', note: '注入 reasoning_effort=max 与 enable_thinking=true' },
}

export const PRESET_META: ReadonlyArray<{
  id: PresetId
  label: string
  description: string
}> = [
  { id: 'local_offline', label: '全本地离线', description: '8 项全部本地执行，强制开启严格离线锁。' },
  { id: 'hybrid_fast', label: '混合极速', description: '本地 MinerU + 向量 + 词典，问答按需接入云端。' },
  { id: 'cloud_lite', label: '全云端轻装', description: '零本地大模型常驻，仅保留 24 MB 本地词典。' },
  { id: 'custom', label: '自定义组合', description: '单项能力独立覆写，保持其余路由不变。' },
]

export const PRESET_LABELS: Record<PresetId, string> = Object.fromEntries(
  PRESET_META.map((p) => [p.id, p.label]),
) as Record<PresetId, string>

export const MODEL_SOURCE_META: ReadonlyArray<{
  id: ModelSource
  label: string
  endpoint: string
}> = [
  { id: 'huggingface', label: 'Hugging Face', endpoint: 'huggingface.co' },
  { id: 'hf_mirror', label: 'hf-mirror', endpoint: 'hf-mirror.com' },
  { id: 'modelscope', label: 'ModelScope', endpoint: 'modelscope.cn' },
  { id: 'local', label: '本地离线', endpoint: 'file://' },
]

export const TRANSLATION_TARGET_LANGS: ReadonlyArray<{
  code: string
  label: string
}> = [
  { code: 'auto', label: '自动（中↔英）' },
  { code: 'zh-CN', label: '简体中文' },
  { code: 'zh-TW', label: '繁體中文' },
  { code: 'en', label: 'English' },
  { code: 'ja', label: '日本語' },
  { code: 'ko', label: '한국어' },
  { code: 'fr', label: 'Français' },
  { code: 'de', label: 'Deutsch' },
  { code: 'es', label: 'Español' },
  { code: 'ru', label: 'Русский' },
]

export const PYPI_MIRROR_META: ReadonlyArray<{
  id: PypiMirror
  label: string
  host: string
  indexUrl: string
}> = [
  {
    id: 'aliyun',
    label: '阿里云',
    host: 'mirrors.aliyun.com',
    indexUrl: 'https://mirrors.aliyun.com/pypi/simple',
  },
  {
    id: 'tsinghua',
    label: '清华 TUNA',
    host: 'pypi.tuna.tsinghua.edu.cn',
    indexUrl: 'https://pypi.tuna.tsinghua.edu.cn/simple',
  },
  {
    id: 'official',
    label: 'PyPI 官方',
    host: 'pypi.org',
    indexUrl: 'https://pypi.org/simple',
  },
]

export const CAPABILITY_META: Record<CapabilityId, { label: string; note: string }> = {
  ocr: { label: 'OCR / 文档解析', note: '本地 MinerU 4.5.6、OvisOCR 3.0 与中美结构化解析服务。' },
  chat: { label: '伴读主问答', note: '默认不自动回退云端，引用编号执行硬校验。' },
  vision_qa: { label: '视觉框选问答', note: '可跟随主问答模型，或指定多模态模型。' },
  translation: { label: '交错双语翻译', note: '默认开启 LaTeX 占位符保护，预取后 1 页。' },
  embedding: { label: '语义向量', note: '关闭后退回纯 FTS5 BM25 关键词检索。' },
  reranker: { label: '语义重排', note: '默认关闭，使用 RRF 融合排序。' },
  dictionary: { label: '快速查词', note: '先查本地 .mdx 词典，未命中不自动发请求。' },
  postprocess: { label: '文档后处理', note: '默认关闭，标题定级与跨页合并按需开启。' },
}

export const SERVICE_HUB_TABS: ReadonlyArray<{ id: ServiceHubTab; label: string }> = [
  { id: 'overview', label: '预设与概览' },
  { id: 'providers', label: '引擎与供应商' },
  { id: 'routing', label: '能力路由' },
  { id: 'typography', label: '阅读与排版' },
  { id: 'advanced', label: '高级与工具' },
]

export const SETUP_COPY = {
  title: '准备本地解析',
  description: '按下面三步完成。装好 MinerU 并下载模型后，Folio 会启动本地解析服务。',
  stepPython: '1. 检查 Python',
  stepMineru: '2. 安装 MinerU 4.5.6',
  stepModels: '3. 选择并下载模型',
  mineruReady: '已找到 mineru-api',
  mineruMissing: '未找到 mineru-api',
  mineruVersion: (version: string) => `当前版本 ${version}`,
  mineruIncompatible: '当前版本低于 4.5.0，不兼容 Folio 所需的 v1 解析接口。请安装 MinerU 4.5.6 后再继续。',
  mineruUpgrade: '当前版本低于 4.5.6，建议重新执行安装命令升级到 4.5.6。',
  pythonReady: '已找到可用的 Python',
  pythonMissing: '未找到受支持的 Python',
  pythonOld: '当前 Python 版本不能安装 MinerU。需要 3.11 到 3.14，推荐 3.12。',
  pythonDetected: (version: string | null | undefined, path: string | null | undefined) =>
    `已检测到：Python ${version ?? '未知'}${path ? `（${path}）` : ''}`,
  pythonHint: '可先安装 Python 3.12，再重新检查。Homebrew 可用 brew install python@3.12。',
  uvReady: '已找到 uv',
  uvMissing: '未找到 uv，将使用 python3 创建虚拟环境',
  modelsReady: '所选模型已就绪',
  modelsMissing: '还缺模型',
  pypiMirror: 'PyPI 镜像源',
  installNow: '一键安装 MinerU 4.5.6',
  reinstallNow: '重新安装 MinerU 4.5.6',
  installing: '正在安装 MinerU 4.5.6…',
  cancelInstall: '取消安装',
  canceling: '正在取消…',
  installCanceled: '已取消 MinerU 安装。',
  installBlockedPython: '请先安装 Python 3.11–3.14，再使用应用内安装。',
  installOffline: '离线锁已开启，无法联网安装 MinerU。',
  installHintLabel: '也可在终端手动运行这条命令，装到 ~/mineru-venv',
  copyCommand: '复制命令',
  copied: '已复制安装命令',
  copyFailed: '复制失败，请手动选中命令。',
  afterInstall: '安装完成后点重新检查。Folio 会查找 PATH、~/.local/bin 和 ~/mineru-venv。',
  downloadBlocked: '先安装 MinerU，再下载模型。',
  downloadBlockedVersion: '当前 MinerU 版本过旧（需 4.5.0 及以上），请先升级再下载模型。',
  downloadSource: '模型下载源',
  cancelDownload: '取消下载',
  downloadCanceled: '已取消模型下载。',
  closeBlockedInstall: 'MinerU 正在安装中，请先点击「取消安装」再关闭窗口。',
  closeBlockedDownload: '模型正在下载中，请先点击「取消下载」再关闭窗口。',
  recheck: '重新检查',
  recommended: '推荐：ONNX 小模型 + GGUF 视觉模型',
  recommendedNote: '约 1.7 GB。对应默认 standard 档，适合论文、扫描件和公式。',
  smallOnly: '仅小模型：ONNX',
  smallOnlyNote: '约 433 MB。适合 flash 和 basic。之后仍可再下载视觉模型。',
  later: '稍后配置',
  laterNote: '先用资源库。需要本地解析时再从提示条继续。',
  download: '下载所选模型',
  start: '启动 MinerU',
  continue: '开始使用',
  downloading: '正在下载',
  downloadingCount: (done: number, total: number) => `正在下载 ${done} / ${total}`,
  pendingFiles: (count: number, size: string) =>
    size ? `待下载 ${count} 个文件，合计 ${size}` : `待下载 ${count} 个文件`,
  offline: '离线锁已开启，无法下载模型。',
  stillMissing: '下载结束，但仍有模型未就绪。请重新检查后再试。',
} as const

export const LOCAL_MODEL_PREP_HINTS: Record<string, string> = {
  ovis_ocr3:
    '下载校验落盘后不会常驻后台。首次解析时会自动拉起本地引擎，完成首次 Metal 着色器编译并载入约 703 MB 权重，首次约 5–10 秒，后续热启约 1–2 秒；空闲 90 秒后自动卸载释放内存。',
  mineru_local:
    '下载校验并写入清单后，首次解析前需启动本地 MinerU 服务并预加载模型到内存。仅小模型约 10–15 秒，含 1.2B 视觉模型约 20–30 秒。',
  llama_cpp:
    '下载校验落盘后不会自动运行，需自行用外部 llama-server 加载权重文件（载入约 2–5 秒）。',
}

export const MODEL_VARIANT_HINTS = {
  mineruSmall:
    '默认只需下载 ONNX 版（体积约 433 MB，内存更省、启动更快）。PyTorch MPS 版仅在手动修改 folio.yaml 为 small_backend: torch 时生效，无需同时下载。',
  mineruPack:
    '日常含公式、扫描件或复杂表格推荐 ONNX + 1.2B 视觉模型（开启标准/高级档）；仅需轻快纯文本或磁盘紧张时先只下 ONNX 小模型（仅快速/基础档）。',
  ovisQuant:
    '默认选 Q4_K_M（约 703 MB，更快且文字精度与原版 BF16 持平）。仅在密集公式追求极限细节且内存充裕时可选 Q8_0（约 1.02 GB，慢约 25–75%，内存多占约 300 MB）；勿用 1.25Bit/2Bit 过度量化版。',
  hyMt3:
    '默认 1.8B Q8_0（约 1.91 GB）兼顾 16 GB 内存与翻译质量；内存紧张可改用 Q4_K_M，内存 ≥24 GB 可尝试更大参数量（勿选 1.25Bit/2Bit 极低量化）。',
} as const

export const BANNED_COPY_WORDS = [
  '赋能',
  '一站式',
  '极致',
  '畅享',
  '贴心',
  '为您',
  '智能伴随',
  '因材施教',
  '安心',
  '全面守护',
  '轻松搞定',
  '无缝衔接',
  '尊敬的用户',
  '马上就好',
] as const

export const EXCLUDED_SCOPE_TERMS = [
  '复习',
  'FSRS',
  '闪卡',
  '出题',
  '日结',
  '远程',
  '手机',
] as const
