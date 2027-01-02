# Handoff Report — `teamwork_preview_challenger_r1_1` (Hard Handoff)

- **Role**: Adversarial Challenger — M5+ OCR Performance Math, Hardware/Model Feasibility & Layout Edge-Case Stress Tester
- **Target Reviewed**: `/home/antigravity/iF2007/folio-mac/.agents/teamwork/orchestrator_main_gen2/ONESHOT_OPTIMIZATION_PLAN.md`
- **Handoff Type**: **Hard** (All 4 adversarial targets empirically probed; repository working tree unmodified; all self-created temp probe directories removed)

---

## Challenge Summary

**Overall risk assessment**: **HIGH** (1 Critical physics violation, 6 High latency/correctness/RAM contradictions, 4 Medium edge-case/accounting gaps, 1 Low arithmetic slip).

The plan's baseline benchmark extraction, source-code line citations, and overall 3-stage architecture are well-grounded, and its Qwen3.5-0.8B F16 KV cache memory math is fundamentally safe. However, empirical probing against the raw committed JSON benchmarks, M5 `153 GB/s` memory-bandwidth physics, and Rust/Swift source code exposed **concrete mathematical impossibilities, hidden regressions, broken test contracts, and internal RAM contradictions** that MUST be corrected before user sign-off.

---

## 1. Observation

All observations below were produced directly from Python verification scripts and `view_file` / `rg` inspections against `/home/antigravity/iF2007/folio-mac`:

### 1.1 Benchmark Ground-Truth Cross-Check (Target 1)
1. **18/18 primary raw baseline numbers & 14/14 code line citations match disk verbatim**:
   - `docs/OCR_BENCHMARK.md`: `5.03 s` (`419.4 ms/p`, line 48), `12.20 s` (`1,016.8 ms/p`, line 49), `01`: `1,515.8 ms`, `02`: `34.8 ms`, `04`: `4.0 ms`, `06`: `2,032.3 ms`, `03, 05, 07..10`: `83.4 to 582.4 ms` (`241.1 ms/p` mean, line 53); warm Apple Vision ANE: `82 to 263 ms/p (scan with table 351 to 582 ms)` (line 15); `perf_bench`: `hybrid_retrieve` `p50 0.45 ms`, `search_vectors_two_stage` `p50 0.33 ms`, `epub_extract_chapter_at` `0.17 ms/ch`, `mdx_lookup` `656,437 lookups/s` / `3.85 ms` open (lines 71–74).
   - `tests/ocr_cases/results/ovisocr3_v0.1.1_alpha4_m5.json`: `concurrent_batch.total_wall_ms = 11807.99` (`984.0 ms/p`), `total_wall_ms = 36443.59`, `total_completion_tokens = 2523`, `mean_decode_tok_s = 89.1`, `max_server_peak_rss_mb = 1203.36`, `server_rss_after_load_mb = 1111.3`; Case `04` 3-page `prompt_ms` = `[2956.9, 2956.6, 2956.3]` (lines 419, 428, 437); Case `01` `comp_tok = 486`, `prompt_tok = 1098`, `prompt_ms = 937.3`, `pred_ms = 3850.6`, `tok_s = 126.0`; Case `02` `comp_tok = 411`, `prompt_ms = 1140.7`; Case `06` `comp_tok = 146`, `prompt_tok = 966`, `prompt_ms = 814.0`, `pred_ms = 1279.5`; sum across all 12 pages: `prompt_tok = 9555`, `comp_tok = 2523`.
   - `tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json`: `basic_auto.total_wall_ms = 16473.35`, `basic_auto.avg_ms_per_page_warm = 1073.24`, `basic_auto.stage_totals_ms["model.initialize"] = 3363.88` (of which `3220.66 ms` occurred on Case `01`, `wall_ms = 4667.73`), `basic_auto.stage_totals_ms["pdf.layout"] = 4984.1` (`415.3 ms/p`), `basic_auto.max_peak_tree_rss_mb = 1936.84` (`1,937 MB`); `basic_ocr.total_wall_ms = 19468.69`, `basic_ocr.max_peak_tree_rss_mb = 2158.92` (`2,159 MB`); Case `06` `basic_auto` `wall_ms = 1712.03` (`pdf.layout = 397.8 ms`, `pdf.formulas = 1003.3 ms`), `basic_ocr` `wall_ms = 1578.59`; Case `01` `basic_ocr` `wall_ms = 3922.32`.
   - `tests/ocr_cases/results/mineru_4_5_6_apple_silicon_standard_simple.json`: `max_peak_tree_rss_mb = 1913.77` (`1,914 MB`).
   - `crates/folio-core/src/engine/memory_guard.rs:11`: `pub const DEFAULT_APP_SAFE_LIMIT_MB: u32 = 8_704;`.
   - All 14 cited code lines (`config/folio.yaml:15`, `engine_config.rs:11,88`, `mineru.rs:288`, `mineru_driver.rs:607`, `local_server.rs:544,644`, `vlm.rs:96`, `ocr_accel.rs:951`, `FolioPdfBridge.swift:421`, `pdf_bridge.rs:94`, `model_hub.rs:163,180,208`) verified verbatim.
