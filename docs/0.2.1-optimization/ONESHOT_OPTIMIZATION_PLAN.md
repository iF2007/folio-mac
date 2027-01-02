# `folio-mac` macOS 全面优化与架构重构 Oneshot 方案（Review 版）

> **目标平台**：Apple Silicon macOS（重点极致优化 **M5 / M5 Pro / M5 Max / M5 Ultra / M6 + macOS 26–27**，同时优雅兼容 **M1–M4 + macOS 14–26**，严守 16 GB 统一内存 `8,704 MB` 安全天花板）
> **基线版本**：`folio-mac` v0.2.0（`git ls-files` 132 个代码文件，**80,893 总 LOC** / **44,400 真实生产 LOC**，位于 `f26e041` 语法压缩 `-17.8%` 之后）
> **方案性质**：**Plan-Only（供用户 Review 决策后 Oneshot 分波次执行）**；本文档严守"零双重计数、零捷径、诚实 Best-Effort"原则，明确区分 **`[M5实测基线]`** 与 **`[模型/带宽推导预估，需 M5 真机验证]`**。

---

## 1. 执行摘要与目标达成诚实评估

### 1.1 五大核心诉求与目标达成总览矩阵

| # | 用户核心诉求 | 当前基线 (`[M5实测基线]` / 现状实证) | Phase 1（零新增依赖、立即可落地） | Phase 2（Opt-In M5 NAX `mlx-swift-lm` + Core ML/Core AI） | 诚实差距 / 权衡说明 |
|---|---|---|---|---|---|
| **1** | **OCR 性能（~5× Best Effort，覆盖全部测试场景）** | - 4-Layer `Auto` (12p 串行): **`5.03 s`** (`419 ms/p`)<br>- 4-Layer `Ocr` (12p): **`12.20 s`** (`1,017 ms/p`)<br>- 默认 `mineru_local` `basic_auto`（冷/热） / `basic_ocr`: **`16.47 s`（含 `3.36 s` 初始化） / `12.88 s`（热）** / **`19.47 s`**<br>- 纯 VLM 6-slot 批处理 (`OvisOCR3`, 12p): **`11.81 s`** (`984 ms/p`) | `[模型/带宽推导预估，需 M5 真机验证]`<br>- `Auto` 串行: **`~1.95 s`**（区间 **`~1.85–2.20 s`**, **2.3×–2.7×**）；多页流水线: **`~1.35–1.65 s`** (**3.0×–3.7×**)<br>- `Ocr`: **`~2.30–2.75 s`** (**4.4×–5.3×** 串行 / **5.5×–6.5×** 流水线)<br>- 默认 `mineru_local`: `basic_auto` **`~2.40–2.90 s`** (**4.5×–5.4×** 对比热态 / **5.7×–6.9×** 对比冷态) / `basic_ocr` **`~3.00–3.80 s`** (**5.1×–6.5×**)<br>- 纯 VLM 6-slot: **`~4.50–5.80 s`** (**2.0×–2.6×**) | `[模型/带宽推导预估，需 M5 真机验证]`<br>- `Auto` 串行: **`~1.45 s`**（区间 **`~1.35–1.60 s`**, **3.1×–3.7×**）；多页流水线: **`~0.95–1.20 s`** (**4.2×–5.2×**)<br>- `Ocr`: **`~1.75–2.10 s`** (**5.8×–7.0×** 串行 / **7.0×–8.5×** 流水线)<br>- 默认 `mineru_local`: **维持 Phase 1 水平**（`mineru_local` 与 `ovis_ocr3` MLX 互斥，Phase 2 仅加速 `ovis_ocr3` MLX）<br>- 纯 VLM 6-slot (`OvisOCR3-5bit-mlx` 批量解码): **`~4.20–5.50 s`** (**2.1×–2.8×**) | **5×+ 体感提速的核心来自 3-Stage ANE + 局部公式裁切流水线，而非整页纯 VLM 自回归解码**：Case `01` 整页需顺序吐出 `486` token，在 M5 `153 GB/s` 带宽下（`145–160 tok/s`）仅解码下界即达 `3.04–3.35 s`（加 `>=1.2–2.0 s` ViT/prefill，故纯 VLM 上限 `~4.2–5.5 s`；需待 `mlx-swift-lm#101` 接入 0.3B 解码器的 `PaddleOCR-VL-1.8` 方可下探 `~3.2–3.8 s`）。而 **3-Stage `Ocr` 模式、默认 `mineru_local` 与多页 `Auto` 流水线均可稳步逼近或突破 `4.2×–8.5×`**。 |
| **2** | **非 OCR 文本处理性能（~5× Best Effort）** | 既有 `perf_bench` 仅测内存中微基准（`hybrid_retrieve` `0.45 ms`、`mdx_lookup` `656k/s`），掩盖了真实端到端瓶颈：串行逐块翻译、每块重建 `CFStringTokenizer`、4× FTS5 冗余写入、`O(P²)` 调度器、全量解压 MDX、`DOMPurify` 清洗 KaTeX。 | `[模型/带宽推导预估，需 M5 真机验证]`<br>- 页面翻译：**5×–8×**<br>- FTS 索引与持久化：**3×–5×**（500 页入队 **>10×**）<br>- 后处理与对齐：**5×–15×**（大部直接删除）<br>- 前端 Reflow / KaTeX / 流式渲染：**3×–5×**<br>- MDX 词典冷打开：**20×–50×**（内存降 **>90%**）<br>- EPUB 导入/翻章：**3×–5×** / **2×–3×** | 若启用 `put_embeddings` Option A，增加 ARM64 NEON `fcvtl`/`vfmaq_f32` + 书级 `bin_blob` 缓存，端到端向量检索 **3×–5×**。 | 所有加速均基于算法复杂度降阶、批处理事务、零拷贝/缓存与原生并发，不牺牲 LaTeX 护盾或 FTS/MDX 召回正确性。 |
| **3** | **模型驱动的鲁棒排版与段落识别（淘汰硬编码规则）** | `workspace.rs`、`ocr_accel.rs`、`postprocess.rs` 含 ~2,500+ 行硬编码几何规则（固定 `x=0.5` 双栏切分、10+ 间距比阈值、`XY-cut` 像素投影、破坏性 ASCII→全角标点改写、`is_bold: false` 写死、`cjk>120` 与内联数学符号误杀 ANE）。 | 统一采用 Apple Vision `RecognizeDocumentsRequest`（macOS 26+ ANE 原生段落/列表/表格/对齐/多边形）+ `CGPDFScanner` 真实 `is_bold` + 闭合正交矢量网格轻量快路径（保住 Case `04` `~6 ms`）+ `line_rects` 中文缩进两格切分 + `VNRecognizeTextRequest` 代码块丢行防线 + `OvisOCR3` 官方 `formula_recognition`/`region_ocr`/`document_layout` 提示词；新增 **7 个实战压力用例（`11`–`17`）** 与 **4 项结构评测指标**。 | 增加离线导出修复后的 Core ML 9 / macOS 27 Core AI `PP-DocLayoutV4`（25 类 + D²RO 阅读顺序 + `warp_params` 畸变预测，~25–40 ms ANE），并支持 `PaddleOCR-VL-1.8`（OmniDocBench v1.6 #1 `97.44`）。 | 彻底删除 `x=0.5`、像素 `XY-cut` 与 `237L` 粗暴标点改写；保留 ~75L 代码/URL/标识符安全的中文标点规范器（保住 Case `08` `70/70` KeyTerms 与 `challenger_regressions`），中文 `缩进两格` 基于列正文左边界 + 短尾行做轻量切分，告别全局魔法阈值。 |
| **4** | **代码量缩减（~20% Best Effort，不走捷径）** | 权威基线：**80,893 总 LOC** / **44,400 真实生产 LOC**（132 文件；`f26e041` 刚刚完成过 `-17.8%` 语法紧缩）。 | **无条件 Phase 1 净减**：**`-6,939` 生产 LOC（`-15.63%`）**；**含条件死代码池**：**`-7,489` 生产 LOC（`-16.87%`）**。其中**前端生产 `-23.52%`**、**纯 OCR/PDF 核心 `-24.74%`** 均超 20%；**总代码库（含测试收敛）`-14.40%` 至 `-15.63%`**（含测试夹具去重可达 `-18%`）。 | 含 Phase 2 MLX/CoreML 新增 `+315` 生产 LOC（+`+35` `build.rs`）：无条件净减 **`-6,624`（`-14.92%`）**；含条件池 **`-7,174`（`-16.16%`）**。 | 在 `f26e041` 已大幅紧缩且本方案诚实新增 **`+2,056` 行**（见 §2.2 Gross Add，含原生 macOS UX、5× 性能优化、Swift 成像与复用底座）的前提下，**硬凑生产代码 `-20%` 会损伤可读性或删功能**；`-15.6% ~ -16.9%` 生产 LOC 是零捷径的诚实工程极限。 |
| **5** | **UI/UX 全面重塑（零 AI 感、原生 macOS、全栈复用、Bug Free）** | Tailwind Slate/Blue 模板感、`<Sparkles>`、23 种 Badge/10 种圆点、6 处重复控件、双层 `84px` 顶部栏、截图实证文字重叠/截断、缺原生 macOS 菜单栏与窗口记忆；代码审计确认 **30 个真实功能缺陷（`B1`–`B30`）**。 | 全新 **"Atelier Paper" / "Obsidian Ink"**（WCAG 2.1 AA 全量达标）设计系统 + `'system'` 默认主题（5 处同步）、4 态克制语义状态、`Overlay` 统一侧边栏 + 原生 `tauri::menu::Menu` + 多屏安全 `window-frame.json`、7 大界面重塑、**`B1`–`B30` 全量根治**、Rust IPC 单一目录真相源 + 删 7 个冗余前端文件 + 后端 9 大模块跨文件复用。 | — | 零新增 npm 依赖、零新增 Rust crate（全部复用已安装的 `@base-ui/react`、`react-resizable-panels` v4、`tauri::menu` 与 Rust `std`），一次收敛即大幅降复杂度。 |

---

### 1.2 三个待用户 Review 决策点（Decision Gates）

执行 Oneshot 改造前，请用户明确以下 **3 个产品与架构决策点**：

1. **决策点 1：`put_embeddings` 死向量检索管线（`crates/folio-core/src/core/db.rs:647`, `workspace.rs:2621-2656`）**
   - **现状实证**：全库 `grep` 证实 `DbHandle::put_embeddings` 在生产代码中有 **0 个调用者**（仅 `rag.rs:1082` `#[cfg(test)]` 调用）；但 `ask_companion` 每次提问都在空 `embeddings` 表上执行 `SELECT ... FROM embeddings GROUP BY ...` 后返回 `None`。
   - **Option A（补全语义检索）**：接入后台 `JobKind::Embedding` 块级向量写入管线，配合 ARM64 NEON `vcvt_f32_f16`/`vfmaq_f32` 与书级 `bin_blob` 内存缓存，让混合检索真正生效（净增约 `+140` 生产 LOC，不计入条件删减池）。
   - **Option B（推荐 v0.3 默认，先砍死路径）**：移除半接入的 `embeddings` 表写入/查询死路径、空 `try_embed_query` 及前端死路由，聚焦 FTS5 + Trigram 检索（**再净减 `-420` 生产 LOC + `-350` 测试 LOC**；未来需要语义向量检索时再干净重建）。
   - *(附带条件死代码池：`GLM-OCR` 未托管存根 `-35L` + 仅测试调用的 `db.rs`/`scheduler.rs` 冗余公开包装 `-95L`，与 Option B 合计 **`-550` 生产 LOC / `-450` 测试 LOC**。)*

2. **决策点 2：Phase 2 `mlx-swift-lm` + Core ML / Core AI 打包策略**
   - **Phase 1（零新依赖，强烈推荐必选）**：保留现有 2 秒 `swiftc` 命令行工具（CLT-only）单文件编译，无需安装完整 Xcode.app，维持 `Folio.app` `~21.5 MiB` / `.dmg` `~6.6 MiB` 轻量体积，即可实现 `Ocr` `4.4×–5.3×`（流水线 `5.5×–6.5×`）、`mineru_local` `4.5×–5.4×`（热）/ `5.7×–6.9×`（冷）、多页 `Auto` `3.0×–3.7×`。
   - **Phase 2（Opt-In `--features mlx-native`，推荐作为独立可选 Feature/发行通道）**：引入 SwiftPM `mlx-swift-lm >= 3.32.3`（需完整 Xcode.app 或显式 `metal`/`metallib` 构建步，并随 `.app/Contents/Resources/` 打包版本严格匹配的 `~15–25 MiB` `default.metallib`）与离线转换的 Core ML 9 / Core AI `PP-DocLayoutV4`（`~70 MB` 按需下载），将多页 `Auto` 推至 `4.2×–5.2×`、`Ocr` 推至 `5.8×–7.0×`（流水线 `7.0×–8.5×`），并将 Case `06` 4 公式裁切压缩至 `~280 ms`（`7.3×`）。
   - **待确认**：是否在本次 Oneshot 中"仅交付 Phase 1"，还是"先完成 Phase 1 验收后再按 `--features mlx-native` 交付 Phase 2"？（若 `mineru-llama-cpp` 后续升级到含原生 Metal BF16 与 `F8_E4M3` KV FA 的 `llama.cpp >= b13500+`，Phase 2 的收益差将缩小至 `<1.3×`，届时可无限期延后 SwiftPM 打包复杂度。）

3. **决策点 3：默认引擎 `mineru_local` 的 `small_backend` 策略（`mineru.rs:288`, `config/folio.yaml:15`）**
   - **Option A（推荐）**：将 `small_backend` 默认从 `onnx`（CPU 4 线程，1 窗口）改为 `auto`（Apple Silicon 上安装 Torch 包时自动走 **Torch MPS**；**16 GB 主机在 `tier >= Standard` 时严格锁定 `max_concurrent_windows = 1` 并将 `PYTORCH_MPS_HIGH_WATERMARK_RATIO` 从 `mineru.rs:375` 的 `0.7`（`11.2 GB`！）降至 `0.45` / `LOW=0.35`**，仅在 `>= 24 GB` 或无 VLM 的 `Basic` 档位允许 `2` 窗口；未装 Torch 时无缝回退至动态 P 核线程数的 ONNX），同时在 Stage 1 对 `mineru_local` 全面开放 Vision ANE（直接消除 80%+ 页面的 MinerU 调用）。
   - **Option B（保守最小下载体积）**：保持 `small_backend: onnx` 仅靠 Stage 1 Vision ANE + 单页 PDF 切片提速（可节省 Torch 权重下载，但复杂公式/表格回退至 MinerU 时仍走 CPU ONNX）。

---

## 2. 代码库权威基线与跨轨道去重 LOC 预算总表

### 2.1 权威可复现代码量基线（132 文件 = 80,893 总 LOC / 44,400 真实生产 LOC）

使用可复现的 `git ls-files` + Rust 花括号/字符串/注释感知 `#[cfg(test)]` / `#[cfg(all(test, ...))]` 分离脚本（排除在 release macOS 中生效的 `#[cfg(any(test, ...))]`，如 `src-tauri/src/lib.rs:365`）实测锁定基线如下：

| 权威分类桶（Canonical Bucket） | 文件数 | 总 LOC | 真实生产 LOC | 测试 LOC | 脚本 / 构建代码 LOC | 占总库比例 |
|---|---:|---:|---:|---:|---:|---:|
| **Rust Core** (`crates/folio-core/src/**/*.rs`) | 33 | 31,512 | **20,876** | 10,636 | 0 | 38.96% |
| **Rust Tauri** (`src-tauri/src/**/*.rs`) | 8 | 14,087 | **8,943** | 5,144 | 0 | 17.41% |
| **Swift Bridge** (`src-tauri/swift-bridge/FolioPdfBridge.swift`) | 1 | 573 | **573** | 0 | 0 | 0.71% |
| **Frontend Prod** (`src/` 非测试 60 文件 `13,977` + `public/theme-init.js` `16` + `index.html` `15`) | 62 | 14,008 | **14,008** | 0 | 0 | 17.32% |
| *小计：真实生产代码（True Production Code）* | *104* | *60,180* | ***44,400*** | *15,780* | *0* | *54.89% prod* |
| **Rust 集成测试** (`crates/folio-core/tests/*.rs`) | 6 | 5,540 | 0 | 5,540 | 0 | 6.85% |
| **前端测试** (`src/**/*.test.*` + `src/test/*`) | 16 | 11,192 | 0 | 11,192 | 0 | 13.84% |
| *小计：全部测试代码（含 15,780 行 Rust 内联测试）* | *22 (+37 内联)* | — | *0* | ***32,512*** | *0* | *40.19% test* |
| **评测与脚本** (`scripts/eval_ocr.py` `2,290` + `generate_ocr_cases.py` `1,202` + `verify_local_mac.sh` `302`) | 3 | 3,794 | 0 | 0 | 3,794 | 4.69% |
| **构建与工具配置代码** (`src-tauri/build.rs` `99` + `vite.config.ts` `69` + `vitest.config.ts` `19`) | 3 | 187 | 0 | 0 | 187 | 0.23% |
| **总计（Tracked Code Files）** | **132** | **80,893** | **44,400** | **32,512** | **3,981** | **100.00%** |

> **口径对账说明（逐行消除前期统计分歧）**：
> 1. **内联测试文件数（`37`）**：41 个 Rust 生产文件中恰好 `37` 个包含 `#[cfg(test)]`/`#[cfg(all(test, ...))]`（`crates/folio-core/src/{lib.rs, engine/mod.rs, providers/mod.rs}` 与 `src-tauri/src/main.rs` 4 个文件无内联测试）。
> 2. **与前期粗统 `44,609` 生产 LOC 的差异（`+209`）**：`= 187`（`build.rs`+`vite.config.ts`+`vitest.config.ts` 归入构建代码桶）`+ 22`（4 处独立 `#[cfg(test)]`/`#[cfg(all(test, ...))]` 辅助项：`llm.rs:16-17` `2L`、`local_server.rs:266-274` `9L`、`postprocess.rs:380-388` `9L`、`pdf_bridge.rs:81-82` `2L`）。
> 3. **与前期粗统 `81,169 / 45,271` 的差异**：该统计纳入了非代码 JSON/TOML 配置文件（`+276`），且漏切了 `#[cfg(all(test, target_os = "macos"))]`（`ocr_accel.rs:1137` `194L`、`pdf_bridge.rs:81,753` `688L` 等共 `+902L`）。
> 4. **20% 目标参考线**：`44,400 × 20% = -8,880` 生产 LOC（目标 `≤ 35,520`）；`80,893 × 20% = -16,179` 总 LOC（目标 `≤ 64,714`）。

---

### 2.2 严格互斥的跨轨道主 LOC 预算总表（零双重计数，精确到个位整数）

为杜绝跨轨道重复扣减，本方案制定 **4 条硬性互斥归属规则**：
1. **`commit_parsed_pages`（`workspace.rs` `-85L`）**：仅计入 **轨道 B（后端跨模块复用）**，已从轨道 A `workspace.rs` 中剔除。
2. **`math_seg_end`（`postprocess.rs:1291-1323` `-33L`）**：仅计入 **轨道 B（`core::text` 复用）**，已从轨道 A `postprocess.rs` 中剔除。
3. **`local_server.rs` 二进制/PATH 发现（`-36L`）vs M5 运行时调优（`+25L`）**：发现逻辑删除 `-36L` 仅计入 **轨道 B（`core::env_paths`）**，M5 探测与回退新增 `+25L` 仅计入 **轨道 A**（单文件净变化 `-36 + 25 = -11L`，零重叠）。
4. **`src-tauri/build.rs`（Phase 1 `+2L`、Phase 2 `+35L`）**：归入 **构建代码桶（`187L`）**，不混入真实生产 LOC 桶。

| 轨道（Strictly Disjoint Track） | 涉及归属范围 | 粗删减（Gross Del） | 诚实新增（Gross Add） | **Phase 1 净生产 LOC 变化** | Phase 1 测试 LOC 变化 | Phase 1 脚本/构建变化 | Phase 2 增量（Opt-In） |
|---|---|---:|---:|---:|---:|---:|---:|
| **轨道 A：OCR / Swift / M5 硬件与模型排版** | 11 个生产文件（见 §3.7，已剔除 B 轨道重叠项；含 `ocr_accel.rs` 保留 45L 闭合网格快路径、`postprocess.rs` ~75L 安全标点规范器、`pdf_bridge.rs` `render_tile` 重写与 Linux 桩） | -2,604 | +295 *(含 Swift +77)* | **-2,309** | -1,100 | +2 *(`build.rs`)* | +315 生产 *(+35 `build.rs` = +350)* |
| **轨道 B：后端 Rust 9 大模块跨文件复用** | `commands/{mod,workspace}`（含 `load_app_settings` 旧 `postprocess` JSON 清洗 `+15L`）, `llm`, `model_hub`+`updater`, `cloud_api`, `env_paths`+`fs_util`, `presets`+`ocr_engine`+`types`, `core::{mod,text,html}`, `lib.rs` 清理 | -1,322 | +210 | **-1,112** | -510 | 0 | 0 |
| **轨道 C：纯死后端子系统清除** | `memory_guard.rs` 死状态机 (`-294`, 保留 `72-86` 活代码) + 删 `bench.rs` (`-210`) + `workspace`/`src-tauri/lib`/`folio-core/lib`/`engine/mod` 清理 (`-22`) | -526 | 0 | **-526** | -188 | 0 | 0 |
| **轨道 D：非 OCR 文本处理 5× 性能专项** | `translate` 并发批处理 (+35), `db` v5 外部内容 FTS5 触发器/bulk zstd (+45), `rag` thread-local (+15), `scheduler` O(P) (+15), `dict` 懒索引+`record_end` (+15), `epub` 缓存 (0) | -20 | +145 *(净 +125)* | **+125** | +160 | 0 | 0 |
| **轨道 E：Tauri 2 原生 macOS 壳层 UX 新增** | 新增 `src-tauri/src/menu.rs` (+95), `lib.rs` 窗口记忆/菜单 (+45), `workspace.rs` `cancel_companion`/多语言 Prompt (+30) | 0 | +170 | **+170** | +60 | 0 | 0 |
| **轨道 F：前端 UI/UX 重塑、B1–B30 与复用** | 删 7 文件 (`-890`), 改 33 文件 (`-3,633`/`+165`), 建 6 复用文件 (`+1,071`) | -4,523 | +1,236 | **-3,287** | -3,392 | 0 | 0 |
| **脚本增补（7 个新压力用例 + 4 项指标）** | `scripts/generate_ocr_cases.py` (+160), `scripts/eval_ocr.py` (+100) | 0 | 0 | **0** | 0 | +260 *(脚本)* | 0 |
| **合计：Phase 1 无条件落地（推荐基线）** | **真实生产 `44,400 -> 37,461`** / **总库 `80,893 -> 69,246`** | **-8,995** | **+2,056** | **`-6,939` (`-15.63%`)** | **`-4,970` (`-15.29%`)** | **`+262`** | **总库 `-11,647` (`-14.40%`)** |
| **条件死代码池（需用户 Review 确认）** | `put_embeddings` Option B (`-420`), `GLM-OCR` 存根 (`-35`), 仅测试公开包装 (`-95`) | -550 | 0 | **-550** | -450 | 0 | — |
| **合计：Phase 1 + 条件死代码池** | **真实生产 `44,400 -> 36,911`** / **总库 `80,893 -> 68,246`** | **-9,545** | **+2,056** | **`-7,489` (`-16.87%`)** | **`-5,420` (`-16.67%`)** | **`+262`** | **总库 `-12,647` (`-15.63%`)** *(含集成测试夹具去重可达 `-18%`)* |
| **合计：Phase 1 + Phase 2 (Opt-In MLX/CoreML)** | 无条件：`44,400 -> 37,776` / 含条件池：`44,400 -> 37,226` | — | — | **`-6,624` (`-14.92%`)** / **`-7,174` (`-16.16%`)** | — | **`+297`** | — |

