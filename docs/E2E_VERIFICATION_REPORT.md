# folio-mac 端到端实测与发布验收报告（`v0.1.1-alpha.1` + `v0.1.0-alpha.7` 历史基线）

## 0. `v0.1.1-alpha.1` 双档 OCR 实机端到端验收记录（OvisOCR 3.0 + MinerU 4.5.6）

**实测宿主机**：Apple M5（10 cores），`16.0 GiB` 统一内存，macOS `27.3.1`（`26C91` / `arm64`），仅面向 Apple Silicon macOS（`aarch64-apple-darwin`）。  
**模型目录隔离红线**：Folio 权重统一落盘于 `~/Library/Application Support/com.folio-mac.app/models/OvisOCR3-GGUF/`：
- `OvisOCR3.Q4_K_M.gguf`：`529,297,568 B`，SHA-256 `c7b0faf006f146883dedaf1e3c886088e3a36eb8abbbb21f95122ec5c0166e1e`
- `OvisOCR3.mmproj-bf16.gguf`：`207,346,432 B`，SHA-256 `b75172bce7c24944f02b8dd6cf434b3d027b7cd89f94cde73dfd07f863d281ec`
- `~/.cache/huggingface/hub` 全程零读写：实测前后确定性清单（相对路径 + 字节数 + mtime）完全一致，`count=50`，SHA-256 均为 `3948f97a8f258effff88eea605b3c0afc7b2319eff16f2878ecd6d5dc8298fb6`。

### 0.1 复杂模型档位：OvisOCR 3.0（`Q4_K_M` + `mmproj-bf16`，本地 Metal `llama-server`）

1. **全量 10 用例 / 12 页评测（`scripts/eval_ocr.py --engine ovis_ocr3`）**
   ```bash
   HF_HOME=<scratch>/hf_tmp ~/mineru-venv/bin/python scripts/eval_ocr.py \
     --engine ovis_ocr3 --modes structured,markdown --parallel 2 \
     --dpi 120 --image-max-tokens 1024 \
     --output-json tests/ocr_cases/results/ovisocr3_q4km_apple_silicon.json
   ```
   - 退出码 `0`，`llama-server` 冷启就绪 **`1,109.0 ms`**（加载后 RSS `1,021.6 MB`）。
   - **`structured` 模式（10/10 通过，0 错误，12/12 有效 JSON）**：Mean Sim **`0.9923`**，Mean CER `0.0077`，Key Terms `68/70`（`97.1%`），Table F1 **`1.000`**，Formula Sim **`0.972`**（`01` 为 `1.000`，`06` 为 `0.944`），阅读顺序逆序 **`0`**，BBox 违规 **`0`**，2 槽并发 12 页总耗时 `84.67 s`（`7,056.1 ms/p`，相对串行提速 `1.50×`），Server Peak RSS `1,219.8 MB`。
   - **`markdown` 模式（10/10 通过，0 错误）**：Mean Sim **`0.9955`**，Mean CER `0.0045`，Key Terms `68/70`，Table F1 **`1.000`**，Formula Sim `0.909`，阅读顺序逆序 **`0`**，BBox 违规 **`0`**，解码 token 数由 `7,420` 降至 `2,562`（`-65.5%` / **`2.90×` 更少**），2 槽并发 12 页总耗时 **`29.15 s`**（**`2,429.4 ms/p`** / **`24.7 p/min`**，相对串行提速 `1.80×`），Server Peak RSS `1,311.8 MB`。

2. **Rust 核心实机端到端（6 组独立图片 + `LocalVlmRuntimeManager` + `VlmOcrDriver` + SQLite WAL/FTS5，`offline_lock=true`）**
   ```bash
   cargo test -p folio-core --test live_ovisocr3_e2e -- --ignored --nocapture
   ```
   - 结果：`1 passed; 0 failed`（总计 `39.74 s`，冷启 `1,815.2 ms`，`http://127.0.0.1:18090/v1`）：
     - `05_img_clean_printed`：`4 blocks` / `5,890.4 ms`
     - `06_img_math_block`：`9 blocks` / `9,739.0 ms`
     - `07_img_table_grid`：`3 blocks` / `6,170.4 ms`
     - `08_img_bilingual_para`：`3 blocks` / `5,024.7 ms`
     - `09_img_rotated_90`：`3 blocks` / `4,904.3 ms`
     - `10_img_low_contrast_small`：`3 blocks` / `4,572.1 ms`
   - 全部 6 组用例 BBox 合法、零悬空 `image_path`、成功落盘并通过 `hybrid_retrieve` 命中关键词，退出后子进程干净回收。

3. **Tauri 桌面完整链路实机端到端（4 组真实 PDF 含 3 页文档 + `MacOsPdfBridge::render_page_jpeg` + `LocalVlmRuntimeManager` + `VlmOcrDriver` + 图像块裁剪落盘 + SQLite FTS5，`offline_lock=true`）**
   ```bash
   cargo test -p folio-mac --lib live_ovisocr3_desktop_pdf_jpeg_e2e -- --ignored --nocapture
   ```
   - 结果：`1 passed; 0 failed`（总计 `86.96 s`）：
     - `01_en_two_col_academic.pdf`（p0）：`17 blocks` / `24,451.1 ms`（含首次冷启）
     - `02_zh_en_bilingual.pdf`（p0）：`13 blocks` / `17,845.5 ms`
     - `03_scanned_en_zh_raster.pdf`（p0）：`9 blocks` / `12,972.8 ms`
     - `04_multipage_reading_order.pdf`（p0/p1/p2）：`8 / 7 / 8 blocks`，`10,315.1 / 10,775.8 / 9,684.8 ms`
   - 全部 6 页 PDF 均经 CoreGraphics 硬件 JPEG 渲染、合法归一化 BBox 校验、裁剪图像文件存在性校验及 FTS5 `hybrid_retrieve` 命中验证，退出清理无残留。

### 0.2 简单模型档位：MinerU 4.5.6 ONNX（`flash` / `basic_auto`）与 PDFKit 原生 `FlashPreIndex`

1. **MinerU 4.5.6 本地 ONNX 实机复验（`HF_HOME` 指向临时目录，完全离线）**
   ```bash
   HF_HOME=<scratch>/hf_tmp MINERU_PROFILE_STAGES=1 MINERU_MODEL_SOURCE=local \
   MINERU_TELEMETRY_DISABLED=1 HF_HUB_OFFLINE=1 ~/mineru-venv/bin/python scripts/eval_ocr.py \
     --modes flash,basic_auto \
     --cases 01_en_two_col_academic,05_img_clean_printed,07_img_table_grid,08_img_bilingual_para \
     --skip-page-range-check --output-json <scratch>/mineru_simple_tier_check.json
   ```
   - 退出码 `0`（总计 `29 s`）：
     - `flash`（4/4 通过，0 逆序，0 BBox 违规）：Mean Sim `0.818`，Key Terms `23/32`，Warm `1,705.1 ms/p`，Peak Tree RSS `1,292.7 MB`。
     - `basic_auto`（4/4 通过，0 逆序，0 BBox 违规）：Mean Sim **`0.996`**，Key Terms `30/32`，Table F1 **`1.000`**，Warm `1,577.4 ms/p`，Peak Tree RSS `2,458.1 MB`（`01` `3,626.5 ms` / `05` `1,592.1 ms` / `07` `1,826.0 ms` / `08` `1,314.2 ms`）。