2. **Exact Arithmetic Discrepancies in Plan Tables**:
   - §3.5A **Phase 1 rows**: `300 + 15 + 230 + 25 + 120 + 360 + 150 + 115 + 120 + 80 = 1,515 ms` (exact match to `~1,515 ms`).
   - §3.5A **Phase 2 rows**: `165 + 15 + 220 + 25 + 120 + 190 + 150 + 115 + 120 + 80 = 1,200 ms`, **NOT `~1,210 ms`** (a `-10 ms` discrepancy propagated into §1.1, §3.5A, and §3.5B).
   - §3.5A **Baseline rows**: `1515.8 + 34.8 + 582.4 + 4.0 + 170 + 2032.3 + 200 + 180 + 160 + 83.4 = 4,962.7 ms`, missing **`70.8 ms`** relative to `docs/OCR_BENCHMARK.md:53` (`34.8 + 4.0 + 1515.8 + 6 × 241.1 + 2032.3 = 5,033.5 ms`), because the 6 ANE cases' estimated figures average `229.3 ms/p` instead of the documented `241.1 ms/p`.
   - §3.1 #1: `(1515.8 + 2032.3) / 5033.5 = 70.49%` (Plan writes `70.6%`).

### 1.2 Physics & Bandwidth Observations (Target 2)
1. **Autoregressive Decode Lower Bound on M5 (`153 GB/s`)**:
   - Plan §3.2 line 126 explicitly states `OvisOCR3-5bit-mlx` decode throughput on M5 (`153 GB/s`) is `~145–160 tok/s`.
   - Case `01_en_two_col_academic` in `ovisocr3_v0.1.1_alpha4_m5.json` requires **`486` sequential autoregressive output tokens** (`02` requires `411`; LPT 6-slot makespan across all 12 pages = `486` sequential decode steps).
   - Even with zero prefill/ViT overhead and zero multi-slot degradation, `486 / 160 = 3,037.5 ms` (`3.04 s`) and `486 / 145 = 3,351.7 ms` (`3.35 s`) — strictly exceeding Plan §1.1 / §3.5B's Phase 2 Pure VLM 6-slot projection of **`~2,100–2,600 ms` (`4.5×–5.6×`)**.
2. **Case `04` Vision ANE Latency**:
   - Plan §3.5A line 225 claims Case `04` (`4.0 ms` baseline) runs Vision ANE on p2's table in **`18 ms`** (`p1/p3 6ms, p2 18ms -> ~25 ms`).
   - `docs/OCR_BENCHMARK.md:15` measures warm Vision `RecognizeDocumentsRequest` on M5 at `82 to 263 ms/p` (and Plan §3.2/§3.4/§3.5A themselves cite `75–210 ms/p`, `60–110 ms`, `83.4 ms` for tiny Case `10`, and `145 ms` for table Case `07`).
3. **Case `03` Vision ANE Overhead**:
   - `docs/OCR_BENCHMARK.md:15` measures warm Vision `RecognizeDocumentsRequest` on a scan with table at **`351 to 582 ms`**.
   - Plan §3.1 #3 states double JPEG encode/decode wastes **`15–40 ms/page`**, yet §3.5A line 224 projects Case `03` dropping from **`582.4 ms -> ~230 ms`** (`-352.4 ms`, `2.5×`).
4. **Case `06` Phase 1 Serialized `mtmd` Crops**:
   - Plan §3.1 Killer 4 proves `llama-server`'s `mtmd` vision encoding is strictly serialized across slots (`04` 3-page `prompt_ms = 2,956 ms`).
   - Plan §3.5A line 227 sends **4 separate crops** to `llama-server` (`formula_recognition.txt` = `898 B` ≈ `220` tokens + `min_tok=32`), yet projects all 4 serialized ViT encodes + 4-slot ~35–45-token decode to complete in **`280 ms` total** (`360 ms` end-to-end).

