# Step 0 Comprehensive Codebase Survey & OCR Optimization Analysis (`folio-mac`)

> **Executive Summary**: `folio-mac` currently comprises **80,893 total code LOC** (**44,609 production LOC** across Rust/TS/TSX/Swift/CSS/JS/HTML, **32,490 test LOC**, **3,794 script LOC**). On Apple M5 (16 GB, macOS 27.3.1), **70.5% of the entire 12-page 4-layer `Auto` wall time (3.55 s of 5.03 s)** and **>75% of `Ocr` wall time (12.20 s)** are spent in just 2–3 slow `llama-server` calls running `OvisOCR3` (`Qwen3.5-0.8B` Q4_K_M + BF16 `mmproj`) at **89.1 tok/s** without M5 Metal 4 GPU Neural Accelerators, compounded by all-or-nothing Vision escalation, redundant JPEG encode/decode churn, unused OvisOCR3 task-specific prompts (`formula_recognition`, `layout_detection`), and **~1,900+ lines of brittle hardcoded layout/paragraph/pixel heuristics + ~900 lines of cross-language Swift/Rust duplication**. Eliminating these heuristics in favor of model/framework-native layout (Apple Vision `RecognizeDocumentsRequest` + OvisOCR3 native layout/formula prompts + MLX/Metal 4 M5 or updated `llama.cpp` b10734+ with Q8_0 `mmproj` / selective crop escalation) provides a credible path to both **5×+ speedups on M5+** and **~20% structural code reduction** without syntactic golfing.

---

## 1. Observation

### 1.1 Codebase & LOC Inventory (Baseline for ~20% Reduction Target)

Measured directly across `/home/antigravity/iF2007/folio-mac` (excluding `.git`, `.agents`, `node_modules`, `target`, `dist`, `.build`, lockfiles, JSON/Markdown/TOML/YAML/binaries):

| Category / Scope | Files | Total LOC | Non-Empty LOC | Share of Total |
|---|---:|---:|---:|---:|
| **Rust production** (`.rs`, excl. `mod tests` & `tests/`) | 42 | **29,940** | — | 37.0% |
| **TypeScript/TSX production** (`.ts`/`.tsx`, excl. tests) | 60 | **13,756** | — | 17.0% |
| **Swift production** (`FolioPdfBridge.swift`) | 1 | **573** | 561 | 0.7% |
| **CSS / JS / HTML production** | 4 | **340** | 308 | 0.4% |
| **Subtotal Production Code** (`.rs/.ts/.tsx/.swift` = **44,269**) | **107** | **44,609** | — | **55.1%** |
| Rust inline `mod tests` blocks | (39 files) | **15,758** | — | 19.5% |
| Rust integration tests (`crates/folio-core/tests/*.rs`) | 6 | **5,540** | — | 6.8% |
| Frontend Vitest tests (`*.test.ts*` + `src/test/`) | 16 | **11,192** | — | 13.8% |
| **Subtotal Test Code** | **22 (+39 inline)** | **32,490** | — | **40.2%** |
| **Scripts** (`eval_ocr.py`, `generate_ocr_cases.py`, `verify_local_mac.sh`) | 3 | **3,794** | 3,421 | 4.7% |
| **Grand Total Codebase** | **132** | **80,893** | **76,440** | **100.0%** |

> **Important Baseline Note (`git show --stat f26e041` & `39c1011`)**: Commit `f26e041` (`v0.1.1-alpha.5`) already performed an aggressive **syntactic compression pass** (`-17.8%` LOC, reporting `34,381` prod LOC before subsequent features like `39c1011` added `+1,130` lines, mostly paragraph heuristics in `workspace.rs` +561 and `ocr_accel.rs` +136). A **20% reduction target** equals **~8,900 production LOC** (or **~16,180 total LOC** if test/script code is included). Because syntactic golfing is already exhausted, further reductions MUST come from **structural/architectural deletion** (heuristics, cross-language duplicates, dead/legacy paths, monolithic command boilerplate).

#### Top Production Files by Module (Largest Refactoring / Simplification Targets)

| File | Total LOC | Prod LOC | Inline Test LOC | Role / Key Observations |
|---|---:|---:|---:|---|
| `src-tauri/src/commands/workspace.rs` | 6,011 | **3,625** | 2,386 | God module: OCR routing, `build_native_flash_document` (355 LOC heuristics), batch/page parse, RAG/companion, translation, excerpts, backup/restore, MCP |
| `src-tauri/src/commands/mod.rs` | 3,973 | **2,427** | 1,546 | Settings, secrets, self-updater, MinerU installer/lifecycle, model download plumbing |
| `crates/folio-core/src/providers/ocr/postprocess.rs` | 2,314 | **1,703** | 611 | **351 LOC unsafe C FFI `macos_imageio`** (duplicates Swift), margin crop (duplicates Swift), visual grid/ink conflict, XY-cut, `BboxAligner`, CJK punctuation rewriter, native math patcher |
| `crates/folio-core/src/providers/model_hub.rs` | 2,643 | **1,505** | 1,138 | Static model registry + download/checksum/pack-sync manager |
| `crates/folio-core/src/providers/llm.rs` | 2,182 | **1,465** | 717 | Multi-provider LLM gateway & SSE parser |
| `src-tauri/src/commands/ocr_accel.rs` | 1,330 | **1,136** | 194 | Layer 1 (`detect_complex_regions`, `promote_native_headings`, `reconstruct_native_vector_table`, `try_hybrid_born_digital_parse`) + Layer 2 (`vision_page_is_zero_loss_safe`, `try_vision_ane_fast_path`) |
| `crates/folio-core/src/core/db.rs` | 1,978 | **1,122** | 856 | SQLite WAL actor + FTS5 + trigram + zstd snapshots |
| `crates/folio-core/src/providers/local_server.rs` | 1,643 | **1,101** | 542 | `ManagedLocalServer` + `LocalVlmRuntimeManager` (`llama-server` arg builder, health/idle unloader) |
| `crates/folio-core/src/engine/translate.rs` | 1,238 | **892** | 346 | LaTeX shielding, chunking, cache, LLM + Google Translate Free |
| `crates/folio-core/src/engine/memory_guard.rs` | 1,072 | **863** | 209 | Unified memory budgets & process RSS monitoring |
| `crates/folio-core/src/providers/ocr/vlm.rs` | 1,283 | **826** | 457 | `VlmOcrProfile`, `VlmOcrDriver`, SSE repeat abort, OvisOCR3 JSON/Markdown parsers |
| `crates/folio-core/src/engine/rag.rs` | 1,139 | **812** | 327 | `CFStringTokenizer` FTS tokenizer, citation validator, binary+f16 vector search |
| `crates/folio-core/src/engine/scheduler.rs` | 1,398 | **781** | 617 | `PriorityScheduler` + `persist_parse_result` |
| `src-tauri/src/pdf_bridge.rs` | 1,438 | **752** | 686 | Rust FFI wrapper + `DocHandlePool` (`MAX_HANDLES_PER_DOC = 4`) |
| `crates/folio-core/src/providers/ocr/mineru_driver.rs` | 1,079 | **748** | 331 | MinerU local/cloud HTTP driver, ZIP extractor, `docvortex.middle 2.0/2.1` parser |
| `crates/folio-core/src/engine/pdf_native.rs` | 987 | **736** | 251 | `TileCache`, `ByteLruCache`, **123 LOC `dark_filter_preserve_images`** (duplicates Swift), `encode_png_rgba` |
| `crates/folio-core/src/providers/ocr/cloud_api.rs` | 1,070 | **712** | 358 | 6 cloud OCR adapters (PaddleOCR-VL, TextIn, LlamaParse v2, Mistral 4.1, Reducto, Azure v4) |
| `crates/folio-core/src/providers/mineru.rs` | 1,121 | **619** | 502 | `MinerUManager` subprocess launcher & `config.yaml` generator |
| `src-tauri/swift-bridge/FolioPdfBridge.swift` | 573 | **573** | 0 | PDFKit/CGPDFScanner/CoreGraphics/ImageIO/Vision `RecognizeDocumentsRequest` FFI bridge |
| `src/features/settings/ServiceHub.tsx` | 1,039 | **1,039** | (2,413 ext) | Service & OCR routing settings UI |
| `src/features/settings/ProviderEditor.tsx` | 917 | **917** | — | Provider configuration editor |
| `src/features/reader/ReaderView.tsx` | 732 | **732** | (1,619 ext) | Main reader workspace |
| `src/lib/i18n/zh-CN.ts` & `en.ts` | 1,289 | **1,289** | (173 ext) | Bilingual UI strings |
| `src/lib/ipc.ts` | 645 | **645** | — | Typed Tauri IPC definitions |