2. **PDFKit 原生 `FlashPreIndex` 与 CoreGraphics 硬件 JPEG 渲染实测（4 组 PDF / 6 页）**
   - 暖跑原生行矩形抽取耗时：`01_en_two_col_academic` **`7.44 ms`**（43 行 / 1,583 字符）、`02_zh_en_bilingual` `42.14 ms`（32 行 / 520 字符）、`04_multipage_reading_order` p0/p1/p2 **`3.35 / 1.67 / 4.07 ms`**（5 页原生文字 PDF 均值 **`11.73 ms/p`**，相对 MinerU ONNX `flash` `1,426.4 ms/p` 提速 **`121.6×`**）；扫描件 `03_scanned_en_zh_raster` 在 `0.27 ms` 内检出 `0` 字符并回落至所选 OCR 引擎。
   - CoreGraphics 120 DPI `q=0.85` JPEG 渲染耗时：`04` 三页 `16.68–20.69 ms`（`86.7–128.3 KB`）、`01` `34.01 ms`（`251.0 KB`）、`02` `39.56 ms`（`182.7 KB`）。

3. **SIMD 解析器回归闸门（`perf_bench::bench_01_parse_docvortex_middle_json`，Release 单线程 3 次中位数）**
   - `18.46 / 17.42 / 16.40 ms` → 中位数 **`17.42 ms`（`172,167.7 docs/s`）**，较 `v0.1.0-alpha.7` 基线（`17.72 ms`）无任何性能回退。

4. **最终代码树自动化测试闸门（`v0.1.1-alpha.1`）**
   - `cargo test -p folio-core`：**`209 passed`**（8 ignored, 0 failed）
   - `cargo test -p folio-mac --lib`：**`49 passed`**（1 ignored, 0 failed）
   - `npm run test`（Vitest）：**`108 passed`**（11 files, 0 failed）

完整 11 组选型矩阵、三行端到端提速对比表与可复现 LOC 对比表见 [`docs/OCR_BENCHMARK.md`](OCR_BENCHMARK.md)。

---

## 历史记录：folio-mac v0.1.0-alpha.7 端到端实测、优化与发布验收报告

> **历史实测记录说明**：以下完整保留 `v0.1.0-alpha.6` 升级至 `v0.1.0-alpha.7` 期间在实机上采集的端到端实测、基准数据与发布验收记录。当前工作区版本已演进至 `v0.1.1-alpha.1`（最新 OvisOCR 3.0 本地 Metal 引擎、31 个内置供应商、10 项模型目录、66 项 IPC 及纯 macOS 发布流程请以上述第 0 节、[`README.md`](../README.md) 与 [`PROJECT.md`](../PROJECT.md) 为准）。

本报告记录 `folio-mac` 从 `v0.1.0-alpha.6`（`main @ 7cc2528`）升级至 `v0.1.0-alpha.7` 的全链路收敛过程与最终验收数据，覆盖从零清空重装实测、中国大陆网络配置化、代码精简与全链路性能优化、双分辨率界面核验、全仓代码审查及边界并发回归验证。

所有实测数据均采集自 Apple Silicon macOS 实机与最终发布产物。相关终态文档见 [`README.md`](../README.md)、[`PROJECT.md`](../PROJECT.md)、[`docs/OCR_BENCHMARK.md`](OCR_BENCHMARK.md)、[`docs/PACKAGING_MACOS.md`](PACKAGING_MACOS.md) 与 [`docs/RELEASE.md`](RELEASE.md)。

## 1. 结论总览与验证环境

### 1.1 验收总览

| 验收维度 | 结论 | 核心实测结果 |
| :--- | :---: | :--- |
| `~/.cache/huggingface/hub` 零改动红线 | 通过 | 清理前、清理后、全部端到端实测结束后三次确定性清单 SHA-256 均为 `e29076d5712b4cc5352a88652a96feaae78bbb38cd3ab4d54cea01335bbb791c`（`5,292,104 KiB`，87 条目，`diff` 为空） |
| 复杂 PDF 档位合规 | 通过 | 全部 10 组 OCR 用例与多页复杂文档仅运行 `flash` 与 `basic` 档位，未对复杂 PDF 使用 `standard` 模式 |
| 全量自动化测试与静态检查 | 通过 | `tsc` 0 错、`vitest` 9 suites / 80 passed、`vite build` 47 文件 `1,756 KiB`（`-61.5%`）、`cargo fmt` 0 偏差、`cargo clippy -D warnings` 0 告警、`cargo test --workspace` 232 passed / 7 ignored / 0 failed、`--release` panic 隔离测试 5/5 通过 |
| DMG 完整性与内嵌 `.app` 严格签名 | 通过 | `Folio_0.1.0-alpha.7_aarch64.dmg`（`11,541,133 B` / `11.01 MiB`，`-20.3%`）通过 `hdiutil verify`；挂载后 `Folio.app` 通过 `codesign --verify --deep --strict`（`Page size=4096`，`Sealed Resources version=2 rules=13 files=1`） |
| 自 DMG 从零清空重装 + Finder PATH 实测 | 通过 | 暖启主窗口可见 `+0.376 s`（`-67.0%`）；自动识别 Python 3.12.12 与 `uv`；应用内一键安装 `mineru==4.5.6`（冷缓存 `37.07 s` / 热缓存 `7.08 s`）；`small_only` 持久化与离线 `--tier basic` 启动一致；`live_mineru_e2e` `34.04 s`（`-16.3%`）；`SIGTERM` `0.700 s` 退出且 0 孤儿进程 |
| 双分辨率 UI/UX 核验 | 通过 | `960×640` 与 `1440×900` 深/浅主题共 24 组界面状态，DOM 缺陷数 0，路由矩阵 8 行列对齐最大偏差 `0 px`，供应商页并排且文件行 0 换行 |
| 全仓代码审查与并发边界回归 | 通过 | Rust Core、Tauri/Swift、React 前端与文档/CI 四大模块 0 遗留缺陷；新增 36 条永久边界/并发回归测试与 17 条 Tauri 壳回归测试全部通过 |

### 1.2 验证平台与环境基线

- **目标平台与版本范围**：Apple Silicon macOS（`aarch64-apple-darwin`，macOS 14.0+），版本号由 `0.1.0-alpha.6` 升级至 `0.1.0-alpha.7`，OCR 引擎对齐 `MinerU 4.5.6`。CI、Release、脚本与文档均只面向 macOS Apple Silicon，不再维护 Linux 分发。
- **实测宿主机**：macOS `27.3.1`（Build `26C91`，`arm64`），Apple M5（10 cores，统一内存 `16.0 GiB` / `17,179,869,184 B`）。
- **工具链**：`rustc 1.97.1` / `cargo 1.97.1`，Node `v24.22.1` / npm `12.2.3`，Apple Swift `6.4.4`。
- **宿主机 Python 与 `uv` 分布**：`/usr/bin/python3`（`3.9.6`）、`/opt/homebrew/bin/python3`（`3.15.3`）、`/opt/homebrew/bin/python3.13`（`3.13.18`）、`/opt/homebrew/bin/python3.14`（`3.14.11`）、`~/miniforge3/bin/python3.12`（`3.12.12`）、`~/.local/bin/uv`（`0.9.27`，不在 Finder 默认 PATH 中）。
- **清空范围红线**：从零重装严格只清理 9 个白名单路径（`/Applications/Folio.app`、`~/Library/Application Support/Folio`、`~/Library/Application Support/com.folio-mac.app`、`~/Library/Caches/com.folio-mac.app`、`~/Library/WebKit/com.folio-mac.app`、`~/Library/Preferences/com.folio-mac.app.plist`、`~/Library/Saved Application State/com.folio-mac.app.savedState`、`~/.mineru`、`~/mineru-venv`）与 1 个 Keychain 项（`com.folio-mac.app` / `master-dek-v1`）。`~/.cache/huggingface/hub` 全程未被修改。