### 1.3 Codebase & Layout Edge-Case Observations (Target 3)
1. **`repair_prose_into` Callers, Tests & Ground-Truth Dependency**:
   - `crates/folio-core/tests/challenger_regressions.rs:997-1041` calls `repair_parsed_document_ocr_text(&mut doc)` and asserts `blocks[4].text.contains("，得到结果（如图 1 所示）")`.
   - `crates/folio-core/src/providers/ocr/postprocess.rs:1865-1934` asserts verbatim OCR fixes for Case `08` (`「;」 -> 「；」`, `ONNX Runtime1.32.0 -> ONNX Runtime 1.32.0`, `如Q8_0 -> 如 Q8_0`, `在16GB内存 -> 在 16GB 内存`) and Case `03` (`编号:SCAN-2026-03;精度` -> `编号：SCAN-2026-03；精度`, `(CER)` -> `（CER）`).
   - `crates/folio-core/tests/live_mineru_e2e.rs:228,312` calls `repair_parsed_document_ocr_text`.
   - `tests/ocr_cases/results/ovisocr3_v0.1.1_alpha4_m5.json` Case `08` (Python `eval_ocr.py`, no Rust `repair_prose_into`) records `"key_terms": {"found": 8, "total": 9, "missing": ["「；」"]}` (overall `68/70`), whereas Rust 4-layer WITH `repair_prose_into` achieves `70/70` (`docs/OCR_BENCHMARK.md:48-49`).
   - Python simulation of `postprocess.rs:1373-1421` (`repair_prose_into`) confirms Plan Case `16`'s `"调用 parse_page(x, y)"` and `"访问 https://folio.app/v2:8080 查看状态"` are **UNCHANGED**; only CJK-adjacent ASCII punctuation like `"调用(x, y)函数"` or `"配置地址:https://..."` is mutated, and `postprocess.rs:1536-1541` already skips `BlockType::Code`/`CodeBody`/`AlgorithmBody`/`Equation`/`$...$`/`<code>`/`<pre>`.
2. **Case `02` `Ocr`-Mode Rejection Root Cause**:
   - `tests/ocr_cases/gt/02_zh_en_bilingual.json:12` contains `bbox ∈ [0, 1]`, `λ = 0.01`, and `θ`.
   - `src-tauri/src/commands/ocr_accel.rs:97-104` (`is_math_char`) matches `∈` (`U+2208 ∈ 0x2200..=0x22FF`) and `λ`/`θ` (`U+03BB`/`U+03B8 ∈ 0x0391..=0x03C9`).
   - `ocr_accel.rs:945-951` executes `if is_math_char(ch, true) { return false; }` at **line 946 BEFORE `!(cjk > 120 && v.blocks.len() > 8)` at line 951**. Similarly, Case `12`'s table cells (`±0.4%`, `α`) match `has_math_text` at `ocr_accel.rs:925`.
3. **PDFKit `selectionsByLine()` vs `IoA >= 0.5` Fusion**:
   - `src-tauri/swift-bridge/FolioPdfBridge.swift:176-180` uses `page.selection(for: box)?.selectionsByLine()`. On 2-column pages, horizontal lines at matching Y can span `[0.08, 0.92]`; against a column polygon `[0.08, 0.48]`, `IoA = 0.40 / 0.84 = 0.476 < 0.50`, dropping the line from BOTH columns. Meanwhile `folio_pdf_extract_texts_json` (`FolioPdfBridge.swift:260-273`) already supports direct `page.selection(for: rect)` queries.
4. **Build Break from Unlisted Test Callers**:
   - Plan §3.7 row 11 deletes `dark_filter_preserve_images` and `encode_png_rgba` from `pdf_native.rs` and `folio-core/src/lib.rs`, but `crates/folio-core/tests/perf_bench.rs:17,279,283`, `src-tauri/src/pdf_bridge.rs:946,953,956`, and `crates/folio-core/src/providers/ocr/postprocess.rs:2216` still import and call them.

