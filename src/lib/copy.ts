/**
 * Centralized Simplified Chinese UI copy adhering strictly to plan §1.4:
 * - Concise verb+object actions (2-6 chars)
 * - Factual descriptions with numbers
 * - Zero defensive/apologetic/AI-fluff phrasing
 * - Zero excluded modules
 */

import type { CapabilityId, ModelSource, PresetId } from './ipc'

export type NavSection = 'library' | 'reader' | 'excerpts' | 'settings'

export const APP_TITLE = 'Folio'

export const NAV_ITEMS: ReadonlyArray<{ id: NavSection; label: string }> = [
  { id: 'library', label: '书库' },
  { id: 'reader', label: '阅读' },
  { id: 'excerpts', label: '摘录' },
  { id: 'settings', label: '设置' },
]

export const THEME_LABELS = {
  dark: '深色',
  light: '浅色',
  system: '跟随系统',
} as const

export const STATUS_COPY = {
  activeCloudBadge: (count: number) => `当前 ${count} 项使用云端`,
  offlineLockOn: '严格离线锁已开启',
  offlineLockOff: '严格离线锁已关闭',
  offlineLockToggle: '切换严格离线锁',
  offlineBlocked: (host: string) => `严格离线锁已开启，已阻止请求 ${host}。`,
  baselineBadge: 'M1 Pro 16GB',
  desktopDisconnected: '当前在浏览器预览模式运行，桌面安全库未连接。',
} as const

export const SECTION_EMPTY_STATES: Record<
  NavSection,
  { heading: string; description: string; actionLabel: string; details: string[] }
> = {
  library: {
    heading: '书库',
    description: '尚未导入文档。支持 PDF 与 EPUB；导入后先以 flash 建索引，再优先精排当前页。',
    actionLabel: '打开设置',
    details: [
      '默认解析档：MinerU 4.5.3（standard / auto）',
      '滑动窗口：16 页 · 并发窗口：1',
      '默认下载源：huggingface（可在设置切换 hf-mirror / ModelScope / 本地）',
    ],
  },
  reader: {
    heading: '阅读',
    description: '当前无打开文档。从书库选择文档后启用原版与重排分屏、双向高亮及画中画核对。',
    actionLabel: '打开书库',
    details: [
      '默认排版：无衬线 · 16 px · 行高 1.75 · 栏宽 68 ch',
      '预载策略：前后 2 页，原版暗色反相关',
      '快捷键：Cmd+O 导入 · Cmd+F 搜索 · Cmd+\\ 切换分屏',
    ],
  },
  excerpts: {
    heading: '摘录',
    description: '尚无摘录记录。在阅读视图中划词或框选后保存，条目将绑定精确页码与归一化坐标。',
    actionLabel: '前往阅读',
    details: [
      '高亮色：琥珀金（专用于五方联动高亮）',
      '导出格式：Markdown + 图片切片',
      '本地存储：SQLite WAL + FTS5 检索',
    ],
  },
  settings: {
    heading: '服务与模型',
    description: '全部 8 项能力均支持本地与云端自由组合。默认绝不静默上传文档至云端。',
    actionLabel: '查看预设',
    details: [
      '本地小模型：PyTorch MPS（412 MB）+ llama.cpp Metal Q8_0（--parallel 2）',
      '内存上限：应用安全线 8.5 GB / 16 GB 统一内存，VLM 空闲 90 秒卸载',
      '密钥托管：AES-256-GCM 密文存储，单主密钥（DEK）隔离',
    ],
  },
}