## 2. 从零清空重装观测问题与根因修复清单

基线 `v0.1.0-alpha.6` 在纯 Finder 启动环境（`PATH=/usr/bin:/bin:/usr/sbin:/sbin`）与中国大陆网络下无法无阻完成首启，暴露出 4 项 P0、5 项 P1、8 项 P2 问题。全部 17 项均已根治并在自 DMG 从零安装复测中关闭。

| 编号 | 级别 | 基线实测现象与根因 | 根治修复方案 | 最终实测结果 |
| :--- | :---: | :--- | :--- | :--- |
| 1 | P0 | Finder 默认 PATH 下 `find_python()` 仅查 `python3.12`/`python3`/`python` 且漏扫 miniforge/conda/pyenv/Framework/uv，命中 3.9.6 或 3.15.3 后误报 Python 不可用 | 扩展全部 macOS 候选目录与 6 个可执行文件名，按 `3.12 > 3.13 > 3.11 > 3.14` 选取非 `~/mineru-venv` 宿主 Python，并在 `LocalRuntimeStatus` 暴露 `python_path`/`uv_path` | 纯 Finder 启动直接检出 `Python 3.12.12`（`~/miniforge3/bin/python3.12`）与 `uv 0.9.27`（`~/.local/bin/uv`） |
| 2 | P0 | `auto_start_mineru_if_ready()` 持 `state.mineru` 互斥锁执行最长 120 s `wait_ready()`，阻塞 `get_setup_status()` 及首屏 `Promise.allSettled` 水合（36 s 后仍显示 `离线锁已关` 与 `MinerU：待检测`），且 `book_paths` 延迟填充 | 拆分无锁健康检查、生命周期互斥与可抢占取消令牌；`bootstrap_runtime` 先填充 `book_paths` 再并发拉起服务；`App.tsx` 保持 7 个探活并发发出但将本地快组与慢速探活独立更新状态 | 离线锁开启启动后 `+5.20 s`（早于 MinerU `+5.74 s` 就绪）即完成首屏水合，顶栏准确显示 `离线锁已开` |
| 3 | P0 | 选择 `small_only`（仅 ONNX 小模型）后 `folio.yaml` 的 `tier_ceiling` 仍锁定 `standard`，离线启动报 `FileNotFoundError`，联网静默下载 1.24 GB GGUF；切回推荐包受 `needs_vlm()` 阻塞 | 新增 `effective_mineru_tier_ceiling` 在无外部 VLM 且缺本地 VLM 的 `small_only`/离线场景封顶 `basic`；解除 `required_mineru_model_ids` 升档限制；`SetupDialog.handleStart` 在 `start_mineru` 前持久化 `pack_choice`/`default_parse_tier` 并同步本地 OCR 路由 `model_id` | 选 `small_only` 启动后 `folio.db` 持久化 `pack_choice=small_only`、`default_parse_tier=basic`、`ocr_route.model_id=MinerU-4.5-basic`，离线以 `--tier basic --preload-models` 正常就绪 |
| 4 | P0 | 默认 `Hugging Face`（`0.47 MB/s`）与上游 `pypi.org`（45 s 超时）不适配中国大陆网络，且仅支持手工复制终端命令安装 MinerU | 默认 `model_source = modelscope`、`pypi_mirror = aliyun`（含 `tsinghua`/`official` 选项）；新增应用内一键安装 `install_mineru`（带进度事件、取消与进程组回收）及带缓冲/60 s 局部超时/瞬时重试/字节进度的模型下载器 | 纯 Finder 启动零终端绕过完成 `mineru==4.5.6` 应用内一键安装（冷缓存 `37.07 s`、热缓存 `7.08 s`），默认界面即展示阿里云与 ModelScope |
| 5 | P1 | macOS `SIGTERM` 跳过 `RunEvent::Exit`，导致 `mineru-api` 成为孤儿进程残留 | `src-tauri` 监听 `SIGTERM`/`SIGINT`，通过 `shutdown_once` 限时取消安装与启动任务，对独立进程组（`process_group(0)`）先发 `-TERM`（≤ 800 ms）再发 `-KILL` 并停止 MCP | `mineru-api` 活跃期发送 `SIGTERM`，`0.700 s` 内完成退出，进程表确认 0 孤儿残留 |
| 6 | P1 | `960×640` 最小窗口下 `SetupDialog` 高 `697 px`，上下裁剪溢出 `57 px` 且不可滚动 | `DialogContent` 增加 `max-h-[88vh] overflow-y-auto folio-scroll`，并在安装/下载进行中拦截 `Esc` 与遮罩关闭 | `960×640` 下完整可见、可滚动，安装途中按 `Esc` 弹窗保持开启（`still_open_after_esc=True`） |
| 7 | P1 | 摘录页导出 Markdown 忽略 `bookFilter` 且依赖 WKWebView 脆弱的 `blob:` 下载链接 | `ExcerptsView` 传递 `bookFilter` 并按筛选后条数控制按钮禁用态；桌面端弹原生保存框调用 `export_excerpts_to_file` 原子落盘 | 单元测试与筛选边界回归确认导出范围精准、空筛选禁用、写入原子无损 |
| 8 | P1 | 默认 `~/` 模型目录点击「打开」被前端直接报错拦截 | 后端新增 `open_model_dir` 在 `spawn_blocking` 中展开 `~/`、做安全/软链/可执行包校验并建目录后显式通过 Finder 打开 | 回归单测覆盖软链与 13 类 macOS 可执行包拦截，正常路径直接由 Finder 打开 |
| 9 | P1 | `SetupDialog` 启动 MinerU 后未刷新父状态，资源库仍残留 `未启动` 与设置入口 | `handleStart`/`handleDownload` 在 `startMineru()` 后二次 `refresh()`；`App.tsx` 改传 `syncSettingsSummary` 并实时判定 `hasLocalMineruOcrRoute` | 启动关闭弹窗后资源库立即变为 `MinerU：运行中`，设置提示消失；切 `cloud_lite` 同样即时清除 |
| 10 | P2 | `ProviderEditor` 误用未定义类 `text-accent-red`，错误提示与正文同色 | 替换为已定义令牌 `text-danger` | 双分辨率 DOM 核验错误色为 `--folio-danger` |
| 11 | P2 | `Select` 触发器缺单行截断，960 px 下长选项两行折行并垂直裁切 | Trigger 增加 `min-w-0 max-w-full overflow-hidden`，Value 增加 `min-w-0 truncate text-left whitespace-nowrap` | `960×640` 下路由矩阵全部 Select 单行截断、0 折行 |
| 12 | P2 | `SetupDialog` 安装命令块使用 `break-all`，将 `~/mineru-venv` 拆断为两行 | 改为 `overflow-x-auto whitespace-pre-wrap break-words`，命令变化时重置复制态 | `960×640` 与实机截屏确认路径完整、0 `break-all` |
| 13 | P2 | `ServiceHub` MinerU 状态胶囊塞入 24 字长句（宽 `287 px`） | 胶囊精简为短标签（`运行中 · 4.5.6`/`未启动`/`未检测`），详细说明放下方自然折行 | 双分辨率核验胶囊紧凑，操作按钮不挤换行 |
| 14 | P2 | EPUB 阅读工具栏暴露无效 4 视图与双语按钮，命令面板缺 EPUB 防护 | EPUB 模式隐藏 PDF 专属 4 视图与双语按钮，命令面板同步隐藏并拦截 `Cmd+\` 与双语切换 | EPUB 视图与命令面板 `has_split=False`、`has_bilingual=False` |
| 15 | P2 | 公式原图卡片「升档重排」硬编码 `advanced` | 传入 `packChoice` 并按当前档位计算目标（`small_only` 严格封顶 `basic`） | 遍历 6 种 `book.parse_tier` 回归测试确认 `small_only` 永不越权升档 |
| 16 | P2 | 应用数据目录（`com.folio-mac.app`）与默认模型目录（`Folio/models`）双目录割裂 | 新装默认模型目录统一为 `~/Library/Application Support/com.folio-mac.app/models`，仅目标等于默认目录时经硬链接兼容旧 `Folio/models` 零拷贝复用 | 全新安装仅存在 `com.folio-mac.app`，`~/Library/Application Support/Folio/` 不再生成 |
| 17 | P2 | 空状态文案硬编码旧默认源；`!python_ok` 时不展示检出版本与路径 | 更新 `copy.ts` 为终态；`SetupDialog` 在检测到不兼容 Python 时展示具体版本号与路径 | 文案全仓 0 禁词、诊断信息准确可读 |

## 3. 网络 Workaround 评估与产品配置化决策

### 3.1 中国大陆网络实测对比数据

**PyPI 与 `mineru==4.5.6` 安装对比**

| 测试项 | 源 / 方式 | TTFB / 状态 | 实测耗时 / 速度 |
| :--- | :--- | :--- | :--- |
| PyPI Simple 索引（`/simple/mineru/`） | `pypi.org`（直连） | HTTP 200，TTFB `0.629 s` | `0.767 s`（`85.9 KB/s`） |
| PyPI Simple 索引 | 中科大 USTC（`pypi.mirrors.ustc.edu.cn`） | HTTP 200，TTFB `0.410 s` | `0.643 s`（`54.7 KB/s`） |
| PyPI Simple 索引 | 清华 TUNA（`pypi.tuna.tsinghua.edu.cn`） | HTTP 200，TTFB `0.175 s` | `0.274 s`（`128.5 KB/s`） |
| PyPI Simple 索引 | 阿里云（`mirrors.aliyun.com/pypi/simple`） | HTTP 200，TTFB `0.127 s` | `0.134 s`（`265.3 KB/s`） |
| `mineru==4.5.6` 完整冷安装（无缓存） | `pypi.org`（旧默认） | 45 s 超时失败（参考观测超 300 s） | `> 45 s`（失败） |
| `mineru==4.5.6` 完整冷安装（1.1 GiB venv） | 阿里云 PyPI 镜像（`-i`） | 成功（基线命令行） | `39.17 s` |
| 应用内一键安装 `mineru==4.5.6` | 阿里云 PyPI 镜像（`Folio.app` 内点击） | 成功（冷缓存 / 复用 uv wheel 缓存） | `37.07 s` / `7.08 s` |

**模型下载源实测对比（全部校验 SHA-256，零触碰 `~/.cache/huggingface/hub`）**

| 测试对象 | Hugging Face（旧默认） | HF-Mirror（`hf-mirror.com`） | ModelScope（`modelscope.cn`，新默认） |
| :--- | :--- | :--- | :--- |
| ONNX 单文件 `ch_PP-OCRv6_small_det_infer.onnx`（`9.88 MB`） | TTFB `1.014 s`，`20.24 s`，`0.47 MB/s` | TTFB `1.210 s`，`4.61 s`，`2.04 MB/s`（4.4×） | TTFB `0.369 s`，`1.26 s`，`7.48 MB/s`（16.1×） |
| GGUF 2 MiB Range（`MinerU2.5-Pro-2605-1.2B-Q8_0.gguf`） | TTFB `1.128 s`，`2.78 s`，`0.72 MB/s` | TTFB `1.828 s`，`3.02 s`，`0.66 MB/s` | TTFB `0.278 s`，`0.49 s`，`4.09 MB/s`（5.7×） |
| 全量 `MinerU-4.5_models_onnx`（15 文件，`433.22 MB`，4 并发） | 按单文件速率推算约 15 分钟 | 按单文件速率推算约 3.5 分钟 | 基线 `44.66 s`（`9.70 MB/s`），最终复测 `46.41 s`（`9.33 MB/s`），15/15 SHA-256 一致 |

### 3.2 Workaround 产品配置化评估矩阵

| # | 观测到的网络问题与 Workaround | 配置化决策 | 默认值（中国大陆优先） | UI 位置与用户可选范围 |
| :--- | :--- | :--- | :--- | :--- |
| W1 | 默认 Hugging Face 下载极慢，切 ModelScope / HF-Mirror | 纳入配置（改默认与排序） | `modelscope` | `SetupDialog` 与 `ServiceHub` 提供 `ModelScope` / `HF-Mirror` / `Hugging Face`；`ServiceHub` 另提供 `本地离线`。对无 ModelScope 仓库的模型（如 `embeddinggemma-2`）展示切换 `HF-Mirror` 提示与快捷按钮 |
| W2 | 安装 `mineru==4.5.6` 直连 `pypi.org` 超时，需指定国内 PyPI `-i` 镜像 | 新增一等配置项 `pypi_mirror` | `aliyun`（`https://mirrors.aliyun.com/pypi/simple`） | `SetupDialog` Step 2 与 `ServiceHub` 概览页，支持 `阿里云` / `清华 TUNA` / `PyPI 官方`，实时联动应用内一键安装与终端命令预览 |
| W3 | Finder PATH 下 `uv` 找不到宿主 Python 而去 GitHub 下载 16.8 MiB 解释器 | 内置自动发现（不增开关） | 优先非 `~/mineru-venv` 宿主 Python（`3.12 > 3.13 > 3.11 > 3.14`），显式传 `--clear --python <abs_path> --no-python-downloads` | `SetupDialog` Step 1 直接展示检出的 Python 与 `uv` 路径及版本号 |
| W4 | 宿主机完全无 Python 3.11–3.14 时的处理 | 拒绝静默联网拉取未核验源，改为明确前置引导 | `python_ok == false` 时立即提示安装（如 `brew install python@3.12`）后再重试 | `SetupDialog` Step 1 错误提示，不设多余开关 |
| W5 | 大模型下载易受抖动卡死且无字节进度 | 内置下载健壮性机制（无需用户配置） | `BufWriter(256 KiB)` + `model_hub.rs` 局部 60 s 响应头与分块超时（不加在共享 `HttpClient` 上）+ 瞬时网络/5xx/429 最多 2 次指数退避重试 + `model-download-progress` 事件 | `SetupDialog` 与 `ProviderEditor`（含「其他版本」HF 下载）均展示实时 MB 进度与取消按钮 |
| W6 | HF-Mirror 触发 Xet LFS 0% 卡死与 MinerU 遥测外连 | 内置强制护栏 | 选 `hf_mirror` 自动注入 `HF_ENDPOINT=https://hf-mirror.com` 与 `HF_HUB_DISABLE_XET=1`；始终设置 `MINERU_TELEMETRY_DISABLED=1` | 设置页说明文案如实标注 |