### 1.4 RAM & Concurrency Observations (Target 4)
1. **Qwen3.5-0.8B F16 KV Cache + DeltaNet + `--cache-ram`**:
   - `local_server.rs:567-574`: `recommended_vlm_ctx(6) = 12_288`, `recommended_vlm_ctx(8) = 16_384`; `local_server.rs:631-649` passes `--kv-unified` and `--cache-ram 512` (16 GB) / `1024` (≥24 GB).
   - Exact KV math for Qwen3.5-0.8B (6 GQA layers, 2 KV heads, `head_dim=256`, shared `ctx` across slots under `--kv-unified`):
     - `ctx=12288`: F16 KV = **`144.0 MiB`** vs Q8_0 KV = **`76.5 MiB`** (delta = **`+67.5 MiB`**).
     - `ctx=16384`: F16 KV = **`192.0 MiB`** vs Q8_0 KV = **`102.0 MiB`** (delta = **`+90.0 MiB`**).
     - 18 Gated DeltaNet recurrent states: `18 × 16 × 128 × 128 × 4 B = 18 MiB/slot` (`108 MiB` at `p=6`, `144 MiB` at `p=8`).
     - Under `--cache-ram 512` saturation on long books, `llama-server` RSS rises from `~1,204 MB` to `~1,650–1,750 MB` (total app tree `~2,300–2,550 MB`, still `> 6.1 GB` below `8,704 MB`, though potentially touching Wave 5's `< 2,500 MB` gate).
2. **`mineru_local` Torch MPS Window Contradiction & Watermark**:
   - Plan §1.2 Decision 3 & §3.2 line 129 specify **2 concurrent windows** on 16 GB Torch MPS, whereas Plan §3.6B line 53 budgets RAM for **`Torch MPS 1 窗口`** (`~5,040–5,634 MB`) and `crates/folio-core/src/providers/mineru.rs:286` defaults to `max_concurrent_windows: 1`.
   - `crates/folio-core/src/providers/mineru.rs:375-376` sets `PYTORCH_MPS_HIGH_WATERMARK_RATIO=0.7` (`11,468 MB` on 16 GB!) and `LOW=0.6` (`9,830 MB`), untouched by the plan.

---

## 2. Logic Chain & Prioritized Challenges

### [CRITICAL] Challenge 1 — Phase 2 Pure VLM 6-Slot Batch (`~2,100–2,600 ms`, `4.5×–5.6×`) Violates Autoregressive Lower Bound
- **Assumption challenged**: Plan §1.1 & §3.5B project `OvisOCR3-5bit-mlx` on M5 (`153 GB/s`) completes all 12 full pages in `2,100–2,600 ms` (`175–217 ms/p`).
- **Attack scenario (from Obs §1.1 & §1.2 #1)**: Case `01` requires `486` sequential autoregressive tokens. At the plan's own cited M5 decode rate (`145–160 tok/s`, §3.2 line 126), decoding Case `01` alone takes `486 / 160 = 3,038 ms` to `486 / 145 = 3,352 ms` — **before** encoding and prefilling `9,555` prompt tokens across 12 pages (`>= 1.2–2.0 s` even with 4× M5 NAX speedup over `alpha4`'s `8.11 s` total ViT+prefill) and before accounting for `mlx-swift-lm` lacking continuous multi-slot VLM batching (sequential `2,523 / 160 = 15.8 s`!).
- **Blast radius**: Overpromises a `4.5×–5.6×` Pure VLM speedup to the user that cannot physically be delivered on M5 `OvisOCR3-5bit-mlx`, guaranteeing Phase 2 verification failure in Wave 5 / Phase 2 acceptance.
- **Mitigation**: Revise Phase 2 Pure VLM `OvisOCR3-5bit-mlx` M5 estimate to **`~4.2–5.5 s` (`2.1×–2.8×`) with batched decode** (explicitly noting single-stream `mlx-swift-lm` needs batched generation or stays sequential, and that `~3.2–3.8 s` requires `PaddleOCR-VL-1.8`'s 0.3B decoder once `mlx-swift-lm#101` lands). Clarify that the 5×+ user speedup is delivered by the **3-Stage ANE+Selective-Crop pipeline** (`Ocr` / `mineru_local` / multi-page `Auto`), NOT full-page Pure VLM decode.

### [HIGH] Challenge 2 — Case `04` (`18 ms` Vision ANE) Contradicts M5 ANE Wall Times & Masks a 22×–39× Regression
- **Assumption challenged**: Plan §3.5A line 225 claims running Vision ANE on Case `04` p2 takes `18 ms`, yielding `~25 ms` total (`4.0 ms -> ~25 ms`).
- **Attack scenario (from Obs §1.2 #2)**: `docs/OCR_BENCHMARK.md:15` and Plan §3.2/§3.5A prove warm Vision ANE dispatch + table recognition takes **`75–210 ms/p`** (`83.4 ms` minimum on tiny Case `10`, `145 ms` on table Case `07`). Running Vision ANE on `04` p2 takes **`~85–150 ms`**, turning `4.0 ms` into `~90–155 ms` (**22×–39× slower**), adding `+65–130 ms` to sequential `Auto`.
- **Blast radius**: Severe silent latency regression on fast born-digital PDFs with standard ruled tables, plus understated `Auto` sequential sum.
- **Mitigation**: Either (a) keep a tiny deterministic Stage 0 fast-path when `CGPDFScanner` detects a clean closed orthogonal vector grid (preserving `04` at **`~4–8 ms`**) and route **only borderless/3-line booktabs tables** (no closed vertical rules) to Vision ANE, OR (b) transparently report `04` as `4.0 ms -> ~90–140 ms` (`0.03×–0.04×`) as an intentional robustness trade-off and update the `Auto` sum.

### [HIGH] Challenge 3 — `mineru_local` Cold-vs-Warm Inflation, Missing Fallback Cost, and Phase 2 Mutual-Exclusion Contradiction
- **Assumption challenged**: Plan §1.1 & §3.5B project `mineru_local` `basic_auto` drops from `16,473 ms -> ~1,550–1,850 ms` (Ph1, `8.9×–10.6×`) -> `~1,200–1,450 ms` (Ph2, `11.4×–13.7×`).
- **Attack scenario (from Obs §1.1 #1)**:
  1. `16,473 ms` includes **`3,364 ms`** cold `model.initialize`; warm baseline is **`12,879 ms`**.
  2. With `ovis_ocr3` stopped (§3.6B mutual exclusion), Cases `01` and `06` escalate to `mineru_local`'s full-page Python pipeline (no selective formula crop API). Warm ONNX took `~1,447 ms` (`01`) + `1,712 ms` (`06`); even with 2× Torch MPS speedup (`~700 + 850 = 1,550 ms`) plus 8 ANE cases (`~855–1,100 ms`), realistic Phase 1 `basic_auto` is **`~2.40–2.85 s`** (`~4.5×–5.4×` vs warm, `~5.8×–6.9×` vs cold).
  3. Phase 2 adds `mlx-swift-lm` (`OvisOCR3-5bit-mlx`) and Core ML `PP-DocLayoutV4`, neither of which runs inside `mineru_local`'s Python server — so Phase 2 cannot cut `mineru_local` by an additional `350–800 ms`!
- **Blast radius**: Unverifiable Phase 1/2 `mineru_local` speedup targets and architectural confusion over which engine handles escalated formula pages.
- **Mitigation**: Report both cold (`16.47 s`) and warm (`12.88 s`) `mineru_local` baselines; set realistic Phase 1 `basic_auto` to **`~2.4–2.9 s`** (`~4.5×–5.4×` warm / `~5.7×–6.9×` cold) and `basic_ocr` to **`~3.0–3.8 s`** (`~5.1×–6.5×`); remove the unsupported Phase 2 speedup on `mineru_local` (or explicitly state that Phase 2 replaces `mineru_local` with `mlx-swift-lm` for formula crops).

### [HIGH] Challenge 4 — Case `03` (`582.4 -> 230 ms`) & Case `06` Phase 1 (`280 ms` for 4 crops) Underestimate Residual Wall Time
- **Assumption challenged**: Plan §3.5A claims removing JPEG roundtrip cuts Case `03` by `352 ms` (`582.4 -> 230 ms`) and 4 serialized `mtmd` formula crops in `llama-server` finish in `280 ms` on Case `06`.
- **Attack scenario (from Obs §1.2 #3–#4)**:
  - `docs/OCR_BENCHMARK.md:15` measures Vision ANE itself at `351–582 ms` on scan-with-table (`03`); removing `15–40 ms` JPEG + `~15–25 ms` scalar crop yields **`~350–520 ms`**, not `230 ms`.
  - On Case `06`, 4 separate crops incur **4 serialized `mtmd` ViT encodes** (`~240–320 ms` even with `mmproj-Q8_0` + `min_tok=32` + ~220-tok `formula_recognition.txt` prompt) PLUS 4-slot ~40-token decode (`~330–400 ms`), totaling **`~500–700 ms`** (`~570–770 ms` end-to-end, vs `360 ms`).
  - Re-summing Phase 1 `Auto` with realistic `03`/`04`/`06` gives **`~1,950–2,350 ms`** (`~2.1×–2.6×` sequential, `~2.8×–3.5×` pipelined) rather than `1,515 ms` (`3.3×`).
- **Blast radius**: Sets overly tight Wave 2 / Wave 5 acceptance expectations on M5 hardware.
- **Mitigation**: Update `03` (`~350–500 ms`), `06` Phase 1 (`~550–700 ms`, or note batching/merging adjacent formulas or using `mlx-swift-lm` in Phase 2), and adjust the Phase 1 `Auto` sequential estimate band to **`~1.85–2.25 s`** (`2.2×–2.7×` sequential; `~1.35–1.65 s` / `3.0×–3.7×` pipelined).

### [HIGH] Challenge 5 — Deleting `repair_prose_into` Breaks Existing Tests & Regresses Case `03`/`08` (`KeyTerms 70/70 -> 68/70`)
- **Assumption challenged**: Plan §3.4 line 207 & §3.7 row 5 delete `repair_prose_into` (`-237 LOC`) while keeping the §3.5A acceptance gate `KeyTerms 70/70, MeanSim >= 0.997`.
- **Attack scenario (from Obs §1.3 #1)**: Deleting `repair_prose_into` directly fails `crates/folio-core/tests/challenger_regressions.rs:997-1041`, `crates/folio-core/src/providers/ocr/postprocess.rs:1865-1934`, and `crates/folio-core/tests/live_mineru_e2e.rs:228,312`, AND empirically causes OvisOCR3/Vision on Case `08` to miss `"「；」"` (`68/70` in `ovisocr3_v0.1.1_alpha4_m5.json`) and regresses Case `03`'s `编号：SCAN-2026-03；精度` / `（CER）`. Meanwhile, `repair_prose_into` does **not** corrupt `调用 parse_page(x, y)` or `https://folio.app/v2:8080`.
- **Blast radius**: Breaks `cargo test --workspace` and fails the `70/70` KeyTerms regression gate.
- **Mitigation**: Replace `repair_prose_into` (`237L`) with a compact (~65–80L) **code/URL-safe** CJK punctuation normalizer (explicitly skipping backtick spans, `https?://` URLs, and identifier-attached parens `ident(...)`, while preserving `「;」->「；」` and CJK-bounded punctuation/spacing), reducing Track A's net deletion by ~35L while preserving `70/70` KeyTerms and passing both `challenger_regressions.rs` and new Case `16`.

### [HIGH] Challenge 6 — Born-Digital 2-Col PDF `IoA >= 0.5` Fusion Silently Drops Lines & Case `02` `is_math_char` Misdiagnosis
- **Assumption challenged**:
  1. §3.4 line 206 fuses `selectionsByLine()` PDFKit lines into Vision polygons via `IoA >= 0.5`.
  2. §3.1 #4 & §3.5B claim removing `cjk > 120 && blocks > 8` (`ocr_accel.rs:951`) unlocks `6,000 -> 140 ms` on Case `02` in `Ocr` mode.
- **Attack scenario (from Obs §1.3 #2–#3)**:
  1. On 2-column/3-column born-digital PDFs (`01`, `13`), `selectionsByLine()` can span both columns (`[0.08, 0.92]`), producing `IoA = 0.476 < 0.50` against each column polygon and **silently deleting entire text lines**.
  2. Case `02` contains `∈`, `λ`, `θ` (`gt/02_zh_en_bilingual.json:12`), which trigger `is_math_char(ch, true)` at **`ocr_accel.rs:946`** *before* line 951 is reached! Removing `vision_page_is_zero_loss_safe` wholesale without an inline-math glyph policy risks silently accepting garbled `∈`/`λ`/`θ` on `02` (or `±`/`α` on `12`) in `Ocr` mode.
- **Blast radius**: Silent data loss on multi-column PDFs and either missed `Ocr`-mode speedup or silent math-symbol corruption on Case `02`.
- **Mitigation**:
  1. For born-digital Vision-polygon fusion, query PDFKit directly per polygon bounding box using the existing `folio_pdf_extract_texts_json` (`page.selection(for: rect)`, `FolioPdfBridge.swift:260-273`), NOT `selectionsByLine()` + `IoA >= 0.5`.
  2. Explicitly distinguish **display-equation uncovered-ink / fraction-bar / superscript math** (escalate crop to VLM) from **inline Unicode Greek/operators (`∈`, `λ`, `θ`, `±`, `α`)** recognized with high confidence by Vision ANE, and verify `02` `Ocr`-mode `MeanSim`/`KeyTerms` in Wave 2.

### [HIGH] Challenge 7 — 16 GB RAM Budget Contradiction on `mineru_local` Torch MPS (2 Windows vs 1 Window + `0.7` Watermark)
- **Assumption challenged**: Plan §1.2 Decision 3 & §3.2 line 129 enable **2 concurrent windows** on 16 GB Torch MPS while §3.6B line 53 budgets **`Torch MPS 1 窗口`** (`~5,040–5,634 MB`) and leaves `PYTORCH_MPS_HIGH_WATERMARK_RATIO=0.7` (`11,468 MB`) unchanged (`mineru.rs:375`).
- **Attack scenario (from Obs §1.4 #2)**: Running 2 Torch MPS windows + `Standard 1.2B VLM` (`1,914 MB`) + `App/WebView/ANE` (`~800 MB`) under a `0.7` MPS watermark (`11.2 GB`) can push peak RSS to `~7.0–9.2 GB`, breaching the `8,704 MB` safe ceiling on 16 GB M5 Macs.
- **Blast radius**: Swap thrashing or macOS Jetsam/memory-pressure warnings on 16 GB hosts.
- **Mitigation**: Reconcile §1.2, §3.2, and §3.6B to lock `max_concurrent_windows = 1` on 16 GB when `tier >= Standard` (allow `2` only on `>= 24 GB` or `Basic`-only without VLM with `PYTORCH_MPS_HIGH_WATERMARK_RATIO=0.45`, `LOW=0.35`).

### [MEDIUM] Challenge 8 — Layout Edge-Case Gaps (`11` Single-Line Dialogue, `17` Dark-Slide Vignetting) & Unlisted Test Compile Breaks
- **Attack scenarios (from Obs §1.3 #4 & layout analysis)**:
  1. **Case `11` (`split_cjk_indented_paragraphs`)**: Measuring indent relative to the *paragraph's own* `min(x0)` fails when Vision merges consecutive `2em`-indented single-line dialogues (all lines share the same indented `x0`, so relative indent = `0`). Must anchor against column/page body left margin + short-line ending (`x1 < col_right - 1.5*lh`).
  2. **Case `17` (3.5° skewed camera `#1e293b` dark slide)**: Global border-median `bg` + fixed `thresh = 15` fails under camera vignetting/bezel/lighting gradients, false-triggering `vImage` uncovered-ink escalation. Must use local adaptive background subtraction (e.g., `vImage` downsampled box-blur difference / morphological contrast).
  3. **Compile-break omission**: Deleting `dark_filter_preserve_images` and `encode_png_rgba` (§3.7 row 11) breaks compilation of `crates/folio-core/tests/perf_bench.rs:17,279,283`, `src-tauri/src/pdf_bridge.rs:946,953,956`, and `postprocess.rs:2216`; Wave 2 must explicitly remove/migrate those test call sites.
  4. **`--cache-ram 512` RAM accounting**: `local_server.rs:634-649` allows up to `512 MiB` prompt-cache RAM on 16 GB (`1,024 MiB` on ≥24 GB), raising long-book `ovis_ocr3` peak tree RSS from `~2,025 MB` to `~2,300–2,550 MB` (still `> 6.1 GB` under `8,704 MB`, but Wave 5's `< 2,500 MB` gate should be `< 2,750 MB` or explicitly document `--cache-ram 512`).

### [LOW] Challenge 9 — Minor Arithmetic Slips in §3.5A / §3.1
- Phase 2 `Auto` row sum is **`1,200 ms`**, not `~1,210 ms` (§1.1, §3.5A, §3.5B).
- Baseline `Auto` row estimates (`05/07/08/09`) sum to `4,962.7 ms` instead of `5,033.5 ms` (`-70.8 ms`); adjust estimated rows (e.g. average `241.1 ms/p` across the 6 ANE cases) or explicitly label `05/07/08/09` as unlogged individually with exact 6-case aggregate `1,446.6 ms`.
- `01 + 06` share of `5,033.5 ms` is **`70.5%`** (`70.49%`), not `70.6%`.

---

## Stress Test Results

| Scenario | Plan Claim | Empirically Verified / Derived Result | Status |
|---|---|---|---|
| 18 raw benchmark numbers & 14 code line refs | Exact `[M5实测基线]` citations | 18/18 numbers & 14/14 code lines match raw files verbatim | **PASS** |
| Qwen3.5-0.8B `-ctk f16 -ctv f16` KV delta (`ctx=12288/16384`) | "Tens of MB" extra, `~1,830–2,025 MB` RSS | Exact delta `+67.5 MiB` (`ctx=12288`) / `+90.0 MiB` (`ctx=16384`); safe under `8,704 MB` (up to `~2.55 GB` with `--cache-ram 512`) | **PASS (minor caveat)** |
| Phase 1 `Auto` row sum (`01`–`10`) | `~1,515 ms` | Exact sum `1,515 ms` | **PASS** |
| Phase 2 `Auto` row sum (`01`–`10`) | `~1,210 ms` | Exact sum `1,200 ms` (`-10 ms` slip) | **FAIL** |
| Baseline `Auto` row sum (`01`–`10`) | `5,033 ms` | Row sum `4,962.7 ms` (`-70.8 ms` missing vs `6 × 241.1 ms/p`) | **FAIL** |
| Phase 2 Pure VLM 6-slot `OvisOCR3-5bit-mlx` | `~2,100–2,600 ms` (`4.5×–5.6×`) | Physically impossible: Case `01` `486 tok / 160 tok/s = 3,038 ms` decode-only + `>=1.2 s` ViT/prefill = `~4.2–5.5 s` | **FAIL (CRITICAL)** |
| Case `04` p2 Vision ANE routing | `p2 18 ms` -> `~25 ms` | Physically impossible: Vision ANE is `75–210 ms/p` -> `~90–155 ms` (22×–39× regression vs `4.0 ms`) | **FAIL (HIGH)** |
| Case `03` zero-copy speedup | `582.4 ms -> ~230 ms` (`2.5×`) | Vision ANE alone is `351–582 ms`; removing JPEG saves `~35–65 ms` -> `~350–520 ms` | **FAIL (HIGH)** |
| Case `06` Ph1 4-crop `llama-server` | `280 ms` for 4 crops (`360 ms` total) | 4× serialized `mtmd` encodes (`240–320 ms`) + decode (`330–400 ms`) = `~500–700 ms` (`~570–770 ms` total) | **FAIL (HIGH)** |
| `mineru_local` Ph1/Ph2 speedups | `16.47 s -> 1.55–1.85 s` (Ph1) -> `1.20–1.45 s` (Ph2) | Cold baseline (`3.36 s` init) vs warm `12.88 s`; `01`+`06` MinerU fallback yields `~2.4–2.9 s`; Ph2 MLX doesn't accelerate `mineru_local` | **FAIL (HIGH)** |
| Deleting `repair_prose_into` (`-237L`) | Zero accuracy loss, `KeyTerms 70/70` | Breaks `challenger_regressions.rs:997`, `postprocess.rs:1865`, `live_mineru_e2e.rs`; regresses Case `08` (`「；」` -> `68/70`) & `03` | **FAIL (HIGH)** |
| 2-col PDF `selectionsByLine()` + `IoA >= 0.5` | Lossless PDFKit text fusion | Merged 2-col line `[0.08,0.92]` has `IoA=0.476 < 0.50` -> silently dropped | **FAIL (HIGH)** |
| Case `02` `Ocr` mode unlock | Delete `cjk > 120` (`ocr_accel.rs:951`) | Blocked earlier at `ocr_accel.rs:946` by `is_math_char` on `∈`, `λ`, `θ` | **FAIL (HIGH)** |
| `mineru_local` 16 GB Torch MPS RAM | 2 windows (§1.2/§3.2) vs 1 window (§3.6B) | Contradiction + `PYTORCH_MPS_HIGH_WATERMARK_RATIO=0.7` (`11.2 GB`) risks breaching `8,704 MB` | **FAIL (HIGH)** |

---

## 3. Caveats & Unchallenged Areas

### Caveats
1. **Linux x86_64 Verification Environment**: No live Apple Silicon M5 hardware or macOS 26/27 Vision ANE runtime is present on this host. All latency counter-proofs use committed M5 measurements (`docs/OCR_BENCHMARK.md`, `tests/ocr_cases/results/*.json`), M5 hardware specs (`153 GB/s`), and first-principles autoregressive lower bounds.
2. **External Model Repo Availability**: Hugging Face URLs (`mradermacher/OvisOCR3-GGUF`, `michalland/OvisOCR3-GGUF`, `alexLam03/OvisOCR3-5bit-mlx`) were not fetched over the network; SHA-256 verification is deferred to Wave 0 as specified in the plan.

### Unchallenged Areas
- **Section 2 Canonical LOC & Section 6.3 Per-File LOC Tables** — Out of scope for this challenger instance (assigned to sibling LOC/Structure Verifier; only our `repair_prose_into` retention `+~35L` and `perf_bench.rs` test cleanup touch LOC impact).
- **Section 4 Non-OCR Text-Processing Benchmarks (`translate`, `db` v5 FTS5, `dict`, `epub`, `markdown.ts`)** — Not stress-tested beyond verifying `perf_bench` baseline citations and `perf_bench.rs` compile dependency on `dark_filter_preserve_images`/`encode_png_rgba`.
- **Section 5 UI/UX Redesign, Design Tokens, Tauri Menu & `B1`–`B30` Frontend Audit** — Out of scope for this challenger instance (assigned to sibling UI/UX & Reuse Verifier).

---

## 4. Conclusion

The plan contains strong architectural insight and accurate raw benchmark extraction, but it **MUST NOT** be presented to the user as-is due to:
1. A **Critical** physics violation on Phase 2 Pure VLM 6-slot latency (`~2.1–2.6 s` vs `>= 3.04 s` decode-only lower bound on Case `01` alone);
2. **High** latency contradictions on Case `04` (`18 ms` Vision ANE), Case `03` (`582 -> 230 ms`), Case `06` Phase 1 (`280 ms` for 4 serialized `mtmd` crops), and `mineru_local` (cold-vs-warm baseline, uncounted MinerU fallback cost, and Phase 2 mutual-exclusion contradiction);
3. **High** functional/correctness regressions from deleting `repair_prose_into` (breaks `challenger_regressions.rs` and `08` `KeyTerms` `70/70 -> 68/70`), `IoA >= 0.5` 2-col PDF line drops, and missed `is_math_char` blocker on Case `02`;
4. **High** 16 GB RAM contradiction on `mineru_local` Torch MPS (`1` vs `2` windows + `0.7` watermark) plus `perf_bench.rs` compile break and minor arithmetic slips (`1,200` vs `1,210 ms`, `4,962.7` vs `5,033.5 ms`).

All 9 challenges have concrete, low-friction mitigations documented above that preserve the plan's core value while restoring 100% physical, mathematical, and codebase honesty.

**`VERDICT: REQUEST_CHANGES`**

---

## 5. Verification Method

Independently reproduce every finding from `/home/antigravity/iF2007/folio-mac`:
1. **Benchmark & Physics Reproduction**: Parse `tests/ocr_cases/results/ovisocr3_v0.1.1_alpha4_m5.json` (`runs[0].page_timings[0].completion_tokens == 486`; `runs[7].metrics.key_terms.missing == ["「；」"]`; `runs[3].page_timings[*].prompt_ms == [2956.9, 2956.6, 2956.3]`) and `tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json` (`aggregates.basic_auto.stage_totals_ms["model.initialize"] == 3363.88`, `avg_ms_per_page_warm == 1073.24`), then verify `486 / 160 = 3.0375 s > 2.6 s` and Phase 2 row sum `165+15+220+25+120+190+150+115+120+80 = 1200 != 1210`.
2. **Codebase Verification**: Inspect `crates/folio-core/tests/challenger_regressions.rs:997-1041`, `crates/folio-core/src/providers/ocr/postprocess.rs:1373-1421,1851-1934`, `src-tauri/src/commands/ocr_accel.rs:97-104,925,945-951`, `tests/ocr_cases/gt/02_zh_en_bilingual.json:12`, `src-tauri/swift-bridge/FolioPdfBridge.swift:176-180,260-273`, `crates/folio-core/tests/perf_bench.rs:17,279,283`, `crates/folio-core/src/providers/local_server.rs:567-574,631-649`, and `crates/folio-core/src/providers/mineru.rs:286,375-376`.
3. **Repo Hygiene**: Run `git status --short` — confirm zero modified or untracked files outside `.agents/teamwork/`.
4. **Invalidation Conditions**: Updating `ONESHOT_OPTIMIZATION_PLAN.md` to fix Challenges 1–9 invalidates this `REQUEST_CHANGES` verdict and triggers a focused R2 re-check.
