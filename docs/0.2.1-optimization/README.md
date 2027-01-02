# `folio-mac` v0.2.1 全面优化与架构重构方案存档

本目录存档基于 `folio-mac` v0.2.0（`5884fc9`）完成的完整优化规划、深度调研、多角色审查与法证审计报告，用于 review 决策以及后续按模块拆分独立 fix / PR 逐步落地。

> **当前状态**：已完成 Step 0 三路基线调研 → R1 三路专项深挖 → R1 主方案起草 → R1 五路独立审查/对抗/法证审计（法证审计 `CLEAN`）→ **R2 主方案 10/10 组修订并全部通过自动化自检**（`190/190` `file:line` 引用有效、全部表格 LOC/延迟算术精确对齐、7/7 WCAG 2.1 AA 对比度达标）。R2 五路独立复审在派发后因临时配额限制暂停，主方案本身已完整包含全部 R1 修订闭环，可直接用于人工 review 与分波次实施。

---

## 文档导航

### 1. 主方案与修订记录（优先阅读）
| 文档 | 说明 |
|---|---|
| [ONESHOT_OPTIMIZATION_PLAN.md](ONESHOT_OPTIMIZATION_PLAN.md) | **最终 R2 修订版总方案**（647 行）：覆盖 M5+ Apple Silicon OCR 极致优化、模型驱动排版/段落识别、非 OCR 文本处理 5× 提速、UI/UX 原生 macOS 重塑（含 30 个缺陷 `B1`–`B30`）、全栈组件复用与精确逐文件 LOC 预算、Waves 0–5 执行蓝图与验证门禁 |
| [R2_REVISION_SUMMARY.md](R2_REVISION_SUMMARY.md) | R2 修订说明：逐条记录如何将 R1 五路审查意见收敛为 10 组修复补丁并给出自动化脚本校验输出 |
| [GATE_STATUS.md](GATE_STATUS.md) | R1/R2 审查门禁状态总账 |
| [ORIGINAL_REQUEST.md](ORIGINAL_REQUEST.md) | 原始需求记录 |

### 2. R1 专项深度调研（Deep-Dives）
| 文档 | 覆盖范围 |
|---|---|
| [deep-dives/01-text-perf-loc-and-backend-reuse.md](deep-dives/01-text-perf-loc-and-backend-reuse.md) | 非 OCR 文本处理瓶颈分析、132 文件权威 LOC 基线（80,893 总 LOC / 44,400 生产 LOC）与 Rust 后端复用方案 |
| [deep-dives/02-m5-ocr-and-layout-architecture.md](deep-dives/02-m5-ocr-and-layout-architecture.md) | Apple Silicon M5+ 软硬件特性、3-Stage ANE+GPU 零冗余流水线、12 个 OCR/Swift/Bridge 文件逐行基线 |
| [deep-dives/03-ui-ux-macos-native-blueprint.md](deep-dives/03-ui-ux-macos-native-blueprint.md) | 60 个前端生产文件 + Tauri 2 macOS 壳层全量审计、"Atelier Paper / Obsidian Ink" 设计系统与 `B1`–`B30` 缺陷清单 |

### 3. Step 0 基础调研（Surveys）
| 文档 | 覆盖范围 |
|---|---|
| [surveys/01-ocr-perf-and-tests.md](surveys/01-ocr-perf-and-tests.md) | 现有 4-Layer OCR/PDF 流水线梳理、M5 实测基准提取与测试集分析 |
| [surveys/02-ui-ux-and-code-reuse.md](surveys/02-ui-ux-and-code-reuse.md) | 全仓代码盘点、6 张实测 UI 截图审计、重复组件与前后端代码去重空间 |
| [surveys/03-apple-silicon-m5-and-ocr-models.md](surveys/03-apple-silicon-m5-and-ocr-models.md) | Apple Vision / Metal 4 / Core ML / MLX 与主流开源 OCR/版面模型（OvisOCR 3、MinerU、PaddleOCR-VL、PP-DocLayoutV4 等）官方文档调研 |