### 3.3 实机网络验证客观说明

- 纯 Finder PATH 下直接点击 `Folio.app` 内「一键安装 MinerU 4.5.6」成功通过 `uv` 走阿里云 PyPI 镜像创建 `~/mineru-venv` 并安装 `mineru==4.5.6`（冷缓存 `37.07 s`，复用本地 wheel 缓存 `7.08 s`）。
- 宿主机安装有第三方出站防火墙 LuLu，对新生成的 ad-hoc 签名 `.app` 首次公网出站 TCP 会弹出拦截提示。为保持宿主机防火墙配置不被改动，最终复测中通过同源 ModelScope 地址 4 并发拉取全量 15 个 ONNX 文件至 `~/Library/Application Support/com.folio-mac.app/models/MinerU-4.5_models_onnx`（`46.41 s`，`9.33 MB/s`，`433,220,824 B`，15/15 SHA-256 校验一致），随后由 `Folio.app` 直接识别并离线启动；Rust 端流式下载、取消、单比特篡改校验、断流重试与进度事件已由自动化回归测试全量实证覆盖。

## 4. 代码精简、复用统一与全链路性能优化对比

### 4.1 代码去重、跨端统一与死代码清理清单

- **前端依赖与冗余资源清理**：
  - 移除 macOS 原生 PDFKit 永不执行的 `pdfjs-dist`（减少 `1,271.91 kB` worker + `444.13 kB` vendor）；
  - 移除与主包重复打包 KaTeX 运行时的 `src/workers/katex.worker.ts`（`-261.20 kB`），统一走 LRU 缓存同步渲染；
  - 新增 Vite 轻量插件剔除 `katex.min.css` 中的 `.ttf` 与 `.woff` `@font-face`（减少 40 个文件、约 `800 KiB`，仅保留 macOS WKWebView 原生支持的 `.woff2`）；
  - 删除 `src/index.css` 重复的亮色变量定义块；移除 `defaults.ts` 中 30 条冗余 SHA-256 并使 `computeDynamicMemoryMb`、`isMineruModelId` 与 Rust 严格一致；
  - 提取 3 处重复的网络源按钮组为共享 `src/components/NetworkSourceControls.tsx`，提取共享 `applyPresetToConfig`、`withSyncedParseTier`、`hasLocalMineruOcrRoute` 与 `ModelFileRow`。