> **关键亮点验证**：
> - **前端生产代码**：`13,977 -> 10,690`（**`-3,287` / `-23.52%`**，含 `theme-init.js`/`index.html` `14,008 -> 10,721` `-23.47%`），**稳超 20% 目标**。
> - **纯 OCR/PDF 核心生产代码**（11 个 OCR/Swift/Bridge 生产文件剔除非 OCR `workspace.rs` `2,405L` 后的 `10,899L`）：轨道 A (`-2,309`) + 轨道 B 同文件清理 (`-387`) 共净减 **`-2,696L`（`-24.74%`）**，**稳超 20% 目标**。
> - **全局算术校验**：`-2,309 - 1,112 - 526 + 125 + 170 - 3,287 = -6,939`；`-8,995 + 2,056 = -6,939`；`-6,939 - 4,970 + 260 + 2 = -11,647`；`80,893 - 11,647 = 69,246`。每一行与 §6.3 逐文件明细表完全一致。

---

## 3. Apple Silicon M5+ 软硬件极致优化与统一 OCR/排版架构

### 3.1 现状根因诊断（基于 M5 `Mac17,3` 实测数据与源码逐行实证）

通过对 `docs/OCR_BENCHMARK.md`、`tests/ocr_cases/results/{ovisocr3_v0.1.1_alpha4_m5,mineru_4_5_6_apple_silicon_onnx}.json` 与核心源码的联合剖析，定位出当前性能与排版脆弱的 **7 大根因**：

1. **M5 `llama-server` 四重配置杀手（导致 70.5% 的 4-Layer Auto 耗时仅花在 5 个公式上）**：
   - **杀手 1 — `OvisOCR3.mmproj-bf16.gguf` 违背 `mineru-llama-cpp 0.2.4` 官方警告**：`model_hub.rs:180, 208` 与 `local_server.rs:544`（`pick(&mmprojs, "bf16")`）强制拉取并选用 BF16 视觉投影器，而 `mineru-llama-cpp 0.2.4`（封装 `llama.cpp b12503`）在 PyPI 官方文档明确警告 *"Use Q8_0 models for both model and mmproj (see the existing BF16 limitation)"*——原生 Metal BF16 `MUL_MAT`（`llama.cpp#33917`）与 `GATED_DELTA_NET` BF16（`#34215`）均在 `b12503` 之后合入，导致单页视觉编码/prefill 拖慢至 `937–1,141 ms`！
   - **杀手 2 — `-ctk q8_0 -ctv q8_0` 静默禁用 M5 NAX FlashAttention**：`local_server.rs:644-645` 写死 Q8_0 KV 缓存，直接绕过了 `llama.cpp` PR `#29570` 为 M5 Metal 4 Tensor API (NAX) 打造的 **F16-KV 专用 FlashAttention 内核**！`OvisOCR 3.0` 基于 `Qwen3.5-0.8B`（75% 线性注意力 Gated DeltaNet + 仅 25% 共 6 层 GQA），启用 `-ctk f16 -ctv f16` 在 `ctx=12,288` 时仅多占 `+67.5 MiB`（`ctx=16,384` 多占 `+90.0 MiB`），却能释放 M5 每核 GPU NAX 算力。
   - **杀手 3 — `--image-min-tokens 256` + 全页 Prompt 严重放大单公式裁切耗时**：`vlm.rs:96` 将 `min_image_tokens` 设为 `256`（`llama.cpp#27124` 证实会强行上采样小图），叠加 `vlm.rs:458-487`（`parse_region_crop`）发送全页 `OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT` 且 `max_tokens = 1024`，使 Case `01` 仅 **1 个公式裁切就耗时 `1,515.8 ms`**、Case `06` 4 个公式耗时 **`2,032.3 ms`**（`(1,515.8 + 2,032.3) / 5,033.5 = 70.49%` ≈ **70.5%**！）。OvisOCR 3.0 官方 18 个任务 Prompt 中有 16 个完全未接入！
   - **杀手 4 — `mtmd` 视觉编码跨槽位串行化 + 低解码带宽利用率**：实测 `ovisocr3_v0.1.1_alpha4_m5.json:416-441` 中 Case `04` 的 3 页并发请求全部录得 `prompt_ms = 2,956.3–2,956.9 ms`（3 次视觉编码严格串行 `~985 ms × 3`），平均解码仅 **`89.1 tok/s`**，远低于 MLX Metal 4 上 `OvisOCR3-5bit-mlx`（M4 Pro `257 tok/s`）与 `PaddleOCR-VL-1.8`（M4 Pro `385–500 tok/s`）。
2. **默认 `mineru_local` 完全绕过 Layer 2 Vision ANE**：`src-tauri/src/commands/workspace.rs:2006-2025` 将 `try_vision_ane_fast_path` 锁死在 `if profile.protocol == ProviderProtocol::LocalVlmOcr` 分支内，导致自 `e586edd` 切换为默认引擎的 `mineru_local` **永远无法享受 Apple Vision ANE**，所有页面被迫跑 4 线程 CPU ONNX（冷态 `16.47 s` 含 `3.36 s` 初始化 / 热态 `12.88 s` Auto / `19.47 s` Ocr），且单页重解析还整份上传完整多页 PDF（`workspace.rs:2102-2106`）。
3. **Swift ↔ Rust 双重 JPEG 编解码往返**：`FolioPdfBridge.swift:182-201` 在调用 Vision ANE **之前**就先编码整页 JPEG，`ocr_accel.rs:1042-1051` 再把 JPEG 送回 Rust `postprocess.rs:600-604` 经 `macos_imageio` 解码成灰度图做 `has_vision_ink_conflict`，一旦 Vision 成功该 JPEG 随即被丢弃——每页白白浪费 15–40 ms 及 342 行不安全 Rust C FFI！
4. **`is_math_char`（`ocr_accel.rs:946`）与 `cjk > 120 && blocks > 8`（`ocr_accel.rs:951`）双重误杀开关**：`src-tauri/src/commands/ocr_accel.rs:945-951` 在 `vision_page_is_zero_loss_safe` 中**先于第 946 行**因单字符 `is_math_char(ch, true)` 命中 `∈`、`λ`、`θ`（`tests/ocr_cases/gt/02_zh_en_bilingual.json:12`）或 `±`、`α`（Case `12`）即直接整页拒绝 Vision ANE，再于第 951 行因 `!(cjk > 120 && v.blocks.len() > 8)` 拒绝所有正常中文密排页——导致 Case `02` 在 `Ocr` 模式被强行踢出 Vision ANE（`~140 ms`），回退至整页 VLM（`~6,000 ms`，**慢 43 倍**！）。新策略严格区分**行间独立公式/分式/未覆盖墨迹框**（局部裁切升级 VLM）与 **Vision 高置信识别的内联 Unicode 数学符号（`∈`、`λ`、`θ`、`±`、`α`）**（免整页拒绝）。
5. **字体加粗信息丢失与硬编码规则泥潭**：`FolioPdfBridge.swift:421` 硬编码 `is_bold: false`，迫使 `ocr_accel.rs` 和 `workspace.rs` 靠字号比阈值与 `x = 0.5` 双栏切分猜测标题与段落，在三栏、侧边栏、同字号加粗标题、中文无段距缩进、三线表与代码块场景下系统性失效。

---

### 3.2 外部权威调研与候选模型/框架选型矩阵

结合 2025–2027 年 Apple Silicon M5/M6 硬件文档、macOS 26–27 框架文档与前沿开源 OCR 模型实测基准：