---

### 1.2 End-to-End Architecture Map of OCR, PDF & Text Processing Pipeline

#### Startup & Concurrency
1. `src-tauri/src/lib.rs:191-212`: Detects host memory via `sysctl hw.memsize`, computes `vlm_par = recommended_vlm_parallel(host_mb)` (`4` for <15 GB, `6` for 15–24 GB, `8` for ≥24 GB at `local_server.rs:558-566`), creates:
   - `scheduler = PriorityScheduler::new(vlm_par + 2)` (8 on 16 GB M5)
   - `local_vlm_sem = Semaphore::new(vlm_par)` (6 on 16 GB M5)
   - `mineru_sem = Semaphore::new(1)` (strictly serial!)
   - `MacOsPdfBridge` with `DocHandlePool` capped at `MAX_HANDLES_PER_DOC = 4` (`pdf_bridge.rs:94`).
2. `src-tauri/src/parse_worker.rs:70-86`: `bootstrap_runtime` spawns `vision-warmup` thread (`folio_vision_warmup` -> 64×64 white image through `RecognizeDocumentsRequest` to serialize ANE cold compile at `FolioPdfBridge.swift:462-482`), auto-starts selected local OCR (`mineru_local` or `ovis_ocr3`), starts `run_vlm_idle_unloader` (15 s tick), and spawns `vlm_par + 2` `run_parse_worker` tasks.
3. `src-tauri/src/parse_worker.rs:371-401`: Claims jobs from `PriorityScheduler` (`P0Interactive` > `P1VisiblePage` > `P2AdjacentPreload` > `P3BackgroundIndex`). Contiguous background pages for `mineru_local` or cloud structured APIs are batched via `reparse_batch_inner` (`workspace.rs:1722-1846`); `ovis_ocr3` and visible pages run single-page via `reparse_page_inner` (`workspace.rs:1849-1967`).

#### 4-Layer Page Parse Pipeline (`reparse_page_inner` -> `parse_via_provider`, `workspace.rs:1849-2159`)
- **Pre-step (`workspace.rs:1891-1898`)**: `ocr_accel::inspect_pdf_page_once` (`ocr_accel.rs:52-95`) calls `MacOsPdfBridge::inspect_page` (`FolioPdfBridge.swift:405-425`) when `fmt == "pdf" && mode != ParseMode::Ocr && tier != Advanced`:
  - Runs `CGPDFScanner` (`FolioPdfBridge.swift:297-404`) to collect `image_rects`, `vector_rule_rects`, `vector_curve_count`, and `mathTextRects` (by matching 12 font substrings at line 277; hardcodes `is_bold: false` at line 421).
  - Extracts native lines via `PDFPage.selection(for: box)?.selectionsByLine()` (`FolioPdfBridge.swift:176-181`).
- **Layer 0 (Flash Fast-Path, `workspace.rs:1899-1903`)**: Non-manual `ParseTier::Flash` PDFs with native lines directly call `build_native_flash_document` (`workspace.rs:1056-1246`, schema `pdfkit-native-1.0`).
- **Layer 1 / 1A+ (Born-Digital Hybrid, `workspace.rs:1998-2004` -> `ocr_accel::try_hybrid_born_digital_parse`, `ocr_accel.rs:653-880`)**:
  - Skipped if `mode == Ocr`, `tier == Advanced`, `!has_valid_unicode_text`, `vector_curve_count >= 120`, or any image covers `>= 65%` of page.
  - Calls `detect_complex_regions(ins)` (`ocr_accel.rs:253-355`) to find candidate `Table`, `Formula`, `Image` rects.
  - **Layer 1A**: If `complex.is_empty()` -> `build_native_flash_document` + `promote_native_headings` (`ocr_accel.rs:358-401`, schema `folio-native-digital-1.0`).
  - **Layer 1A+**: For `Table` regions, tries `reconstruct_native_vector_table` (`ocr_accel.rs:533-627`) using `grid_bands` + `folio_pdf_extract_texts_json` (`FolioPdfBridge.swift:260-273`). Remaining `Formula`/unsolved `Table` regions (up to 5, total area `<= 0.55`, only for `ProviderProtocol::LocalVlmOcr`) are cropped via `render_region_jpeg(dpi=144, max_edge=1024, q=0.85)` and dispatched concurrently to `VlmOcrDriver::parse_region_crop` (`vlm.rs:458-487`), then merged with native prose and re-sorted via `sort_blocks_in_reading_order` (`ocr_accel.rs:403-443`).
- **Layer 2 (Apple Vision ANE Fast-Path, `workspace.rs:2010-2025` -> `ocr_accel::try_vision_ane_fast_path`, `ocr_accel.rs:976-1135`)**:
  - Only runs inside the `LocalVlmOcr` branch (`workspace.rs:2006`) and only when `tier != Advanced`.
  - For PDFs (`shared_vision == true`), `render_page_for_vlm` calls `folio_pdf_render_page_cropped_jpeg(..., dpi=120, max_edge=1536, q=0.85, autoCrop=true, recognizeVision=true)` (`FolioPdfBridge.swift:182-201`), which **renders RGBX, runs scalar margin crop, encodes JPEG, AND runs `RecognizeDocumentsRequest()` on the uncropped `r.image`**.
  - For images, `try_vision_ane_fast_path` calls `folio_vision_ocr_image_json`.
  - Validates output via `vision_page_is_zero_loss_safe` (`ocr_accel.rs:883-952`) AND decodes `img_bytes` back to grayscale in Rust via `postprocess::has_vision_ink_conflict` (`postprocess.rs:600-670`) to check `visual_table_grid` + `uncovered_ink_region`.
  - If ANY check fails -> **discards 100% of Vision results** and falls through to Layer 3!
- **Layer 3 (Local Metal VLM — `OvisOCR 3.0`, `workspace.rs:2026-2088` -> `VlmOcrDriver::parse_page_image`, `vlm.rs:366-457`)**:
  - Managed `llama-server` (`local_server.rs:606-671`, port `47140`), `OvisOCR3.Q4_K_M.gguf` (529 MB) + `OvisOCR3.mmproj-bf16.gguf` (207 MB BF16).
  - `Basic`/`Standard` send `OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT` (`max_tokens=2048`), parse via `parse_ovis_markdown_blocks` (`vlm.rs:679-768`), then assign bboxes via either `BboxAligner::align_blocks` (`postprocess.rs:1151-1246`, PDF with text layer) or `localize_markdown_blocks_from_image_bytes` (`postprocess.rs:989-1096`, XY-cut on decoded image).
  - `Advanced` sends `OVIS_OCR3_DOCUMENT_STRUCTURED_PROMPT` (`max_tokens=4096`), parses 24-category JSON via `parse_ovis_structured_blocks` (`vlm.rs:608-647`).
  - SSE stream runs `read_sse_stream_with_repeat_abort` (`vlm.rs:207-239`) to abort repetition loops early.
  - Crops detected `Image`/`Chart` blocks from PDF via `crop_vlm_image_blocks` (`workspace.rs:1320-1377`).