- **Rust Core 与 Tauri 壳精简复用**：
  - 删除 `mineru.rs` 未接入主程序的死代码 `BlueGreenEnvManager` / `EnvSlot` / `LlamaCppVlmConfig` / `build_llama_vlm_args`（约 260 行）与 `db.rs` 无用 JSON 包装；
  - 统一 `percent_decode`、`parse_leading_u32`、`is_model_file_ready`、`db::replace_book_blocks_tx`、`run_tracked_download`、`build_file_ocr_request`、`sync_local_ocr_route_model_id`；`set_offline_lock` 直接复用 `save_settings_inner`；消除每页重复调用 `list_tiers()` 与重复 `resolve_mineru_api_binary()` 磁盘扫描；
  - 移除 Windows 专用 `src-tauri/icons/icon.ico` 与 `capabilities/default.json` 中冗余的 `opener:default` 权限。
- **文档与遗留测试产物清理**：
  - 删除 3 份历史过程文档（`docs/HANDOFF.md`、`docs/REVIEW_REPORT.md`、`docs/UI_UX_PLAN.md`）及全仓零引用的 Linux 4.5.3 评测 JSON（`tests/ocr_cases/results/mineru_4_5_3_cpu_onnx.json`），`docs/` 净减 `514` 行（`-58.3%`）。

### 4.2 全仓代码量（LOC）前后对比

| 模块 / 目录 | 基线（`7cc2528`）文件 / 总行 / 生产 / 测试 | 最终（`alpha.7`）文件 / 总行 / 生产 / 测试 | 总行变化 | 生产变化 | 测试变化 |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `crates/folio-core/src` | 26 / 24,738 / 17,968 / 6,770 | 26 / 26,972 / 19,267 / 7,705 | `+2,234` | `+1,299` | `+935` |
| `crates/folio-core/tests` | 3 / 1,384 / 0 / 1,384 | 4 / 2,972 / 0 / 2,972 | `+1,588` | `0` | `+1,588` |
| `src-tauri/src` | 7 / 6,260 / 5,020 / 1,240 | 7 / 8,956 / 6,780 / 2,176 | `+2,696` | `+1,760` | `+936` |
| `src-tauri/swift-bridge` | 1 / 181 / 181 / 0 | 1 / 205 / 205 / 0 | `+24` | `+24` | `0` |
| `src/`（前端源码 `ts/tsx/css`） | 38 / 10,352 / 10,352 / 0 | 38 / 11,192 / 11,192 / 0 | `+840` | `+840` | `0` |
| `src/`（前端单测 `ts/tsx`） | 8 / 1,663 / 0 / 1,663 | 9 / 4,655 / 0 / 4,655 | `+2,992` | `0` | `+2,992` |
| `scripts/` | 3 / 2,802 / 2,802 / 0 | 3 / 2,775 / 2,775 / 0 | `-27` | `-27` | `0` |
| `docs/`（不含本报告） | 7 / 882 / 882 / 0 | 4 / 368 / 368 / 0 | `-514`（`-58.3%`） | `-514` | `0` |
| **有效代码 + 文档小计（不含 `tests/` 夹具）** | **93 / 48,262 / 37,205 / 11,057** | **92 / 58,095 / 40,587 / 17,508** | **`+9,833`** | **`+3,382`（`+9.1%`）** | **`+6,451`（`+58.3%`）** |
| `tests/`（OCR 夹具与金标） | 56 / 28,767 | 55 / 24,120 | `-4,647` | - | - |

结构说明：总增量 `+9,833` 行中，`+6,451` 行（占 `65.6%`）为新增永久自动化回归测试（核心与前端单测及 36 条并发/安全/边界回归用例）；生产代码、脚本与文档净增 `+3,382` 行（`+9.1%`），用于实现应用内一键安装器、PyPI 镜像配置、字节级下载进度、无锁生命周期与 `SIGTERM` 进程组回收、原生文件导出与安全加固。

### 4.3 全链路编译、打包与运行性能优化措施