### 4. R1 五路独立审查、对抗压测与法证审计（Reviews）
| 文档 | 角色与结论 |
|---|---|
| [reviews/r1-reviewer-1-architecture-and-perf.md](reviews/r1-reviewer-1-architecture-and-perf.md) | 主审（架构、M5+ OCR/文本性能与完整性）→ 意见已于 R2 闭环 |
| [reviews/r1-reviewer-2-ui-ux-and-reuse.md](reviews/r1-reviewer-2-ui-ux-and-reuse.md) | 副审（UI/UX、原生 macOS 体验、`B1`–`B30` 与全栈复用）→ 意见已于 R2 闭环 |
| [reviews/r1-challenger-1-physics-and-layout.md](reviews/r1-challenger-1-physics-and-layout.md) | 对抗压测 1（M5 物理带宽/自回归解码下界、排版边界与 16 GB 内存约束）→ 意见已于 R2 闭环 |
| [reviews/r1-challenger-2-compile-and-migration.md](reviews/r1-challenger-2-compile-and-migration.md) | 对抗压测 2（LOC 算术、死代码调用链、编译/测试与用户配置升级迁移安全）→ 意见已于 R2 闭环 |
| [reviews/r1-forensic-audit.md](reviews/r1-forensic-audit.md) | 独立法证审计（源码洁净度、基准与引用真实性核验）→ **`CLEAN`** |

---

## 实施前待确认的 3 个决策点（摘自总方案 §1.2）

1. **决策点 1：`put_embeddings` 死向量检索管线**
   - Option A：补全后台块级向量写入 + ARM64 NEON 加速；
   - **Option B（推荐）**：移除 0 生产调用者的空检索死路径，聚焦 FTS5 + Trigram（额外净减 `-420` 生产 LOC）。
2. **决策点 2：Phase 2 `mlx-swift-lm` + Core ML/Core AI 打包策略**
   - **Phase 1（强烈推荐必选）**：零新增依赖、维持 2 秒 `swiftc` CLT 编译与轻量 `.dmg`，即可实现 `Ocr` `4.4×–5.3×`（流水线 `5.5×–6.5×`）、`mineru_local` `4.5×–5.4×`（热）/`5.7×–6.9×`（冷）；
   - **Phase 2（Opt-In `--features mlx-native`）**：作为独立可选发行通道，进一步推进多页 `Auto` 与公式裁切上限。
3. **决策点 3：默认引擎 `mineru_local` 的 `small_backend` 策略**
   - **Option A（推荐）**：默认改为 `auto`（Apple Silicon 装有 Torch 时走 MPS，16 GB 主机严控 `max_concurrent_windows = 1` 与水线 `0.45/0.35`，无 Torch 自动回退 ONNX），叠加 Stage 1 Vision ANE 过滤 80%+ 页面；
   - Option B：保守维持 `onnx`，仅靠 Stage 1 Vision ANE 与单页 PDF 切片提速。

---

## 后续分拆独立 Fix 的建议顺序

可严格遵循总方案 §7.1 的依赖安全波次分批开 PR / 提交：

- **Wave 0（真机基线与用例补齐）**：补齐新增 7 个压力测试夹具（Case `11`–`17`）与 M5 真机微基准。
- **Wave 1（前端减负与安全解耦）**：移除冗余基准测试 UI 与死代码，保持与后端兼容过渡。
- **Wave 2（核心基础设施与后端复用）**：收敛 `env_paths`、IPC 辅助与死代码清理，`v0.2.0` 配置升级 `"postprocess"` 兼容清洗。
- **Wave 3（OCR 3-Stage ANE+GPU 流水线 & 非 OCR 5× 文本提速）**：Swift Vision `RecognizeDocumentsRequest`、`CGPDFScanner` 粗体检测、公式局部裁切、安全 CJK 规范器、SQLite v5 外部内容 FTS5 触发器、并发翻译、MDX 惰性解码。
- **Wave 4（UI/UX 原生 macOS 重塑 & `B1`–`B30` 全量修复）**：Atelier Paper / Obsidian Ink 设计系统、原生菜单栏与窗口记忆、7 大界面精简重构与 30 项缺陷闭环。
- **Wave 5（M5 真机验收 & 可选 Phase 2 MLX/Core ML）**：跑通 17 用例结构精度、内存峰值（`< 2,750 MB` / `< 8,704 MB`）与 LOC 终审。
- **附带仓库更名清理（独立小 Fix）**：仓库所有者已从 `iF2007` 更名为 `windowsxd7`，后续建议同步更新以下文件中的旧仓库引用：
  - `crates/folio-core/src/core/updater.rs`（`DEFAULT_GITHUB_REPO` 及单测 URL）
  - `README.md`、`README.zh-CN.md`
  - `docs/RELEASE.md`
  - `LICENSE`（按需）