- **Alternative Local/Cloud Engines (`workspace.rs:2092-2158`)**:
  - `mineru_local`: HTTP `POST /v1/tasks` + `PUT` **full source PDF bytes** + poll `/v1/tasks/{tid}` + download & unpack ZIP (`mineru_driver.rs:547-646`). Runs `mineru-api` subprocess (`mineru.rs`, `small_backend: onnx`, `MINERU_CPU_NUM_THREADS=4`, `vlm_engine: llama-cpp`).
  - `mineru_cloud` + 6 cloud structured OCR APIs (`cloud_api.rs`): slice requested page(s) via `copy_pages`, upload, normalize into `ParsedDocument`.
- **Post-Processing, Persistence & Frontend Rendering**:
  - `workspace.rs:1919-1934`: Runs `normalize_single_page_blocks`, `repair_parsed_document_from_native` (`postprocess.rs:1684-1702`), and `repair_parsed_document_ocr_text` (`postprocess.rs:1551-1561`) on all non-native schemas.
  - `scheduler.rs:685-780` + `db.rs:752-813`: Compresses snapshot with `zstd` (level 3), tokenizes each block with macOS `CFStringTokenizer` + CJK bigrams (`rag.rs:59-180`), and atomically replaces `blocks`, `blocks_fts` (`unicode61`), and `blocks_trigram` (`trigram`).
  - Frontend: `OriginalPdfPane.tsx` fetches `folio://tile/{id}/{p}` (JPEG via Swift `folio_pdf_render_tile_jpeg` + `TileCache` LRU at `protocol.rs:129-185`) and overlays clickable bbox buttons; `ReflowPane.tsx` virtualizes blocks via `@tanstack/react-virtual`, renders KaTeX (`markdown.ts:50-102`), DOMPurify HTML tables, and copies via `blockCopy.ts`.

---

### 1.3 Empirical M5 Performance Baseline & Bottleneck Measurements

From `docs/OCR_BENCHMARK.md` and `tests/ocr_cases/results/*.json` (all measured on **Apple M5 `Mac17,3`**, 10 cores `4P+6E`, 16.0 GiB unified memory, macOS `27.3.1` `arm64`, 10 cases = 12 pages):

#### A. Current `v0.1.1-alpha.5` 4-Layer Pipeline (`live_single_pdf_4layer_e2e_benchmark`)
| Mode | Total Wall (12p) | Avg ms/p | Pages/min | Text Sim | Key Term Recall | Table F1 | Formula Sim | Breakdown by Layer |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| **4-Layer `Auto`** | **5.03 s** | **419.4 ms** | **143.0** | 99.31% | 69/70 (98.6%) | 1.000 | 0.996 | `02` (34.8 ms, L1A) + `04` 3p (4.0 ms, L1A+) + **`01` (1,515.8 ms, L1A+ w/ 1 VLM crop)** + 6 ANE pages `03,05,07,08,09,10` (avg 241.1 ms, 83.4–582.4 ms, ~1.45 s) + **`06` (2,032.3 ms, L3 VLM)** |
| **4-Layer `Ocr`** | **12.20 s** | **1,016.8 ms** | **59.0** | 99.51% | 70/70 (100%) | 1.000 | 0.996 | L1 bypassed -> `01` (~4.8 s VLM), `02` (~6.0 s VLM — rejected by ANE!), `06` (~2.0 s VLM) + 7 ANE pages |

#### B. Pure VLM `OvisOCR 3.0` (`ovisocr3_v0.1.1_alpha4_m5.json` & `ovisocr3_q4km_apple_silicon.json`)
- **Sequential warm (`Markdown`)**: `2,794.8 ms/p` (`21.5 p/m`), `2,523` completion tokens, **`89.1 tok/s` mean decode**, `1,306 MB` tree RSS, `479.9 ms` server cold start.
- **Sequential warm (`Structured JSON`)**: `7,270 ms/p` (`8.25 p/m`, `7,414` completion tokens — **2.94× more tokens** than Markdown).
- **Concurrent 6-slot batch (`Markdown`, 12p)**: `11,808 ms` total (**`984.0 ms/p`**, `61.0 p/m`).
- **Per-case `page_timings` from `ovisocr3_v0.1.1_alpha4_m5.json`** (crucial smoking gun):
  - `01_en_two_col_academic`: `prompt_tokens=1098` (**`prompt_ms=937.3 ms`**), `completion_tokens=486` (`predicted_ms=3,850.6 ms`, `126.0 tok/s`).
  - `02_zh_en_bilingual`: `prompt_tokens=1125` (**`prompt_ms=1,140.7 ms`**), `completion_tokens=411` (`predicted_ms=4,843.0 ms`, `84.7 tok/s`).
  - `04_multipage_reading_order` (3 pages in parallel!): **ALL 3 pages report `prompt_ms = 2,956.3–2,956.9 ms` (~3× single-page!)** and decode drops to **`61.1–68.0 tok/s`**!
  - `06_img_math_block`: `prompt_tokens=966` (`prompt_ms=814.0 ms`), `completion_tokens=146` (`predicted_ms=1,279.5 ms`, `113.3 tok/s`).

#### C. Local `MinerU 4.5.6` ONNX CPU (`mineru_4_5_6_apple_silicon_onnx.json`)
- **`basic_auto` (12p)**: `16.47 s` total (`1,073.2 ms/p` warm, `55.9 p/m`, `1,937 MB` RSS). Stage totals: `pdf.formulas` **5,212.7 ms (31.6%)**, `pdf.layout` **4,984.1 ms (30.3%)**, `model.initialize` **3,363.9 ms (20.4%)**, `pdf.ocr_recognition` **1,914.7 ms (11.6%)**, `pdf.ocr_detection` **1,108.0 ms (6.7%)**, `pdf.table_recognition` **883.9 ms (5.4%)**.
- **`basic_ocr` (12p)**: `19.47 s` total (`1,622.4 ms/p` warm, `37.0 p/m`, `2,159 MB` RSS). Stage totals: `pdf.ocr_recognition` **7,104.6 ms (36.5%)**, `pdf.layout` **5,030.0 ms (25.8%)**, `pdf.formulas` **2,179.8 ms (11.2%)**, `pdf.table_recognition` **1,719.0 ms (8.8%)**, `pdf.ocr_detection` **1,284.8 ms (6.6%)**.

---

### 1.4 Complete Audit of Hardcoded Rules, Heuristics & Cross-Language Duplication