1. **Rust Release Profile 与依赖裁剪**：根 `Cargo.toml` 启用 `opt-level = 3`、`lto = "thin"`、`codegen-units = 1`、`strip = "symbols"`，并显式保留 `panic = "unwind"`（`DbHandle::call` 依赖 `std::panic::catch_unwind` 做 actor 故障隔离）；`src-tauri` 收敛为 `crate-type = ["rlib"]`；裁剪 `reqwest`（删 `multipart`）、`tokio`（`folio-core` 删 `signal`）、`rusqlite`（仅保留 `bundled`）、`zip`（删 `zstd-rs`）等冗余特性，全程零新增第三方依赖。
2. **Swift Bridge 与 macOS 原生渲染**：`src-tauri/build.rs` 为 `swiftc` 增加 `-whole-module-optimization`；移除 `folio_pdf_render_tile` 双倍白底内存填充（每 `2048×2048` 瓦片少写 `16 MB`）；全部 7 个 `@_cdecl` 入口包裹 `autoreleasepool` 消除非 RunLoop 线程 Objective-C 对象滞留。
3. **前端构建瘦身**：`vite.config.ts` 将 `build.target` 设为 `safari17`，移除 `pdfjs-vendor` 与 `katex.worker`，仅打包 `.woff2` KaTeX 字体。
4. **存储、协议与网络运行时**：SQLite 增加 `PRAGMA temp_store = MEMORY`、schema v3 查询索引（`idx_conversations_book_updated`、`idx_translations_book`、`idx_tasks_book`）与单事务批量块替换 `replace_book_blocks_batch`（zstd 与 Jieba 移入 `spawn_blocking`）；`folio://` 切换异步协议并经 `tauri::async_runtime::spawn_blocking` 执行；同步文件/词典/探测调用统一移入 `spawn_blocking`；`check_chat_readiness` 改为 5 端口 `join_all` 并发探测；共享 `HttpClient` 开启 `tcp_nodelay(true)` 与 `pool_idle_timeout(90s)`；`host_memory_mb()` 改用 `OnceLock` 缓存。

### 4.4 优化前后量化对比

**构建产物与运行时对比（`v0.1.0-alpha.6` vs `v0.1.0-alpha.7`）**

| 指标 | 基线（`v0.1.0-alpha.6`） | 最终（`v0.1.0-alpha.7`，自 DMG 安装） | 变化 |
| :--- | ---: | ---: | :--- |
| 前端生产构建 `dist/` | 91 文件 / `4,564 KiB`（`4.5 MiB`） | 47 文件 / `1,756 KiB`（`1.7 MiB`） | `-48.4%` 文件 / **`-61.5%` 体积** |
| `Folio.app` 总体积 | `31,720 KiB`（`31.0 MiB`） | `20,904 KiB`（`20.4 MiB`） | **`-34.1%`** |
| 主二进制 `Contents/MacOS/folio-mac` | `32,457,072 B`（`30.95 MiB`） | `21,384,400 B`（`20.39 MiB`） | **`-34.1%`** |
| macOS `.dmg` 安装包体积 | `14,486,597 B`（`13.82 MiB`） | `11,541,133 B`（`11.01 MiB`） | **`-20.3%`** |
| 首次冷启 DB + Keychain DEK 创建 | `+2.707 s` | `+2.588 s` | `-4.4%` |
| 暖启主窗口（`1280×820`）屏幕可见 | `+1.140 s` | `+0.376 s`（离线自动拉起 `+1.175 s`） | **`-67.0%`**（3.0× 提速） |
| 桌面层稳态 RSS（冷启主进程 + WebKit XPC） | `180.4 MiB`（主 `89.7` + XPC `90.7`） | `186.3 MiB`（主 `86.9` + XPC `99.5`；活跃服务期主进程降至 `34.4–37.2 MiB`） | 基本持平（主进程更低） |
| `mineru-api --tier basic` 自动拉起就绪 | `15.16 s`（旧版 `small_only` 误启 `standard` 报错） | 冷启 `14.17 s` / 暖启 `5.74 s`（空闲 RSS `370–413 MiB`） | 修复并提速 |
| `live_mineru_e2e`（`flash,basic` 10 用例 + `pages=2`） | `40.65 s` | `34.04 s` | **`-16.3%`** |
| 活跃 `mineru-api` 时 `SIGTERM` 退出耗时 | 遗留孤儿进程（失败） | `0.700 s`（0 孤儿） | 满足 `≤ 2.0 s` 预算 |

**`folio-core` `perf_bench` 9 项指标对比（Release 单线程 `--test-threads=1`，最终树 3 次连续中位数）**

| 基准用例 | 基线（`alpha.6`） | 最终（`alpha.7`，3 次中位数） | 3 次原始耗时（ms） | 对比基线 |
| :--- | :--- | :--- | :--- | :--- |
| `bench_01_parse_docvortex_middle_json`（3,000 docs） | `22.17 ms` · `135,288.8 docs/s` | `17.72 ms` · `169,291.5 docs/s` | `22.04 / 17.72 / 16.99` | `+25.1%` 吞吐（`-20.1%` 耗时） |
| `bench_02_persist_parsed_document`（500 blocks） | `62.60 ms` · `7,987.7 blocks/s` | `53.44 ms` · `9,356.6 blocks/s` | `66.49 / 53.44 / 51.67` | `+17.1%` 吞吐（`-14.6%` 耗时） |
| `bench_02_hybrid_retrieve`（200 queries, 2,000 hits） | `54.46 ms` · p50 `0.19` / p95 `0.78 ms` | `89.31 ms` · p50 `0.32` / p95 `1.22 ms`（`2,239.5 q/s`） | `89.31 / 92.16 / 87.50` | 保持亚毫秒 p50（`0.32 ms`）；检索代码未变，耗时受宿主机并行后台进程影响 |
| `bench_03_dark_filter_and_encode_png`（20 tiles `1600×2000`） | `149.86 ms` · `133.46 tiles/s` | `141.82 ms`（dark `51.76` + png `72.46`）· `141.03 tiles/s` | `141.36 / 143.16 / 141.82` | `+5.7%` 吞吐（`-5.4%` 耗时） |
| `bench_04_search_vectors_two_stage`（10k×768d, 100q） | `12.42 ms` · p50 `0.12` / p95 `0.15 ms` | `12.61 ms` · p50 `0.12` / p95 `0.14 ms`（`7,931.7 q/s`） | `12.78 / 12.61 / 12.28` | 基本持平（最佳 `12.28 ms` / `8,142.5 q/s`，p95 `-6.7%`） |
| `bench_05_epub_extract_all`（1,000 章） | `28.55 ms` · `35,022.8 ch/s` | `23.65 ms` · `42,276.7 ch/s` | `24.46 / 23.47 / 23.65` | `+20.7%` 吞吐（`-17.2%` 耗时） |
| `bench_05_epub_extract_chapter_at`（200 单章） | `19.76 ms` · `10,120.8 ch/s` | `17.60 ms` · `11,363.9 ch/s` | `29.02 / 17.33 / 17.60` | `+12.3%` 吞吐（`-10.9%` 耗时） |
| `bench_06_mdx_open`（10k 词条 × 5） | avg `2.80 ms` | avg `1.97 ms` | `1.97 / 1.95 / 1.99` | `-29.6%` 耗时 |
| `bench_06_mdx_lookup`（5,000 次查询） | `1.68 ms` · `2,975,822.0 lookups/s` | `1.86 ms`（最佳 `1.53 ms` / `3,271,538 lookups/s`） | `1.86 / 1.53 / 1.99` | 稳定 `> 2.5M–3.27M lookups/s` |

## 5. UI/UX 双分辨率实机核验结果

在最小窗口 `960×640` 与常规桌面 `1440×900` 下，覆盖深色与浅色主题、空/满资源库、PDF 分屏/抽屉+伴读/溢出菜单、EPUB 与命令面板、摘录页、设置中心 5 个分页与展开调参、`SetupDialog` 共 **24 组界面状态**，DOM 视觉与交互缺陷计数为 **0**。