export const SERVICE_HUB_COPY = {
  heading: '服务与模型',
  subtitle: '全部 8 项能力收敛于同一入口，本地与云端可独立切换。默认绝不静默上传云端。',
  presetsTitle: '场景预设',
  routingTitle: '能力路由矩阵（8 项）',
  poolTitle: '引擎与供应商池',
  memoryTitle: '统一内存预算',
  modelSourceTitle: '本地模型下载源',
  modelDirLabel: '模型目录',
  saveConfig: '保存配置',
  saveKey: '保存密钥',
  deleteKey: '删除密钥',
  downloadModel: '下载模型',
  testConnection: '测试连接',
  enableOfflineLock: '开启离线锁',
  disableOfflineLock: '关闭离线锁',
  switchPreset: '切换预设',
  followChat: '跟随主问答',
  disabled: '已关闭',
  neverEscalate: '绝不静默上传云端',
  keyConfigured: '已存密钥',
  keyMissing: '未存密钥',
  localRuntime: '本地引擎',
  cloudProvider: '云端服务',
  installed: '已安装',
  notInstalled: '未下载',
  clearThinkingLabel: '启用 clear_thinking',
  clearThinkingHint: '裁剪历史思考文本，降低重复 token 计费。GLM-5.3/5.4 不接受 disabled。',
  providerPinLabel: 'OpenRouter 供应商固定',
  providerPinPlaceholder: '例如：Anthropic, Google',
  apiKeyPlaceholder: '输入 API Key（仅加密写入本地安全库）',
  baseUrlLabel: '接口地址',
  protocolLabel: '协议',
  memoryNote: '应用安全线 8.5 GB / 16.0 GB；VLM 空闲 90 秒卸载，翻译空闲 180 秒卸载。',
  memoryWarning: '当前峰值超过 8.5 GB 安全线，将触发互斥卸载。',
  localModeNoRemote: '当前为本地离线模式，拒绝发起网络下载。',
  hfMirrorEnvHint: '自动注入 HF_ENDPOINT=https://hf-mirror.com 与 HF_HUB_DISABLE_XET=1。',
  previewModeHint: '当前在浏览器预览模式运行，配置仅保存在内存，桌面端将持久化至 SQLite。',
} as const

export const PRESET_META: ReadonlyArray<{
  id: PresetId
  label: string
  description: string
}> = [
  { id: 'local_offline', label: '全本地离线', description: '8 项全部本地执行，强制开启严格离线锁。' },
  { id: 'hybrid_fast', label: '混合极速', description: '本地 MinerU + 本地向量 + 本地词典，问答按需接入云端。' },
  { id: 'cloud_lite', label: '全云端轻装', description: '零本地大模型常驻，仅保留 24 MB 本地词典。' },
  { id: 'custom', label: '自定义组合', description: '单项能力独立覆写，保持其余路由不变。' },
]

export const MODEL_SOURCE_META: ReadonlyArray<{
  id: ModelSource
  label: string
  endpoint: string
}> = [
  { id: 'huggingface', label: 'Hugging Face', endpoint: 'huggingface.co' },
  { id: 'hf_mirror', label: 'HF-Mirror', endpoint: 'hf-mirror.com' },
  { id: 'modelscope', label: 'ModelScope', endpoint: 'modelscope.cn' },
  { id: 'local', label: '本地离线', endpoint: 'file://' },
]

export const CAPABILITY_META: Record<CapabilityId, { label: string; note: string }> = {
  ocr: { label: 'OCR / 文档解析', note: '支持本地 MinerU 4.5.3 与中美结构化解析服务。' },
  chat: { label: '伴读主问答', note: '默认不自动回退云端，引用编号执行硬校验。' },
  vision_qa: { label: '视觉框选问答', note: '可跟随主问答模型，或独立指定多模态模型。' },
  translation: { label: '交错双语翻译', note: '默认开启 LaTeX 占位符保护，预取后 1 页。' },
  embedding: { label: '语义向量', note: '关闭后退回纯 FTS5 BM25 关键词检索。' },
  reranker: { label: '语义重排', note: '默认关闭，使用 RRF 融合排序。' },
  dictionary: { label: '快速查词', note: '先查本地 .mdx 词典，未命中不自动发云端请求。' },
  postprocess: { label: '文档后处理', note: '默认关闭，标题定级与跨页表格合并按需开启。' },
}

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