| # | Location & Symbol | Prod LOC | Hardcoded Rules / Magic Constants | Failure Modes & Real-World Breakage |
|---|---|---:|---|---|
| **H1** | `src-tauri/src/commands/workspace.rs:892-1246`<br>`build_native_flash_document`, `is_two_column_prose_band`, `ends_with_sentence_punct`, `starts_with_list_marker`, `estimate_max_gap_ratio`, `column_max_right` | ~355 | 30+ magic thresholds: 2-col split strictly at `x=0.50` (`width<0.48`, `x1<=0.52`, `x0>=0.48`, `width>=0.55`, `x0<0.46 && x1>0.54`); `indent_ok` (`0.018`, `0.04`, `0.06`); `gap_ratio` (`0.24..0.68`, `0.57`, `0.75..1.15`, `1.35`); `short_sentence_end` (`> 16%` col width); 14-item English abbreviation list (contains dead `"et"` which can never match `last == '.'`); 10 bullet chars only; **O(N²) inner loop** calling `column_max_right` per line. | 1. **3-column / asymmetric sidebar / margin-note layouts**: scrambled reading order.<br>2. **Hanging-indent bibliographies / wrapped numbered lists** (`1. ...` with indented line 2): `x0 - prev.x0 > 0.018` shatters every item into 1-line blocks.<br>3. **1-line indented paragraphs** (`缩进两格`, standard in Chinese books) or justified paragraphs ending >84% width with zero extra vertical gap: glued into adjacent paragraphs.<br>4. **Centered headings, poetry, blockquotes, vertical CJK, RTL**: mis-merged or mis-ordered.<br>5. `get_book_native_blocks` (`workspace.rs:2162-2201`) bypasses paragraph grouping entirely. |
| **H2** | `src-tauri/src/commands/ocr_accel.rs:253-443`<br>`detect_complex_regions`, `promote_native_headings`, `sort_blocks_in_reading_order` | ~190 | `vector_rule_rects` area `<0.40`, `c>=4` or `c>=3 && w>=0.12 && h>=0.03`; math line detection (`strong>=2`, `w<0.44`, `<=48`, `h<med*0.62 \|\| h>med*1.9`); heading promotion purely by font-size ratios (`1.32`, `1.48`, `0.80`, `1.25`, `1.07`) because **`is_bold` is hardcoded `false` in `FolioPdfBridge.swift:421`**; `sort_blocks_in_reading_order` duplicates the 2-column-only `x=0.5` split. | 1. **Bold same-size headings** (very common in Chinese/academic/legal docs) never promoted.<br>2. **Borderless / 3-line booktabs tables (`三线表`)** miss `c>=4` or vertical grid rules.<br>3. **Asymmetric / 3-column layouts** scrambled.<br>4. **Inline equation text** (`x = a + b` in prose) can trigger false VLM crops or miss display equations in non-standard math fonts. |
| **H3** | `src-tauri/src/commands/ocr_accel.rs:488-648`<br>`grid_bands`, `reconstruct_native_vector_table`, `is_duplicate_text_block` | ~160 | Requires ≥3 horizontal AND ≥3 vertical cuts (`min_cov=0.35`), rejects any table with empty header cell, `<70%` fill, any math symbol, or `rowspan`/`colspan` (hardcodes `(1, 1)` spans at line 618). | Fails on **three-line academic tables (`三线表`)**, **merged-cell tables**, **sparse financial tables**, or tables containing `±`/`%`/`α`. |
| **H4** | `src-tauri/src/commands/ocr_accel.rs:883-971`<br>`vision_page_is_zero_loss_safe`, `repair_vision_identifier_spaces` | ~90 | Arbitrary Vision confidence gates (`avg_conf < 0.48`, `min_long_conf < 0.20`, `min_conf < 0.13`), **`!(cjk > 120 && v.blocks.len() > 8)` kill-switch (line 951)**, binary reject on any single Greek/math char (`α`, `β`, `λ`, `±`, `×`), and underscore-space regex patch. | **Catastrophic latency penalty**: ANY normal Chinese document (>120 chars = ~3 sentences) or page with one `±`/`λ` throws away 100% of Apple Vision's 150 ms result and re-OCRs the ENTIRE page in 4–6 s via VLM! |
| **H5** | `crates/folio-core/src/providers/ocr/postprocess.rs:534-1096`<br>`visual_table_grid`, `uncovered_ink_region`, `detect_visual_layout_regions` (XY-cut), `localize_markdown_blocks_from_image` | ~560 | 32×96 coarse ink grid (`cell_px/22`, `run>=4`, `run_ink>=80`); recursive pixel XY-cut (`depth>=5`, `bh/40`, `bw/33`, `165%` median gap); proportional character-weight rect slicing when region count != block count (`partition_weights`, `split_rect_proportionally`); table matching only when `tbls.len() == grids.len()`. | 1. **XY-cut breaks on skewed scans, overlapping/wrapped floats, L-shaped columns, shaded backgrounds, or noisy scans** (`mask` leaks across gutters).<br>2. When `tbls.len() != grids.len()`, tables lose alignment and get smeared proportionally.<br>3. `visual_table_grid` false-positives on boxed equations (`06_img_math_block.png` — noted in test at `postprocess.rs:2194`!). |
| **H6** | `crates/folio-core/src/providers/ocr/postprocess.rs:1151-1289`<br>`BboxAligner`, `interpolate_unaligned_bboxes` | ~138 | Greedy forward-only cursor token overlap (`>= 0.35`, early stop at `>= 0.85`), vertical slice fallback `[0.05, y0, 0.95, y1]`. | If one block matches a repeated footer/header line later on the page, `cur` jumps forward and **every subsequent block fails to align** and collapses to full-width vertical slices. |
| **H7** | `crates/folio-core/src/providers/ocr/postprocess.rs:1325-1702`<br>`repair_ocr_recognition_text`, `repair_inline_math_from_native` | ~378 | Unconditionally rewrites ASCII `, ; : ( )` to fullwidth `， ； ： （ ）` whenever adjacent to ANY CJK char; hardcoded `COMMON_UNITS` string; custom native-text window search written specifically for MinerU's `「。」 -> $\Gamma_{\circ\perp\circ}$` bug. | Corrupts legitimate mixed CJK + code/CLI/URL/CSV/math prose (e.g., `参数(x,y)` -> `参数（x,y）`, `配置: foo` -> `配置：foo`, `调用fn(a)` -> `调用fn(a)` vs `调用(a)`). |
| **H8** | **Cross-Language Duplication**:<br>- `postprocess.rs:58-408` (`macos_imageio` unsafe C FFI) + `423-515` (margin crop) **vs** `FolioPdfBridge.swift:42-46, 96-116`<br>- `pdf_native.rs:545-667` (`dark_filter_preserve_images`) **vs** `FolioPdfBridge.swift:117-150` (`darkFilterRgbxPreserveImages`, inconsistent bg `15,16,18` vs `26,27,30`!)<br>- `src/lib/ocrEngines.ts` (178 LOC) **vs** `core/ocr_engine.rs` (284 LOC)<br>- Inline math parsers duplicated 4×: `postprocess.rs:1291-1323`, `rag.rs:292-357`, `translate.rs:131-168, 306-352`, `src/lib/markdown.ts:65-102` | ~900+ | Identical algorithms re-implemented across Swift, Rust, and TypeScript with subtly diverging constants. | Causes **double/triple JPEG encode-decode churn** across FFI boundaries, maintenance drift, and bloated LOC. |
| **H9** | `src-tauri/swift-bridge/FolioPdfBridge.swift:491-526`<br>`runVisionDocuments` | ~36 | Iterates `tables` -> `title` -> `lists` -> `paragraphs` (destroying Vision's spatial/document flow), flattens lists into `BlockType::Text` (`ocr_accel.rs:1093-1105`), never sets `orientation`, never checks `obs.document.text.lines` for dropped code/monospace lines (known macOS 26 `RecognizeDocumentsRequest` limitation), and `ReflowPane.tsx:301` renders internal `\n` via `whitespace-pre-wrap`. | Loses list structure, forces brittle re-sorting in Rust, and risks silent line drops on code blocks (`05_img_clean_printed` needed `repair_vision_identifier_spaces`). |

---

### 1.5 Verified External Hardware & Model Capabilities (Web Research)

1. **Apple M5 GPU Neural Accelerators & Metal 4 (`machinelearning.apple.com/research/exploring-llms-mlx-m5`, `arXiv:2607.19438` BaseRT, `ggml-org/llama.cpp#27473`, `lmstudio-bug-tracker#2040`)**:
   - Apple M5 integrates dedicated **per-core GPU Neural Accelerators** (on-die matrix/tensor engines) exposed via **Metal 4 Tensor Operations (`MTLTensor` / Metal Performance Primitives)**.
   - Apple's official MLX M5 benchmarks measure **up to 4.0× faster prefill / TTFT** on M5 vs M4 (and up to **4.06× faster TTFT than `llama.cpp`** when `llama.cpp` does not execute Metal 4 tensor kernels), plus **153 GB/s** unified memory bandwidth (+28% vs M4).
   - **Critical `llama.cpp` M5 bug**: Upstream `llama.cpp` before `b10734` (PR #27461, issue #27473) failed to compile/enable the Metal 4 tensor API on M5 Macs running macOS 26.2+, silently disabling `has_tensor` or crashing. Meanwhile `folio-mac` (`local_server.rs:401-427`) prioritizes `mineru-venv`'s bundled `mineru_llama_cpp` (`0.2.4`) over newer Homebrew `llama-server`!
   - **Qwen3.5 Hybrid Architecture (`Gated DeltaNet` + Attention) on Apple Silicon**: `OvisOCR3` is built on `Qwen3.5-0.8B`. Community & blog benchmarks (`r/LocalLLaMA`, `harshit147.dev`, `huggingface.co/alexLam03/OvisOCR3-5bit-mlx`) document severe `llama.cpp` Metal slowdowns on Qwen3.5's recurrent DeltaNet layers vs MLX. Specifically, **`alexLam03/OvisOCR3-5bit-mlx`** (5-bit LLM + **8-bit vision encoder**, **628 MB**) achieves **257 tok/s** on M4 Pro (`mlx-vlm 0.8.6` / `MLX 0.33.0`) with **99.78% EN / 99.12% ZH** accuracy — nearly **3× faster decode** than `folio-mac`'s `89.1 tok/s` on M5 `llama-server`!
   - **Native Swift/C MLX & Continuous Batching**: `mlx-swift 0.32+` (with Metal 4.1 support on macOS 27), `oMLX` (Apache 2.0, `BatchGenerator` continuous batching + tiered KV cache), and `mradermacher/OvisOCR3-GGUF` (`mmproj-Q8_0` vs current 207 MB BF16 `mmproj`) exist today.
2. **OvisOCR 3.0 Official Capabilities (`huggingface.co/ATH-MaaS/OvisOCR3`, `arXiv:2610.33066v1`)**:
   - Unified 0.85B model scoring **96.74 on OmniDocBench 1.6** and **93.63 on Real5-OmniDocBench** (beating `MinerU2.5-Pro`, `PaddleOCR-VL-1.6`, `GLM-OCR`, `Qwen3.5-OCR`).
   - Supports **task-specific official prompts** currently UNUSED by `folio-mac`:
     - **`prompts/formula_recognition.txt`**: `"Output formula content only. Do not output prose, explanations..."` — directly applicable to cropped equations!
     - **Document Layout Detection prompt** (`arXiv:2610.33066v1`): returns ONLY `[bbox, category]` JSON array in natural reading order (tiny token count — no text transcription!).
     - **Pairwise Cross-Page Table Reconstruction** (`arXiv:2610.33066v1` §2.5.1) & `prompts/plain_ocr.txt`.
   - Supports configurable resolutions from `448×448` to `2880×2880`.
3. **Apple Vision `RecognizeDocumentsRequest` (macOS 26+, `developer.apple.com/documentation/vision/recognizedocumentsrequest`, WWDC25 Session 272)**:
   - Runs natively on **Apple Neural Engine (ANE)** — freeing GPU/CPU for concurrent VLM work!
   - `DocumentObservation.Container` natively provides `paragraphs` (model-grouped paragraphs, making manual line-grouping heuristics obsolete), `title`, `lists`, `tables` (with `rows`, `columns`, `cell(row:col:)`, `rowRange`, `columnRange`, `boundingRegion`), `barcodes`, `text` (`lines`, `words`, `detectedData`), and `perform(on:orientation:)`.
   - **Verified caveat (`dev.to/nivdvir`)**: `RecognizeDocumentsRequest` optimizes for prose/forms/tables and can silently drop code-like indented lines (brackets/semicolons), whereas `VNRecognizeTextRequest` captures every line indiscriminately.
4. **MinerU 4.5 (`github.com/opendatalab/MinerU`, `opendatalab.github.io/MinerU/usage/tiers/`)**:
   - On Mac, **`small_backend: torch` (MPS GPU)** is ~2× faster than 4.4 and significantly faster than ONNX CPU (`4` threads hardcoded in `mineru.rs:364-366`), while `folio.yaml` currently forces `small_backend: onnx`!
   - MinerU 4.5 also natively uses DocVortex layout confidence scoring to decide per-page when to invoke `PP-DocLayoutV4`.

---

### 1.6 Existing Test Suite & OCR Test Case Catalog

#### A. `tests/ocr_cases/` Dataset (10 CC0-1.0 Synthetic Cases, 12 Pages Total)

| Case ID | Type & Specs | Key Challenge Tested | Current 4-Layer `Auto` Path & Wall Time (M5) |
|---|---|---|---|
| `01_en_two_col_academic.pdf` | 1p PDF, 612×792 pt, digital (KaTeX + Liberation fonts), 0 images | 2-column reading order, 1 display equation, 5×3 bordered table, footer | L1A+ prose/table + **1 VLM formula crop**: **1,515.8 ms** (cold VLM start + full prompt!) |
| `02_zh_en_bilingual.pdf` | 1p PDF, 612×792 pt, digital (Liberation + CJK), 0 images | Bilingual ZH/EN, `「，」「。」「；」`, inline math (`λ, θ, ∈`), bullet list | L1A pure native: **34.8 ms** (`Ocr` mode: ~6,000 ms because ANE rejects `cjk>120`) |
| `03_scanned_en_zh_raster.pdf` | 1p PDF, 612×792.48 pt, 150 DPI JPEG-in-PDF, 0 text | Scanned ZH/EN + 4×3 bordered table | L2 Vision ANE: **582.4 ms** (worst ANE time; includes wasted JPEG encode+decode) |
| `04_multipage_reading_order.pdf` | 3p PDF, 612×792 pt, digital, 0 images | 3-page ordering, 5×3 table on p2, bullets on p3, `--pages 2` slice | L1A+ pure native (3p concurrent): **4.0 ms total (1.3 ms/p)** |
| `05_img_clean_printed.png` | 1040×671 PNG | EN prose + numbers + boxed monospace key-value block (`mineru_onnx_cpu`) | L2 Vision ANE: **~130–200 ms** |
| `06_img_math_block.png` | 1226×1153 PNG | 4 bordered display equations (fraction, sum, integral, 2×2 matrix) | L2 ANE (rejected ~200 ms) -> **L3 VLM: 2,032.3 ms** |
| `07_img_table_grid.png` | 1090×671 PNG | 6×4 bordered table + title + caption | L2 Vision ANE (`RecognizeDocumentsRequest` table): **~180–260 ms** |
| `08_img_bilingual_para.png` | 1056×656 PNG | ZH/EN 2 paragraphs + CJK corner quotes + version IDs | L2 Vision ANE: **~150–250 ms** |
| `09_img_rotated_90.png` | 671×991 PNG | 90° CW rotated bilingual text (orientation stress) | L2 Vision ANE: **~130–200 ms** |
| `10_img_low_contrast_small.jpg` | 837×379 JPG q75 | 9pt low-contrast gray-on-gray degraded photocopy stress | L2 Vision ANE: **83.4 ms** |

#### B. Automated Test & Benchmark Infrastructure
- **Rust unit tests (`folio-core`)**: 176 tests across 30 modules (`cargo test -p folio-core`).
- **Rust integration tests (`crates/folio-core/tests/`)**:
  - `ocr_cases_integration.rs` (4 tests, validates all 30 MinerU golden JSONs + `sample_profile_stages.log`)
  - `challenger_regressions.rs` (14 tests), `proxy_gateway_translate_integration.rs` (15 tests)
  - Ignored live/perf tests: `live_mineru_e2e.rs` (1), `live_ovisocr3_e2e.rs` (1), `perf_bench.rs` (6 release benches)
- **Rust desktop tests (`src-tauri`)**: 78 tests (incl. 13 macOS PDF/Vision bridge tests in `pdf_bridge.rs`, 2 layout/accel tests in `ocr_accel.rs`, 31 unit + 2 ignored live M5 E2E benchmarks `live_ovisocr3_desktop_pdf_jpeg_e2e` & `live_single_pdf_4layer_e2e_benchmark` in `workspace.rs`).
- **Frontend Vitest suite**: 185 test cases across 14 files (`npm run test`), including `blockCopy.test.ts`, `markdown.test.ts`, `ReaderFlow.test.tsx`, `ServiceHub.test.tsx`, `App.test.tsx`, `challenger.regressions.test.tsx`.
- **Scripts**: `scripts/generate_ocr_cases.py` (1,202 LOC), `scripts/eval_ocr.py` (2,290 LOC), `scripts/verify_local_mac.sh` (302 LOC).

#### C. Critical Coverage Gaps in `tests/ocr_cases/`
The 10 existing fixtures are **all clean synthetic Chrome prints with generous vertical paragraph gaps and fully-bordered grids**, completely missing the hardest real-world layout & OCR scenarios:
1. **First-line indented (`缩进两格`) Chinese/English prose with zero extra paragraph spacing** (currently causes false paragraph merges in `build_native_flash_document`).
2. **Three-line academic tables (`三线表` / booktabs) & merged-cell (`rowspan`/`colspan`) tables** (breaks `reconstruct_native_vector_table` and `visual_table_grid`).
3. **3-column magazine/newspaper & asymmetric sidebar / margin-note layouts** (breaks hardcoded `x=0.5` column splits in `workspace.rs` & `ocr_accel.rs`).
4. **Hanging-indent bibliographies & multi-line wrapped numbered/bulleted lists** (shattered by `indent_ok` in `workspace.rs:1163-1167`).
5. **Scanned 2-column academic paper with equations + embedded figure + caption** (real-world worst-case latency + selective-crop validation).
6. **Code blocks with brackets/indentation** (exposes macOS 26 `RecognizeDocumentsRequest` silent line drop).
7. **Skewed/camera-captured page & dark-background slides** (exposes margin crop & XY-cut assumptions).

---

## 2. Logic Chain

1. **Why 5×+ Speedup on M5+ Requires Attacking the VLM + Escalation Bottleneck First (Obs §1.3 & §1.5)**:
   - In 4-Layer `Auto`, **70.5% of total 12-page wall time** (`3.55 s / 5.03 s`) comes from just 2 cases (`01` = `1.52 s` for 1 equation crop, `06` = `2.03 s` for 4 equations). In `Ocr` mode, **>75% of 12.20 s** comes from 3 VLM pages (`01`, `02`, `06`).
   - Even when OvisOCR3 runs directly on M5 (`alpha4`), it gets only **`89.1 tok/s`** decode and **`937–2,956 ms`** prompt prefill on a `529 MB` Q4 model despite M5 having `153 GB/s` bandwidth (theoretical ceiling ~289 tok/s) and per-core GPU Neural Accelerators.
   - Combining Obs §1.3B and §1.5 proves the root causes: (a) `llama.cpp` bundled via `mineru-llama-cpp 0.2.4` misses M5 Metal 4 TensorOps (`llama.cpp#27473`, fixed in `b10734+`) AND suffers Qwen3.5 DeltaNet Metal regression; (b) `mmproj` is unquantized BF16 (207 MB) and serializes across concurrent slots (3× prefill penalty on `04`); (c) `parse_region_crop` uses the full 456-char Markdown prompt + `min_image_tokens=256` instead of OvisOCR3's official `formula_recognition` prompt; (d) `vision_page_is_zero_loss_safe` uses an all-or-nothing kill-switch (`cjk > 120`, single Greek char, or single uncovered ink box) that throws away 100% of Vision's 150 ms ANE work.
   - **Therefore**: Fixing the VLM runtime for M5 (MLX 5-bit/8-bit via `mlx-swift`/`oMLX` OR updated Metal-4-enabled `llama-server` b10734+ with `mmproj-Q8_0`), switching region crops to OvisOCR3's official `formula_recognition` prompt + adaptive min tokens, and replacing all-or-nothing Vision escalation with **Vision ANE + Selective VLM/MFR Region Crop** directly collapses the dominant 70–85% latency tail!
2. **Why Eliminating FFI / Image / Concurrency Churn Yields Immediate Secondary Speedups on ANE & PDFs (Obs §1.2 & §1.4 H8)**:
   - On `03_scanned_en_zh_raster.pdf` (`582.4 ms` ANE), `FolioPdfBridge.swift:188-199` runs scalar margin-crop + JPEG encode BEFORE Vision runs, and then Rust (`ocr_accel.rs:1043`) decodes that JPEG back to grayscale in `macos_imageio` just to check ink coverage — **two unnecessary full-page JPEG codecs** on every ANE-accepted PDF page!
   - Running Vision + fast Accelerate/vImage/SIMD ink-conflict check directly on the already-rendered `CGContext` RGBX buffer in Swift (and deferring JPEG encoding ONLY when Vision actually needs VLM!) eliminates both codecs AND deletes 450+ lines of duplicated unsafe Rust `macos_imageio` / margin-crop code (`postprocess.rs:58-515`).
   - Raising `DocHandlePool::MAX_HANDLES_PER_DOC` (`pdf_bridge.rs:94`) from `4` to `recommended_vlm_parallel + 2` (or CPU P-cores + 2) removes artificial contention across concurrent page workers.
   - For `mineru_local`, enabling MPS Torch (`small_backend: torch` or `auto`) on Apple Silicon per MinerU 4.5 docs (Obs §1.5.4) and avoiding full-PDF HTTP re-uploads per page (`workspace.rs:2103` -> slice pages or pass local path if supported) cuts `basic_auto`/`basic_ocr` time substantially.
3. **Why Layout / Paragraph Robustness AND ~20% Code Reduction Are Directly Aligned (Obs §1.1, §1.4 H1–H9, §1.5.2–3)**:
   - The biggest reliability bugs (Obs §1.4 H1–H7) and the biggest LOC bloat (`~1,900` prod LOC of heuristics + `~900` prod LOC of Swift/Rust/TS duplication = **~2,800 prod LOC** in OCR/PDF alone!) are the **exact same code**!
   - Specifically:
     - **On macOS 26+ (all M5+ Macs run macOS 26/27+)**: `RecognizeDocumentsRequest` (`DocumentObservation`) natively performs ANE-accelerated **paragraph segmentation, title detection, list grouping, and table cell extraction** across arbitrary multi-column layouts! Even on born-digital PDFs, running fast ANE `RecognizeDocumentsRequest` (or OvisOCR3's official lightweight **Document Layout Detection** prompt on complex/multi-column pages) yields **model-driven paragraph/column/table/heading polygons**, and then `folio_pdf_extract_texts_json` extracts 100% lossless vector Unicode text inside each model-detected region — **completely replacing** the brittle 545+ LOC of `build_native_flash_document` + `detect_complex_regions` + `promote_native_headings` + `sort_blocks_in_reading_order` + `reconstruct_native_vector_table`!
     - On scanned/VLM pages, using **Vision ANE paragraphs/tables + selective OvisOCR3 crop** (or OvisOCR3's native layout/structured output on `Advanced`) eliminates the 700 LOC of brittle pixel XY-cut (`postprocess.rs:534-1096`) and greedy cursor `BboxAligner` (`postprocess.rs:1151-1289`)!
     - Fixing `FolioPdfBridge.swift:509-522` to preserve document reading order, emit `list_item` as `BlockType::List`, cross-check `obs.document.text.lines` against dropped code lines, and extract PDF font bold/italic directly in `CGPDFScanner` replaces ad-hoc post-hoc hacks (`repair_vision_identifier_spaces`, `repair_ocr_recognition_text`'s destructive ASCII-to-CJK punctuation rewriter).
     - Combining OCR/PDF heuristic & duplicate deletion (~2,400–3,200 prod LOC) with wider codebase structural cleanup (`workspace.rs` / `commands/mod.rs` boilerplate, duplicated `ocrEngines.ts`/`defaults.ts`, redundant inline math tokenizers, dead `encode_png_rgba`/Rust dark-filter paths) puts the **~20% code reduction target (~8,900 prod LOC or ~16k total LOC)** within reach cleanly and safely.

---

## 3. Caveats

1. **Linux x86_64 Analysis Environment**: This workspace runs on Linux (`x86_64`), whereas `folio-mac` targets `aarch64-apple-darwin` (macOS 26/27 + Apple M5). No Swift, PDFKit, Vision, Core ML, Metal 4, or MLX code was compiled or executed here; all runtime timings come from committed M5 benchmark JSONs (`tests/ocr_cases/results/*.json`, `docs/OCR_BENCHMARK.md`) and published external benchmarks (`machinelearning.apple.com`, `arXiv:2607.19438`, `arXiv:2610.33066v1`, `huggingface.co/alexLam03/OvisOCR3-5bit-mlx`). All projected speedups MUST be validated on actual Apple M5 hardware via `live_single_pdf_4layer_e2e_benchmark` and `scripts/eval_ocr.py`.
2. **External URL Direct Fetch Blocked**: `read_url_content` failed due to sandbox DNS restrictions (`no such host`), so external docs were verified via `google_search` snippets (official Apple Developer docs, Apple ML Research, arXiv HTML, HuggingFace model cards, GitHub issues). Exact prompt text for `ATH-MaaS/OvisOCR3/prompts/formula_recognition.txt` and `layout_detection` should be fetched verbatim from HuggingFace/ModelScope on a connected Mac or verified in implementation.
3. **macOS Version Compatibility**: `RecognizeDocumentsRequest` requires **macOS 26.0+** (`#if compiler(>=6.2) && #available(macOS 26.0, *)`). If Folio retains macOS 14/15 support, a minimal fallback (`VNRecognizeTextRequest` or VLM) must remain intact—though M5+ Macs ship with macOS 26+ exclusively.
4. **20% Code Reduction Scope Definition**: Because `f26e041` already compressed production LOC by `-17.8%` to `34,381` (now `44,269` `.rs/.ts/.tsx/.swift` prod LOC, `80,893` total incl. `32,490` test LOC), the orchestrator/architect should clarify whether the ~20% target applies to: (a) **OCR + PDF + text processing modules** (~10,800 prod LOC -> easily reducible by **25–35% / ~2,700–3,800 LOC**), (b) **all production code** (`44,609` -> `~8,900` LOC requires non-OCR cleanup across `workspace.rs`, `commands/mod.rs`, `llm.rs`, `model_hub.rs`, and frontend settings/UI), or (c) **total repo including test boilerplate** (`80,893` -> `~16,000` LOC).
5. **MLX Packaging Trade-Off**: Shipping Python `mlx-vlm` would bloat the app bundle or add a Python dependency (which `folio-mac` deliberately avoided for OvisOCR3!). Therefore, any MLX integration should prioritize **native `mlx-swift` / `mlx-c` embedded in Swift/Rust**, OR **upgraded `llama-server` (b10734+ with Metal 4 tensor API + `mmproj-Q8_0`)**, OR **optional external `oMLX` auto-detection** — never a heavyweight Python venv requirement for the default fast path!

---

## 4. Conclusion

### Prioritized Optimization & Simplification Roadmap (M5+ 5× Speedup + Robust Layout + ~20% Code Reduction)

| Priority | Initiative | Target Bottleneck / Flaw | Expected M5+ Speedup | Layout Robustness Gain | Est. Prod LOC Delta |
|---:|---|---|---|---|---:|
| **P0** | **1. Upgrade / Native-Accelerate VLM Runtime on M5+**:<br>• Option A (Lowest risk, immediate): Ship/prefer `llama.cpp >= b10734` (PR #27461 M5 Metal 4 Tensor API fix, do NOT prefer stale `mineru_llama_cpp 0.2.4` over newer `llama-server`), switch `OvisOCR3.mmproj` from BF16 (207 MB) to **Q8_0**, tune `--image-min-tokens 64` for region crops, and pre-warm/keep resident.<br>• Option B (Max M5 performance, **3–5× VLM speedup**): Native **`mlx-swift` / `mlx-c` (Metal 4 `gemm_nax`)** in-process or Swift sidecar running **OvisOCR3 5-bit LLM + 8-bit Vision (628 MB)** (~250–300+ tok/s on M5 vs 89 tok/s today, zero HTTP/base64 copy, continuous batching + `oMLX` support). | 70.5% of `Auto` & >75% of `Ocr` wall time; 89.1 tok/s Qwen3.5 DeltaNet Metal regression + serialized BF16 ViT prefill | **3×–5× faster VLM** (`06`: `2,032 ms -> ~350–500 ms`; pure VLM `2,795 ms/p -> ~550–800 ms/p`; batch `984 ms/p -> ~200–300 ms/p`) | Neutral / better (5-bit MLX beats Q4_K_M on tables & multilingual) | `+150` to `-300` (if replacing `local_server.rs` boilerplate) |
| **P0** | **2. Replace All-or-Nothing Vision Escalation with Hybrid "ANE Base + Selective Region Crop" & OvisOCR3 Official Prompts**:<br>• Remove the `!(cjk > 120 && blocks > 8)` kill-switch (`ocr_accel.rs:951`) and single-Greek-char full-page reject.<br>• Keep Vision's ANE paragraphs/tables/lists, and send **ONLY** uncovered ink boxes / math boxes / low-conf boxes to VLM using OvisOCR3's official **`formula_recognition`** / **`table`** / **`plain_ocr`** prompt (`max_tokens=256–512`, `image-min-tokens=64`) — in parallel on GPU while ANE processes next page!<br>• Cross-check `obs.document.text.lines` / fallback `VNRecognizeTextRequest` on code-like regions so `RecognizeDocumentsRequest` never silently drops code lines. | `01` (`1,516 ms` Auto / `4,800 ms` Ocr), `02` (`6,000 ms` Ocr), `06` (`2,032 ms`), and all scanned academic pages | **5×–15× on mixed/scanned academic pages** (`Ocr` 12p: `12.20 s -> ~1.5–2.2 s`; `Auto` 12p: `5.03 s -> ~0.8–1.1 s`, **~5× end-to-end!**) | Major: eliminates `cjk>120` cliff & preserves native Vision paragraphs/tables/lists everywhere | **-250 to -400 LOC** (`vision_page_is_zero_loss_safe`, `repair_vision_identifier_spaces`, duplicate retry logic) |
| **P0** | **3. Model-Driven Layout & Paragraph Segmentation (Kill Brittle Heuristics)**:<br>• **On born-digital PDFs**: Stop using 545+ LOC of hardcoded 2-col `x=0.5` / gap-ratio / indent heuristics (`build_native_flash_document`, `detect_complex_regions`, `promote_native_headings`, `reconstruct_native_vector_table`). Instead:<br>  (a) Extract font `is_bold` + exact font size in `CGPDFScanner` (`FolioPdfBridge.swift:284-425`) for zero-latency Flash, AND<br>  (b) For `Basic`/`Standard`, run **ANE `RecognizeDocumentsRequest`** (or **OvisOCR3 native Document Layout Detection prompt** on complex layouts) to get model-native paragraphs, multi-column reading order, headings, lists, and tables, then map lossless born-digital PDFKit Unicode text (`folio_pdf_extract_texts_json` / line containment) into those model regions!<br>• **On scanned pages**: Preserve Vision `DocumentObservation` structural order + `BlockType::List` + `<th>` headers; eliminate XY-cut pixel heuristics (`postprocess.rs:534-1096`) and destructive ASCII->CJK punctuation rewriter (`postprocess.rs:1325-1702`, keep only minimal whitespace/math-safe normalization). | Brittle paragraph merging (`39c1011` +697 LOC!), 3-col/sidebar/hanging-indent/indented-CJK/booktabs breakage, XY-cut noise sensitivity | Slightly faster on scanned/complex; ~80–120 ms ANE layout on digital Standard (pipelined across 8 workers -> ~15–20 ms/p amortized!) | **Transformative**: handles 1/2/3+ columns, sidebars, indented CJK (`缩进两格`), hanging indents, booktabs tables, lists, captions, footers natively via ML | **-1,400 to -1,900 prod LOC** |
| **P1** | **4. Zero-Copy Swift Render-to-Vision & Deduplicate Swift/Rust Image Pipelines**:<br>• Run `RecognizeDocumentsRequest` + fast **Accelerate/vImage/SIMD** ink-coverage & margin-crop check directly on the in-memory `CGContext` RGBX buffer in Swift; encode JPEG **lazily ONLY when VLM escalation actually triggers**.<br>• Delete Rust `postprocess.rs:58-408` (`macos_imageio` unsafe C FFI), `postprocess.rs:423-515` (duplicate margin crop), and `pdf_native.rs:545-667` (duplicate `dark_filter_preserve_images`; unify dark palette in Swift with vImage/SIMD).<br>• Scale `DocHandlePool::MAX_HANDLES_PER_DOC` (`pdf_bridge.rs:94`) to `vlm_par + 2` (8 on M5 16 GB) and pipeline ANE + GPU stages concurrently. | Eliminates 2–3 redundant JPEG encode/decode cycles per page (`03`: `582 ms -> ~180 ms`), frees CPU, cuts FFI copies | **1.5×–2.5× faster Layer 2 ANE PDF path** + higher multi-page scaling | Fixes light/dark palette mismatch (`15,16,18` vs `26,27,30`) and EXIF orientation handling | **-600 to -850 prod LOC** |
| **P1** | **5. Core ML / ANE Specialized Math Formula Recognizer (Optional Accelerator for `01` & `06`)**:<br>• Convert lightweight MFR (`PP-FormulaNet_plus-M` / `UniMERNet` / `TexTeller`) to Core ML FP16/INT8 running on ANE, or use OvisOCR3 `formula_recognition` prompt on MLX M5 Metal 4.<br>• For `mineru_local`: default `small_backend: auto` / `torch` (MPS) on Apple Silicon per MinerU 4.5 docs (~2× faster than ONNX CPU) and avoid uploading full multi-page PDF bytes on single-page reparses (`workspace.rs:2103`). | `01` (1 eq) & `06` (4 eqs) + MinerU ONNX CPU bottleneck (`pdf.formulas` 31.6%, `pdf.layout` 30.3%) | **2×–4× faster MinerU Basic**; **<150 ms per equation** on M5 | High LaTeX fidelity | Neutral |
| **P2** | **6. Codebase-Wide Structural Consolidation (to Hit Full ~20% Repo Reduction)**:<br>• Unify 4 duplicated inline-math/LaTeX scanners (`postprocess.rs`, `rag.rs`, `translate.rs`, `markdown.ts` -> 1 shared Rust scanner + clean TS tokenizer).<br>• Generate or fetch `ocrEngines.ts` / `defaults.ts` descriptors from Rust IPC instead of mirroring `ocr_engine.rs` / `presets.rs`.<br>• Split & slim monolithic `workspace.rs` (3,625 prod LOC) and `commands/mod.rs` (2,427 prod LOC) by extracting shared HTTP/route/DB CRUD helpers and deleting obsolete pre-v0.2 migration/compat branches.<br>• Add 6–8 real-world layout stress fixtures to `scripts/generate_ocr_cases.py` (indented CJK, 3-line booktabs, 3-col/sidebar, hanging-indent refs, scanned 2-col w/ equations, code block) and prune fixture-overfit test boilerplate. | Remaining LOC bloat + test suite blind spots | Faster builds & lower binary size | Prevents future regressions on real-world books & papers | **-2,000 to -4,000 prod LOC** (plus test deduplication if counted) |

**Projected Net Impact on Apple M5 (16 GB)**:
- **4-Layer `Auto` (12p)**: `5.03 s` (`419 ms/p`, `143 p/m`) -> **`~0.8–1.0 s` (`~65–85 ms/p`, `700+ p/m`)** — **~5×–6× faster!**
- **4-Layer `Ocr` (12p)**: `12.20 s` (`1,017 ms/p`, `59 p/m`) -> **`~1.5–2.2 s` (`~125–185 ms/p`, `325–480 p/m`)** — **~5.5×–8× faster!**
- **Pure VLM / Dense Scanned Academic (12p batch)**: `984 ms/p` (`61 p/m`) -> **`~200–300 ms/p` (`200–300 p/m`)** — **~3.5×–5× faster!**
- **OCR/PDF Production LOC**: ~`10,800` -> ~`7,200–7,800` (**-28% to -33%** in OCR/PDF core; paired with P2 consolidation, achieves **~20% overall production LOC reduction**).

---

## 5. Verification Method

All claims above can be independently verified via the following commands and file inspections:

1. **Verify exact LOC baseline (Linux or macOS)**:
   - Run the AST/regex LOC counter over `crates/folio-core/src`, `src-tauri/src`, `src-tauri/swift-bridge`, `src`, `scripts` splitting Rust files at `^mod tests` / `crates/folio-core/tests/` and TS files at `*.test.ts*` / `src/test/`.
   - Expected baseline: **80,893 total LOC** = **44,609 prod** (`29,940` Rust + `13,756` TS/TSX + `573` Swift + `340` CSS/JS/HTML) + **32,490 test** (`15,758` Rust inline + `5,540` Rust integration + `11,192` TS/TSX) + **3,794 scripts**.
2. **Verify code locations & heuristics cited**:
   - Inspect `src-tauri/src/commands/workspace.rs:892-1246, 1849-2159` (`build_native_flash_document`, `reparse_page_inner`, `parse_via_provider`)
   - Inspect `src-tauri/src/commands/ocr_accel.rs:253-648, 883-1135` (`detect_complex_regions`, `promote_native_headings`, `reconstruct_native_vector_table`, `vision_page_is_zero_loss_safe`, `try_vision_ane_fast_path`)
   - Inspect `src-tauri/swift-bridge/FolioPdfBridge.swift:96-201, 277-425, 491-526` (`detectMarginCropRgbx`, `darkFilterRgbxPreserveImages`, `encodeJpegRegion`, `folio_pdf_inspect_page_json`, `runVisionDocuments`)
   - Inspect `crates/folio-core/src/providers/ocr/postprocess.rs:58-515, 534-1096, 1151-1702` (`macos_imageio`, `visual_table_grid`, `uncovered_ink_region`, `detect_visual_layout_regions`, `BboxAligner`, `repair_ocr_recognition_text`)
   - Inspect `crates/folio-core/src/providers/ocr/vlm.rs:96, 366-488` (`OVIS_OCR3_PROFILE`, `parse_page_image`, `parse_region_crop`)
   - Inspect `crates/folio-core/src/providers/local_server.rs:401-427, 606-671` (`resolve_llama_server_binary_in`, `build_llama_server_args`)
   - Inspect `crates/folio-core/src/engine/pdf_native.rs:545-667` (`dark_filter_preserve_images`)
   - Inspect `src-tauri/src/pdf_bridge.rs:94` (`MAX_HANDLES_PER_DOC = 4`)
3. **Verify baseline empirical M5 benchmark numbers**:
   - Inspect `docs/OCR_BENCHMARK.md` and `tests/ocr_cases/results/{ovisocr3_v0.1.1_alpha4_m5,ovisocr3_q4km_apple_silicon,mineru_4_5_6_apple_silicon_onnx}.json`.
4. **Verify regressions & new M5 benchmarks after implementation (on Apple M5 Mac)**:
   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test -p folio-core
   cargo test -p folio-mac --lib
   npm run typecheck && npm run test
   # Live M5 4-layer E2E benchmark (Auto + Ocr across all cases):
   cargo test --release -p folio-mac --lib live_single_pdf_4layer_e2e_benchmark -- --ignored --nocapture
   # Live OvisOCR3 / MLX accuracy & throughput harness:
   ~/mineru-venv/bin/python scripts/eval_ocr.py --engine ovis_ocr3 --modes markdown,structured
   ```
5. **Invalidation Conditions**:
   - If `mineru-llama-cpp` on the target M5 Mac is upgraded to a `llama.cpp >= b10734` build that already activates Metal 4 TensorOps and resolves the Qwen3.5 DeltaNet regression, re-measure `llama-server` vs `mlx-swift` before committing to an MLX runtime rewrite.
   - If macOS 15 support is required as a hard product constraint, keep a lean non-heuristic fallback (VLM / `VNRecognizeTextRequest`) when `RecognizeDocumentsRequest` is unavailable.