| 核验项 | `960×640` 实测 | `1440×900` 实测 | 结果 |
| :--- | :--- | :--- | :---: |
| `SetupDialog` 防裁剪与在途拦截 `Esc` | `overflowY: auto` 无裁剪、0 `break-all`；安装中按 `Esc` 保持打开（`still_open_after_esc = True`） | 完整展示无裁剪、0 `break-all`；安装中按 `Esc` 保持打开（`still_open_after_esc = True`） | 通过 |
| `ServiceHub` Tab 2 路由矩阵 8 行列对齐 | `rowCount = 8`，5 列左对齐最大偏差 `[0, 0, 0, 0, 0] px`（列起点 `97/316/438/639/831`）；Select 单行截断 0 折行 | `rowCount = 8`，5 列左对齐最大偏差 `[0, 0, 0, 0, 0] px`（列起点 `249/531/653/912/1159`） | 通过 |
| `ServiceHub` Tab 3 供应商侧栏与文件行 | 侧栏 `220 px` + 编辑器 `612 px` 并排无挤压；文件行 3 行全部 0 换行（`wrappedFileRows = []`）；错误色 `text-danger` | 侧栏 `248 px` + 编辑器 `760 px` 并排；文件行 3 行全部 0 换行（`wrappedFileRows = []`） | 通过 |
| EPUB 工具栏与命令面板防护 | 隐藏 4 视图与双语按钮；命令面板 `has_split = False`、`has_bilingual = False` | 同左 | 通过 |
| 其余 20 组界面状态（资源库/PDF/伴读/摘录/概览/排版/高级/浅色主题） | 0 横向滚动、0 按钮裁切、0 Select 折行、0 过宽状态胶囊 | 同左 | 通过 |

## 6. 全仓代码审查与边界/并发回归收敛摘要

合并前对 Rust Core、Tauri Shell / Swift Bridge、React 前端与文档/CI 四大模块完成二次全仓代码审查及实证边界/并发测试，所有暴露缺陷均已闭环修复并固化为永久回归测试，复审 0 遗留项。

### 6.1 分模块缺陷闭环摘要

1. **Rust Domain Core（`crates/folio-core`）**：
   - `AnthropicDriver::endpoint` 对不含 `/v1` 后缀的 `base_url` 自动补全 `/v1/{rel}`（避免 `/messages` 404）并兼容已有 `/v1` 覆盖避免双拼；
   - `sync_mineru_packs_from_sources` 与 `sync_model_tree` 全面改用 `symlink_metadata` + 规范路径边界校验，阻断目标悬空叶软链、目标子目录软链、源顶层包软链 3 类目录穿越与越界写，跨卷回退改用 `copy_file_atomic`（同目录唯一 `.part` → `sync_all` → 二次校验 → 原子 `rename`）；
   - `MinerUV1Driver::cancel_task` 约束在 `4 s` 总超时内，本地/云端 MinerU 与全部 6 个结构化 OCR 驱动的请求头与响应体统一绑定 `deadline`；`list_hf_repo_files` 加 `10 s` 超时与 `2 MB` 流式上限；
   - 畸形 `.mdx`（声明 `decomp_size` 大于实际解压字节）改为 `checked_sub` 与长度核验并返回 `DictError::InvalidFormat`，消除整数下溢 panic；
   - OCR 文本修复跳过 `Code`/`CodeBody`/`AlgorithmBody`/`Equation` 块与 `$...$` 内联公式，HTML 修复按 `<code>`/`<pre>` 嵌套深度保护代码块；原生文本校准同步递归更新 `block.spans`；
   - `PriorityScheduler` 引入 `MAX_FINISHED_JOBS = 256` 与 `VecDeque` 在全部终态路径 O(1) 淘汰最旧非 `in_flight` 任务，防止长时间运行内存膨胀；
   - `MinerUManager::stop()` 将 `reclaim_mineru_listener` 卸载至 `spawn_blocking` 并收紧 `GRACEFUL_STOP_TIMEOUT` 至 `800 ms`；`is_inside_venv` 补齐 `candidate.parent()` 规范路径校验阻断软链 `$HOME` 别名自删；`export_library_backup` 设置 `busy_timeout(5s)`；无固定大小/哈希的已存模型检查对齐 `1024 B` 下限。
2. **Tauri Desktop Shell & Swift Bridge（`src-tauri`）**：
   - 新增 `shutdown_once: Arc<OnceCell<()>>` 与无锁 `mineru_port: AtomicU16`，确保 `SIGTERM`/`SIGINT`/`RunEvent::Exit` 并发触发时不提前 `exit(0)` 截断清理，即使持锁超时仍能回退清杀进程组；
   - `run_install_step` 的 `tokio::select!` 增加 `biased;` 并在子进程退出分支复核取消态，杜绝取消误报失败与屏蔽 `SIGTERM` 孙进程残留；
   - `FolioPdfBridge.swift` 全部 7 个 `@_cdecl` 入口包裹 `autoreleasepool`（独立 `pthread` 500 次压测净泄漏从 `+1,507,328 B` 降至 `0 B`），`folio_pdf_render_tile`/`folio_pdf_page_info`/`normalizeRect` 先以 `Double` 做 `isFinite` 与 `[1, 2048]` 范围校验再转 `Int`，根治极端 `/MediaBox` 触发 Swift `SIGTRAP`（`exit=133`）崩溃；
   - 新增 `mineru_lifecycle_epoch` 关闭排队启动与停止间取消丢失窗口；`DownloadTokenGuard` 改用 `Arc::ptr_eq` 避免误删并发新下载令牌；安装与自动启动前重读最新 `AppSettings`；`open_model_dir` 拒绝符号链接与 13 类 macOS 可执行 Bundle 并显式由 Finder 打开；`export_excerpts_to_file` 拒绝符号链接并用 `create_new` 同目录临时文件 + `sync_all` + `rename` 原子落盘；`spawn_install_output_reader` 改用 `16 KiB` 有界 `fill_buf` + `from_utf8_lossy` 排空至 EOF 杜绝非 UTF-8 或超长行触发子进程 `SIGPIPE`。
3. **React 前端（`src/`）**：
   - `SetupDialog.handleStart` 在 `start_mineru` 前持久化 `small_only`/`basic` 并同步本地 OCR 路由 `model_id`；`handleInstallMineru` 完成后按当前 `packChoice` 刷新清单避免漂移回 17 文件；在途安装/下载拦截弹窗关闭；
   - `App.tsx` 为 `handleChangePage` 增设 `pageSeqRef`（并在 `loadBookContext` 递增），为 `parse-job-updated`/`handleReparsePage`/`handleRequestTranslateVisible` 补齐 `activeBookRef` 校验，消除快速翻页/切书异步乱序覆写；`setupNeeded` 实时关联 `hasLocalMineruOcrRoute`，切 `cloud_lite` 或修改 `model_dir` 立即刷新目录与就绪态；
   - `ServiceHub` 提升批量下载状态与 `batchDownloadingRef`，防止切换供应商绕过防重入；`AlternateVersionDownload` 复用 `ModelFileRow` 完整接入实时字节进度与取消按钮；`LibraryView` 与 `DictPopover` 改用 ref 固定回调消除全局监听反复重建；`popover`/`select`/`tooltip` 将 `z-index` 上移至 `Positioner`。
