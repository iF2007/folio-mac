/**
 * Centralized Simplified Chinese UI copy adhering strictly to plan §1.4:
 * - Concise verb+object actions (2-6 chars)
 * - Factual descriptions with numbers
 * - Zero defensive/apologetic/AI-fluff phrasing
 * - Zero excluded modules
 */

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
    actionLabel: '导入文档',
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