| 模型 / 框架 | 规格与协议 | 公开基准与 Apple Silicon 实测速度 | 关键能力 / 已知陷阱 | 权威出处 | 选型定位 |
|---|---|---|---|---|---|
| **Apple Vision `RecognizeDocumentsRequest`** | 系统内置（macOS 26+，**0 MB** 体积，ANE 运行） | M5 ANE `75–210 ms/p`（含表格扫描页实测 `351–582 ms`），功耗仅 GPU 的 `1/4.5`；零拷贝接收 `CGImage`（Phase 2 Core ML/Core AI 互操作按需使用 `CVPixelBuffer`） | 原生输出 `title`/`paragraphs`/`lists`/`tables`（含 `rowRange`/`columnRange`）/`textAlignment`/`boundingRegion` 多边形；**无 LaTeX 公式能力**；macOS 26 存在代码块偶发丢行需用 `obs.document.text.lines` + `VNRecognizeTextRequest` 守卫 | [RecognizeDocumentsRequest](https://developer.apple.com/documentation/vision/recognizedocumentsrequest), [DocumentObservation](https://developer.apple.com/documentation/vision/documentobservation), [Container.Table](https://developer.apple.com/documentation/vision/documentobservation/container/table) | **Phase 1 & 2 Stage 1 主力版面/纯文/表格 ANE 引擎**（全本地引擎通用） |
| **`OvisOCR 3.0`** (`Qwen3.5-0.8B` 75% DeltaNet + 25% GQA) | 0.8B，Apache-2.0；GGUF `702 MB`；`OvisOCR3-5bit-mlx` **`628 MB`** | OmniDocBench v1.6 **`96.74`**；OCRBench v2 `65.9/61.3`；MLX 5-bit 在 M4 Pro 达 **`257 tok/s`**（M5 153 GB/s 折算 `~145–160 tok/s`，比当前 `89.1 tok/s` 快 ~1.8×，NAX prefill 快 3–4×） | **18 个官方任务 Prompt**：`formula_recognition.txt`(898B)、`region_ocr.txt`(625B)、`document_layout.txt`(615B，仅输出 bbox+24 类，省 5–8× token)；HF 已有非 BF16 `mmproj`：`mradermacher/OvisOCR3-GGUF`（`Q8_0`/`f16`）与 `michalland/OvisOCR3-GGUF`（`F16`）；`mlx-swift-lm` 已原生支持 `Qwen3.5`（`#120`）；需限制 ViT `max_pixels` 防 OOM（`mlx-swift-lm#396`） | [ATH-MaaS/OvisOCR3](https://huggingface.co/ATH-MaaS/OvisOCR3), [arXiv:2610.33066](https://arxiv.org/abs/2610.33066), [OvisOCR3-5bit-mlx](https://huggingface.co/alexLam03/OvisOCR3-5bit-mlx), [mradermacher/OvisOCR3-GGUF](https://huggingface.co/mradermacher/OvisOCR3-GGUF), [michalland/OvisOCR3-GGUF](https://huggingface.co/michalland/OvisOCR3-GGUF), [mlx-swift-lm#396](https://github.com/ml-explore/mlx-swift-lm/issues/396) | **Phase 1 Stage 2 主力（修复版 `llama-server`）** + **Phase 2 进程内 `mlx-swift-lm` 主力** |
| **`PaddleOCR-VL-1.8`** (`NaViT` + `ERNIE-4.5-0.3B`) | 0.9B，Apache-2.0；MLX 5-bit `0.80 GB` / 8-bit `1.09 GB`；官方 GGUF | OmniDocBench v1.6 **#1 `97.44`**（RO 编辑距 `0.1131`）；MLX 在 M4 Pro 达 **`385–500 tok/s`**（M5 153 GB/s 折算 `~215–280 tok/s`！） | 0.3B 解码器带宽效率极高（纯 VLM 12 页批处理可下探 `~3.2–3.8 s`）；官方提供 `PaddleOCR-VL-1.8-GGUF`（Phase 1 可直接作为 `llama-server` 备选）与社区 `paddleocr-vl.swift`；`mlx-swift-lm#101` 仍在开发中；4-bit 偶发断行漂移，建议 5-bit/8-bit | [arXiv:2612.04209](https://arxiv.org/html/2612.04209v1), [PaddleOCR-VL-1.8](https://huggingface.co/PaddlePaddle/PaddleOCR-VL-1.8), [PaddleOCR-VL-1.8-GGUF](https://huggingface.co/PaddlePaddle/PaddleOCR-VL-1.8-GGUF), [mlx-community 8bit](https://huggingface.co/mlx-community/PaddleOCR-VL-1.8-8bit), [paddleocr-vl.swift](https://github.com/Lulzx/paddleocr-vl.swift) | **Phase 1 可选 GGUF Profile**；待 `mlx-swift-lm#101` 合入后升格为 **Phase 2 首选局部识别 VLM** |
| **`PP-DocLayoutV4`** (RT-DETR + HGNetV2 + D²RO) | 136.8 MB ONNX（**已在 `model_hub.rs:163` 目录内**）；Core ML / Core AI 导出约 ~70 MB | 25 类版面 + 4 点四边形 + D²RO 阅读顺序 + `warp_params`（`roll`/`shear`/透视）单次前向；Core ML/Core AI ANE 预估 `~25–40 ms/p`（当前 ORT CPU 为 `~415 ms/p`） | ORT `CoreMLExecutionProvider` 因 `MaxPool ceil_mode` 校验失败退回 CPU（`OCR_BENCHMARK.md:29`）；离线转 Core ML 9 / Core AI 需补丁 `ceil_mode`、将 `topk` 固定 FP32（`coreai-torch#115`）并将 `grid_sampler_2d` 降阶为 gather | [PP-DocLayoutV4_onnx](https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_onnx), [arXiv:2612.04209](https://arxiv.org/html/2612.04209v1), [RF-DETR Core AI](https://github.com/roboflow/rf-detr/blob/develop/docs/exports/coreai.md) | **Phase 2 可选下载的 ANE 统一版面模型**（不引入 ~50 MiB Rust `ort` 动态库） |
| **`MinerU 4.5.6–4.5.8`** | Python 侧车 + 15 个 ONNX/Torch 模型 + `MinerU2.5-Pro-1.2B` (`95.69`) | Apple Silicon 上 `small_backend: auto` 自动启用 **Torch MPS**（主机已装 `torch==2.16.0`）；**16 GB 主机 `tier >= Standard` 严守 `max_concurrent_windows = 1` + `PYTORCH_MPS_HIGH_WATERMARK_RATIO=0.45`/`LOW=0.35`**（覆盖 `mineru.rs:375` 的 `0.7` = `11.2 GB`！仅 `>= 24 GB` 或无 VLM 的 `Basic` 档位允许 `2` 窗口） | 进程与内存较重（`~5.0–5.6 GB` 含 VLM）；经 Stage 1 Vision ANE 分流 + 单页 PDF 切片后，仅极复杂页面才触发 MinerU；与 `ovis_ocr3` 进程互斥 | [MinerU Tiers Docs](https://opendatalab.github.io/MinerU/usage/tiers/), [MinerU Releases](https://github.com/opendatalab/MinerU/releases), [mineru-vl-utils](https://github.com/opendatalab/mineru-vl-utils/blob/main/README.md) | **保留为内置全功能回退引擎**（启用 ANE 前置分流 + `small_backend: auto`） |
| **`GLM-OCR`** (0.9B, MIT) | 0.9B，支持 MTP 3-token 投机解码与 Core AI 移植 | OmniDocBench v1.5 `94.62`；`GLM-OCR-CoreAI` 在 M4 Max 达 `~375 tok/s` | 精度低于 `PaddleOCR-VL-1.8` (`97.44`) 与 `OvisOCR3` (`96.74`)，整页无 bbox；当前仓库仅有未接线存根 | [zai-org/GLM-OCR](https://huggingface.co/zai-org/GLM-OCR), [GLM-OCR-CoreAI](https://huggingface.co/mlboydaisuke/GLM-OCR-CoreAI), [arXiv:2603.10910](https://arxiv.org/html/2603.10910v1) | **不作为主力；建议在条件池中移除死存根（-35L）** |
| **Apple M5/M6 硬件 + Metal 4 / MLX / Core AI** | M5（10c GPU NAX，153 GB/s，16c ANE）；M5 Pro/Max/Ultra（307–1200 GB/s）；M6（12c NAX + **双 16c ANE** 1.9×，170 GB/s） | M5 GPU NAX 带来 **最高 4× LLM TTFT 加速**；GPU+ANE 2-Way 并发在 M5 Air 实测 **1.84×**（ANE 功耗低 4.5×）；Core AI INT8 比 Core ML 快 **1.4–1.5×** | 必须规避 `llama.cpp` `B=17` 延迟悬崖（`#34303`）、`--mmproj` 禁用投机解码（`#19712`）、`mlx-swift >= 0.33` 修复 NAX split-K（`mlx#3810`）、串行加载 `MLModel` 防 `aned` 锁争用（`FB25914795`） | [Apple M5 MLX Research](https://machinelearning.apple.com/research/exploring-llms-mlx-m5), [Apple M6 & M5 Ultra](https://www.apple.com/newsroom/2026/08/apple-introduces-m6-and-m5-ultra-for-a-big-leap-in-performance-and-ai-compute/), [Metal Feature Set Tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf), [Apple Dev Forums #862888](https://developer.apple.com/forums/thread/862888), [Core AI Docs](https://developer.apple.com/documentation/coreai), [llama.cpp#30287](https://github.com/ggml-org/llama.cpp/issues/30287) | **Phase 1 榨干 ANE + Metal 4 NAX `llama-server`；Phase 2 解锁进程内 `mlx-swift-lm` + Core AI** |

> *(其他已调研但明确排除的候选模型：`TeleOCR` 1.2B 体积大 1.5×；`LightOnOCR-2-1B` 偏欧洲/arXiv 且中文弱；`Granite Docling V2` OmniDocBench 复杂公式通过率低；`DocLayout-YOLO v2` 缺乏 D²RO 阅读顺序与畸变预测头；`DeepSeek-OCR-2` 3B / `Chandra 2` 9B 超出 16 GB 速度/内存包络。)*

**为什么"Phase 1（零依赖 CLT-only）+ Phase 2（Opt-In `mlx-native` + Core ML/Core AI）"是全局最优解？**
- 强制把 `mlx-swift-lm` 塞进 Phase 1 会破坏现有 2 秒 CLT-only 构建、要求完整 Xcode.app、使 `.app` 膨胀 `+15–25 MiB`（`mlx.metallib`），并引入 `mlx-swift#460` Shader 打包风险；而引入 Rust `ort`（`+50 MiB`）在 macOS 上又因 `MaxPool ceil_mode` 退回 CPU `~415 ms/p`，反而比自带 0 字节的 Vision ANE 更慢！
- **Phase 1** 零新依赖即解决 90% 的真实瓶颈并净删 `2,309` 行 OCR/Swift/Bridge 生产代码；**Phase 2** 通过抽象 `VlmBackend` trait 与独立 SwiftPM `FolioMlxBridge.swift` 零侵入叠加，上游 Stage 0–1 零改动！

---

### 3.3 统一零冗余 3-Stage ANE+GPU 流水线架构

```text
                       ┌───────────────────────────────────────────────────────┐
                       │ reparse_page_inner / parse_worker (vlm_par+2 并发任务) │
                       └──────────────────────────┬────────────────────────────┘
                                                  │
        ┌─────────────────────────────────────────┴───────────────────────────────────────┐
        ▼ (PDF && mode != Ocr && tier != Advanced)                                        ▼ (Image / 扫描件 / Ocr / Advanced)
┌──────────────────────────────────────────────┐                         ┌───────────────────────────────────────────────────┐
│ STAGE 0: 极速原生 PDF 探查 (< 3 ms)           │                         │ STAGE 1: 零拷贝 Vision ANE + vImage 前景漏检         │
│ Swift: folio_pdf_inspect_page_json           │                         │ Swift: folio_pdf_vision_and_ink_json /            │
│ -> lines (+真实 is_bold, 字号, 数学字体标记)  │                         │        folio_image_vision_and_ink_json            │
│ -> image_rects, rule_rects, curve_count      │                         │ (CGContext->CGImage + ctx.data 原地 vImage_Buffer │
└──────────────────┬───────────────────────────┘                         │  局部自适应去底漏检 + 横线表 + 代码防丢行 -> 0 JPEG!) │
                   │                                                     └────────────────────────┬──────────────────────────┘
   ┌───────────────┼─────────────────────────────┐                                                │
   ▼ (Flash /      ▼ (简单单栏数字 PDF 或         ▼ (复杂数字 PDF：多栏/    ┌──────────────────────┼─────────────────────────┐
   闭合正交网格)    0 公式/0 图，如 Case 02/04)   三线表/公式/侧边栏)      ▼ (0 未覆盖框 &        ▼ (1..=6 局部框：         ▼ (Advanced /
   精简原生分组器   -> 即时无损文本 + 真实 is_bold -> 跑 Stage 1 ANE 版面    高置信度)               公式、三线表)              低置信 / >6 框)
   +45L 闭合网格    [< 6–15 ms]                    (或 Phase 2 CoreML      -> ANE 直接收官!        -> 保留 ANE 正文/列表!    -> 懒编码整页
   [< 6 ms]                                         PP-DocLayoutV4)          [75–420 ms/p,         -> 仅对局部框在 Swift      切边 JPEG
                                                 -> 按多边形直调 PDFKit       0 JPEG, 0 VLM!]         懒编码紧致裁切 JPEG     -> STAGE 2 整页
                                                    page.selection(for:)                           -> STAGE 2 并行裁切       VLM / mineru
                                                 -> 仅公式/复杂表送 STAGE 2                             (ANE+GPU 2-Way!)
                                                                                                          │
                                                                                                          ▼
                                                ┌────────────────────────────────────────────────────────────────────────────┐
                                                │ STAGE 2: M5+ NAX VLM 引擎（统一 VlmBackend Trait，覆盖全部本地引擎）        │
                                                │ • Phase 1: 修复版 llama-server (b12503+, mmproj-Q8_0/F16, M5+ F16 KV,      │
                                                │   --image-min-tokens 32, formula_recognition/region_ocr/document_layout)   │
                                                │   或自动探测本机 oMLX 环回端口                                               │
                                                │ • Phase 2: 进程内 mlx-swift-lm (OvisOCR3-5bit-mlx 628 MB, 零 HTTP/Base64)   │
                                                │ • MinerU 回退: small_backend: auto (16GB 1 窗 Torch MPS), 单页 PDF 切片     │
                                                └────────────────────────────────────────────────────────────────────────────┘
```

#### Swift FFI 契约与 Rust 并发拆分（零拷贝、最小表面积）
1. **Swift 数据契约（`src-tauri/swift-bridge/FolioPdfBridge.swift` ↔ `src-tauri/src/pdf_bridge.rs`）**：
   - `FolioInspectedLine` 保持现有线协议，将 `is_bold: Bool` 从硬编码 `false` 改为真实提取（`CGPDFScanner` 读取 `/BaseFont`、`/FontDescriptor` 的 `/FontWeight >= 600`、`/Flags & (1 << 18)` 与字体名特征 `bold|heavy|black|demi|semibold|hei`）。
   - `FolioVisionBlock` 新增 `kind`（`"title" | "paragraph" | "list_item" | "code" | "line"`）、`alignment: UInt8`（`0..4`）、`line_rects: [[Float]]?`（仅用于中文缩进两格切分）；`FolioVisionInkResult` 新增 `orientation_deg: Int32`、`uncovered: [FolioUncoveredBox]`（`hint: "formula" | "table" | "region"`）、`crop_rect: [Float]`，并严格按 **Vision 文档原生顺序** 输出 `blocks`。
   - **5 个整合 `@_cdecl` 入口**（链接 `Accelerate` 与 `Metal` 系统框架）：
     - `folio_pdf_vision_and_ink_json(h, p, dpi, maxEdge, outLen) -> *mut u8`：单次 **`CGContext` → `CGImage`** 渲染（Phase 2 仅在 Core ML / Core AI 互操作时构造 `CVPixelBuffer`）→ ANE Vision（`recognitionLanguages: ["zh-Hans", "en-US"]`, `minimumTextHeightFraction: 0.008`）→ 直接在 `ctx.data` 上原地包装 `vImage_Buffer` 执行**局部自适应背景减除**（降采样 `vImageBoxConvolve` 背景差分 / 形态学局部对比度，免疫暗底拍屏渐晕与光照梯度）检出未覆盖墨迹框 + 横线表提示 + 切边矩形 → **零 JPEG 编码**！
     - `folio_image_vision_and_ink_json(bytes, len, outLen) -> *mut u8`：独立 PNG/JPG/WebP 走同一零拷贝 `CGImageSource` → Vision ANE + 原地 `vImage_Buffer` 通道，**彻底删除 `postprocess.rs::macos_imageio`（342 生产 LOC 不安全 C FFI）**。
     - `folio_image_crop_jpeg(bytes, len, nx, ny, nw, nh, maxEdge, quality, outW, outH, outLen) -> *mut u8`：既为触发 Stage 2 的 1–6 个局部框做 `< 2 ms` 懒裁切 JPEG 编码，也直接作为桌面端 `OriginalSourcePane` 图片框选提问的 Rust IPC 裁切底座（`B8`，零 WKWebView CORS 污染风险）。
     - `folio_pdf_render_region_png(h, p, nx, ny, nw, nh, scale, darkMode, outW, outH, outLen) -> *mut u8`：统一图表资源裁切与 `MacOsPdfBridge::render_tile`（`pdf_bridge.rs:653`）底层实现（`darkMode == true` 时在 Swift `vImage` 原地执行暗色滤镜），安全淘汰 `pdf_native.rs::encode_png_rgba` / `dark_filter_preserve_images` 与 `folio_pdf_render_tile` 原始 RGBA 拷贝，同时完整保留 `NativePdfBackend::render_tile` Trait 契约。
     - `folio_hardware_profile_json(outLen) -> *mut u8`：启动时一次探测 `MTLCreateSystemDefaultDevice()?.supportsFamily(.metal4)`、macOS 主版本号及 `sysctl hw.perflevel0.physicalcpu`（P 核数）。
2. **Rust 2-Way ANE + GPU 并发拆分（`src-tauri/src/lib.rs`, `parse_worker.rs`, `pdf_bridge.rs`）**：
   - `vision_ane_sem = Semaphore::new(2)`（M6 双 ANE 上设为 `4`；规避 ANE 过度争用并避免冷编译锁死，同时喂饱 GPU）。
   - `local_vlm_sem = Semaphore::new(vlm_par)`（16 GB M5 为 `6`，≥24 GB 为 `8`；严格低于 `llama.cpp` `B=17` 延迟悬崖）。
   - `DocHandlePool::MAX_HANDLES_PER_DOC`（`pdf_bridge.rs:94`）：从 `4` 提升至 `8`。
   - **2-Way ANE + GPU 并行流水线**：在多页书籍解析中，Page `N+1` 在 ANE 执行 Stage 1 版面/纯文识别的同时，Page `N` 的公式/复杂表裁切正在 M5 GPU NAX 上并行解码（M5 Air 实测 2-Way 并发加速 `1.84×`，绝不叠加重载 CPU AMX 触碰 SoC 功耗墙）。

---

### 3.4 模型驱动的鲁棒排版与段落识别（彻底淘汰硬编码规则）

| 高难真实排版场景 | 旧硬编码方案的缺陷 | 新模型驱动鲁棒方案（零全局魔法阈值） |
|---|---|---|
| **中文 `缩进两格` 零段距**（小说/中文期刊，行宽 >90%，段间无空白，含连续单行对话） | 旧 `estimate_max_gap_ratio` 依赖垂直间距，将整页 7 段合并成 1 大段；若仅按单段内 `min(x0)` 判缩进，连续 `2em` 缩进的单行对话因 `x0` 相同仍会漏切 | 以 Vision `RecognizeDocumentsRequest` 已分栏的 `paragraph` 为锚点，Swift 透出 `line_rects`；Rust `split_cjk_indented_paragraphs`（~30 LOC）以**所在栏/页的正文左边界**为基准锚点，结合首行右移 `1.4–2.8 × median_line_height`（排除悬挂缩进续行）**与前一行短尾行收束（`x1 < col_right - 1.5 × lh`）**精准分段，覆盖连续单行对话（Case `11`）。 |
| **悬挂缩进参考文献 & 多行编号列表**（`[1]`、`1.`、`a)`、`•`） | 旧 `starts_with_list_marker` 易把多行引用撕裂成碎片，且把列表压扁成普通文本 | 直接保留 Vision 原生 `obs.document.lists` 并映射为 `BlockType::List`（不再压扁为 `Text`）；段落内首行靠左、后续行统一右移时识别为悬挂缩进续行，严禁撕裂。 |
| **三线表（Booktabs）与闭合正交矢量表**（`rowspan`/`colspan`） | 旧 `ocr_accel.rs:488-627` 矢量网格遇三线表直接崩盘；但若将所有矢量表无差别送 Vision ANE，会把 `4.0 ms` 的闭合正交网格表（Case `04`）退化至 `~90–150 ms`（慢 22×–39×！） | **精准分层**：① 当 Stage 0 `CGPDFScanner` 检出完整**闭合正交矢量网格**（横竖线围合单元格）时，走精简 ~45L 确定性矢量网格快路径（保住 Case `04` **`~6 ms`**！）；② 其余**三线表/无竖线表/扫描表**一律交 Vision `DocumentObservation.tables` 原生输出 `rowRange`/`columnRange`，若 `vImage` 检出 `>= 2` 条宽横线（`>= 35%` 页宽）或表格完整性校验不通过，**仅将该表 bbox 局部升级至 Stage 2 VLM（`region_ocr.txt`）**。 |
| **多栏 / 侧边栏 / 脚注 / 旋转页** | `workspace.rs` 与 `ocr_accel.rs` 写死 `x=0.5` 双栏线、`w >= h` 旋转猜测 | Vision `DocumentObservation` 原生按文档阅读顺序输出多栏/侧边栏多边形及 `orientation_deg`；Phase 2 `PP-DocLayoutV4` 原生支持 25 类（含 `footnote`/`header`/`footer`/`caption`）+ D²RO 阅读顺序 + `warp_params` 畸变角；macOS 14–15 回退使用 `OvisOCR3` 官方 `document_layout.txt`（bbox+类别 JSON，省 5–8× token）。 |
| **同字号加粗小标题** | `FolioPdfBridge.swift:421` 写死 `is_bold: false`，只靠字号比 `1.07–1.48` 猜测 | `CGPDFScanner` 真实提取 `/FontWeight`/`/Flags`/`/BaseFont` `is_bold`；扫描件由 Vision `title` 与 `alignment` 驱动；数字复杂页由 Stage 1 模型多边形融合 PDFKit 无损文本。 |
| **macOS 26 Vision 代码块丢行** | `RecognizeDocumentsRequest` 偶发静默丢失缩进代码行 | Swift 比对 `obs.document.text.lines` 与 `paragraphs`/`tables`/`lists` 集合：发现孤儿行或含等宽/符号密集字符的未覆盖墨迹框时，立刻对该局部区域跑一次 `< 15 ms` 的 `VNRecognizeTextRequest` 补采并标注 `BlockType::Code`。 |
| **数字 PDF 与模型多边形无损融合** | `selectionsByLine()` 在双栏/三栏页上会跨栏合并整行（`[0.08, 0.92]`），对单栏多边形的 `IoA = 0.476 < 0.50` 导致静默丢行！ | 复杂数字 PDF 运行 Stage 1 Vision ANE（`~60–110 ms` 零拷贝 `CGImage`，或 Phase 2 Core ML `PP-DocLayoutV4` `~25–40 ms`）获取精准语义多边形与阅读顺序后，**直接按每个 Vision 多边形边界框调用既有 `folio_pdf_extract_texts_json`（`page.selection(for: rect)`，`FolioPdfBridge.swift:260-273`）**提取 **100% 无损的 PDFKit 矢量 Unicode 文本**（彻底规避跨栏 `selectionsByLine()` 丢行），仅把数学/复杂表区域并行送 Stage 2！ |
| **代码/URL/标识符安全的中文标点规范器** | `postprocess.rs:1325-1561` `repair_prose_into`（237L）存在 `O(N²)` 回扫且会误改紧邻汉字的 ASCII 标点（如 `调用(x, y)函数`、`配置地址:https://...`）；但若全删会破坏 Case `08` 的 `「;」->「；」`（`KeyTerms 70/70 -> 68/70`）及 `challenger_regressions.rs:997-1041` | 将 `237L` `repair_prose_into` 替换为紧凑 **~75 LOC 的代码/URL/标识符安全中文标点规范器**（单遍 `O(N)`）：明确保留 `「;」->「；」` 与纯中文上下文标点/中英数字空格规范（让 `challenger_regressions.rs:997-1041`、Case `03` 与 Case `08` `70/70` KeyTerms 100% 通过），同时严格跳过反引号 `` `...` ``、`https?://` URL 与标识符调用 `ident(...)`（保护 Case `16` 零误改）。 |

**明确删除的硬编码启发式清单**：
- `src-tauri/src/commands/workspace.rs:892-1246`：`is_two_column_prose_band`、`ends_with_sentence_punct`、`starts_with_list_marker`、`estimate_max_gap_ratio`、`column_max_right`、O(N²) `build_native_flash_document`（`-346L`，替换为 ~65L 基于真实 `is_bold` 的 O(N) 极速分组器）。
- `src-tauri/src/commands/ocr_accel.rs:253-648, 883-971`：`detect_complex_regions`、`promote_native_headings`、`sort_blocks_in_reading_order`（`x=0.5`）、`is_duplicate_text_block`、`vision_page_is_zero_loss_safe`（移除 `ocr_accel.rs:951` `cjk > 120` 误杀并收紧 `ocr_accel.rs:946` `is_math_char` 使其不误拒高置信内联 `∈`/`λ`/`θ`/`±`/`α`）、`repair_vision_identifier_spaces`、Rust `has_vision_ink_conflict`（净删 `-601L`，保留 ~45L 闭合正交矢量网格快路径保住 Case `04`）。
- `crates/folio-core/src/providers/ocr/postprocess.rs:58-1561`：`macos_imageio`（`-342L` 生产）、`build_foreground_mask`/切边（`-110L`）、`visual_table_grid`/`has_vision_ink_conflict`/`uncovered_ink_region`（`-137L`）、`XyCtx` 递归像素投影（`-425L`）、`237L` 旧 `repair_prose_into` 替换为 ~75L 安全标点规范器（净 `-162L` 相对旧实现，比纯空白版 `+30L`）、`math_seg_end`（`-33L`，归属轨道 B）。

---

### 3.5 全量测试集路由与延迟分解（现有 `01`–`10` + 新增 7 个压力用例 `11`–`17`）

#### A. 现有 10 用例（12 页）逐例路由与延迟对比（Apple M5 `Mac17,3` 16 GB）

> **基线分项说明**：`docs/OCR_BENCHMARK.md:48, 53` 精确记录了 6 项实测值（`01` `1,515.8`、`02` `34.8`、`03` `582.4`、`04` `4.0`、`06` `2,032.3`、`10` `83.4`，小计 `4,252.7 ms`）及 6 个 ANE 单页用例（`03, 05, 07, 08, 09, 10`）的精确均值 `241.1 ms/p`（合计 `6 × 241.1 = 1,446.6 ms`，扣除已记录的 `03` 与 `10` 后，未单列的 `05/07/08/09` 精确余量为 **`780.8 ms`**，下表按版面复杂度分配并精确加总至 **`5,033.5 ms`**）。Phase 1 与 Phase 2 逐行均精确求和并与总计行完全一致。

| Case ID | `[M5实测基线]` 当前 4-Layer `Auto` | Phase 1（零依赖）路由与耗时分解 `[推导预估]` | Phase 1 预估 | Phase 2（M5 NAX MLX）路由 `[推导预估]` | Phase 2 预估 | 精度 / 鲁棒性变化 |
|---|---|---|---:|---|---:|---|
| `01_en_two_col_academic` (1p PDF) | L1A+ 正文/表 + 1 全页提示词 VLM 公式：**`1,515.8 ms`** | Stage 0(`3ms`) + ANE 版面融合 `page.selection(for:)`(`75ms`) + **1 路 `formula_recognition` 裁切**(`min_tok=32`, F16 KV, `mmproj-Q8_0`: `80+138ms`) + 持久化(`4ms`) | **`~300 ms`** (`5.1×`) | 同左 + 进程内 `OvisOCR3-5bit-mlx` NAX (`25+80ms`, 与 ANE 重叠) | **`~165 ms`** (`9.2×`) | 消除 `x=0.5` 与跨栏丢行；`EqSim >= 0.98`, `TableF1 1.00` |
| `02_zh_en_bilingual` (1p PDF) | L1A 原生：**`34.8 ms`** | Stage 0 简单单栏数字 PDF + 真实 `is_bold` 标题(`12ms`) + 持久化(`3ms`) | **`~15 ms`** (`2.3×`) | 同左（无需 ANE/VLM） | **`~15 ms`** (`2.3×`) | 修复加粗标题识别；原样保留 `「，」「。」` 与 `∈`/`λ`/`θ` |
| `03_scanned_en_zh_raster` (1p PDF) | L2 Vision ANE + 双重 JPEG 往返：**`582.4 ms`** | 零拷贝 `CGImage`(`12ms`) + Vision ANE 含表扫描页(`~403ms`，实测基线 `351–582ms` 去掉双 JPEG 与标量切边省 `~40–70ms`) + `vImage`(`1ms`) + 持久化(`4ms`) | **`~420 ms`** (`1.4×`, 区间 `380–500ms`) | 同左（M6 双 ANE 可至 `~210 ms`） | **`~400 ms`** (`1.5×`) | `TableF1 1.00`, `MeanSim >= 0.995`；安全标点规范保住 `编号：SCAN-2026-03；精度` |
| `04_multipage_reading_order` (3p PDF) | L1A+ 3 页并发：**`4.0 ms`** | Stage 0 3 页并发 + p2 命中**闭合正交矢量网格 45L 快路径**（无需调用 `85–150 ms` Vision ANE；仅三线表/无框表走 Vision ANE） | **`~6 ms`** *(保住极速)* | 同左（`~2 ms/p`） | **`~6 ms`** | 既无 22×–39× 退化，遇三线表自动路由 Vision ANE |
| `05_img_clean_printed` (PNG) | L2 ANE + JPEG 往返：**`~185.0 ms`** *(余量拆解)* | `folio_image_vision_and_ink_json`(`116ms` ANE + `1ms` `vImage`) + 持久化(`3ms`) | **`~120 ms`** (`1.5×`) | 同左 | **`~120 ms`** | 等宽代码行受 `VNRecognizeTextRequest` 防丢行保护 |
| `06_img_math_block` (PNG, 4 公式) | L2 拒绝 → 整页 L3 VLM：**`2,032.3 ms`** | Vision+`vImage` 检出 4 未覆盖框(`70ms`) → `llama-server` **4 路紧致 `formula_recognition` 裁切**（含 4× 串行 `mtmd` 编码 `~240ms` + 4 槽解码 `~307ms` = `~547ms`）+ 持久化(`3ms`) | **`~620 ms`** (`3.3×`, 区间 `550–700ms`) | 同 4 路走 **`OvisOCR3-5bit-mlx` NAX**（`~207ms` prefill+decode） | **`~280 ms`** (`7.3×`, 区间 `240–320ms`) | `EqSim >= 0.985`（紧致裁切消除公式间干扰） |
| `07_img_table_grid` (PNG, 6×4 表) | L2 ANE + JPEG 往返：**`~220.0 ms`** *(余量拆解)* | `folio_image_vision_and_ink_json`(`146ms` ANE 表格 + `1ms` `vImage`) + 持久化(`3ms`) | **`~150 ms`** (`1.5×`) | 同左 | **`~150 ms`** | 原生保留 `row_span`/`col_span` |
| `08_img_bilingual_para` (PNG) | L2 ANE + 标点改写：**`~195.0 ms`** *(余量拆解)* | `folio_image_vision_and_ink_json`(`111ms` ANE, `["zh-Hans","en-US"]`) + ~75L 安全标点规范 + 持久化(`4ms`) | **`~115 ms`** (`1.7×`) | 同左 | **`~115 ms`** | 保留 `「；」` 与版本号空格，`KeyTerms` 稳守 `70/70` |
| `09_img_rotated_90` (PNG, 90° CW) | L2 ANE + `w>=h` 启发式：**`~180.8 ms`** *(余量拆解)* | `folio_image_vision_and_ink_json`(`116ms` ANE + 多边形 `orientation_deg=90`) + 持久化(`4ms`) | **`~120 ms`** (`1.5×`) | 同左（或 `PP-DocLayoutV4` `warp_params`） | **`~120 ms`** | 真实多边形方向替代 `w>=h` 猜测 |
| `10_img_low_contrast_small` (JPG 9pt) | L2 ANE（未设最小字高）：**`83.4 ms`** | `folio_image_vision_and_ink_json`(`77ms`, `minimumTextHeightFraction=0.008`) + 持久化(`3ms`) | **`~80 ms`** (`1.0×`) | 同左 | **`~80 ms`** | 显著提升 9pt 低对比小字召回 |
| **合计 12 页 `Auto`（单书串行总和）** | **`5,033.5 ms` (`419.5 ms/p`)** | *(按 `live_single_pdf_4layer_e2e_benchmark` 逐例串行口径)* | **`1,946 ms`**（区间 **`~1.85–2.20 s`**, **`2.3×–2.7×`**；多页流水线 **`~1.35–1.65 s` / `3.0×–3.7×`**） | *(逐例串行口径)* | **`1,451 ms`**（区间 **`~1.35–1.60 s`**, **`3.1×–3.7×`**；多页流水线 **`~0.95–1.20 s` / `4.2×–5.2×`**） | `MeanSim >= 0.997`, `KeyTerms 70/70`, `TableF1 1.00`, `EqSim >= 0.985` |

#### B. 四大工作负载端到端总表（12 页全集，Apple M5 16 GB）

| 工作负载（12 页） | `[M5实测基线]` 当前耗时 | Phase 1 预估（零依赖）`[推导]` | Phase 1 倍率 | Phase 2 预估（M5 NAX MLX）`[推导]` | Phase 2 倍率 | 核心提速机制与物理约束说明 |
|---|---:|---:|---:|---:|---:|---|
| **4-Layer `Auto`（单书串行 / 多页流水线）** | **`5,033.5 ms`** (`419.5 ms/p`) | **`~1.85–2.20 s`**（逐例和 `1,946 ms`）/ **`~1.35–1.65 s`** | **`2.3×–2.7×`** / **`3.0×–3.7×`** | **`~1.35–1.60 s`**（逐例和 `1,451 ms`）/ **`~0.95–1.20 s`** | **`3.1×–3.7×`** / **`4.2×–5.2×`** | 紧致公式并行裁切 + F16 KV + `mmproj-Q8_0` + 零拷贝 ANE + Case `04` 闭合网格快路径 + 2-Way 重叠 |
| **4-Layer `Ocr` (`01`–`10` 串行 / 流水线)** | **`12,200 ms`** (`1,017 ms/p`) | **`~2.30–2.75 s`**（逐例和 `~2,325 ms`）/ **`~1.85–2.20 s`** | **`4.4×–5.3×`** / **`5.5×–6.5×`** | **`~1.75–2.10 s`**（逐例和 `~1,810 ms`）/ **`~1.45–1.75 s`** | **`5.8×–7.0×`** / **`7.0×–8.5×`** | 解除 `ocr_accel.rs:946`（内联数学符号）与 `:951`（`cjk>120`）双误杀使 Case `02` 从 `6,000 -> ~140 ms` (**43×**!)；`01`/`06` 局部公式裁切；`04` 3p 并行 ANE |
| **纯 VLM 6-Slot 批处理 (`OvisOCR3`)** | **`11,808 ms`** (`984 ms/p`) | **`~4.50–5.80 s`** (`375–483 ms/p`) | **`2.0×–2.6×`** | **`~4.20–5.50 s`** (`350–458 ms/p`, 需批量解码) | **`2.1×–2.8×`** | **自回归物理下界**：Case `01` 需顺序解码 `486` token，`486 / (145–160 tok/s) = 3.04–3.35 s` 解码地板 + `>= 1.2–2.0 s` ViT/prefill（单流 `mlx-swift-lm` 需开批量生成否则退化为串行；下探 `~3.2–3.8 s` 需待 `mlx-swift-lm#101` 接入 0.3B 解码器的 `PaddleOCR-VL-1.8`）。**5×+ 提速由 3-Stage ANE+局部裁切实现，不靠整页纯 VLM**。 |
| **默认 `mineru_local` (`basic_auto` 冷/热 / `basic_ocr`)** | **`16,473 ms`**（冷，含 `3,364 ms` 初始化）/ **`12,879 ms`**（热）/ **`19,469 ms`** (`ocr`) | **`~2.40–2.90 s`** (`auto`) / **`~3.00–3.80 s`** (`ocr`) | **`4.5×–5.4×`**(热) / **`5.7×–6.9×`**(冷) / **`5.1×–6.5×`**(`ocr`) | **维持 Phase 1 水平**（`mineru_local` 与 `ovis_ocr3` MLX 进程互斥，Phase 2 加速 `ovis_ocr3`） | 同 Phase 1 | 对 `mineru_local` 开放 Stage 1 Vision ANE（8 项纯文/表格页直出）+ 单页 PDF 切片 + Torch MPS（16 GB 1 窗口）处理回退的 `01`/`06` 公式页 |

#### C. 新增 7 个真实排版与段落压力用例（`11`–`17`）与 4 项 `eval_ocr.py` 结构评测指标

现有 `scripts/eval_ocr.py:225-435` 存在严重盲区：它把所有正文块 `" ".join(ordered_prose)` 拼成单一字符串评测，导致段落合并/碎裂仍能拿到 `0.9968` 高分。在 `scripts/generate_ocr_cases.py`（确定性无网生成，CC0-1.0）中新增 **`11`–`17`**，并在 `scripts/eval_ocr.py` 中新增 **4 项结构指标**：

| 新增 Case ID | 文件与形态 | 精准打击的真实失效场景 | 通过门禁指标 |
|---|---|---|---|
| `11_zh_first_line_indent_zero_gap` | `11_zh_first_line_indent_zero_gap.pdf`（2p：p0 数字，p1 150 DPI 扫描） | 中文图书 `缩进两格`（`text-indent: 2em`）、零段距（`margin: 0`）、行宽 >90% 两端对齐 + 连续 `2em` 缩进单行对话段落（验证列左边界锚点 + 短尾行切分） | p0/p1 均满足 `paragraph_boundary_f1 >= 0.95`、`text_similarity >= 0.99` |
| `12_academic_booktabs_merged_table` | `12_academic_booktabs_merged_table.pdf`（1p 数字） | 经典三线表（`三线表`，0 竖线，跳过闭合网格快路径走 Vision ANE）+ 含 `colspan=2`/`rowspan=2`/`±0.4%`/`α` 的合并表头财报表（验证内联 `±`/`α` 不误拒 ANE） | `table_f1 >= 0.98`、`table_structure_teds_lite >= 0.95`（精确跨行跨列！） |
| `13_three_col_sidebar_magazine` | `13_three_col_sidebar_magazine.pdf`（1p 数字） | 三栏杂志（`1fr 1fr 1fr`）+ 25%/75% 非对称底纹侧边栏 + 图注 + 页眉页脚 + 脚注（验证 `page.selection(for: rect)` 无跨栏丢行） | `reading_order_inversions == 0`（`reading_order_tau == 1.00`）、`paragraph_boundary_f1 >= 0.92` |
| `14_hanging_indent_refs_nested_list` | `14_hanging_indent_refs_nested_list.pdf`（1p 数字） | 悬挂缩进参考文献（`[1]`–`[5]` 跨行不碎裂）+ 嵌套 `1.`/`a)`/`•` 列表 + **同字号加粗小标题（`font-weight: 700`）** | `paragraph_boundary_f1 >= 0.95`、`heading_title_recall == 1.00`（验证真实 `is_bold`）、`list_block_recall >= 0.90` |
| `15_scanned_two_col_math_figure` | `15_scanned_two_col_math_figure.pdf`（1p 150 DPI 扫描，0 文本层） | 真实扫描双栏中英学术页（>320 汉字 + 2 个 KaTeX 独立公式 + 1 个含图注图表），检验移除 `cjk>120` 误杀后的 ANE+并行公式裁切 | `text_similarity >= 0.98`、`formula_token_sim >= 0.96`、`reading_order_inversions == 0`、耗时 `< 600 ms`（Ph1）/ `< 320 ms`（Ph2） |
| `16_code_block_mixed_zh_en` | `16_code_block_mixed_zh_en.png`（1100×820 PNG） | 中文紧邻代码/URL（`调用(x, y)函数`、`配置地址:https://folio.app/v2:8080`、`` `parse_page(x, y)` ``）+ 14 行缩进 Rust/Python 代码块（含 `{};[]`） | `code_line_recall == 1.00`（14/14 行零丢失！）、代码/标识符与 URL 内 **0 处 ASCII 标点被误改全角** |
| `17_skewed_camera_dark_slide` | `17_skewed_camera_dark_slide.jpg`（3.5° 倾斜拍照 + `#1e293b` 深色幻灯片 + 暗角照明梯度，JPG q=78） | 倾斜手机拍屏 + 深色背景白/青字 PPT + 相机渐晕（验证 `vImage` 局部自适应背景减除替代全局边沿中值 `thresh=15`） | `text_similarity >= 0.96`、`bbox_violations == 0`、`reading_order_inversions == 0` |

**`scripts/eval_ocr.py` 新增 4 项自动评分器**：
1. `paragraph_boundary_f1`：将预测正文/列表/引文块与 `gt["expected_paragraphs"]` 做二分图匹配（归一化相似度 `>= 0.85`），报告 `f1`、`over_merged_count`、`over_split_count`。
2. `table_structure_teds_lite`：解析 `<tr>`/`<th>`/`<td>` 的 `rowspan`/`colspan` 为 `(row, col, rs, cs, norm_text)` 矩阵，对照 `gt["expected_table_grid"]` 计算结构 F1。
3. `code_line_recall`：逐行精确校验 `gt["expected_code_lines"]` 的 ASCII 标点召回，并断言 `gt["expected_ascii_invariants"]` 中零全角标点污染（`（`、`）`、`：`、`，`、`；`）。
4. `reading_order_tau`：在 `gt["expected_reading_order"]` 上跨栏、侧边栏、图注与脚注计算 Kendall's τ（`1 - 2 * inversions / pairs`）。

---

### 3.6 Apple Silicon 代际与 macOS 14–27 优雅降级矩阵 & 16 GB 内存预算

#### A. 代际硬件与操作系统优雅降级矩阵

| 硬件 / 系统层级 | 启动探测 (`folio_hardware_profile_json`) | Stage 0–1 版面与极速 OCR | Stage 2 VLM（Phase 1 → Phase 2） | 并发度 (`ANE`/`VLM`/`PDFPool`) |
|---|---|---|---|---|
| **M5 / M5 Pro / Max / Ultra / M6 + macOS 27+** | `os_major >= 27 && supports_metal4` | `RecognizeDocumentsRequest`（ANE 零拷贝 + 原地 `vImage`）+ 可选 Core AI `.aimodel` `PP-DocLayoutV4`（`topk` FP32） | Ph1: `llama-server >= b12503`（`mmproj-Q8_0`/`F16`, **`-ctk f16 -ctv f16`** NAX FA, `min_tok=32`）→ Ph2: 进程内 `mlx-swift-lm`（`OvisOCR3-5bit-mlx` NAX） | `2`（M6 双 ANE `4`）/ `6`（≥24 GB `8`）/ `8` |
| **M5 系列 + macOS 26.x** | `os_major == 26 && supports_metal4` | `RecognizeDocumentsRequest`（ANE）+ 可选 Core ML 9 `MLProgram` `PP-DocLayoutV4` | Ph1: `llama-server >= b12503`（`-ctk f16 -ctv f16`，macOS 26.2–26.4 Shader 编译失败自动降级 `GGML_METAL_TENSOR_DISABLE=1`）→ Ph2: `mlx-swift-lm >= 3.32.3`（`mlx >= 0.33`） | `2` / `6`（≥24 GB `8`）/ `8` |
| **M1 – M4 + macOS 26+** | `os_major >= 26 && !supports_metal4` | `RecognizeDocumentsRequest`（ANE）+ 可选 Core ML 9 `PP-DocLayoutV4`（M4 W8A8 / M1–M3 FP16） | Ph1: `llama-server` Metal 3（`mmproj-Q8_0`/`F16`，≥16 GB `-ctk f16` / 8 GB `q8_0`）→ Ph2: `mlx-swift-lm` Metal 3 simdgroup GEMM | `2` / `4–6` / `6–8` |
| **M1 – M4 + macOS 14.0 – 15.x** | `os_major < 26` | `VNRecognizeTextRequest`（Rev 3 简单单栏）+ `OvisOCR3` `document_layout.txt`（或 Phase 2 Core ML `PP-DocLayoutV4`）处理多栏/表格 | Ph1: `llama-server` Metal 3（`mmproj-Q8_0`/`F16`）→ Ph2: `mlx-swift-lm`（支持 macOS 14+） | `2` / `4–6` / `6` |

#### B. 16 GB Apple M5 内存预算（严格低于 `8,704 MB` 安全天花板）

| 运行模式（16 GB M5 主机） | App + WebView + SQLite + PDFPool(8) | ANE Vision + `vImage` 缓冲 | 版面 / VLM 权重 + KV + 临时区 | **峰值进程树 RSS 预估** | 距 `8,704 MB` 余量 |
|---|---:|---:|---:|---:|---:|
| **Phase 1 默认 (`ovis_ocr3`, `p=6`, F16 KV, `mmproj-Q8_0`, 含长书 `--cache-ram 512`)** | `~480–620 MB` | `~150–200 MB` | `529 MB` (LM Q4_K_M) + `115 MB` (`mmproj-Q8_0`) + `~560 MB` (`144 MiB` F16 KV + `108 MiB` DeltaNet + Metal) + 最高 `512 MB` 长书 prompt cache = **`~1,204–1,716 MB`** | **`~1,830–2,025 MB`** *(长书满缓存 **`~2,300–2,550 MB`**)* | **`+6,154 MB` (70.7% 空闲)** |
| **Phase 1 (`ovis_ocr3`, `mmproj-F16` 变体)** | `~480–620 MB` | `~150–200 MB` | `529 MB` + `196 MB` + `~560–1,072 MB` = **`~1,285–1,797 MB`** | **`~1,915–2,620 MB`** | **`+6,084 MB` (69.9% 空闲)** |
| **Phase 2 原生 (`mlx-swift-lm` `OvisOCR3-5bit-mlx` + Core ML `PP-DocLayoutV4`)** | `~480–620 MB` | `~150–200 MB` | `628 MB` + `~450 MB` (MLX Metal 池 + KV，限 ViT 像素) + `~210 MB` (`PP-DocLayoutV4`) = **`~1,288 MB`** | **`~1,920–2,110 MB`** | **`+6,594 MB` (75.8% 空闲)** |
| **`mineru_local` 回退（16 GB `tier >= Standard` 锁定 **1 窗口** Torch MPS + `MPS_HIGH=0.45`/`LOW=0.35`，`ovis_ocr3` 互斥停机）** | `~480–620 MB` | `~150–200 MB` | `~2,500–2,900 MB` (Torch MPS 1 窗口小模型，受 `0.45` 水位线约束) + `~1,914 MB` (若启用 Standard 1.2B VLM) | **`~5,040–5,634 MB`** | **`+3,070 MB` (35.3% 空闲)** |

---

### 3.7 OCR / Swift / Bridge 12 文件精确变更清单（锚定权威基线，零双重计数）

> 下表严格锚定 §2.1 权威生产基线（`pdf_bridge.rs` `750`、`postprocess.rs` `1,694`、`local_server.rs` `1,092`），并将轨道 B 负责的 `commit_parsed_pages`（`-85L`）、`math_seg_end`（`-33L`）、`local_server.rs` PATH 发现（`-36L`）、`lib.rs` 导出清理（归 §6.3A）与构建桶 `build.rs`（`+2L`/`+35L`）明确单列，确保与 §2.2 精确对账。

| # | 文件路径 | 权威生产基线 | 轨道 A Phase 1 净变化 | Phase 2 增量 | 核心删除 / 修改 / 新增符号 |
|---|---|---:|---:|---:|---|
| 1 | `src-tauri/swift-bridge/FolioPdfBridge.swift` | 573 | **+77** | +260 *(新 `FolioMlxBridge.swift`)* | **删**：标量 `detectMarginCropRgbx`/`darkFilterRgbxPreserveImages`、Vision 前置 JPEG 编码、`folio_pdf_vision_ocr_json`、`folio_pdf_render_tile`。<br>**改**：`PdfInspectState` 提取真实 `is_bold`；`runVisionDocuments` 保持文档顺序并输出 `list_item`/`alignment`/`orientation_deg`/`line_rects`/代码丢行防线；`CGContext`→`CGImage` + 原地 `vImage_Buffer` 局部自适应去底。<br>**增**：`Accelerate`/`Metal` `vImage` 管线与 5 个 `@_cdecl` 入口。 |
| 2 | `src-tauri/src/pdf_bridge.rs` | 750 | **-50** | +45 | **删**：`render_tile_rgba`、`vision_ocr_pdf_page`。<br>**改**：`MacOsPdfBridge::render_tile`（`L653`）**重写为调用 `folio_pdf_render_region_png`**（严守 `NativePdfBackend` Trait，不删除！）；`MAX_HANDLES_PER_DOC` `4 -> 8`；扩展 `VisionOcrPage`。<br>**增**：`vision_and_ink_pdf_page`、`vision_and_ink_image_bytes`、`crop_image_region_jpeg`、`render_region_png`、`hardware_profile`，并为后 3 项补全 **`#[cfg(not(target_os = "macos"))]` Linux CI 桩**。 |
| 3 | `src-tauri/src/commands/ocr_accel.rs` | 1,136 | **-601** | 0 | **删**：`detect_complex_regions`、`promote_native_headings`、`sort_blocks_in_reading_order`、`is_duplicate_text_block`、`vision_page_is_zero_loss_safe`（移除 `L951` `cjk>120` 误杀并解除 `L946` 内联 `∈`/`λ`/`θ`/`±`/`α` 误拒）、`repair_vision_identifier_spaces`、Rust `has_vision_ink_conflict`。<br>**保留/改/增**：保留 ~45L 闭合正交矢量网格快路径（保住 Case `04` `~6 ms`）；新增 `try_born_digital_fused_parse`（按多边形直调 `folio_pdf_extract_texts_json`）、`try_vision_ane_selective_parse`、`split_cjk_indented_paragraphs`（列左边界+短尾行）、`dispatch_selective_vlm_crops`。 |
| 4 | `src-tauri/src/commands/workspace.rs` *(仅 OCR 切片)* | 3,625 | **-375** *(不含 B 轨道 `-85L`)* | 0 | **删**：`901-1246` 346L 启发式、`BboxAligner`/XY-cut 耦合、`render_page_for_vlm` 冗余 Vision 管道。<br>**改/增**：`parse_via_provider` 将 Stage 1 Vision ANE 提前至引擎分支前（解锁 `mineru_local`）；`mineru_local` 单页 `copy_pages` 切片；~65L O(N) 极速原生分组器。 |
| 5 | `crates/folio-core/src/providers/ocr/postprocess.rs` | 1,694 | **-1,251** *(不含 B 轨道 `-33L`)* | 0 | **删**：`macos_imageio`(-342 生产)、切边(-110)、`visual_table_grid`/ink(-137)、`XyCtx`(-425)、旧 237L `repair_prose_into`(-237)、收紧 `BboxAligner`(-75)。<br>**保留/增**：`MarginCropTransform`、有界窗口 `BboxAligner` 回退、MinerU `docvortex` 定向修补、**~75L 代码/URL/标识符安全中文标点规范器**（保住 Case `08` `70/70` KeyTerms 与 `challenger_regressions.rs:997-1041`）。 |
| 6 | `crates/folio-core/src/providers/ocr/vlm.rs` | 826 | **+14** | +20 | **改**：`OVIS_OCR3_PROFILE.min_image_tokens` `256 -> 32`；`parse_region_crop` 按 `RegionTask` 切换 Prompt 与紧凑 `max_tokens`（公式 `256`、局部/表 `512`）。<br>**增**：`OVIS_OCR3_FORMULA_RECOGNITION_PROMPT`、`REGION_OCR_PROMPT`、`DOCUMENT_LAYOUT_PROMPT`、`PADDLEOCR_VL_18_PROFILE`（GGUF）。 |
| 7 | `crates/folio-core/src/providers/local_server.rs` | 1,092 | **+25** *(PATH 发现 `-36L` 归属 B 轨道)* | -30 | **改**：`mmproj` 优先级 `q8_0 -> f16 -> bf16`；M5+ Metal 4 主机启用 `-ctk f16 -ctv f16`。<br>**增**：`probe_llama_server_build_num`（优先 `>= b12503`）、macOS 26.2–26.4 Shader 失败自动回退 `GGML_METAL_TENSOR_DISABLE=1`、可选 `oMLX` 环回探测。 |
| 8 | `crates/folio-core/src/providers/model_hub.rs` | 1,505 | **+15** | +20 | **改**：`OVIS_FILES` 默认切换至带精确 SHA-256 的 `OvisOCR3.mmproj-Q8_0.gguf`（`mradermacher/OvisOCR3-GGUF`）或 `mmproj-OvisOCR3-F16.gguf`（`michalland/OvisOCR3-GGUF`），同时兼容已下载旧 `mmproj-bf16.gguf`。<br>**增**（Ph2）：`OvisOCR3-5bit-mlx`、`PP-DocLayoutV4-CoreML`。 |
| 9 | `crates/folio-core/src/providers/mineru.rs` | 619 | **+6** | 0 | **改**：`MinerULaunchConfig::default_m1_pro_16gb`（同步 `config/folio.yaml:15` 与 `engine_config.rs:11,88`）默认 `small_backend: Auto`（Torch MPS 优先，16 GB `tier >= Standard` 锁定 `max_concurrent_windows = 1` 并设 `PYTORCH_MPS_HIGH_WATERMARK_RATIO=0.45`/`LOW=0.35` 覆盖 `L375` `0.7`；缺失回退 ONNX），动态注入 P 核数 `MINERU_CPU_NUM_THREADS`。 |
| 10 | `crates/folio-core/src/providers/ocr/mineru_driver.rs` | 748 | **-13** | 0 | **改**：`submit_local`（`L607`）初始轮询间隔 `100 ms -> 25 ms`，精简单页切片提交流程。 |
| 11 | `crates/folio-core/src/engine/pdf_native.rs` | 736 | **-156** | 0 | **删**：`DARK_LUT`、`dark_filter_preserve_images`（`545-667`, -123L，消除与 Swift 背景 RGB `15,16,18` vs `26,27,30` 漂移）、`encode_png_rgba`（`670-710`, -41L）（`lib.rs` 导出清理计入 §6.3A）。 |
| — | *小计：11 个真实生产文件（轨道 A 净变化）* | *13,304* | ***-2,309*** | ***+315*** | *（纯 OCR/PDF 核心 `10,899L` 叠加 B 轨道在同文件中的清理 `-387L` 共净减 **`-2,696L` / `-24.74%`**）* |
| 12 | `src-tauri/build.rs` *(构建代码桶，非生产桶)* | *(99 构建)* | *(+2 构建)* | *(+35 构建)* | Ph1 链接 `Accelerate` & `Metal`；Ph2 `#[cfg(feature = "mlx-native")]` 构建 SwiftPM 并打包版本匹配的 `default.metallib`。 |

---

## 4. 非 OCR 文本处理 5× 性能优化专项方案

针对 §1.2 实证发现的 7 大端到端文本处理瓶颈（精确到 `file:line`），逐项给出零正确性损失的 5× 级优化设计（净新增生产代码 `+125 LOC`，已计入轨道 D）：

| # | 子系统与精确位置 | 当前瓶颈根因（已代码实证） | 具体优化工程方案 | 目标加速比（已标注口径） |
|---|---|---|---|---|
| **1** | **页面双语翻译**<br>`crates/folio-core/src/engine/translate.rs:140-166, 226, 435-448, 609-615, 700-830`<br>`src/features/reader/ReflowPane.tsx:222` | `translate_blocks_cached_with` 严格逐块串行：`N` 次 `spawn_blocking` DB 读 + `N` 次 HTTP 往返 + `N` 次 SQLite WAL 提交；Google 分片串行且 `chunk_text_for_google_query` 对剩余全文反复扫描呈 `O(N²)`；`restore_placeholders` 分配 `HashMap`；前端每次仅切片 6 块且带 120 ms 防抖。 | 1. 新增 `db.get_translations_batch(keys)`（单次 `IN (...)` 查询）与 `db.put_translations_batch(recs)`（单次 WAL 事务）。<br>2. 引入有界并发调度（LLM `buffer_unordered(4..6)` / Google Free `3`），并对短块支持多块编号合批 Prompt（4–6 块/次，解析失败自动降级逐块重试）。<br>3. Google 子分片并发请求 + 单遍 `O(N)` 分片器 + `Vec<u8>` 计数替代 `HashMap` + `write!` 写入占位符。<br>4. `ReflowPane` 翻译窗口放宽至视口内全量可见块（上限 16）。 | **5×–8× 端到端翻译耗时缩减**（10–30 块页面）`[算法/并发推导预估]` |
| **2** | **FTS5 分词、索引与持久化**<br>`crates/folio-core/src/engine/rag.rs:42-135, 662`<br>`crates/folio-core/src/core/db.rs:504-505, 752-813, 877-880, 971-993, 1071-1072, 1106-1107, 1295-1299`<br>`crates/folio-core/src/engine/scheduler.rs:213-319, 700-726`<br>`workspace.rs:1814-1841, 2266-2281` | 每块新建/销毁 `CFStringTokenizer`；纯 ASCII 英文块也走 CoreFoundation FFI；每个 1–2 字中文词都 `collect::<Vec<_>>()` 堆分配；SQLite 将正文写 4 份（`blocks` 2 份 + 独立 `blocks_fts` + 独立 `blocks_trigram`）；每页新建 zstd L3 流编码器；`reparse_batch_inner` 每页单独提交事务；`PriorityScheduler::submit` 线性扫全图 `O(P²)`；`ensure_epub_indexed` 冗余存整章原始 HTML（读章时根本不用！）。 | 1. `thread_local!` 复用 `CFStringTokenizer`（`CFStringTokenizerSetString`）；`text.is_ascii()` 直接短路跳过 FFI；CJK 2-gram 改零分配滑窗。<br>2. **SQLite 迁移 v5（外部内容 FTS5 完整安全协议）**：<br>   - 将虚拟表列名重命名以严格匹配 `blocks` 表列：`blocks_fts(id UNINDEXED, book_id UNINDEXED, page_idx UNINDEXED, tokenized_text, content='blocks', content_rowid='rowid', tokenize='unicode61')` 与 `blocks_trigram(id UNINDEXED, book_id UNINDEXED, page_idx UNINDEXED, text, content='blocks', content_rowid='rowid', tokenize='trigram')`（保留 0-based 第 `3` 列索引，使 `rag.rs:662` `snippet(blocks_fts, 3, ...)` 零破坏），同步将 `db.rs:770, 773, 877-880, 1071-1072, 1295-1299` 中的 `block_id -> id`。<br>   - **严禁在外部内容表上执行非法 `DELETE FROM blocks_fts/blocks_trigram WHERE rowid IN (...)`**：删除 `db.rs:504-505`（`delete_book`）与 `db.rs:758-762`（`replace_book_blocks_tx`）中的手工删插语句，改由 `blocks` 表上的原子 SQLite 触发器（`AFTER INSERT` / `AFTER DELETE` / `AFTER UPDATE`，删除时自动执行 FTS5 专用 `INSERT INTO blocks_fts(blocks_fts, rowid, ...) VALUES('delete', old.rowid, ...)`，同步安全覆盖 `ON DELETE CASCADE`），并增补覆盖 `delete_book` + `replace_page_blocks` + `INSERT INTO blocks_fts(blocks_fts) VALUES('integrity-check')` 的回归测试。<br>3. `thread_local!` `zstd::bulk::Compressor`（Level 1，~3× 提速）；手写 4 个 `f32` `bbox_json` 格式化替代 `serde_json`。<br>4. `reparse_batch_inner` 单事务批量提交；`ensure_epub_indexed` 停止存入冗余 `c.html`（`None`）。<br>5. `PriorityScheduler` 增加 `HashMap` 去重索引 + 优先级桶（`O(P²) -> O(P)`）。 | **3×–5× 索引/持久化提速**；**>10× 500 页任务入队提速**；**EPUB DB 体积降 50–80%** `[算法/模型预估]` |
| **3** | **OCR 后处理与保留对齐**<br>`workspace.rs:1030-1246`<br>`postprocess.rs:1112-1222, 1373-1421, 1586-1683` | `build_native_flash_document` 循环内 `O(N²)` 调 `column_max_right`；`BboxAligner::tokenize_normalized` 每页分配 2,000+ 个 `HashSet<String>` 堆字符串；`repair_prose_into` `O(N²)` 回扫 `')'`；`repair_spans_native` 未判断 `EquationInline` 先 `O(S²)` 展平前后全部 span。 | 1. 大部启发式已在 §3.4 删除；`repair_prose_into` 替换为单遍 `O(N)` ~75L 安全标点规范器。<br>2. 对保留的回退对齐与原生修补路径：单遍预计算列右边界；`BboxAligner` 将 CJK 字符/二元组与拉丁词打包为排序 `Vec<u64>`（0 堆 `String`）；`repair_spans_native` 先判 `EquationInline` 且 `replace_math` 仅取公式前后 4 个非空白字符。 | **5×–15× 后处理/对齐提速** `[算法预估]` |
| **4** | **前端 Reflow、KaTeX 与流式 Markdown**<br>`src/lib/markdown.ts:56-57`<br>`src/features/reader/ReflowPane.tsx:40-55, 110-185, 251-316`<br>`src/lib/blockCopy.ts:325, 349`<br>`src/components/MarkdownContent.tsx:149-155`<br>`vite.config.ts:31` | 尽管 `vite.config.ts:31` 已启用 `babel-plugin-react-compiler`（`1.0.0`），仍存在编译器无法自动消除的 3 大热路径开销：① `renderLatexCached` 对已设 `trust: false` 的 KaTeX HTML+MathML 树再跑 `DOMPurify`（比 KaTeX 本身慢 2–5× 且冲垮 128 项 `sanitizedHtmlCache`）；② `BlockCopyToolbar` 每块挂载即同步执行额外 2 次 `tokenizeInlineMath`（单块挂载共跑 **3 次**！）并常驻 2 `<Tooltip>` + 1 `<Popover>`；③ `MarkdownContent` 每来一个 SSE 块就 `O(N)` 重切全文并在流结束时塌缩为 `[content]` 引发整树重挂。 | 1. 跳过 `trust: false` KaTeX 输出的冗余 `DOMPurify`（所有不可信 OCR/EPUB/MDX HTML 表与片段继续强制 `DOMPurify`！）；`MATH_CACHE_LIMIT` 提至 `2048` 并为 `tokenizeInlineMath` 增加 LRU 缓存。<br>2. `BlockCopyToolbar` 选项仅在悬停/打开时惰性计算（**立刻消除 2/3 挂载期 `tokenizeInlineMath` 调用**，审计并消除 `ReflowPane` 中任何 React Compiler bailout）。<br>3. `MarkdownContent` 增量尾块解析并在 `streaming: true -> false` 时保持块数组结构不变（同步修复 `B24`）。 | **3×–5× 公式密集页首绘、滚动帧率与长回答流式渲染提速** `[算法预估]` |
| **5** | **MDX 词典冷打开**<br>`crates/folio-core/src/engine/dict.rs:160-224, 291-301, 454, 488` | `[M5实测基线]` 10k 词条冷打开 `3.85 ms`（200k 词条真实词典线性膨胀至 `80–150 ms`）。`parse_key_block_info`（`L488`）直接丢弃了 MDict 原生 `(first_key, last_key)` 块范围头，强行单线程全量解压全部 key block、在 zlib 后做重复标量 `adler32`（`L454`）并分配 `2N` 堆 `String`。 | 利用 MDict 原生 `(first_key, last_key)` 建 **2 级懒加载块索引** + 解压块 LRU 缓存；查询二分定位后增加 **±1 邻块边界守卫**；**懒加载 `record_end` 精确求解**：取块 `k` 内下一个严格更大的 `record_offset`，对块 `k` 最后一条目则前瞻读取块 `k+1` 首条键偏移，**同时**在 `read_record_text` 内以 MDict 原生 NUL 终止符（UTF-8 `0x00` / UTF-16LE 对齐 `0x00 0x00`）截断防越界，并在检测到块内 `record_offset` 非单调时自动回退全量键块加载；删除 zlib 解压后的冗余二次 `adler32` 扫描（仅 `comp_type == 0` 校验）。 | **20×–50× 200k 词条冷打开提速** + **>90% 内存占用下降**（`lookup` 保持 µs 级）`[算法预估]` |
| **6** | **EPUB 读取与全书建索引**<br>`crates/folio-core/src/engine/epub.rs:232-275, 487-500` | `[M5实测基线]` 50 章纯文 `0.17 ms/ch`。每次翻章重新打开并解析 ZIP Central Directory；每章最多全扫 HTML 5 遍（`html_to_text` + 3 次 `chapter_title` + `inline_chapter_images`）；全书建索引单线程串行且常驻全部 HTML。 | 与 `EPUB_INDEX_CACHE` 伴生缓存 `Mutex<ZipArchive<File>>`；单遍扫描同时提取 `h1`/`h2`/`title`；使用纯 `std` 字节切片扫描（`as_bytes().iter().position(\|&b\| b == b'<' \|\| b == b'&')`）加速 `<`/`&` 查找（**严守 Phase 1 零新增 Rust crate 约束**）；`ensure_epub_indexed` 使用线程池并行纯文本提取（不驻留 HTML）。 | **3×–5× 全书 EPUB 建索引提速**；**2×–3× 插图 EPUB 翻章提速** `[算法预估]` |
| **7** | **混合/向量检索与 `put_embeddings` 决策**<br>`crates/folio-core/src/engine/rag.rs:14-26, 416-458, 620-665, 710-751`<br>`workspace.rs:2621-2656` | `[M5实测基线]` `hybrid_retrieve` `0.45 ms`（无向量）、`search_vectors_two_stage` `0.33 ms`（内存切片，不含 SQLite 读）。`try_embed_query` 每次查空表；256 KiB 标量 `F16_LUT`；`citation_snippet` 全文 `to_lowercase()` 并逐字符回映射。 | **决策门禁（见 §1.2 决策点 1）**：<br>- **Option B（默认推荐）**：删除死 `embeddings` 路径与空表查询（`-420L` 生产），并优化 `citation_snippet` ASCII 快路径/命中窗口扫描（**~1.5×–2×** 尾部提速）。<br>- **Option A**：接入 `JobKind::Embedding` + ARM64 NEON `vcvt_f32_f16`/`vfmaq_f32` + 书级 `bin_blob` 内存缓存（端到端向量检索 **3×–5×**）。 | **~1.5×–2×**（Option B 片段提取）或 **3×–5×**（Option A 端到端向量检索）`[算法预估]` |

---

## 5. UI/UX 全面审计、原生 macOS 设计系统与逐页重塑方案

### 5.1 现状痛点与"AI 感"病灶诊断（结合 6 张实测截图与全量前端代码）

直接审视 `docs/screenshots/{overview,providers,routing,quick-routing,reader-pdf,reader-image}-en.jpg` 及全量 60 个前端生产文件，病灶高度集中：
1. **廉价 Tailwind SaaS 模板感与 AI 视觉陈词滥调**：`src/index.css:81-98` 照搬 Tailwind Slate/Blue（`#ffffff`/`#f6f8fa`/`#e2e8f0`/`#2563eb`），5 处硬编码 `'dark'` 为默认主题而不跟随 macOS 外观；3 处滥用 `<Sparkles>` 装饰图标（`CompanionPanel.tsx:245`、`DictPopover.tsx:108`、`ReflowPane.tsx:89`）。
2. **23 种 Badge 与 10 种状态圆点失控（"Badge Soup"）**：`src/components/ui/badge.tsx:11-94` 定义 9 种色调 / 23 种 `StatusKind` / 10 种 `ProviderDotState`。`providers-en.jpg` 中左侧每个模型商挤着圆点 + 3–4 个胶囊折成两行，右侧标题栏又原样重复一遍；图例仅写了 6/10 种圆点（漏掉 `MinerU` 的红点 `error`）；`routing-en.jpg` 每行用 4 套装饰（顶部假按钮图例 + 左彩条 + 彩底图标 + 彩底框）重复表达"本地/云端"；双语模式每段都盖蓝色 `Translation` 印章；Companion 每条回答都盖原始模型 ID 胶囊。
3. **6 处肉眼可见的重复控件**：
   - `Offline lock` 开关在 `overview-en.jpg` 同屏出现 **2 次**（全局顶栏 `App.tsx:1161` + 设置概览 `ServiceHub.tsx:957`）。
   - `模型下载源` 出现 **2 次**（设置概览 `ServiceHub.tsx:1086` + 每个本地引擎编辑器 `ProviderEditor.tsx:560`）。
   - `模型切换/路由` 存在 **3 套 UI**（设置路由页 + 顶栏 `QuickRoutingPopover` + Companion 子顶栏）。
   - `pdf_render_dpi` 存在 **2 个互斥控件**（Reading 页下拉 `72/144/216` vs Advanced 页自由数字输入框 `72..300`）。
   - 顶栏写 `Services & Models`、正上方标题又写 `Services & Models`、侧边栏却叫 `Settings`；Tab 3 下面又重复标题 `Model Routing`。
   - 开发调试用的 `MinerU` 基准日志粘贴框与 JSON 对比器直接暴露在用户设置页（`SystemToolsSection.tsx:252-312`），原始解析 JSON 弹窗暴露在阅读器 `...` 菜单中。
4. **截图实证的重叠与截断**：
   - `reader-pdf-en.jpg`：`BlockCopyToolbar`（`top-1.5 right-2`）直接压住段落第一行正文；`selectionBar` 跨过 Split 中线遮挡左/右栏。
   - `routing-en.jpg` / `quick-routing-en.jpg`：`138px`/`132px` 列宽把 `"Follow Companion Q&A"` 截断成 `"Follow Compani..."`，旁边却又再打印一遍完整绿标。
   - `reader-image-en.jpg`：单页图片仍显示空白 `TOC`、禁用 `< 1 / 1 >` 与无意义的 `PiP`，且右侧 Reflow 无法高亮联动原图。
5. **双层 `84px` 顶部栏与 macOS 原生能力缺位**：永久 `44px` 全局顶栏叠加 `40px` 阅读工具栏吞噬 `84px` 纵向阅读空间；`src-tauri/src/lib.rs` 缺失原生 macOS 菜单栏（`tauri::menu::Menu`）、窗口关闭后不记忆位置大小（每次强行顶齐拉满屏幕高度）、Tooltip 仅 100ms 疯狂闪烁、阅读器缺乏键盘翻页/缩放快捷键。

---

### 5.2 原生 macOS 设计语言："Atelier Paper"（浅色）/ "Obsidian Ink"（深色）

**设计哲学**：安静的档案级 **macOS 学术阅读工作室**（对标 Apple Books / iA Writer / Readwise Reader）——内容优先、边框退隐、色彩克制（暖纸底、超细半透明分割线、板岩蓝作交互主色、暖琥珀**专用于**五向联动高亮/摘录/引用）。

#### A. 默认主题改为 `'system'`（同步修改 5 处）
`crates/folio-core/src/core/types.rs:184`（`wire_enum!(ThemeMode default { Dark, Light, #[default] System })`）、`crates/folio-core/src/core/presets.rs:102`（`ThemeMode::System`）、`src/lib/theme.ts:24`（`'system'`）、`public/theme-init.js:3`（响应 `prefers-color-scheme`）、`index.html:6-7`（`color-scheme: light dark` + 暖炭黑纸页 favicon `#1C1917`/`#FAF9F6`）。

#### B. 精确 CSS Design Tokens（`src/index.css`，全量通过 WCAG 2.1 AA ≥ 4.5:1 对比度核验）

| Token (`--folio-*`) | Light — **Atelier Paper** (`[data-theme="light"]`) | Dark — **Obsidian Ink** (`:root` / `[data-theme="dark"]`) | 语义用途 |
|---|---|---|---|
| `--folio-canvas` | `#FAF9F6` | `#121214` | 主阅读画布与文档舞台 |
| `--folio-surface` | `#F3F1EC` | `#18191C` | 侧边栏、工具栏、次级面板 |
| `--folio-surface-elevated` | `#FFFFFF` | `#212227` | 浮层、弹窗、卡片、输入框 |
| `--folio-surface-hover` | `rgba(28, 25, 23, 0.045)` | `rgba(255, 255, 255, 0.055)` | 原生 macOS 轻悬停反馈 |
| `--folio-hairline` | `rgba(28, 25, 23, 0.09)` | `rgba(255, 255, 255, 0.09)` | 1px 半透明分割线与控件描边 |
| `--folio-hairline-strong` | `rgba(28, 25, 23, 0.16)` | `rgba(255, 255, 255, 0.16)` | 悬停/聚焦描边 |
| `--folio-ink` | `#1C1917` | `#ECEAE4` | 主正文（暖炭黑 / 暖象牙白） |
| `--folio-ink-secondary` | `#57534E` | `#A8A59E` | 次级标签、双语译文 |
| `--folio-ink-muted` | **`#6B655E`** *(5.47:1 / 5.10:1)* | **`#918E88`** *(5.38:1 / 4.86:1)* | 快捷键、页码、元信息（AA 达标） |
| `--folio-accent` / `-btn` | `#2B5B84` / `#255278` | `#7DAEE0` / `#356BA1` | 激活态、聚焦环、主按钮（满足 WCAG AA ≥ 4.5:1） |
| `--folio-accent-soft` / `-border` | `rgba(43, 91, 132, 0.10)` / `0.32` | `rgba(125, 174, 224, 0.16)` / `0.42` | 选中导航胶囊、激活分段底色 |
| `--folio-amber` / `-text` / `-soft` | `#C88428` / `#8C5610` / `rgba(200,132,40,0.12)` | `#E5A952` / `#F0BE73` / `rgba(229,169,82,0.15)` | **严格专用于**五向联动高亮、摘录竖线、引用徽标 |
| `--folio-ok` / `--folio-warn` / `--folio-danger` | `#2A7B56` / **`#9A5712`** *(5.32:1 / 4.97:1)* / `#B93838` | `#5EC496` / `#E5A952` / `#F28B8B` | 状态就绪 / 需关注（AA 达标） / 错误与危险确认 |

#### C. 排版、圆角、毛玻璃与图标规范
- **UI 字体**：`-apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", sans-serif`；字阶 `11px` 元数据（`tabular-nums`）、`12px` 控件（`h-7`/`h-8`）、`13px` 侧栏导航、`15–17px` 标题（`tracking-[-0.015em]`）。
- **正文 Reflow 字体**：衬线 `"New York", "Iowan Old Style", "Songti SC", "STSong", Georgia, serif`；无衬线 `"SF Pro Text", "PingFang SC"`；等宽 `"SF Mono", Menlo, monospace`；默认行宽 `66–68ch`、行高 `1.75`、画布留白 `px-8 py-8`。
- **圆角与层次**：内联控件 `rounded-[6px]`，平面卡片 `rounded-[10px]` + 1px hairline（零重阴影），浮层/Popover/HUD `rounded-[10px]` + `backdrop-filter: blur(16px) saturate(1.4)`。
- **彻底清零 `<Sparkles>`**：分别替换为 `<MessageSquareQuote>`（伴读）、`<BookOpenText>`（词典释义）、`<ScanText>`（公式 OCR 升级）。

#### D. 4 态克制语义状态系统（`src/components/ui/badge.tsx` 134L → 68L）

| 语义状态 (`SemanticStatus`) | 6px 状态点 | 徽标色调 | 替代旧状态 |
|---|---|---|---|
| `ready` | 实心 `--folio-ok` | 柔和绿底 | `running`, `available`, `configured`, `saved`, `success`, `offline` |
| `active` | 实心 `--folio-accent` | 柔和板岩蓝底 | `enabled`, `update` |
| `attention` | 实心 `--folio-warn`（错误级用 `--folio-danger`） | 柔和琥珀/浅红底 | `warning`, `blocked`, `partial`, `error` |
| `muted` | 空心 `1.5px` `--folio-ink-muted` 环 | 细框中性色 | `disabled`, `stopped`, `missing`, `unconfigured`, `unknown`, `external`, `online`, `follow` |
| `working` *(修饰符)* | 呼吸蓝点 / `LoaderCircle` 旋转 | 柔和板岩蓝底 | `working` |

> **Provider 侧边栏铁律**：每行仅显示 **`[6px 状态点] [引擎名]`**（单行 `≤ 30px` 高，零折行、零胶囊、删 6 项破损图例），悬停圆点出 500ms 原因提示，详细徽标仅在右侧详情页头部展示一次。

---

### 5.3 Tauri 2 原生 macOS 壳层升级（0 新增 Crate，纯复用 `tauri = "2.13.1"`）

1. **统一 `Overlay` 侧边栏与红绿灯避让（`src-tauri/tauri.conf.json`）**：
   - 保持 `"titleBarStyle": "Overlay"`、`"hiddenTitle": true`，微调 `"trafficLightPosition": { "x": 14, "y": 19 }` 使三灯（占 `x = 14..66px`）光学居中于 `38px` 顶部条。
   - **侧栏展开（`180px`）**：侧栏顶部 `38px` 为 `data-tauri-drag-region` 承载三灯与折叠按钮；右侧主区 `38px` 场景工具栏直接贴顶 `y=0`（`pl-0`），**彻底消灭 `84px` 双层顶栏**。
   - **侧栏折叠（严格锁定两种安全宽度，严禁任何窄于 `78px` 的图标条以免撞击红绿灯）**：默认 **`0px` 专注隐藏模式**（主区工具栏动态增加 `pl-[78px]` 安全左距，即 `14 + 52 + 12 = 78px`）；若后续提供图标条模式，宽度必须 **`>= 78px`**（顶部 `38px` 拖拽区完整承载三灯，主区工具栏保持 `pl-0`），永不与红绿灯或分割线碰撞。
2. **原生 macOS 菜单栏（新增 `src-tauri/src/menu.rs`，在 `src-tauri/src/lib.rs` 注册）**：
   - 通过 `tauri::menu::{MenuBuilder, SubmenuBuilder, MenuItemBuilder, PredefinedMenuItem}` 构建，点击统一 emit `"folio-menu-action"` 由 `App.tsx` / `useWorkspaceController` 单点分发；**AppKit 快捷键与前端守卫契约**：① `"folio-menu-action"` 在处理 `toggle-companion`（`⌘L`）等快捷键前必须校验 `isEditableElement(document.activeElement)`，防止焦点在 `<input>`/`<textarea>` 时被菜单加速键抢走；② 当 `isTauriRuntime()` 为真时，前端 JS `keydown` 跳过由原生菜单接管的加速键（浏览器预览与 Vitest 仍保留 JS 监听），彻底避免双触发；③ 视图切换统一收口为 `⌘1`–`⌘4`（删除旧 `⌘\` 漂移快捷键），Menu、CommandPalette 与 `B16` 完全一致：

   | 顶层菜单 | 菜单项与原生快捷键 | 分发事件 / 原生行为 |
   |---|---|---|
   | **Folio** | About Folio、Check for Updates…、—、Settings… (`⌘,`)、—、Services/Hide/Quit (`⌘Q`) | `check-updates`、`open-settings`、系统预定义项 |
   | **File** | Import Document… (`⌘O`)、—、Export Excerpts… (`⌘⇧E`)、—、Close Window (`⌘W`) | `import-document`、`export-excerpts`、原生关闭 |
   | **Edit** | Undo、Redo、—、Cut、Copy、Paste、Select All、—、Find in Document… (`⌘F`) | 原生编辑项（修复 WebView 原生剪贴板/撤销）+ `find-in-doc` |
   | **View** | Original (`⌘1`)、Split (`⌘2`)、Reflow (`⌘3`)、PiP (`⌘4`)、—、Bilingual (`⌘B`)、Companion (`⌘L`)、Toggle Sidebar (`⌘⌥S`)、—、Zoom In (`⌘=`)、Zoom Out (`⌘-`)、Actual Size (`⌘0`)、—、Command Palette (`⌘K`)、Enter Full Screen | `view-*`、`toggle-*`、`zoom-*`、`open-palette`、原生全屏 |
   | **Go** | Library (`⌘⇧L`)、Excerpts (`⌘⇧X`)、—、Previous Page (`⌘[`)、Next Page (`⌘]`)、—、Re-parse Current Page (`⌘⇧R`) | `nav-*`、`prev-page`、`next-page`、`reparse-page` |
   | **Window** | Minimize、Zoom、—、Close | 原生 `PredefinedMenuItem` |

3. **多屏安全窗口记忆（`src-tauri/src/lib.rs`）**：
   - 新增 `WindowFrame { x, y, width, height, maximized }` 写入 `data_dir.join("window-frame.json")`（独立小文件避免拖拽抢 SQLite 锁）。
   - 启动时校验保存矩形与任一当前 `available_monitors()` 工作区交集 `>= 100×100` 物理像素（安全处理拔掉外接显示器场景）；命中则恢复，否则回退至居中舒适默认 `min(1360, 0.88w) × min(900, 0.90h)`（不再强拉 100% 屏幕高度）。
   - 监听 `WindowEvent::Moved`/`Resized` 并做 `400ms` 防抖落盘。

---

### 5.4 七大界面逐页重塑蓝图与微交互细节

1. **App Shell & 统一侧边栏（`src/App.tsx`）**：删除 `44px` 全局顶栏；左侧 `180px` 原生 Source-List 导航（Library / Reader / Excerpts / Settings，`rounded-[6px]` 轻蓝选中态，Settings 有更新时仅亮小蓝点）；侧栏底部仅在**离线锁开启时**显示安静锁态徽标（点击跳转 Settings → General）+ `⌘K` 触发键；将 Tauri 全局文件拖放 `onDragDropEvent` 提升至 `App.tsx`（使用 `tRef` 防切语言闭包过期，附带半透明全窗拖放提示层，修复 `B13`）。
2. **LibraryView（`src/features/library/LibraryView.tsx`）**：`38px` 顶部栏含搜索框、排序（最近/书名）与 `+ Import (⌘O)`；整张书卡可点击打开，删除按钮悬停右上角（`stopPropagation`）；PDF 封面直连 `folio://tile/{id}/0?scale=0.35&dark=0`（`loading="lazy"`），图片直连 `folio://localhost/{id}/source.{ext}`，EPUB 渲染暖纸衬线书脊封面；**零空闲轮询的解析进度同步（修复 `B13`）**：因 `parse_worker.rs:15-20, 277-298` 仅在 `finish_lease()` 发射不含 `job_id` 的 `"parse-job-updated"` 且 `workspace.rs:1414` `enqueue_book_ocr` 不发事件，删除 2s/8s 定时器后，在 `useWorkspaceController` 中改为：① 挂载时调用一次 `ipc.listParseJobs()`；② 在 `importBook` / `reparsePage` / `cancelParseJob` 返回后**立即刷新** `ipc.listParseJobs()`（确保导入瞬间立刻显示 2px 进度条与带有效 `job.id` 的取消按钮）；③ 监听节流（`250ms`）后的 `"parse-job-updated"` 事件再次刷新 `ipc.listParseJobs()`（同时保持 `parse_worker.rs` 零侵入）。
3. **ReaderView — PDF / Image / EPUB 统一体验（`ReaderView.tsx`, `OriginalSourcePane.tsx`, `ReflowPane.tsx`, `EpubSandbox.tsx`, `DictPopover.tsx`）**：
   - **单层 `38px` 场景工具栏（修复 `B4`/`B8`/`B20`）**：左侧 `[折叠侧栏]` `[目录/摘录抽屉(单页图隐藏)]` `[截断书名]` `[统一 i18n 大小写 Tier 标]`；居中 `< [1] / 24 >`（带 IME 守卫 `isImeEnter`，单页图隐藏）；右侧 `SegmentedControl`（PDF 4 态 / 图片 3 态无 PiP / EPUB 隐藏）、`Bilingual`（`< 1040px` 时目标语言收进 `Aa` 菜单，保证 `960px` 最小窗宽零溢出）、纯图标 `Copy` 下拉、`Companion (⌘L)`、`Aa / 选项`（含防抖排版滑块、PDF 深色反色，以及清晰分离的 **"重解析当前页" (`pageOnly: true`)** vs **"重解析全书" (`pageOnly: false`)** + 运行中 **取消按钮**，修复 `B1`；移除面向开发者的原始 JSON 详情弹窗）。
   - **统一 `OriginalSourcePane`（修复 `B5`/`B6`/`B8`/`B22`/`B23`/`B27`）**：同时承接 PDF（`folio://tile/...`）与图片（`folio://localhost/.../source.{ext}`），统一享有 bbox 联动高亮、缩放与区域框选提问！采用离屏 `new Image()` **双缓冲原子换帧**（`key` 不含 `pageIdx`/`scale`/`tileNonce`，并清理重试定时器，零白闪）；支持 macOS 触控板双指捏合缩放（`wheel` + `ctrlKey`）与 `localStorage` 记忆比例；底部居中悬停浮现轻毛玻璃 `[− 140% + Fit] [框选区域]` HUD；**桌面端 Tauri 图片框选直接调用已规划的 Swift/Rust `folio_image_crop_jpeg` IPC**（彻底规避 WKWebView `folio://` 跨源 `<canvas>` / `fetch` CORS 污染风险，保持 `protocol.rs` 零改动；`<canvas>` 裁切仅用于浏览器纯 Web 预览）；`Option/Alt` 监听仅在光标位于原图区且焦点不在输入框时生效；PiP 传 `fitWidth={true}` 消除横向滚动条。
   - **`ReflowPane` 编辑级排版（修复 `B3`/`B10` 及截图重叠）**：`BlockCopyToolbar` 移出首行文字区至块边框上方（`-top-3 right-2`，纯图标，悬停才现）；正文改 `cursor-text`；双语译文改用 `<RichText text={tr.translated_text} />` 渲染 KaTeX，删每段蓝色 `Translation` 徽标，改用 `border-l-2 border-hairline-strong` 安静译文边线；空白页直接提供主按钮 `"解析当前页"` + 实时进度。
   - **局部限定 `selectionBar` 与就近锚定 `DictPopover`（修复 `B10`/`B25`/`B30`）**：`selectionBar` 仅按当前活动阅读栏 `ref` 计算坐标（不跨 Split 中线），仅绑定当前阅读栏滚动关闭；点击摘录弹 `"已保存至摘录"` 轻提示；`DictPopover` 按词项锚点就近定位，打开聚焦关闭按钮、`Esc` 恢复原焦点。
   - **`EpubSandbox` 零刷新样式、初始化握手与安全契约（修复 `B9`）**：`srcDoc` 仅依赖 `[title, chapterHtml, locale]`，构建 `srcDoc` 时**从 `styleRef.current` 快照注入初始 CSS 变量默认值**，并由 iframe 在 `onLoad` / 发送 `{ source: 'folio-epub-sandbox', type: 'ready' }` 握手后由父窗口再次下发当前样式（彻底消除异步解析期初始样式丢失竞态）；字体/字号/行高/主题变更通过 `postMessage({ source: 'folio-epub-host', type: 'style', ... })` 实时更新，**100% 保留滚动位置**；iframe 内 `message` 监听严格校验 `e.source === window.parent` 与有限数值/白名单枚举（`'dark' | 'light'`, `'sans' | 'serif'`），父窗口 `handleMessage` 仅接受显式白名单快捷键（`⌘K`/`⌘F`/`⌘L`/`⌘±0`/`←`/`→`/`Esc`）。
   - **完整阅读键盘导航（修复 `B7`/`B21`）**：非输入态支持 `←`/`→`/`PageUp`/`PageDown` 翻页、`⌘+`/`⌘-`/`⌘0` 缩放、`Esc` 按优先级逐层关闭（搜索 → 框选 → 词典 → 抽屉）；重复按 `⌘F` 立刻聚焦并全选搜索框。
4. **CompanionPanel（`CompanionPanel.tsx`, `MarkdownContent.tsx`, `workspace.rs`）**：单层 `38px` 顶栏（`MessageSquareQuote` + 新对话/历史/关闭，删除冗余第二顶栏与书名徽标）；将**模型选择胶囊**与**持久化的思考模式切换**（`useLocalStorageState`）融合进底部输入框工具条；后端在 **`ask_companion` 最顶部（进入 `hybrid_retrieve`/`rerank` 之前）** 将 `CancellationToken` 注册进 `AppState::companion_cancels`，用新建泛型 RAII `SlotGuard` 自动清理防早退/异常泄露，并在 `db.upsert_conversation`（`workspace.rs:2857`）前**再次校验 `cancel.is_cancelled()`** 彻底消除流末竞态；前端提供真实 **Stop** / **Retry**，切换对话/切书自动中止旧流（修复 `B2`）；`MarkdownContent` 始终用 `splitMarkdownBlocks` 消除流结束闪跳，新增回答复制与代码块复制按钮（修复 `B24`）；删除历史会话需二次确认（修复 `B25`）；后端根据 `settings.locale` 自动切换中/英系统 Prompt（修复 `B17`）。
5. **ExcerptsView（`ExcerptsView.tsx`）**：增加按时间/按书籍分组切换、一键复制 Markdown（`> quote\n\nnote — *Book*, p. X`）、点击现有笔记直接内联编辑并支持 `⌘+Enter` 保存（带 IME 守卫）与 `Esc` 取消（修复 `B20`）。
6. **Settings & SetupDialog（`ServiceHub.tsx`, `ProviderEditor.tsx`, `SystemToolsSection.tsx`, `SetupDialog.tsx`）**：统一命名为 `Settings`，精简为 **4 个清晰标签页**：
   - **General**：外观（`System/Light/Dark`）、语言、场景预设、**唯一**离线锁开关、**唯一**模型下载源与 PyPI 镜像、代理设置、切窗保留状态的资源内存栏（修复 `B15`）。
   - **Models & Providers**：改用 `react-resizable-panels` 分栏、单行状态点列表、切换未保存编辑弹出 `ConfirmDialog` 拦截（修复 `B14`）、删除重复下载源与 `runStandaloneBatch`、移除死 `'postprocess'`（修复 `B19`）。
   - **Routing**：目标列加宽至 `minmax(168px, auto)` 消除 `"Follow Compani..."` 截断，取消 4 重色彩编码。
   - **Reading & Tools**：阅读默认项（防抖滑块修复 `B11`）、**唯一** `pdf_render_dpi` 控件、翻译与护盾、折叠高级运行时调优、更新/词典/MCP/备份，**彻底移除开发基准面板**。
   - `SetupDialog` 复用单一 `useModelBatchDownload` 并消除硬编码 `'、'` 与中文取消字符串匹配（修复 `B29`）。
7. **CommandPalette（`CommandPalette.tsx`）**：移除 `books.slice(0, 8)` 限制搜索全书库（修复 `B18`）；展示原生 macOS 符号 `⌘O`/`⌘,`/`⌘K`/`⌘F`/`⌘L`/`⌘B`/`⌘⌥S`/`⌘1`–`⌘4`；按当前打开文档类型守卫阅读命令（无书时不显示阅读项，单页图/EPUB 隐藏 PiP，修复 `B28`）；保留主题/语言/侧栏/离线锁快捷命令补偿顶栏精简。

---

### 5.5 30 个已验证功能缺陷（`B1`–`B30`）完整修复与测试断言矩阵

| ID | 缺陷位置 | 根因修复方案 | 自动化测试 / 验收断言 |
|---|---|---|---|
| **B1** | `ReaderView.tsx:400`, `App.tsx:1021-1069` | 拆分为"重解析当前页"(`pageOnly: true`)与"重解析全书"(`pageOnly: false`)；加 `reparsingRef` 防重入与 `reparseAbortRef` 取消按钮；单页也发成功 Toast | **Vitest**：主按钮仅调 1 次当前页 `reparse_page`；双击去重；取消中止循环；单页出 Toast |
| **B2** | `App.tsx:914`, `CompanionPanel.tsx:427`, `workspace.rs:2830, 2857` | `ask_companion` 最顶部（RAG 前）注册 `CancellationToken` 到 `AppState::companion_cancels` + RAII `SlotGuard` 自动回收 + `db.upsert_conversation`（`L2857`）前再次校验 `is_cancelled()`；前端 Stop/Retry 与防连发；切书/切对话自动取消 | **Rust 测试**：流中/流末取消后 DB 写入 0 行且 `companion_cancels` 映射自动清空。**Vitest**：Stop 调 `cancel_companion`；Retry 重放上次请求 |
| **B3** | `ReflowPane.tsx:310` | 译文改用 `<RichText text={tr.translated_text} />` 并移除每段 `Translation` 徽标 | **Vitest**：含 `$E=mc^2$` 的双语译文渲染 `.katex`，0 个 `Translation` 胶囊 |
| **B4** | `ReaderView.tsx:441-563` | 38px 单工具栏；隐藏无关图片控件；纯图标 Copy 下拉；`<1040px` 收纳目标语言选择器 | **布局断言**：`960px` 宽且开双语时 `toolbar.scrollWidth <= toolbar.clientWidth` |
| **B5** | `OriginalPdfPane.tsx:160` | 升级为 `OriginalSourcePane`，`key` 不含 `pageIdx`/`scale`/`tileNonce`，离屏 `new Image()` 双缓冲换帧 | **Vitest**：翻页时 `<img>` DOM 实例不变，加载完成前保持旧 `src` |
| **B6** | `OriginalPdfPane.tsx:106-119` | `Alt` 监听忽略输入框焦点及原图区外光标 | **Vitest**：焦点在 Companion `<textarea>` 时按 `Alt` 不显示框选 HUD |
| **B7** | `ReaderView.tsx:296-301` | 绑定 `←`/`→`/`PageUp`/`PageDown`、`⌘+`/`⌘-`/`⌘0`、分级 `Esc`；加悬停缩放/框选 HUD | **Vitest**：`ArrowRight` 翻页；搜索框内按 `ArrowRight` 不翻页；`⌘+` 放大 |
| **B8** | `ReaderView.tsx:426-429` | 图片纳入统一 `OriginalSourcePane`，支持 bbox 联动与缩放；桌面端 Tauri 框选走 Swift/Rust `folio_image_crop_jpeg` IPC（免疫 WKWebView CORS，`protocol.rs` 零改动；`<canvas>` 仅作 Web 预览） | **Vitest**：图片书渲染可点 bbox 覆盖层，框选拖拽在 Tauri 运行时调用 `crop_image_region_jpeg` IPC 输出 JPEG crop |
| **B9** | `EpubSandbox.tsx:36-90, 127-135` | `srcDoc` 移除样式依赖并用 `styleRef.current` 注入初始默认值 + `onLoad`/`ready` 握手重发样式；iframe 校验 `e.source === window.parent` 与白名单数值/枚举；父窗口按白名单接收 `shortcut` | **Vitest**：改字号/主题调 `postMessage` 且 `srcDoc` 不变；收到 `ready` 后补发样式；伪造 `origin`/非白名单快捷键被拒 |
| **B10** | `ReaderView.tsx:319, 672-678` | `selectionBar` 按活动阅读栏 `ref` 定位；仅监听阅读栏滚动关闭而非全局 `window` | **Vitest**：滚动 Companion 不关闭 `ask-on-select-bar`；坐标不越中线 |
| **B11** | `typography-controls.tsx:35` | 滑块本地乐观态 + `250ms` 防抖提交 `saveSettings`（`pointerup`/`blur` 立即刷盘） | **Vitest**：连续 10 次 `change` 仅触发 1 次 `save_settings` |
| **B12** | `tooltip.tsx:60-116`, `select.tsx:57`, `combobox.tsx:149` | 彻底删除 `useHoverTooltip`，统一使用带视口碰撞翻转的 Base UI `<Tooltip>`（`select.tsx` 内联原 `OPTION_POPUP_CLASS`） | **Vitest**：悬停 Select/Combobox 不再挂载冗余手动 Tooltip Portal |
| **B13** | `LibraryView.tsx:52-91, 194-213`, `parse_worker.rs:15-20, 277-298`, `workspace.rs:1414` | 拖放升至 `App.tsx`（`tRef`）；删 2s/8s 空闲轮询，改为挂载 + `importBook`/`reparsePage`/`cancelParseJob` 后立即调用 `listParseJobs()` + 节流（`250ms`）监听 `"parse-job-updated"` 刷新（保住导入瞬间进度条与 `job.id` 取消按钮且不改 `parse_worker.rs`）；整卡可点击打开 | **Vitest**：点卡片主体打开书；导入后立刻显示进度条与可点击取消按钮；空闲推进 20s 定时器 0 轮询调用；阅读页拖放有效 |
| **B14** | `ServiceHub.tsx:300-320, 1167`, `ProviderEditor.tsx:243` | `react-resizable-panels` 替代手写拖拽；`isDirty` 切页/切引擎弹 `ConfirmDialog` | **Vitest**：改 `baseUrl` 后切引擎弹放弃确认，点取消保留草稿 |
| **B15** | `ServiceHub.tsx:494` | `document.hidden` 仅暂停轮询，不再置空 `memoryReport`/`mineruHealth` | **Vitest**：触发 `visibilitychange(hidden=true)` 后内存与 MinerU 状态保持可见 |
| **B16** | `App.tsx:735-748`, `src-tauri/src/menu.rs` | `"folio-menu-action"` 对 `toggle-companion`（`⌘L`）校验 `isEditableElement(document.activeElement)`；`isTauriRuntime()` 下 JS `keydown` 跳过菜单自有加速键；统一视图快捷键为 `⌘1`–`⌘4`（删除 `⌘\` 漂移）；守卫 `!shift && !alt && !isComposing && keyCode !== 229` | **Vitest**：`Shift+Cmd+L` 与输入态 `Cmd+L`（含菜单事件路径）均不触发 Companion；Tauri 运行时不双触发 |
| **B17** | `App.tsx:50`, `MarkdownContent.tsx:126`, `src-tauri/src/commands/workspace.rs:2125, 2771` | 结构化取消码 `FOLIO_CANCELLED` 替代中文匹配（Wave 1–3 双兼容旧字符串）；全量 i18n；`settings.locale` 驱动后端 Prompt；修 `workspace.rs:2125` `"矿工 OCR"` → `"MinerU OCR"` | **Vitest + Rust**：`en` 模式下零硬编码中文泄露，后端生成英文系统 Prompt |
| **B18** | `CommandPalette.tsx:108` | 删除 `books.slice(0, 8)` 截断，全书库送入 `cmdk` | **Vitest**：20 本书可搜并打开第 19 本 |
| **B19** | `CustomCloudGatewayFields.tsx:9`, `crates/folio-core/src/core/types.rs:125, 136`, `commands/mod.rs:512-531`, `presets.rs` | 从 `CapabilityId` / `presets.rs` / UI 移除死能力 `'postprocess'`；**升级零丢配置**：在 `load_app_settings`（`commands/mod.rs:512`）与 `src-tauri/src/lib.rs:155` 读取 SQLite JSON 时先对原始 `serde_json::Value` 预清洗 `service_hub.routes` 与 `custom_cloud_gateways[].capabilities` 中的旧 `"postprocess"` 条目（Wave 1–3 `save_settings` 亦容忍旧前端载荷），绝不触发默认回退重置！ | **Rust 测试**：含 `"capability":"postprocess"` 的真实 v0.2.0 SQLite JSON 完整无损反序列化且保留全部用户配置；**Vitest**：仅渲染 6 个有效能力复选框 |
| **B20** | `ReaderView.tsx:458`, `ExcerptsView.tsx:107-112` | 页码框加 `isImeEnter(e)`；摘录笔记支持 `⌘+Enter` 保存、`Esc` 取消、点击即编辑 | **Vitest**：`isComposing: true` 回车不跳页；`Meta+Enter` 保存笔记、`Esc` 放弃 |
| **B21** | `ReaderView.tsx:298, 567-575` | `searchInputRef` + `⌘F`（`!shift && !alt`）已开时亦强制 `focus()` + `select()` | **Vitest**：连续两次按 `⌘F` 焦点回到搜索框 |
| **B22** | `OriginalPdfPane.tsx:163-168` | `retryTimerRef` 持有瓦片重试定时器并在翻页/缩放/卸载时 `clearTimeout` | **Vitest**：瓦片报错后立刻翻页，定时器到期不污染新页 `tileNonce` |
| **B23** | `App.tsx:1071-1075`, `OriginalPdfPane.tsx:121-138` | `useCallback` 稳定 `handleRegionSelect`（通过 `pageSeqRef` 读页序） | **Vitest**：框选拖拽中触发父组件重渲染不中断 `mouseup` 提交 |
| **B24** | `MarkdownContent.tsx:149-155`, `CompanionPanel.tsx:102-159` | 始终走 `splitMarkdownBlocks` 消闪跳；增回答/代码块复制按钮；持久化 `thinkingMode` | **Vitest**：`streaming: true->false` 块节点不重挂载；`thinkingMode` 跨卸载持久 |
| **B25** | `App.tsx:967-975`, `CompanionPanel.tsx:275` | 保存摘录弹成功 Toast；删除对话历史加二次确认 | **Vitest**：保存摘录触发 `toast.success`；单点删除不直接删库 |
| **B26** | `tooltip.tsx:6`, `HeaderOptionMenu.tsx:71-106` | `TOOLTIP_DELAY_MS = 500`（符合 macOS HIG）；删除缺键盘导航的 `HeaderOptionMenu` | **Vitest**：150ms 不弹出 Tooltip，500ms 后弹出 |
| **B27** | `ReaderView.tsx:184, 637, 647` | `useLocalStorageState` 持久化 PDF `scale`；PiP 启用 `fitWidth` | **Vitest**：重载阅读器恢复缩放比；PiP 无横向溢出 |
| **B28** | `CommandPalette.tsx:33, 43-47` | 按 `activeBookFormat` 守卫阅读命令（无书隐藏阅读项，图片/EPUB 隐藏 PiP） | **Vitest**：`activeBookFormat=null` 无 Split/Bilingual；`'png'` 无 PiP |
| **B29** | `SetupDialog.tsx:172,320`, `useModelBatchDownload.ts:111,117`, `markdown.ts:59`, `ocrEngines.ts` | `Intl.ListFormat` 替代 `'、'`；结构化取消判定替代 `includes('取消')`；移除正则剥离 `"Copy "` 与硬编码中文错误 | **Vitest**：`locale="en"` 渲染全视图与错误态，断言 0 汉字字符 |
| **B30** | `DictPopover.tsx:61-68,108`, `ReaderView.tsx:690-694` | 按锚点就近计算位置；打开聚焦、关闭恢复原焦点；替换 `<Sparkles>` | **Vitest**：打开词典焦点入框且位于锚点附近，`Esc` 归还焦点 |

---

## 6. 全栈前后端代码复用与架构收敛方案

### 6.1 后端 Rust 跨模块复用清单（严格互斥于轨道 A，净减 `-1,112` + 死代码 `-526` = `-1,638` 生产 LOC）

| 模块组 | 精确代码定位与复用收敛策略 | 净生产 LOC |
|---|---|---:|
| **`src-tauri/src/commands/mod.rs`** (`2,427` prod) | ① 3 个雷同 RAII Drop Guard（`L356`/`L370`/`L383`）合并为 1 个泛型 `SlotGuard` (`-25L`，同时供 `B2` `ask_companion` 复用)；② 3 处 5 字段 `FolioEngineConfig <-> MemoryBudget` 同步统一 (`-35L`)；③ 代理校验+回滚+MinerU 重启合并 (`-45L`)；④ 抽取 `LocalRuntimeCoordinator` 统一 `mineru`/`local_vlm` 互斥与端口生命周期 (`-95L`)；⑤ `RETIRED_LEGACY_PROVIDER_IDS` 密钥库扫描改为每会话一次 (`-15L`)；⑥ 在 `load_app_settings`（`L512-531`）增加旧版 `"postprocess"` JSON 原始 `Value` 预清洗器 (`+15L`，严保 v0.2.0 升级零丢配置)；并按域拆分子模块提升可维护性。 | **-200** |
| **`src-tauri/src/commands/workspace.rs`** (`3,625` prod，非 OCR 复用) | ① 合并 `reparse_batch_inner` (`L1722-1846`) 与 `reparse_page_inner` (`L1849-1967`) 公共持久化链路为批量 `commit_parsed_pages` (`-85L`，同步加速批写入)；② 声明式 `db_cmd!` 宏收敛 ~15 个薄 DB 透传命令 (`-65L`，同步更新 `src/challenger.regressions.test.tsx:2713` 正则以识别 `db_cmd!`，确保命令签名守卫 100% 有效)；③ 用共享 `core::fs_util::atomic_write_file` 替换手写临时文件落盘（跨 `workspace.rs` `-25L`、`model_hub.rs` `-18L`、`engine_config.rs` `-12L` + `fs_util.rs` `+15L` = `-40L`）。 | **-190** *(含跨文件 `fs_util`)* |
| **`crates/folio-core/src/providers/llm.rs`** (`1,463` prod) | ① `OpenAiCompatDriver` (`L950-994`) 与 `AnthropicDriver` (`L1156-1198`) 提取共享 `DriverBase` (`-40L`)；② 删除单字段包装 `VisionLlmOcrDriver` (`L1366-1393`) 改为 `VlmOcrDriver::generic_vision` (`-25L`)；③ 将 `OverrideLlmGateway` (`L1395-1464`) 折入 `DriverBase.default_overrides` (`-65L`，消除双重动态分发，同步迁移 `proxy_gateway_translate_integration.rs:27,1703`)。 | **-130** |
| **`model_hub.rs` + `updater.rs` + `core/http.rs`** | ① 6 个重复路径防逃逸函数（`canon_dir`/`canon_sub`/`checked_sub`/`reject_if_symlink`/`safe_regular_in`）合并为 2 个组合函数 (`-65L`)；② `is_mineru_pack`/`is_mineru_manifest_pack` 由 `CATALOG` 元数据派生 (`-15L`)；③ 抽取共享 `core::http::stream_to_file_verified`（进度节流+大小上限+可选 SHA-256），消除 `model_hub.rs:1376-1435` 与 `updater.rs:431-480` 重复流下载 (`-55L`)。 | **-135** |
| **`ocr/cloud_api.rs` + `ocr/mod.rs`** | 已在 `f26e041` 高度精简，不做过度抽象；仅将共享 `arr()`/`aabb()`/`rc()` 上移至 `providers/ocr/mod.rs`。 | **-20** |
| **`mineru.rs` + `mineru_driver.rs` + `setup.rs` + `local_server.rs` + `epub.rs` + `backup.rs`** | ① 3 套二进制/PATH/venv 发现栈（`setup.rs:329-395`、`mineru.rs:163-184`、`local_server.rs:358-427`）提前至 **Wave 2** 统一为 `core::env_paths` (`-80L`，一次改完 `local_server.rs` 避免二次返工，并根治 M5 错选旧 `mineru-venv` 压过 Homebrew `llama-server` 的 Bug！)；② 删除 0 生产调用者的 `MinerUManager::wait_ready` (`mineru.rs:565-580`) 并共享端口回退逻辑 (`-35L`)；③ 统一安全 ZIP 读取校验器（防 zip-slip/符号链接/体积炸弹）至 `core::fs_util` 供 `mineru_driver`/`epub`/`backup` 复用 (`-50L`)。 | **-165** |
| **`core/presets.rs` + `core/ocr_engine.rs` + `core/types.rs` + `core/mod.rs` + `lib.rs`** | `OcrEngineDescriptor.display_name` 直接派生自 `ProviderProfile`，5 个构造器折叠为静态表；导出唯一 `canonical_ocr_provider_id`；移除 `types.rs:125,136` 死 `CapabilityId::Postprocess` (`-2L`) 并将 `types.rs:184` `ThemeMode` 默认改为 `System`；`core/mod.rs` 声明 4 个新子模块 (`+4L`)；`lib.rs` 清理已删/合入符号导出 (`-4L`)。 | **-122** |
| **跨模块文本/HTML 微工具 (`core::{text,html}`)** | 合并 4 处内联数学扫描器（含 `postprocess.rs:1291-1323` `math_seg_end` `-33L`、`rag.rs`、`translate.rs`）、4 处 `is_cjk`/`is_han` 与 3 处 HTML/XML 标签属性扫描器（`ocr/mod.rs`、`epub.rs`、`dict.rs`）。 | **-150** |
| **纯死后端子系统（轨道 C）** | ① 删除 0 生产调用者的 `MemoryGuard` 状态机（**精确行段 `memory_guard.rs:28-71, 88-117, 236, 282-501`, `-294L`**，严密保留活代码 `72-86` `is_large`/`gb`/`MemoryPressureLevel` 及 `calculate_budget_report`，并将 `L591` `self.current_used_mb()` 替换为 `0`）；② 删除面向开发者的 `crates/folio-core/src/engine/bench.rs`（`-210L`）及 `workspace.rs` (`-10L`)、`src-tauri/src/lib.rs` (`-5L`)、`crates/folio-core/src/engine/mod.rs` (`-1L`)、`crates/folio-core/src/lib.rs` (`-6L`) 基准/死状态机导出（合计 **`-232L`**）。 | **-526** |
| **Swift ↔ Rust 单一成像真相源（已计入轨道 A）** | 所有暗黑反色滤镜（`pdf_native.rs:545-667`）、PNG 编码（`670-710`）、CoreGraphics/ImageIO 不安全 FFI（`postprocess.rs:58-408`）与切边/前景墨迹检测全部收敛至 `FolioPdfBridge.swift`（`Accelerate`/`vImage`）唯一实现。 | *(计入轨道 A)* |

---

### 6.2 前端 React / TS 状态与组件复用清单（0 新 npm 依赖，净减 `-3,287` 生产 LOC / `-23.52%`）

1. **状态收敛（零外部状态库，纯 React 19 Context + Hook）**：
   - **`src/store/useSettingsStore.tsx`（+220L）**：收拢 `appSettings`、`providers`、`ocrDescriptors`、`presets`、主题、语言、离线锁、单一串行 `saveSettings` 队列、250ms 防抖排版更新与单一 `checkRouteReadiness`（取代 `App.tsx`/`ServiceHub.tsx`/`SetupDialog.tsx` 3 处重复逻辑）。
   - **`src/hooks/useWorkspaceController.ts`（+440L）**：收拢书库、当前书、页块缓存、事件触发的 `parseJobs`（挂载 + `importBook`/`reparsePage`/`cancelParseJob` 后立即调用 `listParseJobs()` + 250ms 节流监听 `"parse-job-updated"`，零空闲轮询）、翻译、摘录、锚定词典、Companion 流+取消+重试、重解析防重入+取消、全局拖放与带 `isEditableElement` 守卫的原生菜单事件分发，将 `App.tsx` 从 `1,377L` 瘦身至 `285L`！
2. **Rust IPC 单一目录真相源（消除前后端手工镜像）**：
   - 桌面 Tauri 运行时启动并发拉取 `list_providers`/`list_ocr_engine_descriptors`/`list_model_catalog`/`get_presets`/`get_settings`，删除 `defaults.ts` 中 28 个供应商/10 个模型/30 个文件 SHA-256/`computeDynamicMemoryMb` 及 `ocrEngines.ts` 12 引擎静态副本（合计净减 `-366L`）。
   - 浏览器预览与单元测试通过 `src/features/settings/catalog.fixture.ts`（仅 **65L**，3 个代表供应商/2 个模型）+ 共享 `src/test/tauriHarness.ts` 驱动（同步压缩前端测试 `~3,392L` 重复样板代码）。
3. **组件原语最大化复用**：
   - 统一 `OriginalSourcePane.tsx`（+240L，删 `OriginalPdfPane.tsx` -196L）：一份代码同时服务 PDF 与 Image（桌面端图片框选直连 `folio_image_crop_jpeg` IPC）。
   - 统一 `useModelBatchDownload.ts`：取代 `ProviderEditor.tsx::runStandaloneBatch` 与 `SetupDialog.tsx` 第 2、3 套批量下载状态机。
   - 统一 `react-resizable-panels` v4（`Group`/`Panel`/`Separator`）：取代 `ReaderView` 与 `ServiceHub` 两套手写拖拽分栏。
   - 抽取 `SecretField`（+58L，供 `ProviderEditor` 与 `ProxySettingsCard` 共用）、`src/lib/hooks.ts`（+48L：`useLocalStorageState`、`useDebouncedCallback`、`isImeEnter`）、精简 Base UI `combobox.tsx`（406L → 175L）。
4. **直接删除 7 个冗余前端文件（`-890L`）**：`src/lib/copy.ts` (`-241L`，5 个小常量迁入 `ipc.ts`)、`src/features/reader/OriginalPdfPane.tsx` (`-196L`)、`src/components/QuickRoutingPopover.tsx` (`-179L`)、`src/components/HeaderOptionMenu.tsx` (`-114L`，`select.tsx` 内联 `OPTION_POPUP_CLASS`)、`src/components/LanguageSwitcher.tsx` (`-87L`)、`src/components/ThemeSwitcher.tsx` (`-45L`)、`src/components/RouteTargetSelect.tsx` (`-28L`)。

---

### 6.3 完整前后端逐文件 LOC 预算明细表（与 §2.2 精确逐行对账）

#### A. 后端 Rust + Swift 生产文件逐文件明细（42 现有生产文件 = `30,392` 基线 → `26,740` 目标，净 `-3,652`）

| 文件路径（标注 `[NEW]`/`[DELETE]`） | 桶 | 基线 prod | 轨道 A | 轨道 B | 轨道 C | 轨道 D | 轨道 E | **Phase 1 目标** | 净变化 |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `src-tauri/swift-bridge/FolioPdfBridge.swift` | Swift | 573 | +77 | 0 | 0 | 0 | 0 | **650** | +77 |
| `src-tauri/src/pdf_bridge.rs` | Tauri | 750 | -50 | 0 | 0 | 0 | 0 | **700** | -50 |
| `src-tauri/src/commands/ocr_accel.rs` | Tauri | 1,136 | -601 | 0 | 0 | 0 | 0 | **535** | -601 |
| `src-tauri/src/commands/workspace.rs` | Tauri | 3,625 | -375 | -175 | -10 | 0 | +30 | **3,095** | -530 |
| `src-tauri/src/commands/mod.rs` | Tauri | 2,427 | 0 | -200 | 0 | 0 | 0 | **2,227** | -200 |
| `src-tauri/src/lib.rs` | Tauri | 403 | 0 | 0 | -5 | 0 | +45 | **443** | +40 |
| `src-tauri/src/menu.rs` `[NEW]` | Tauri | 0 | 0 | 0 | 0 | 0 | +95 | **95** | +95 |
| *其余 3 个不变 Tauri 文件* (`parse_worker.rs` 402, `protocol.rs` 195, `main.rs` 5) | Tauri | 602 | 0 | 0 | 0 | 0 | 0 | **602** | 0 |
| `crates/folio-core/src/providers/ocr/postprocess.rs` | Core | 1,694 | -1,251 | -33 | 0 | 0 | 0 | **410** | -1,284 |
| `crates/folio-core/src/providers/ocr/vlm.rs` | Core | 826 | +14 | 0 | 0 | 0 | 0 | **840** | +14 |
| `crates/folio-core/src/providers/local_server.rs` | Core | 1,092 | +25 | -36 | 0 | 0 | 0 | **1,081** | -11 |
| `crates/folio-core/src/providers/model_hub.rs` | Core | 1,505 | +15 | -143 | 0 | 0 | 0 | **1,377** | -128 |
| `crates/folio-core/src/providers/mineru.rs` | Core | 619 | +6 | -55 | 0 | 0 | 0 | **570** | -49 |
| `crates/folio-core/src/providers/ocr/mineru_driver.rs` | Core | 748 | -13 | -35 | 0 | 0 | 0 | **700** | -48 |
| `crates/folio-core/src/engine/pdf_native.rs` | Core | 736 | -156 | 0 | 0 | 0 | 0 | **580** | -156 |
| `crates/folio-core/src/providers/llm.rs` | Core | 1,463 | 0 | -130 | 0 | 0 | 0 | **1,333** | -130 |
| `crates/folio-core/src/core/updater.rs` | Core | 481 | 0 | -40 | 0 | 0 | 0 | **441** | -40 |
| `crates/folio-core/src/core/http.rs` | Core | 670 | 0 | +30 | 0 | 0 | 0 | **700** | +30 |
| `crates/folio-core/src/providers/ocr/cloud_api.rs` | Core | 712 | 0 | -20 | 0 | 0 | 0 | **692** | -20 |
| `crates/folio-core/src/providers/ocr/mod.rs` | Core | 345 | 0 | -25 | 0 | 0 | 0 | **320** | -25 |
| `crates/folio-core/src/core/setup.rs` | Core | 585 | 0 | -55 | 0 | 0 | 0 | **530** | -55 |
| `crates/folio-core/src/core/presets.rs` | Core | 413 | 0 | -25 | 0 | 0 | 0 | **388** | -25 |
| `crates/folio-core/src/core/ocr_engine.rs` | Core | 284 | 0 | -95 | 0 | 0 | 0 | **189** | -95 |
| `crates/folio-core/src/core/engine_config.rs` | Core | 267 | 0 | -12 | 0 | 0 | 0 | **255** | -12 |
| `crates/folio-core/src/core/types.rs` | Core | 574 | 0 | -2 | 0 | 0 | 0 | **572** | -2 |
| `crates/folio-core/src/core/mod.rs` | Core | 85 | 0 | +4 | 0 | 0 | 0 | **89** | +4 |
| `crates/folio-core/src/engine/mod.rs` | Core | 10 | 0 | 0 | -1 | 0 | 0 | **9** | -1 |
| `crates/folio-core/src/lib.rs` | Core | 190 | 0 | -4 | -6 | 0 | 0 | **180** | -10 |
| `crates/folio-core/src/engine/backup.rs` | Core | 420 | 0 | -20 | 0 | 0 | 0 | **400** | -20 |
| `crates/folio-core/src/engine/epub.rs` | Core | 645 | 0 | -60 | 0 | 0 | 0 | **585** | -60 |
| `crates/folio-core/src/engine/dict.rs` | Core | 627 | 0 | -20 | 0 | +15 | 0 | **622** | -5 |
| `crates/folio-core/src/engine/rag.rs` | Core | 812 | 0 | -45 | 0 | +15 | 0 | **782** | -30 |
| `crates/folio-core/src/engine/translate.rs` | Core | 892 | 0 | -42 | 0 | +35 | 0 | **885** | -7 |
| `crates/folio-core/src/core/db.rs` | Core | 1,122 | 0 | 0 | 0 | +45 | 0 | **1,167** | +45 |
| `crates/folio-core/src/engine/scheduler.rs` | Core | 781 | 0 | 0 | 0 | +15 | 0 | **796** | +15 |
| `crates/folio-core/src/engine/memory_guard.rs` | Core | 863 | 0 | 0 | -294 | 0 | 0 | **569** | -294 |
| `crates/folio-core/src/engine/bench.rs` `[DELETE]` | Core | 210 | 0 | 0 | -210 | 0 | 0 | **0** | -210 |
| `crates/folio-core/src/core/env_paths.rs` `[NEW]` | Core | 0 | 0 | +31 | 0 | 0 | 0 | **31** | +31 |
| `crates/folio-core/src/core/fs_util.rs` `[NEW]` | Core | 0 | 0 | +45 | 0 | 0 | 0 | **45** | +45 |
| `crates/folio-core/src/core/text.rs` `[NEW]` | Core | 0 | 0 | +30 | 0 | 0 | 0 | **30** | +30 |
| `crates/folio-core/src/core/html.rs` `[NEW]` | Core | 0 | 0 | +20 | 0 | 0 | 0 | **20** | +20 |
| *其余 4 个不变 Core 文件* (`core/secrets.rs` 481, `engine/mcp.rs` 438, `core/protocol_util.rs` 281, `providers/mod.rs` 5) | Core | 1,205 | 0 | 0 | 0 | 0 | 0 | **1,205** | 0 |
| **后端生产小计（Rust Core + Tauri + Swift）** | **42→46 文件** | **30,392** | **-2,309** | **-1,112** | **-526** | **+125** | **+170** | **26,740** | **-3,652 (`-12.02%`)** |

#### B. 前端生产文件逐文件明细（62 现有生产文件 = `14,008` 基线 → `10,721` 目标，净 `-3,287`）

| 变更类别 | 文件路径 | 基线 LOC | 目标 LOC | 净变化 |
|---|---|---:|---:|---:|
| **删除（7 文件：`-890`）** | `src/lib/copy.ts` (`241`), `src/features/reader/OriginalPdfPane.tsx` (`196`), `src/components/QuickRoutingPopover.tsx` (`179`), `src/components/HeaderOptionMenu.tsx` (`114`), `src/components/LanguageSwitcher.tsx` (`87`), `src/components/ThemeSwitcher.tsx` (`45`), `src/components/RouteTargetSelect.tsx` (`28`) | 890 | 0 | **-890** |
| **新建（6 文件：`+1,071`）** | `src/hooks/useWorkspaceController.ts` `[NEW]` (`440`), `src/features/reader/OriginalSourcePane.tsx` `[NEW]` (`240`), `src/store/useSettingsStore.tsx` `[NEW]` (`220`), `src/features/settings/catalog.fixture.ts` `[NEW]` (`65`), `src/components/ui/secret-field.tsx` `[NEW]` (`58`), `src/lib/hooks.ts` `[NEW]` (`48`) | 0 | 1,071 | **+1,071** |
| **精简修改（25 文件：`-3,633`）** | `src/App.tsx` (`1377->285`, `-1092`), `src/features/settings/ServiceHub.tsx` (`1411->820`, `-591`), `src/features/settings/defaults.ts` (`439->170`, `-269`), `src/components/ui/combobox.tsx` (`406->175`, `-231`), `src/features/settings/ProviderEditor.tsx` (`689->465`, `-224`), `src/lib/i18n/zh-CN.ts` (`1030->850`, `-180`), `src/lib/i18n/en.ts` (`999->825`, `-174`), `src/features/reader/ReaderView.tsx` (`732->590`, `-142`), `src/features/setup/SetupDialog.tsx` (`395->275`, `-120`), `src/features/settings/SystemToolsSection.tsx` (`320->200`, `-120`), `src/lib/ocrEngines.ts` (`177->80`, `-97`), `src/lib/i18n/catalog.ts` (`305->225`, `-80`), `src/features/companion/CompanionPanel.tsx` (`434->360`, `-74`), `src/components/ui/badge.tsx` (`134->68`, `-66`), `src/components/ui/tooltip.tsx` (`116->54`, `-62`), `src/components/ProxySettingsCard.tsx` (`179->140`, `-39`), `src/components/ui/select.tsx` (`104->82`, `-22`), `src/lib/ipc.ts` (`364->350`, `-14`), `src/features/settings/CustomCloudGatewayFields.tsx` (`96->84`, `-12`), `src/features/settings/useModelBatchDownload.ts` (`170->162`, `-8`), `src/components/NetworkSourceControls.tsx` (`54->48`, `-6`), `src/features/library/LibraryView.tsx` (`225->220`, `-5`), `src/lib/theme.ts` (`62->60`, `-2`), `src/lib/markdown.ts` (`138->136`, `-2`), `src/lib/downloadPool.ts` (`75->74`, `-1`) | 10,431 | 6,798 | **-3,633** |
| **增强修改（8 文件：`+165`）** | `src/components/ui/typography-controls.tsx` (`39->50`, `+11`), `src/features/reader/DictPopover.tsx` (`116->126`, `+10`), `src/features/settings/CommandPalette.tsx` (`121->134`, `+13`), `src/features/reader/ReflowPane.tsx` (`320->340`, `+20`), `src/index.css` (`309->330`, `+21`), `src/components/MarkdownContent.tsx` (`157->178`, `+21`), `src/features/reader/EpubSandbox.tsx` (`137->168`, `+31`), `src/features/excerpts/ExcerptsView.tsx` (`127->165`, `+38`) | 1,326 | 1,491 | **+165** |
| **行数不变（22 文件：`0`）** | `src/` 20 个不变文件（`1,330`）+ `public/theme-init.js`（`16`，就地改 `'system'`）+ `index.html`（`15`，就地改 `color-scheme`/favicon） | 1,361 | 1,361 | **0** |
| **前端生产小计（含 `theme-init.js`/`index.html`）** | **62 → 61 文件** *(注：纯 `src/` 60→59 文件 `13,977 -> 10,690`, `-23.52%`)* | **14,008** | **10,721** | **-3,287 (`-23.47%`)** |
| **全栈真实生产总计（后端 + 前端）** | **104 → 107 文件（Phase 1 无条件）** | **44,400** | **37,461** | **`-6,939` (`-15.63%`)** |
| **全栈真实生产总计（含条件死代码池 `-550`）** | *`db.rs`/`rag.rs`/`workspace.rs`/`presets.rs` (`-420`), `vlm.rs`/`model_hub.rs` (`-35`), `db.rs`/`scheduler.rs` (`-95`)* | **44,400** | **36,911** | **`-7,489` (`-16.87%`)** |

---

## 7. Oneshot 分阶段执行蓝图、验证门禁与风险回滚

### 7.1 依赖安全的分波次执行蓝图（Oneshot Execution Waves）

| 波次 | 范围与具体任务 | 核心交付物与通过门禁 |
|---|---|---|
| **Wave 0：决策确认与基线锁存** | 1. 确认 §1.2 的 3 个决策点（`put_embeddings`、Phase 2 Opt-In、`mineru_local` `small_backend: auto`）。<br>2. 在 M5 真机跑 `live_single_pdf_4layer_e2e_benchmark` 与 `perf_bench` 存盘基线；在 `crates/folio-core/tests/perf_bench.rs` 新增翻译/后处理/500 页调度器 3 个微基准。<br>3. 从 `ATH-MaaS/OvisOCR3/prompts/` 拉取并锁存 `formula_recognition.txt`/`region_ocr.txt`/`document_layout.txt` 原文及 `mmproj-Q8_0`/`F16` 精确 SHA-256。 | 锁存前后对比 JSON；`cargo test --workspace` 全绿 |
| **Wave 1：零风险死代码清除与后端高危 Bug 修复（含升级零丢配置兼容层）** | 1. 删除 `MemoryGuard` 死状态机（精确行段 `28-71, 88-117, 236, 282-501`, `-294L`，保留 `72-86` 活代码并将 `L591` 改为 `0`）、`MinerUManager::wait_ready`；**成对**删除 `bench.rs` + `workspace.rs`/`lib.rs`/`engine/mod.rs` 基准 IPC 与前端 `SystemToolsSection.tsx` 基准面板/`ipc.ts` 包装（Wave 1–3 零死按钮！）；若确认 Option B 同步清理 `put_embeddings` `-420L` 等条件池 `-550L`。<br>2. 移除 `types.rs:125,136` 死 `CapabilityId::Postprocess`，在 `load_app_settings`（`commands/mod.rs:512-531`）与 `src-tauri/src/lib.rs:155-156` 增加原始 `serde_json::Value` 预清洗（并在 Wave 1–3 期间于 `save_settings` 容忍旧前端 `"postprocess"` 载荷，Wave 4 落地后收口）。<br>3. 实现后端 `B2`（`ask_companion` 最顶部注册 `CancellationToken` + RAII `SlotGuard` + `workspace.rs:2857` 落盘前再检 `is_cancelled()`）与 `B17`（`settings.locale` 驱动中/英 Companion Prompt、修 `workspace.rs:2125` `"矿工 OCR"`；Wave 1–3 双兼容 `"FOLIO_CANCELLED"` 与旧中文取消串）。 | `cargo clippy --workspace --all-targets -- -D warnings` 0 警告；Rust v0.2.0-JSON 升级 / 取消 / 多语言单测通过 |
| **Wave 2：Swift 零拷贝成像 + `core::env_paths` + 全引擎 Vision ANE + M5 `llama-server` 修复 + 模型排版** | 1. **提前抽取 `core::env_paths`**（`setup.rs`/`mineru.rs`/`local_server.rs` 一次性收敛，杜绝 `local_server.rs` 二次修改并根治旧 `mineru-venv` 压过 Homebrew `llama-server`）。<br>2. `src-tauri/build.rs` 链接 `Accelerate`/`Metal`；升级 `FolioPdfBridge.swift`（`CGContext`→`CGImage` + 原地 `vImage_Buffer` 局部自适应去底/暗色/切边、真实 `is_bold`、Vision 文档顺序+`line_rects`+代码丢行防线、5 个 `@_cdecl` 入口）与 `pdf_bridge.rs`（`MAX_HANDLES_PER_DOC=8`、`MacOsPdfBridge::render_tile` 重写为调 `folio_pdf_render_region_png`、补全 `#[cfg(not(target_os = "macos"))]` Linux CI 桩）。<br>3. 删 `pdf_native.rs` 重复暗色/PNG 与 `postprocess.rs` `macos_imageio`/XY-cut，将 `237L` `repair_prose_into` 替换为 ~75L 安全标点规范器；`ocr_accel.rs` 解除 `L946`/`L951` 双误杀、保留 ~45L 闭合正交矢量网格快路径保住 Case `04`、启用 `folio_pdf_extract_texts_json`（`page.selection(for: rect)`）多边形融合与局部并行公式裁切。<br>4. `workspace.rs` 将 Stage 1 Vision ANE 移至引擎分支前（解锁 `mineru_local`），单页 PDF 切片提交；`local_server.rs`/`vlm.rs`/`model_hub.rs`/`mineru.rs` 应用 M5 四重修复与 `small_backend: auto`（16 GB `tier >= Standard` 锁 1 窗口 + `MPS_HIGH=0.45`/`LOW=0.35`）。 | `live_single_pdf_4layer_e2e_benchmark` 实测 `Ocr` ≥ 4.4×（流水线 ≥ 5.5×）、`mineru_local` ≥ 4.5×(热) / ≥ 5.7×(冷)；`MeanSim >= 0.997`、`KeyTerms 70/70`、`EqSim >= 0.985`；`llama-server` 日志确认 `has_tensor = true` 且 0 BF16 警告；Linux CI 编译全绿 |
| **Wave 3：非 OCR 文本处理 5× 提速与后端其余模块复用** | 1. 落地 `translate.rs` 批 DB + 并发/合批、`db.rs` 迁移 v5 外部内容 FTS5（列名 `id`/`tokenized_text`/`text` + 原子 `AFTER INSERT`/`DELETE`/`UPDATE` 触发器 + `integrity-check` 测试）+ `zstd::bulk`、`rag.rs` `thread_local!` `CFStringTokenizer`、`scheduler.rs` `O(P)` 去重、`dict.rs` 2 级懒索引（含跨块 `record_end` + NUL 哨兵 + 非单调回退）、`epub.rs` `ZipArchive` 缓存 + `std` 字节扫描 + 并行建索引。<br>2. 抽取 `core::{fs_util, text, html}`、`core::http::stream_to_file_verified`、`LocalRuntimeCoordinator`、`DriverBase`、`commit_parsed_pages`、`db_cmd!`、`ocr_engine.rs` 派生表。 | `perf_bench` 翻译/持久化/调度/MDX/EPUB 达标；SQLite v4→v5 迁移及 `delete_book`/`replace_page_blocks` `integrity-check` 测试全绿 |
| **Wave 4：Atelier Paper / Obsidian Ink 设计系统 + macOS 原生壳层 + 前端收敛 + `B1`–`B30`** | 1. 落地 `src/index.css`（WCAG AA 全量达标）、`types.rs:184`/`presets.rs:102`/`theme.ts:24`/`theme-init.js:3`/`index.html:6-7` 5 处默认 `'system'`；新增 `src-tauri/src/menu.rs`（与 `B16` 共享 `isEditableElement` 与 `⌘1`–`⌘4` 契约）与 `lib.rs` 多屏安全 `window-frame.json`。<br>2. 抽取 `useSettingsStore`、`useWorkspaceController`（含 `B13` 挂载+变更后+节流事件刷新 `listParseJobs()`）、`OriginalSourcePane`（含 `B8` 桌面端直调 `folio_image_crop_jpeg` IPC）、`SecretField`、`lib/hooks.ts`、`catalog.fixture.ts`；删 7 个冗余前端文件；重塑 7 大界面并应用 `markdown.ts`/`ReflowPane.tsx`/`MarkdownContent.tsx` 性能优化；收口 Wave 1–3 旧 `"postprocess"` 与中文取消串兼容层。<br>3. 一次性修复 `B1`–`B30` 并落地 `src/test/tauriHarness.ts` 与全部 30 项 Vitest 回归断言。 | `npm run typecheck && npm test && npm run build` 全绿；`960px` 零溢出；Light/Dark 7 屏视觉截屏验收 |
| **Wave 5：新压力用例 `11`–`17` 与 M5 全量端到端验收** | 1. 在 `scripts/generate_ocr_cases.py` 新增 Cases `11`–`17`，在 `scripts/eval_ocr.py` 新增 `paragraph_boundary_f1`、`table_structure_teds_lite`、`code_line_recall`、`reading_order_tau`。<br>2. M5 真机跑通全 17 用例、`verify_local_mac.sh --build-app`、内存峰值核验（`< 2,750 MB` 含 `--cache-ram 512` 长书 Ovis / `< 8,704 MB` MinerU）与 LOC 脚本终审。 | 17 用例全部达标；`.app` / `.dmg` 构建通过；内存与 LOC 报表归档 |
| **Phase 2（Opt-In `--features mlx-native`）** | 1. 新增 SwiftPM `FolioMlxBridge.swift`（`mlx-swift-lm >= 3.32.3`, `OvisOCR3-5bit-mlx` 628 MB, 限制 ViT `max_pixels`）与 `build.rs` `default.metallib` 打包。<br>2. 离线导出并验证 Core ML 9 / macOS 27 Core AI `PP-DocLayoutV4`（补丁 `MaxPool ceil_mode`、FP32 `topk`、gather `grid_sampler_2d`），串行加载模型防 `aned` 锁争用。 | 多页 `Auto` `~0.95–1.20 s`（4.2×–5.2×）、`Ocr` `~1.75–2.10 s`（5.8×–7.0×，流水线 `7.0×–8.5×`）、Case `06` `~280 ms`、纯 VLM 批量 `~4.2–5.5 s`（2.1×–2.8×），峰值 RSS `< 2.2 GB` |

#### 测试与静态守卫同步迁移清单（Waves 1–4，确保每波次 `cargo clippy --all-targets` / `cargo test` / `npm test` 零失败）

| 波次 | 必须同步更新 / 守护的测试文件与精确位置 | 同步迁移动作 |
|---|---|---|
| **Wave 1** | `crates/folio-core/tests/ocr_cases_integration.rs:5, 385`<br>`crates/folio-core/src/core/presets.rs` & `src-tauri/src/commands/mod.rs` | 随 `bench.rs` 删除同步移除 `parse_mineru_profile_stages` 集成测试导入与用例（`L5, 385`）；新增 v0.2.0 含 `"capability":"postprocess"` SQLite JSON 无损升级回归测试。 |
| **Wave 2** | `crates/folio-core/tests/perf_bench.rs:17, 279, 283`<br>`src-tauri/src/pdf_bridge.rs:946-956`<br>`crates/folio-core/src/providers/ocr/postprocess.rs:2216`<br>`crates/folio-core/tests/challenger_regressions.rs:997-1041`<br>`crates/folio-core/src/core/engine_config.rs:277, 299` | 移除 `perf_bench.rs`/`pdf_bridge.rs`/`postprocess.rs` 中对已删 `dark_filter_preserve_images`/`encode_png_rgba` 的测试引用（改为测 Swift `render_region_png`）；**`challenger_regressions.rs:997-1041` 由保留的 ~75L 安全标点规范器保持 100% 全绿无需放宽**；更新 `engine_config.rs:277, 299` 断言 `MinerUSmallBackend::Onnx -> Auto`。 |
| **Wave 3** | `crates/folio-core/tests/proxy_gateway_translate_integration.rs:27, 1703`<br>`crates/folio-core/src/core/db.rs:1295-1299`<br>`src/challenger.regressions.test.tsx:2713` | 将 `OverrideLlmGateway` 测试构造迁移至 `DriverBase.default_overrides`；更新 `db.rs:1295-1299` `block_id -> id` 并增补 `delete_book` + `replace_page_blocks` + FTS5 `'integrity-check'` 回归测试；更新 `challenger.regressions.test.tsx:2713` Rust 命令正则以识别 `db_cmd!(fn_name, ...)`（或保留 3 行显式 `#[tauri::command] pub async fn` 包装以避免宏混淆）。 |
| **Wave 4** | `crates/folio-core/src/core/presets.rs:421`<br>`src/challenger.regressions.test.tsx:2821`<br>`src/App.test.tsx`, `src/features/settings/ServiceHub.test.tsx`, `src/features/setup/SetupDialog.test.tsx`, `src/features/reader/ReaderFlow.test.tsx`, `src/lib/i18n/i18n.test.tsx` | 更新 `presets.rs:421` 断言 `ThemeMode::Dark -> System`；移除 `challenger.regressions.test.tsx:2821` 对已删 `src/lib/copy.ts` 的 `fs.readFileSync`；迁移 5 个 Vitest 套件中对已删文件/导出（`copy.ts`、`OriginalPdfPane`、`QuickRoutingPopover`、`LanguageSwitcher`、`pickDefaultModelForCapability`、`isOvisOcrModelId`）的导入至新组件与 `src/test/tauriHarness.ts`。 |

---

### 7.2 可执行验证门禁命令清单

```bash
# 1. 离线构建、静态检查与单测门禁（CI / 本机通用）
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm run typecheck
npm test
npm run build

# 2. Apple M5 真机非 OCR 文本处理微基准（含新增 translate/postprocess/scheduler 用例）
cargo test --release -p folio-core --test perf_bench -- --ignored --nocapture --test-threads=1

# 3. 生成新增 7 个压力用例（11..17）并跑 Apple M5 真机 4-Layer + 17 用例结构精度与峰值内存验收
~/mineru-venv/bin/python scripts/generate_ocr_cases.py --cases 11..17
FOLIO_BENCH_OUT=/tmp/folio_4layer_after.json /usr/bin/time -l \
  cargo test --release -p folio-mac --lib live_single_pdf_4layer_e2e_benchmark -- --ignored --nocapture
~/mineru-venv/bin/python scripts/eval_ocr.py --engine ovis_ocr3 --modes markdown --score-4layer /tmp/folio_4layer_after.json

# 4. M5 硬件内核核验 & 完整 macOS .app 打包验收
#    确认 llama-server 日志出现 has_tensor = true、-ctk f16 -ctv f16、非 BF16 mmproj、0 BF16 警告
#    确认 /usr/bin/time -l maximum resident set size < 2,750 MB (ovis_ocr3 含 --cache-ram 512) / < 8,704 MB (mineru_local)
./scripts/verify_local_mac.sh --build-app

# 5. 权威 LOC 终审（运行 §2.1 同一 Python 统计脚本，核验生产 LOC <= 37,461 / 36,911）
```

---

### 7.3 风险、权衡与回滚矩阵

| 风险项 | 触发条件 / 潜在表现 | 预防与自动降级机制 | 回滚路径 |
|---|---|---|---|
| **WKWebView 图片框选 CORS / `<canvas>` 污染** | `OriginalSourcePane` 直接绘制或 `fetch` 无 `Access-Control-Allow-Origin` 的 `folio://localhost/{id}/source.{ext}` 时触发 `SecurityError` / CORS 拦截 | **桌面端 Tauri 一律直调 §3.3 已建的 Swift/Rust `folio_image_crop_jpeg` IPC**（零跨源、零 `<canvas>` 污染、保持 `protocol.rs` 零改动）；离屏 `<canvas>` 仅用于浏览器纯 Web 预览 | 若需纯前端处理再为 `protocol.rs` 补充受限 `tauri://localhost` CORS 头 |
| **macOS 26.2–26.4 Metal 4 Shader 编译失败** | 特定 M5 系统小版本上 `llama-server` 启动报 Metal tensor shader 错误 | `local_server.rs` 探测首启失败日志后自动注入 `GGML_METAL_TENSOR_DISABLE=1` 重启并记录诊断标记 | 自动回退 Metal 3 simdgroup GEMM，不阻断用户 |
| **SQLite v4 → v5 外部内容 FTS5 迁移与删改异常** | 列名不匹配导致 `VALUES('rebuild')` 报 `no such column: T.block_id`，或沿用 `DELETE FROM blocks_fts` 触发非法删除损坏索引 | 迁移单事务内先备份 `.db.v4.bak`，按 `blocks` 真实列名建表（`id, book_id, page_idx, tokenized_text`/`text`，保留 0-based 列 `3` 供 `rag.rs:662`），建立原子 `AFTER INSERT`/`AFTER DELETE`/`AFTER UPDATE` 触发器（删除走 FTS5 `'delete'` 命令并覆盖 `ON DELETE CASCADE`），并执行 `VALUES('rebuild')` + `VALUES('integrity-check')` 校验 | 恢复 `.db.v4.bak` 并保留 v4 表结构 |
| **Linux CI 编译兼容（`#[cfg(not(target_os = "macos"))]`）** | 新增 macOS 桥接函数或改动 `render_tile` 时导致非 macOS 目标编译失败 | `MacOsPdfBridge::render_tile` 保留并重写为调 `folio_pdf_render_region_png`；在 `pdf_bridge.rs` 为 `hardware_profile`、`vision_and_ink_image_bytes`、`crop_image_region_jpeg` 及原有桥接函数提供完整 `#[cfg(not(target_os = "macos"))]` 桩（`sample_process_tree_rss_mb` 返回 `0`、`FallbackPdfBackend` 保持完整） | CI `cargo test --workspace` 在 Linux 即时拦截 |
| **MDX 词典懒加载块边界与 `record_end` 越界** | 块末尾词条无块内后继偏移触发 16 MiB 上限报错，或非单调 `record_offset` / 忽略标点排序导致二分越界 | 2 级块索引二分后强查 `±1` 邻块；`record_end` 取块内下一严格更大偏移（块末条目则前瞻块 `k+1` 首键偏移），**并**在 `read_record_text` 中以 MDict 原生 NUL 终止符（`0x00`/`0x00 0x00`）兜底截断；检测到非单调头或块内非单调 `record_offset` 自动回退全量键块加载 | 通过特性开关切回全量索引加载 |
| **v0.2.0 升级存量 `settings` 含 `"postprocess"`** | 直接删除 `CapabilityId::Postprocess` 导致 `serde_json::from_str::<AppSettings>` 失败并触发 `commands/mod.rs:522` 重置全部用户配置 | `load_app_settings`（`commands/mod.rs:512`）与 `lib.rs:155` 读取 SQLite JSON 时先对原始 `serde_json::Value` 预清洗 `service_hub.routes` 与 `custom_cloud_gateways[].capabilities` 中的 `"postprocess"`，附带 v0.2.0 真实 JSON 升级回归测试 | 保留 `#[doc(hidden)]` 线协议兼容变体并在 `normalize_settings` 中剥离 |
| **`OvisOCR3-5bit-mlx` 中国大陆网络可达性** | `alexLam03/OvisOCR3-5bit-mlx` 目前托管于 Hugging Face，无官方 ModelScope 镜像 | Phase 1 GGUF 全程支持 HF / HF-Mirror / ModelScope 三源无忧；Phase 2 MLX 默认走 HF-Mirror 并在国内源缺失时优雅回退 Phase 1 GGUF | Phase 1 零依赖方案始终作为默认保底 |
| **`KaTeX trust: false` 跳过 `DOMPurify` 安全边界** | 未来升级 `katex` 配置误打开 `trust: true` | 在 `src/lib/markdown.ts` 对 `trust: false` 加 `as const` 断言与单元测试锁定；所有 OCR/EPUB/MDX HTML 表格继续 100% 强制 `DOMPurify.sanitize` | 1 行恢复 `sanitizeHtml` 包装 |