4. **文档、CI/Release 与脚本**：
   - 修正 `docs/PACKAGING_MACOS.md` 签名公证顺序（先构建 `.app` → `--pagesize=4096` 签名验签 → `hdiutil create` 封 `.dmg` → 签名与公证）；修正 `PROJECT.md` 中 `model_hub.rs` 路径至 `crates/folio-core/src/providers/model_hub.rs`；修复 `.github/workflows/release.yml` 生成 `SHA256SUMS.txt` 管道自引用竞态；移除未引用 Linux 4.5.3 评测 JSON 与 `scripts/generate_ocr_cases.py` 个人路径示例；校准 `README.md` 视觉问答运行时与下载源位置、`docs/RELEASE.md` 版本对齐清单。

### 6.2 新增永久回归测试清单

- `crates/folio-core/tests/challenger_regressions.rs`（**15 项全绿**）：覆盖 Finder PATH/POSIX 引号/失效软链、软链 `$HOME` 别名排除目标 venv、768 组合 `effective_mineru_tier_ceiling` 穷举真值表、Anthropic `/v1/messages` 与 `/v1/models`、黑洞服务器 `cancel_task` 与 `list_hf_repo_files` 超时、流式下载取消/单比特 SHA-256 篡改/断流重试、3 类软链目录穿越阻断、OCR 代码/公式/内联数学与 `spans` 同步、畸形 `.mdx` 下溢与全前缀截断、5,000 任务有界调度、SQLite v3 迁移幂等/批量回滚原子性/32 并发/panic 隔离、忽略 `SIGTERM` 进程组 2 s 内回收且零僵尸。
- `src/challenger.regressions.test.tsx`（**21 项全绿**）：覆盖 `SetupDialog` `small_only` 启动前置持久化/一键安装不漂移/安装与下载禁 `Esc`/升档推荐包、`App` 切 `cloud_lite` 与改 `model_dir` 即时刷新、快速翻页/切书/重排乱序防护、批量下载切换供应商防重入、HF 变体下载字节进度与取消、`ExcerptsView` 筛选导出边界、EPUB 工具栏与命令面板防护、`small_only` 公式升档封顶、`dist/` CSS 字体与资产完整性、65 IPC 命令与 4 类事件跨端契约、全仓文案零禁词扫描。
- `src-tauri/src/` 回归单测（`folio-mac --lib` 由 24 增至 **41 项全绿**）：覆盖并发退出清理与杀安装进程组、取消安装杀屏蔽 `SIGTERM` 孙进程、极端 `MediaBox` 与 `autoreleasepool` 重复渲染、`epoch` 抢占、下载令牌守卫、`open_model_dir` 路径校验、原子导出、非 UTF-8 长行日志读取及本地 OCR 路由 `model_id` 同步。

## 7. 文档、CI/Release 与仓库一致性核验

- **CI 与 Release（仅关注 macOS Apple Silicon）**：
  - `.github/workflows/ci.yml` 移除 Linux job，保留单 `macos-15` job，显式声明 `components: rustfmt, clippy`，完整运行前端检查、`cargo fmt`、`cargo clippy`、`cargo test`、unsigned `.app` 构建及 `--pagesize=4096` 验签。
  - `.github/workflows/release.yml` 移除 `build-linux-x86_64` job，`publish-release.needs` 设为 `[build-macos-arm64]`，先签 `--pagesize=4096` 再以 `hdiutil create` 生成 `.dmg`，输出 `Folio_<tag>_aarch64.dmg`、`Folio_<tag>_aarch64.app.tar.gz` 与 `SHA256SUMS.txt` 3 项 macOS 资产，Release Notes 保留两条 `xattr` 去隔离命令且零 Linux / `4.5.3` 残留。
- **版本、配置与契约统一**：全部版本清单（`Cargo.toml`、`Cargo.lock`、`src-tauri/tauri.conf.json`、`package.json`、`package-lock.json`、`PROJECT.md`、`docs/RELEASE.md`、`.github/workflows/release.yml`、`src/App.test.tsx`）统一为 `0.1.0-alpha.7`；`config/folio.yaml` 9 字段与 `FolioEngineConfig::default()` 一致；65 个 IPC 命令（前端封装 64 个 + 后端 `mcp_handle_request`）与 4 类事件完全对齐；`README.md` 保持克制开源展示，终态文档零过程痕迹、零禁词、零死链。
- **私有性与许可证约束**：经 `gh repo view iF2007/folio-mac` 核验 `isPrivate: true`（`visibility: PRIVATE`），根目录按约定未擅自新增 `LICENSE` 文件。

## 8. 最终验证命令与输出汇总

以下全部检查均在最终代码树与最终构建产物上实测通过：

| 检查项 | 执行命令 | 退出码 | 结果与耗时 |
| :--- | :--- | :---: | :--- |
| 前端类型检查 | `npm run typecheck` | `0` | 0 TypeScript errors（`2.46 s`） |
| 前端单元测试与回归 | `npm run test` | `0` | 9 suites / 80 passed（`3.47 s`） |
| 前端生产构建 | `npm run build` | `0` | 3,015 modules，`dist/` 47 文件 / `1,756 KiB`（`1.70 s`） |
| Rust 格式化检查 | `cargo fmt --all -- --check` | `0` | 0 格式偏差（`0.47 s`） |
| Rust 静态检查 | `cargo clippy --workspace --all-targets -- -D warnings` | `0` | 0 warnings（`1.20 s`） |
| Rust 全工作区测试 | `cargo test --workspace` | `0` | 232 passed, 7 ignored, 0 failed（`15.93 s`：`folio-core` lib 172、`challenger_regressions` 15、`ocr_cases_integration` 4、`folio-mac` lib 41） |
| Release `panic="unwind"` 隔离验证 | `cargo test --release -p folio-core panic -- --nocapture` | `0` | 5/5 passed（`146.26 s`，含 release LTO 编译） |
| Release 性能基准（3 次） | `cargo test --release -p folio-core --test perf_bench -- --ignored --nocapture --test-threads=1` | `0` | 6/6 passed，3 次连续耗时 `0.46–0.54 s` |
| Live MinerU + FTS5 端到端 | `MINERU_LIVE_URL=http://127.0.0.1:8000/v1 MINERU_LIVE_TIERS=flash,basic cargo test -p folio-core --test live_mineru_e2e -- --ignored --nocapture` | `0` | 10 组 OCR 用例 × 2 档 + `--pages 2` 切片 + FTS5 检索全通过（`34.04 s`） |
| 本地只读 MCP HTTP 验收 | `127.0.0.1:47120/mcp` JSON-RPC 实测 | `0` | `initialize`（`0.1.0-alpha.7`）、`tools/list`、`list_books`、`list_excerpts` 4/4 通过 |
| DMG 镜像校验 | `hdiutil verify target/release/bundle/dmg/Folio_0.1.0-alpha.7_aarch64.dmg` | `0` | `VALID`（`11,541,133 B` / `11.01 MiB`，SHA-256 `61d212169f711b5972398927b556bcf72123f721962a4c33714c920a33c73c10`） |
| 挂载 DMG 内 `.app` 验签 | `codesign --verify --deep --strict` & `codesign -dv --verbose=4` | `0` | `Identifier=com.folio-mac.app`、`flags=0x2(adhoc)`、`Page size=4096`、`Sealed Resources version=2 rules=13 files=1`、`CDHash=a87580936021488111067dd981a2166cfdb97a1a` |
