# Folio UI/UX 设计与重构方案（Quiet Atelier · 静谧研读）

本文记录当时的界面审查与修复。当前版本与启动流程以 [`README.md`](../README.md) 为准。

![Design System](https://img.shields.io/badge/Design-Quiet%20Atelier-2860c8?style=flat-square)
![Contrast](https://img.shields.io/badge/WCAG%20AA-%E2%89%A5%204.5%3A1-1b6f44?style=flat-square)
![Language](https://img.shields.io/badge/UI-%E7%AE%80%E4%BD%93%E4%B8%AD%E6%96%87-4f8ef7?style=flat-square)
![Min Width](https://img.shields.io/badge/Min%20Width-960px-53504a?style=flat-square)
![Tests](https://img.shields.io/badge/Vitest-28%2F28%20PASS-1b6f44?style=flat-square)

> 面向 **16 GB M1 Pro** 桌面研读场景的一次性 UI/UX 审查、重构与 P0/P1 修复记录。默认 **Obsidian 深色**，提供 **Warm Paper 浅色** 与 **跟随系统**。琥珀金专用于五方联动高亮，克制蓝专用于聚焦、选区与流式生成。

---

## 📋 目录

- [1. 审计问题与修复总览](#1-审计问题与修复总览)
- [2. Quiet Atelier 设计令牌与 WCAG AA 对比度](#2-quiet-atelier-设计令牌与-wcag-aa-对比度)
- [3. 信息架构与渐进式披露](#3-信息架构与渐进式披露)
- [4. 文案规范与依赖精简](#4-文案规范与依赖精简)
- [5. 键盘快捷键](#5-键盘快捷键)
- [6. 实测验证与已知边界](#6-实测验证与已知边界)

---

## 1. 审计问题与修复总览

| 级别 | 模块 | 原始问题 | 修复方案 |
| :--- | :--- | :--- | :--- |
| **P0** | `App.tsx` | `handleReparsePage` 为空实现，点击重排无 IPC 调用 | 接入 `ipc.reparsePage`，合并页级结果并刷新快照与 Toast 反馈 |
| **P0** | `ReflowPane.tsx` | 公式与插图 URL 缺失 `bookId` 前缀 | 统一通过 `resolveBlockImageUrl(bookId, path)` 输出 `folio://localhost/<bookId>/...` |
| **P0** | `App.tsx` / `ReaderView.tsx` | 未水合 `AppSettings` 排版设置；`darkInvert` 默认 `true` 与后端不符 | 启动加载 `ipc.getSettings()`，统一 `original_dark_invert: false` 与实时排版持久化 |
| **P0** | `ReaderView.tsx` | 未解析页回退渲染整本书块，掩盖空状态 | 严格传 `pageBlocks`，展示清晰空页提示 |
| **P0** | `OriginalPdfPane.tsx` | macOS 原生路径跳过框选截图；未配置 `pdfjs-dist` worker | 经 `folio://tile/<id>/<p>?x&y&w&h&scale=2` 抓取 PNG base64；绑定 `?url` 打包 worker |
| **P0** | `markdown.ts` | `worker.onerror` 悬挂 Promise；**DOMPurify `SAFE_URL_RE` 误删 KaTeX 根号 SVG `d`/`viewBox`** | 异常时终止 Worker 并回退同步渲染；修复正则并保留 `javascript:`/`data:`/`vbscript:` 拦截 |
| **P1** | `App.tsx` | 查词追问读取过期 `attachedSelection`；跨书引用跳转不切书 | 显式传入 `selectedText`；引用跳转支持跨书 `loadBookContext` |
| **P1** | `ServiceHub.tsx` | 单页平铺 29 个供应商；模型目录全tab重复；`mmproj` 不可下载 | 拆分为 **5 个渐进式分页**；侧栏分组可搜；按运行时过滤模型；支持多文件逐个下载与取消 |
| **P1** | `SystemToolsSection.tsx` | MCP 状态徽章写死 `默认关`；日志占位格式与 MinerU 4.5.3 不符 | 实时绑定 `已开启/已关闭`；更新为 `MinerU stage: name=..., elapsed_s=..., pid=...`；接入报告对比与恢复确认 |
| **P1** | `CommandPalette.tsx` | 自定义 `div` 遮罩缺少 `Escape` 关闭与焦点陷阱 | 基于 `@base-ui/react/dialog` 重建，补全搜索、预设、主题、字体与重排命令 |
| **P1** | `DictPopover.tsx` / `EpubSandbox.tsx` | 硬编码暗色与无效 `prose-invert`；未响应浅色模式 | 新增主题感知 `.folio-prose`；向沙箱 `srcDoc` 传入主题与排版变量 |
| **P1** | `switch.tsx` | 浅色模式未选中开关滑块与白色轨道融为一体 | 改用 `bg-hairline` + `border-ink-muted/35` 轨道与 `ring-1 ring-black/15` 滑块 |

---

## 2. Quiet Atelier 设计令牌与 WCAG AA 对比度

所有正文与交互标签均按 sRGB 相对亮度公式实测，满足 **WCAG AA ≥ 4.5:1**：

| 主题 | 令牌组合 | 修复前 | 修复后（色值 / 对比度） | 结果 |
| :--- | :--- | :---: | :--- | :---: |
| **Obsidian 深色** | `ink-muted / surface-elevated` | `#7c818c / #1f2127` (`4.12:1`) | `#8e939e / #1f2127` (**`5.22:1`**) | ✅ PASS |
| **Obsidian 深色** | `white / primary-button` | `#ffffff / #4f8ef7` (`3.21:1`) | `#ffffff / #2860c8` (**`5.84:1`**) | ✅ PASS |
| **Obsidian 深色** | `amber-text / surface` | `#d99b43 / #17181b` (`7.37:1`) | `#d99b43 / #17181b` (**`7.37:1`**) | ✅ PASS |
| **Obsidian 深色** | `blue / surface-elevated` | `#4f8ef7 / #1f2127` (`5.01:1`) | `#4f8ef7 / #1f2127` (**`5.01:1`**) | ✅ PASS |
| **Warm Paper 浅色** | `ink-muted / canvas` | `#7d786f / #faf8f4` (`4.13:1`) | `#635e56 / #faf8f4` (**`6.06:1`**) | ✅ PASS |
| **Warm Paper 浅色** | `ink-muted / surface` | `#7d786f / #f2efe9` (`3.82:1`) | `#635e56 / #f2efe9` (**`5.60:1`**) | ✅ PASS |
| **Warm Paper 浅色** | `ink-muted / surface-elevated` | `#7d786f / #ffffff` (`4.39:1`) | `#635e56 / #ffffff` (**`6.43:1`**) | ✅ PASS |
| **Warm Paper 浅色** | `amber-text / surface` | `#b87414 / #f2efe9` (`3.30:1`) | `#8f5608 / #f2efe9` (**`5.22:1`**) | ✅ PASS |
| **Warm Paper 浅色** | `white / primary-button` | `#ffffff / #2563eb` (`5.17:1`) | `#ffffff / #1d56d8` (**`6.22:1`**) | ✅ PASS |
| **Warm Paper 浅色** | `ok / surface` | `#1f7a4c / #f2efe9` (`4.64:1`) | `#1b6f44 / #f2efe9` (**`5.38:1`**) | ✅ PASS |

> `Warm Paper` 中边框与高亮填充保留 `#b87414`（`--folio-amber`），文本徽章与文字链接使用 `#8f5608`（`--folio-amber-text`）。`[data-tauri-drag-region]` 的 `no-drag` 已覆盖 `input`、`select`、`textarea`、`[role="tab"]` 与 `[role="combobox"]`。

---

## 3. 信息架构与渐进式披露

- **🔝 顶部标题栏**：移除常驻硬件基线徽章（迁入设置页），精简为 `Folio | 当前视图` + `云端 N 项` + `离线锁开关` + `外观切换`。
- **📚 书库 (`LibraryView`)**
  - 首屏就绪条：实时展示 `MinerU` 状态、当前预设与 `添加 API Key` 快捷入口，直达对应设置分页。
  - 拖放导入区（桌面端绑定 Tauri 原生文件拖放）、格式/状态筛选（`全部 / PDF / EPUB / 待精排`）与排序。
  - 后台解析队列仅在存在活动任务时轮询，支持单项取消；`page_count === 0` 显示 `页数待识别`；删除操作弹出确认框。
- **📖 阅读 (`ReaderView`)**
  - 消除 `-mx-8 -my-10` 布局 hack，工具栏适配 `960px` 最小窗宽无溢出：左（`目录` + 截断书名 + 档位）、中（可编辑页码跳转）、右（`原版 / 分屏 / 画中画 / 重排` 分段切换 + `双语` + `伴读` + **`⋯` 弹层**）。
  - `⋯` 弹层收纳低频设置：解析档位与 `重排当前页`、原版缩放、`原版暗色反相`、`框选截图`、字体/字号/行高/栏宽滑块。
  - 支持递归目录树、前后匹配文档内搜索（`Enter` / `Shift+Enter` + `1 / N`）、可点击快照 JSON 预览、可放大画中画窗口及 `Escape`/点击外部关闭的划词条与词典弹层。
- **💬 伴读 (`CompanionPanel`)**
  - 复用 `react-markdown` + `remark-gfm` + `remark-math` + `rehype-katex` 渲染表格、代码块、公式与已校验 `[n]` 引用徽章（过滤无效引用、保留 `arr[0]` 索引）。
  - 接入 `companion-stream` 事件按 `rAF` 合批流式追加；仅在接近底部时自动滚动。
  - 支持 `新对话`、历史记录弹层（加载/删除）、未配置模型引导条与真实截断书名。
- **🔖 摘录 (`ExcerptsView`)**
  - 支持关键词搜索、按书筛选、行内备注编辑、一键复制引用与删除确认框。
- **⚙️ 设置 (`ServiceHub`) — 5 分页渐进披露**
  1. `预设与概览`：4 张带说明的预设卡片、唯一全局隐私锁声明、统一内存预算条（`M1 Pro 16GB`）与 MinerU 启停控制。
  2. `能力路由`：8 行矩阵，支持运行位置、供应商、自定义模型 ID（`mdx_local` 隐藏模型输入）与 `去配置` 直跳。
  3. `引擎与供应商`：按 `本地 / 国内云端 / 海外云端 / 专用 OCR` 分组的可搜索垂直 `tablist`（含状态圆点与方向键导航），同步全部 29 个供应商预设与 9 个模型条目，支持多文件（含 `mmproj`）下载/取消、`打开模型目录`、IME 安全回车存密钥、未保存状态提示与延迟测速结果。自定义本地网关可填写 Base URL、模型名和可选 API Key。
  4. `阅读与排版`：字体、视图、字号、行高、栏宽、预载页数、反相开关，以及默认解析档/模式与护栏开关。
  5. `高级与工具`：折叠的 M1 Pro 调参面板 + `SystemToolsSection`（词典、MCP、备份/恢复确认、日志解析与吞吐报告对比表）。

---

## 4. 文案规范与依赖精简

- **术语修正**：`原版暗色反相关` → **`原版暗色反相`**；统一按钮为 2–6 字动宾短语（`重排当前页`、`用原图查看`、`升档重排`、`框选截图`、`删除文档`、`删除摘录`）。
- **去重复**：`绝不静默上传云端` 仅在设置页全局离线锁卡片声明一次；统一 `PREVIEW_MODE_NOTICE`、`TIER_META`、`MODE_META`、`SECTION_EMPTY_STATES` 至 `src/lib/copy.ts`。
- **零禁词与零排除模块**：Vitest 扫描覆盖全部视图、弹窗与 5 个设置分页，14 个禁词与 7 个排除词命中均为 `0`。
- **依赖调整**：
  - **已启用**：`react-markdown`、`remark-gfm`、`remark-math`、`rehype-katex`、`sonner`、`@base-ui/react/{dialog,popover,select,tabs}`、`@tauri-apps/plugin-opener`（`revealItemInDir` 打开模型目录）。
  - **已移除**：`foliate-js`（无 `allow-same-origin` 隔离约束下无法直接加载其模块且原包未声明运行时 zip 依赖；`EpubSandbox` 如实保持 `sandbox="allow-scripts"` 静态净化 HTML 预览）。
- **代码复用**：抽取 `src/lib/bbox.ts`、`src/components/MarkdownContent.tsx`、`src/components/ui/{dialog,empty-state,popover,select,tabs}.tsx` 与 `invokeTauri<T>()`。

---

## 5. 键盘快捷键

| 快捷键 | 作用域 | 动作 |
| :--- | :--- | :--- |
| `Cmd+K` / `Ctrl+K` | 全局 | 开关命令面板（`Escape` 关闭） |
| `Cmd+O` / `Ctrl+O` | 全局 | 导入 PDF / EPUB / 图片 |
| `Cmd+,` / `Ctrl+,` | 全局 | 打开服务与模型设置 |
| `Cmd+\` / `Ctrl+\` | 阅读 | 切换分屏 / 画中画 |
| `Cmd+L` / `Ctrl+L` | 阅读 | 开关伴读面板 |
| `Cmd+F` / `Ctrl+F` | 阅读（已打开文档） | 文档内搜索（`Enter` 下一处 / `Shift+Enter` 上一处） |
| `Escape` | 弹窗 / 搜索 / 框选 / 划词条 / 词典 | 取消或关闭当前浮层（IME 合成中回车不误提交） |

---

## 6. 实测验证与已知边界

### ✅ 本机已验证（Linux x86_64）

| 检查项 | 命令 / 工具 | 结果 |
| :--- | :--- | :--- |
| 类型检查 | `npm run typecheck` | ✅ 0 错误 |
| 单元与 DOM 扫描测试 | `npm run test` | ✅ **5 文件 / 28 用例全部通过** |
| 生产构建与 Worker 打包 | `npm run build` | ✅ `pdf.worker.min-*.mjs` (1.27 MB) + `katex.worker-*.js` (261 KB) 正常产出 |
| WCAG AA 亮度对比度 | Python 脚本解析 `src/index.css` | ✅ **28 组深浅配色全部 ≥ 4.5:1（0 失败）** |
| 禁词 / 排除词静态扫描 | Python 全量扫描 `src/` | ✅ **0 命中** |
| 无头浏览器视觉 QA | Chrome 158 + Playwright（`1280×800` & `960×700`） | ✅ **0 控制台错误、0 页面异常、0 水平溢出**；`ReflowPane` 根号 SVG path 长度 `487`；工具栏 `912px / 912px` 零溢出 |

### ⚠️ 尚未在本机验证（需 Apple Silicon macOS 真机 / CI）

- macOS `WKWebView` 原生窗口拖拽区、红绿灯边距 (`pl-[76px]`) 与 `folio://tile` 实时框选裁剪。
- 原生 Tauri 文件拖放导入、`revealItemInDir` 在 Finder 中定位目录、以及 MinerU 4.5.3 MPS 进程启停与流式 `companion-stream` 端到端联调。
- 真实 PDF / EPUB 渲染与 `pdfjs-dist` 在桌面 Linux `.AppImage` / `.deb` 下的长文档滚动性能。
