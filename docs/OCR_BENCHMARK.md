# OCR benchmark: OvisOCR 3.0 & MinerU 4.5.6 on Apple Silicon

This document reports reproducible accuracy, latency, memory, and architecture measurements on Apple Silicon (**Apple M5 `Mac17,3` fanless, 10 cores [4P + 6E], 16.0 GiB unified memory, macOS `27.3.1` / `arm64`**) using both the self-authored `CC0-1.0` 10-case / 12-page suite in [`tests/ocr_cases/`](../tests/ocr_cases/) and a real local PDF (`bk_0e728ff4fc42ff32/source.pdf`).

## 0A. `v0.1.1-alpha.4` 4-Layer Single-PDF OCR Pipeline & Codebase Slimming

**Verdict: Faster (`6.72×` on 12-page default `Auto` vs `v0.1.1-alpha.3` sequential, `13.60×` vs `d144a9e`; `4.53×` on strict `ParseMode::Ocr`; `2.70×` on pure 6-slot Metal VLM batch vs `alpha.3` 3-slot; `18.8×–21.2×` on real local PDF), with higher accuracy (`MeanSim 0.9972` Auto / `0.9935` Ocr, `KeyTerms 70/70`, `TableF1 1.000`, `EqSim 0.972`, `Inv 0`, `BBoxErr 0`) and `-5,571` net production LOC (`-11.7%`).**

### Measured Results (`--release`, idle Apple M5 `uptime` load `4.63`, zero errors)

| Workload | `d144a9e` (`alpha.2`) | `v0.1.1-alpha.3` | `v0.1.1-alpha.4` | Speedup vs `alpha.3` / `d144a9e` | Quality & Peak RSS |
| :--- | :--- | :--- | :--- | :---: | :--- |
| **4-Layer Single-PDF `Auto` (12p)** (`live_single_pdf_4layer_e2e_benchmark`) | `167.95 s` seq | `82.96 s` seq | **`12.35 s`** (`1,029 ms/p`, `58.3 p/m`) | **`6.72×`** / **`13.60×`** | `MeanSim 0.9972`, `KeyTerms 70/70`, `TableF1 1.000`, `EqSim 0.972`, `Inv 0`, `BBoxErr 0`, RSS `1,169 MiB` |
| **4-Layer Strict `Ocr` (12p)** (`live_single_pdf_4layer_e2e_benchmark`) | `167.95 s` seq | `82.96 s` seq | **`18.31 s`** (`1,526 ms/p`, `39.3 p/m`) | **`4.53×`** / **`9.17×`** | `MeanSim 0.9935`, `KeyTerms 70/70`, `TableF1 1.000`, `EqSim 0.972`, `Inv 0`, `BBoxErr 0` |
| **Pure Metal VLM Batch (12p)** (`eval_ocr.py`, `p=6`, `text-first`, `cache-prompt`, `q8_0` KV, `-ub 512`, auto-crop) | `101.45 s` (`p=2`) | `31.91 s` (`p=3`) | **`11.81 s`** (`984 ms/p`, `61.0 p/m`, cold `480 ms`) | **`2.70×`** / **`8.59×`** | `MeanSim 0.9951`, `KeyTerms 68/70`, `TableF1 1.000`, `EqSim 0.972`, `Inv 0`, `BBoxErr 0`, srvRSS `1,203 MB` |
| **Live Rust Image E2E** (`live_ovisocr3_e2e`, 6 images + FTS5) | `53.66 s` | `21.83 s` | **`9.68 s`** (cold `1,040 ms`) | **`2.26×`** / **`5.54×`** | `6/6` images + FTS5 pass, RSS `1,282 MiB` |
| **Live Rust Desktop PDF E2E** (`live_ovisocr3_desktop_pdf_jpeg_e2e`, 4 PDFs / 6p) | `147.46 s` | `50.62 s` | **`17.29 s`** | **`2.93×`** / **`8.53×`** | `4/4` PDFs + FTS5 pass, RSS `1,212 MiB` |
| **Real User PDF** (`bk_0e728ff4fc42ff32/source.pdf`, 1p) | `14.64–15.71 s` | `4.91–5.24 s` | **`277.9 ms` (`Auto`) / `232.0 ms` (`Ocr`)** | **`18.8×–21.2×`** / **`56×–63×`** | `13` blocks, `535` chars, `0` errors |

- **Raw JSON**: [`tests/ocr_cases/results/ovisocr3_v0.1.1_alpha4_m5.json`](../tests/ocr_cases/results/ovisocr3_v0.1.1_alpha4_m5.json).
- **Primary limiter**: On `v0.1.1-alpha.4`, residual wall time in `Auto` (`12.35 s`) is bounded by Metal VLM decoding on scanned tables (`03`, `07`), equations (`06`), and isolated hybrid crops (`01`, `04 p1`).
- **Production LOC (`v0.1.1-alpha.3` → `v0.1.1-alpha.4`)**: `47,425 → 41,854` prod lines (**`-5,571` / `-11.7%`** net, including all new 4-layer OCR, Vision ANE, and GitHub updater code).

## 0. `v0.1.1-alpha.3` First-Principles OCR Optimization (vs `d144a9e` Baseline)

**Verdict: Faster (`2.46×–3.18×` paired pure-OCR speedup across all three real `ParseMode::Ocr` workloads; `3.32×–4.47×` cool), with lower peak RSS (`-2 MB` to `-157 MB`), zero accuracy regression, zero bbox violations, zero placeholder bboxes, and zero errors.**

### What changed and why (Primary Limiter)
- **Primary limiter**: On `d144a9e`, 85–92% of OvisOCR 3.0 per-page latency was autoregressive Metal token decoding: `structured` JSON emitted `7,414` tokens across 12 pages vs `2,547` tokens in `markdown` (`2.91×` overhead spent repeating `{"bbox":[...],"category":"...","content":"..."}` keys), while `markdown` already matched or beat `structured` in accuracy (`0.9935–0.9955` Mean Sim, `1.000` Table F1, `0.972` Formula Sim).
- **Eliminating token waste without losing real bboxes**:
  1. **Compact Markdown default + `< 3 ms` pure-Rust XY-cut visual bbox localizer (`crates/folio-core/src/providers/ocr/postprocess.rs`, `vlm.rs`)**: `Flash`/`Basic`/`Standard` decode compact Markdown (`max_tokens: 2048`) and localize every block to tight ink-aligned regions via adaptive luminance thresholding + recursive XY-cut projection profiles (handling two-column papers, bordered tables, paragraph valleys, and 90°-rotated vertical text while preserving exact `<img src="images/bbox_...">` coords). Born-digital PDFs refine bboxes further with PDFKit `NativeLineRect`s via `BboxAligner`. `ParseTier::Advanced` (or `force_markdown_mode = Some(false)`) keeps native structured JSON (`max_tokens: 4096`).
  2. **Whitespace margin auto-crop + exact inverse affine bbox mapping (`postprocess.rs`, `vlm.rs`)**: Native macOS CoreGraphics/ImageIO crops uniform paper borders (`16 px` pad) whenever trimming saves `>= 15%` pixel area (`16.8%–69.4%` saved across the 10 test cases; `55.8%` on `source.pdf`), cutting vision prefill tokens up to `45%` and mapping returned bboxes back to full-page `[0, 1]` space.
  3. **Metal `llama-server` & concurrency tuning (`local_server.rs`, `lib.rs`, `parse_worker.rs`)**: Probed & enabled `-ctk q8_0 -ctv q8_0 -b 2048 -ub 512` (`q8_0` KV cuts peak RSS by ~150–250 MB so `--parallel 3` stays strictly below baseline RSS; `-ub 512` avoids the `-ub 1024/2048` Metal decode contention measured on M5; `--image-max-tokens 1024` kept because `768` lowered Table F1 `1.000 → 0.983`). Wired `PriorityScheduler`, `local_vlm_sem`, and `parse_worker` loops to `OVIS_OCR3_PROFILE.default_parallel` (`3`).
  4. **MinerU desktop pipeline hygiene (`mineru.rs`, `mineru_driver.rs`)**: Replaced fixed `150 ms` local polling with `15 ms → 30 ms → 60 ms → 100 ms` exponential backoff, added `format_contiguous_page_range` batching helper, and pinned `MINERU_INTRA_OP_NUM_THREADS=4` / `MINERU_INTER_OP_NUM_THREADS=1` matching M5's 4 P-cores.

### Apples-to-Apples Pure-OCR (`ParseMode::Ocr`) A/B Results on Apple M5

> Every row below runs real OCR inference on every page (born-digital PDFKit `FlashPreIndex` is strictly excluded). Because the host is a fanless M5 (`Mac17,3`) running interactive desktop apps (`uptime` load `10–89` during back-to-back GPU runs), all primary speedups below were measured **paired back-to-back / interleaved** under matching thermal and load conditions. Raw optimized 10-case JSON: [`tests/ocr_cases/results/ovisocr3_v0.1.1_alpha3_m5.json`](../tests/ocr_cases/results/ovisocr3_v0.1.1_alpha3_m5.json).

| Pure-OCR Workload (`ParseMode::Ocr`) | Baseline A (`d144a9e`: `structured`, `p=2`, FP16 KV, no crop) | Optimized B (`v0.1.1-alpha.3`: `markdown` + XY-cut/PDFKit bbox, `p=3`, `q8_0` KV, auto-crop) | Paired Speedup | Peak RSS (A → B) | Quality & Invariants |
| :--- | :--- | :--- | :---: | :---: | :--- |
| **1. 10-Case / 12-Page Suite** (`eval_ocr.py`, paired back-to-back, load `10.1→40.1`) | Seq: `167.95 s` (`13,010.7 ms/p` warm)<br>2-slot batch: `101.45 s` (`8,454.5 ms/p`, `7.1 p/min`)<br>`7,414` completion tok | Seq: **`82.96 s`** (`6,122.6 ms/p` warm)<br>3-slot batch: **`31.91 s`** (`2,658.8 ms/p`, `22.6 p/min`)<br>`2,547` tok (**`2.91×` fewer**) | **Seq: `2.02×`** (`2.13×` warm)<br>**Batch: `3.18×`**<br>*(Cool M5: `3.32×` seq / `4.47×` batch vs `d144a9e` `112.5 s` / `80.74 s`)* | Server: `1,087.2 → 1,048.3 MB` (`-38.9 MB`)<br>Tree: `1,174.1 MB` (`<= 1,301.1 MB` baseline) | `10/10` ok, `0` errors, Mean Sim **`0.9935`** (vs `0.9929`), Table F1 **`1.000`**, Formula Sim **`0.972`**, `0` inv, `0` bbox err |
| **2a. Live Rust Image E2E** (`live_ovisocr3_e2e`, `--release`, 6 images + SQLite FTS5, paired load `18.6`) | `53.66 s` (`d144a9e` cool ref: `25.62 s`) | **`21.83 s`** (`20.58 s` earlier run) | **`2.46×`** | `1,067.1 → 1,065.4 MB` (`-1.7 MB`) | `6/6` images + FTS5 pass, `0` errors, `0` placeholder bboxes on all multi-block images |
| **2b. Live Rust Desktop PDF E2E** (`live_ovisocr3_desktop_pdf_jpeg_e2e`, `--release`, 4 PDFs / 6p CoreGraphics JPEG → `reparse_page_inner` `Standard` → FTS5, paired) | `147.46 s` (`d144a9e` cool ref: `70.96 s`, `1,190.2 MB` max RSS) | **`50.62 s`** (`50.51 s` test; `01` `13.6 s`, `02` `11.9 s`, `03` scan `6.5 s`, `04` `6.2/5.9/5.3 s`) | **`2.91×`** | `1,047.8 → 1,033.4 MB` (`-14.4 MB`; **`-156.8 MB`** vs `1,190.2 MB` ref) | `4/4` PDFs (incl. scanned `03`) + FTS5 pass, `0` errors, `0` placeholder bboxes |
| **3. Real User PDF** (`bk_0e728ff4fc42ff32/source.pdf`, 1p, **5 interleaved A/B pairs**, load `13.8→87.5`) | Cold-KV median **`15,710.5 ms`** (`12,145.9–17,273.4 ms`)<br>Warm-KV median **`14,643.5 ms`** (`11,595.5–15,870.3 ms`)<br>`1,320` pt / `635` ct, `7` blks, `509` ch | Cold-KV median **`5,236.1 ms`** (`4,689.3–7,071.8 ms`)<br>Warm-KV median **`4,907.6 ms`** (`4,770.4–8,255.4 ms`)<br>`724` pt (`-45.2%`) / `226` ct (`2.81×` fewer), `8` blks, `521` ch | **Cold: `3.00×`** (`2.40×–3.02×`)<br>**Warm: `2.98×`** (`1.92×–3.02×`) | `1,102.4 → 1,034.3 MB` (`-68.1 MB`; `-104.3 MB` vs `1,138.6 MB` ref) | `5/5` pairs valid, `0` errors, `0` bbox violations |

### Extensibility Preserved
- **OCR models**: `DocumentParser` trait, declarative `VlmOcrProfile` registry (`OVIS_OCR3_PROFILE`, `GLM_OCR_PROFILE`, `GENERIC_VISION_PROFILE`), `VlmOcrDriver` (supporting both local `llama-server` and remote `LlmGateway` transports), `MinerUV1Driver`, and `StructuredDocApiDriver` (Azure / LlamaParse / MinerU Cloud / PaddleOCR-VL / Reducto / TextIn) remain cleanly decoupled.
- **Gateway providers**: `ServiceHubConfig::resolved_providers()` + `ocr_engine_descriptors_for()` dynamically expose built-in and user-defined `CustomCloudGateway` OCR/LLM providers with zero hardcoded engine branching.

### Reproduce `v0.1.1-alpha.3` Benchmarks

```bash
# 1. Optimized 10-case / 12-page OvisOCR 3.0 benchmark (matches Folio v0.1.1-alpha.3 defaults)
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --engine ovis_ocr3 \
  --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
  --modes markdown \
  --parallel 3 --dpi 120 --image-max-tokens 1024 \
  --kv-cache-type q8_0 --ubatch-size 512 --auto-crop \
  --output-json tests/ocr_cases/results/ovisocr3_v0.1.1_alpha3_m5.json

# 2. Baseline d144a9e comparison on the exact same machine
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --engine ovis_ocr3 \
  --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
  --modes structured \
  --parallel 2 --dpi 120 --image-max-tokens 1024 \
  --output-json /tmp/ovisocr3_baseline_d144a9e.json

# 3. Live Rust production E2E (with /usr/bin/time -l for RSS)
/usr/bin/time -l cargo test --release -p folio-core --test live_ovisocr3_e2e -- --ignored --nocapture
/usr/bin/time -l cargo test --release -p folio-mac --lib live_ovisocr3_desktop_pdf_jpeg_e2e -- --ignored --nocapture
```

---

## 1. Historical OvisOCR 3.0 Model & Runtime Selection Matrix (`v0.1.1-alpha.1`)

All measurements below were captured when introducing OvisOCR 3.0 against `v0.1.0-alpha.8` (`64d91c2`, MinerU 4.5.6):

Selected production stack for `folio-mac` (`aarch64-apple-darwin`):
- **Model & distribution**: `ATH-MaaS/OvisOCR3` (`Qwen3.5-0.8B`, Apache-2.0), distributed via `prithivMLmods/ATH-MaaS-OvisOCR3-GGUF` (**verified byte-identical SHA-256 across Hugging Face, HF-Mirror, and ModelScope**).
- **Default weights (`702.5 MiB` total)**: `OvisOCR3.Q4_K_M.gguf` (`529,297,568 B`, SHA-256 `c7b0faf006f146883dedaf1e3c886088e3a36eb8abbbb21f95122ec5c0166e1e`) + `OvisOCR3.mmproj-bf16.gguf` (`207,346,432 B`, SHA-256 `b75172bce7c24944f02b8dd6cf434b3d027b7cd89f94cde73dfd07f863d281ec`). Optional `OvisOCR3.Q8_0.gguf` (`811,843,744 B`, SHA-256 `99e111bc83457a497091e70d8661553fa882fe7aaf3b064a143def2aa13590a5`) is selectable via Folio's HF variant picker.
- **Runtime**: Bundled `llama-server` (Metal) already shipped inside `~/mineru-venv/lib/python3.*/site-packages/mineru_llama_cpp/bin/llama-server` (fallback: Homebrew `/opt/homebrew/bin/llama-server` or `PATH`). Zero Python `mlx-vlm` wheel bloat (~70 packages / ~400 MB avoided), `~1.1 s` warm-cache cold start, `--parallel 2` continuous Metal batching, and `1.22–1.39 GB` peak RSS.

All 11 candidate runs were scored on the full 10-case / 12-page suite with the unmodified `scripts/eval_ocr.py::evaluate_prediction()` harness:

| # | Runtime & Config | Cold Start | Total Wall (12p) | Avg ms/p (All) | Avg ms/p (Warm) | Decode tok/s | Peak RSS | Mean Sim | Mean CER | Key Terms | Table F1 | Formula Sim | Inv / BBox Err | JSON Valid |
| :- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: | :---: | :---: |
| 1 | `mlx-vlm` BF16 (150 DPI, native ref) | `903 ms` | `143.0 s` | `11,920` | `10,421` | `60.8` | `1,227 MB` (MLX `2,771 MB`) | `0.9896` | `0.0104` | `68/70` (`97.1%`) | `1.000` | `0.980` | `0 / 0` | `12/12` |
| 2 | `mlx-vlm` 8-bit (150 DPI) | `808 ms` | `105.9 s` | `8,826` | `7,812` | `80.5` | `1,628 MB` (MLX `2,218 MB`) | `0.9896` | `0.0104` | `68/70` (`97.1%`) | `1.000` | `0.980` | `0 / 0` | `12/12` |
| 3 | `mlx-vlm` 6-bit (150 DPI) | `775 ms` | `97.9 s` | `8,157` | `7,202` | `89.4` | `1,434 MB` (MLX `2,039 MB`) | `0.9896` | `0.0104` | `68/70` (`97.1%`) | `1.000` | `0.980` | `0 / 0` | `12/12` |
| 4 | `mlx-vlm` 4-bit (150 DPI) | `735 ms` | `77.5 s` | `6,459` | `5,825` | `116.5` | `1,271 MB` (MLX `1,859 MB`) | `0.9962` | `0.0038` | `68/70` (`97.1%`) | `1.000` | `0.980` | `0 / 0` | `12/12` |
| 5 | `llama-server` Q8_0 (150 DPI, p=2) | `8,801 ms`\* | `97.5 s` | `8,129` | `7,270` | `84.0` | `1,536 MB` | `0.9899` | `0.0101` | `68/70` (`97.1%`) | `1.000` | `0.980` | `0 / 0` | `12/12` |
| 6 | `llama-server` Q6_K (150 DPI, p=2) | `1,297 ms` | `115.0 s` | `9,582` | `8,643` | `73.3` | `1,395 MB` | `0.9738` | `0.0263` | `67/70` (`95.7%`) | `1.000` | `0.980` | `0 / 0` | `12/12` |
| 7 | `llama-server` Q4_K_M (150 DPI, p=2) | `1,394 ms` | `93.1 s` | `7,758` | `7,037` | `87.7` | `1,320 MB` | `0.9928` | `0.0072` | `68/70` (`97.1%`) | `1.000` | `0.980` | `0 / 0` | `12/12` |
| 8 | **`llama-server` Q4_K_M (120 DPI, max_tok=1024, structured)** | **`1,134 ms`** | **`73.4 s`** | **`6,115`** | **`5,612`** | `82.9` (peak `134.3`) | `1,390 MB` | **`0.9927`** | `0.0073` | **`69/70` (`98.6%`)** | **`1.000`** | `0.972` | `0 / 0` | `12/12` |
| 9 | `llama-server` Q4_K_M (108 DPI, max_tok=768, structured) | `748 ms` | `116.6 s`† | `9,717`† | `8,144`† | `52.2`† | `1,308 MB` | `0.9911` | `0.0089` | `68/70` (`97.1%`) | `1.000` | `0.951` | `0 / 0` | `12/12` |
| 10 | `llama-server` Q8_0 (120 DPI, max_tok=1024, structured) | `911 ms` | `128.8 s`† | `10,729`† | `9,460`† | `45.9`† | `1,570 MB` | `0.9888` | `0.0112` | `69/70` (`98.6%`) | `1.000` | `0.980` | `0 / 0` | `12/12` |
| 11 | **`llama-server` Q4_K_M (120 DPI, max_tok=1024, markdown)** | **`1,080 ms`** | **`49.4 s`**† | **`4,120`**† | **`3,682`**† | `52.3`† | **`1,272 MB`** | **`0.9956`** | **`0.0044`** | `68/70` (`97.1%`) | **`1.000`** | `0.972` | `0 / 0` | `12/12` |

\* First-ever Metal shader cache warmup; all subsequent `llama-server` starts completed in `0.75–1.39 s`.
† Executed under sustained thermal load (`~46–52 tok/s` vs `115–134 tok/s` cool).

**Quality parity vs native BF16 reference**: Keeping the vision projector at full `mmproj-bf16` while quantizing the 0.8B text decoder to `Q4_K_M` matches or outperforms native BF16 (`0.9923–0.9956` Mean Sim vs `0.9896` BF16, `1.000` Table F1, `0.972` Formula Sim, `0` reading-order inversions, `0` bbox violations, `12/12` valid JSON). Dropping below `1024` vision tokens (`max_tok=768`, Run 9) regressed formula token similarity (`0.972 → 0.951`), confirming `120 DPI` + `--image-max-tokens 1024` as the Pareto knee.

### Committed `eval_ocr.py --engine ovis_ocr3` verification run (`v0.1.1-alpha.1`)

Raw output: [`tests/ocr_cases/results/ovisocr3_q4km_apple_silicon.json`](../tests/ocr_cases/results/ovisocr3_q4km_apple_silicon.json) (`--parallel 2 --dpi 120 --image-max-tokens 1024`, cold start `1,109.0 ms`, `serverRSS=1,021.6 MB` after load):

| Mode | Cases | Mean Sim | Mean CER | Key Terms | Table F1 | Formula Sim | Inv | BBox Err | Completion Tokens (12p) | Sequential Warm ms/p | 2-Slot Batch Wall (12p) | 2-Slot Batch ms/p | 2-Slot Batch p/min | Peak Server RSS |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `structured` | 10/10 | `0.9923` | `0.0077` | `68/70` (`97.1%`) | `1.000` | `0.972` | `0` | `0` | `7,420` | `9,756.5`† | `84.67 s` | `7,056.1` (`1.50×` vs seq) | `8.5` | `1,219.8 MB` |
| `markdown` | 10/10 | `0.9955` | `0.0045` | `68/70` (`97.1%`) | `1.000` | `0.909`\* | `0` | `0` | `2,562` (`2.90×` fewer) | `3,902.0`† | **`29.15 s`** | **`2,429.4`** (`1.80×` vs seq) | **`24.7`** | `1,311.8 MB` |

\* In `markdown` mode, `06_img_math_block` scored `0.944` (exact on `L(\theta)` and `2×2` matrix), while `01_en_two_col_academic` added a subscript `i` (`\sum_{i}` vs `\sum`, `0.875`). All 5 equations remained semantically valid LaTeX.
† Captured back-to-back after `live_ovisocr3_desktop_pdf_jpeg_e2e` (`~59 tok/s` warm GPU); 2-slot batching (`--parallel 2`) still cut 12-page wall time by `1.50×` (`structured`: `126.9 s → 84.7 s`) and `1.80×` (`markdown`: `52.3 s → 29.2 s`, `2,429 ms/page`).

## 2. Apples-to-apples speed comparison (`64d91c2` vs `v0.1.1-alpha.1`, same Apple M5 16 GB host)

| Comparison Axis | Baseline (`64d91c2` / `v0.1.0-alpha.8`) | Optimized (`v0.1.1-alpha.1`) | Measured Speedup | Quality & Safety Notes |
| :--- | :--- | :--- | :---: | :--- |
| **Row 1: Local VLM OCR Cold + Warm E2E** | MinerU `standard` 1.2B VLM: **`28.68 s`** cold start + **`3,825.7 ms/p`** warm (simple single-page `05`/`08` only; `1,914 MB` peak RSS) | **OvisOCR 3.0 `Q4_K_M`** (`llama-server` Metal): **`1.11 s`** cold start + **`3,902 ms/p`** sequential / **`2,429 ms/p`** 2-slot batch (`markdown`, all 12p including complex PDFs; `1,220–1,312 MB` server RSS; `2,988–3,456 ms` on `05`/`08` even when thermally warm) | **Cold: `25.9×` faster** (`28.68 s → 1.11 s`)<br>**Warm 2-slot: `1.57×` faster** (`3,826 → 2,429 ms/p`) | Covers all 10 cases / 12 pages (`0.9923–0.9955` Mean Sim, `1.000` Table F1, `0.972` Formula Sim) with **`31–36%` lower RSS** and zero complex-PDF stall |
| **Row 2: Born-Digital PDF `FlashPreIndex`** | MinerU 4.5.6 ONNX `flash`: **`1,426.4 ms/p`** warm (`14,559.6 ms` cold on `01`, `1,039 MB` peak RSS; fresh 4-case rerun: `1,705.1 ms/p` warm) | Native PDFKit `FlashPreIndex` fast-path (`build_native_flash_document` on born-digital PDFs `>= 40` alnum chars): **`1.67–7.44 ms/p`** on EN/multipage (`01`, `04`), **`42.14 ms/p`** on CJK (`02`), mean **`11.73 ms/p`** warm across the 5 born-digital pages | **`121.6×` faster** (`1,426.4 → 11.73 ms/p` warm mean; `>190×` on `01`/`04`) | Scoped strictly to background `!explicit_manual && tier == Flash && mode != Ocr`; scanned `03_scanned_en_zh_raster.pdf` (`0` alnum, `0.27 ms` check) and all manual/refined parses always run the selected OCR engine |
| **Row 3: Intra-Model OvisOCR 3.0 Optimization (All 12 Pages)** | Unoptimized `OvisOCR3` native BF16 (`mlx-vlm`, 150 DPI, `document_structured`): **`143.0 s`** total (`11,920 ms/p` all / `10,421 ms/p` warm, `2,771 MB` MLX GPU peak) | Tuned `OvisOCR3 Q4_K_M` (`llama-server`, 120 DPI JPEG, `--image-max-tokens 1024`, `--parallel 2`):<br>• `structured` cool: **`73.4 s`** (`6,115 ms/p`, warm `5,612 ms/p`) / 2-slot warm batch **`84.7 s`** (`7,056 ms/p`)<br>• `markdown + BboxAligner` 2-slot batch: **`29.15 s`** (`2,429 ms/p`, `24.7 p/min`) | **Structured: `1.95×` faster** (`143.0 → 73.4 s`)<br>**Markdown 2-slot: `4.91×` faster** (`143.0 → 29.15 s`, `4.29×` vs warm `10,421 → 2,429 ms/p`) | Higher text accuracy than BF16 (`0.9923–0.9956` vs `0.9896`), `1.000` Table F1, `0` order inversions, `0` bbox errors, `53%` lower peak memory (`1.22–1.31 GB` vs `2.77 GB`) |

Additional measured component speedups:
- **CoreGraphics native JPEG PDF rendering (`folio_pdf_render_page_jpeg`, 120 DPI, `q=0.85`)**: `12.5–39.6 ms/page` (`87–251 KB`) on born-digital pages (`01`, `02`, `04`) vs `120–200 ms` / `400–800 KB` uncompressed RGBA + Rust `flate2` PNG.
- **SIMD `docvortex.middle` JSON parser gate (`perf_bench::bench_01_parse_docvortex_middle_json`)**: 3-run release median **`17.42 ms` (`172,167.7 docs/s`, runs `18.46 / 17.42 / 16.40 ms`)** — `+1.7%` faster than the `v0.1.0-alpha.7` baseline (`17.72 ms` / `169,291.5 docs/s`), zero regression.

## 3. Reproducible OCR codebase LOC comparison (`64d91c2` vs `v0.1.1-alpha.1`)

Measured deterministically by splitting each Rust source file at its first `#[cfg(test)]` declaration (`prod` = all lines before `#[cfg(test)]`, `code` = non-blank non-`//` production lines). Both **refactored existing OCR modules** and **combined OCR totals (including new OvisOCR 3.0 & shared local server infrastructure)** are reported transparently:

| Module Scope | Baseline `64d91c2` Prod / Code | Current `v0.1.1-alpha.1` Prod / Code | Prod Delta | Code Delta | Notes |
| :--- | ---: | ---: | ---: | ---: | :--- |
| `providers/ocr/` existing drivers (`mod` + `mineru_driver` + `cloud_api` + `postprocess`) vs `ocr.rs` | `3,558` / `3,289` | `2,871` / `2,734` | **`-19.3%`** | `-16.9%` | Split monolithic 4,780-line `ocr.rs` into focused submodules (`postprocess.rs` `668/630`); unified polling & cloud normalizers; kept zero-buffering `sonic-rs` visitors |
| `providers/llm.rs::VisionLlmOcrDriver` | `157` / `149` | `34` / `28` | **`-78.3%`** | `-81.2%` | Thin delegating wrapper over `ocr::vlm::VlmOcrDriver` |
| `providers/mineru.rs` | `1,017` / `904` | `622` / `585` | **`-38.8%`** | `-35.3%` | Extracted shared `ManagedLocalServer` to `providers/local_server.rs` |
| `providers/model_hub.rs` | `2,189` / `1,979` | `1,636` / `1,559` | **`-25.3%`** | `-21.2%` | Shared hardened directory walker & containment checks + added `OvisOCR3-GGUF` (zero weakened symlink/TOCTOU guards) |
| `core/engine_config.rs` | `223` / `191` | `181` / `158` | **`-18.8%`** | `-17.3%` | Preserved full YAML schema compatibility |
| `core/setup.rs` | `624` / `570` | `481` / `454` | **`-22.9%`** | `-20.4%` | Compacted macOS Python/`uv` probe pipelines + added `llama-server` detection |
| `src-tauri/src/parse_worker.rs` | `367` / `333` | `280` / `261` | **`-23.7%`** | `-21.6%` | Unified local OCR readiness + added 2-worker per-engine semaphore loop |
| **Refactored Existing OCR Core Subtotal** *(excl. `workspace.rs` & new Ovis modules)* | **`8,135` / `7,415`** | **`6,105` / `5,779`** | **`-25.0%`** | **`-22.1%`** | **`-2,030` prod lines** removed across existing OCR modules while preserving 100% security & SIMD invariants |
| Exact `OVISOCR3_BENCHMARK.md` §4 script (`ocr*` + `mineru` + `model_hub` + `engine_config` + `setup` + `parse_worker`, includes new `ocr/vlm.rs`) | `7,978` / `7,266` | `6,809` / `6,450` | **`-14.7%`** | **`-11.2%`** | Net `-1,169` prod lines even WITH the entire new `ocr/vlm.rs` multi-VLM framework (`+738` prod lines) included |
| **New OvisOCR 3.0 & Shared Server Infrastructure** (`ocr/vlm.rs` `738/699` + `local_server.rs` `1,055/994`) | `0` / `0` | `+1,793` / `+1,693` | — | — | Reusable `VlmOcrProfile`/`VlmOcrDriver`, 24-category structured & markdown parsers, `ManagedLocalServer`, `LocalVlmRuntimeManager` |
| **Combined OCR Core Total** *(incl. new `vlm.rs` + `local_server.rs`, excl. `workspace.rs`)* | **`8,135` / `7,415`** | **`7,898` / `7,472`** | **`-2.9%`** | **`+0.8%`** | **Net `-237` prod lines** after adding a full second local Metal VLM OCR runtime & extensible multi-OCR framework |
| `src-tauri/src/commands/workspace.rs` OCR helpers + `reparse_page` | `628` / `590` | `947` / `906` (`714` excl. 3 new helper fns) | `+50.8%` | `+53.6%` | Added `build_native_flash_document` (146 L), `render_page_for_vlm` (43 L), `crop_vlm_image_blocks` (44 L), and `LocalVlmOcr` dispatch |
| **Combined Scoped OCR Total** *(all refactored + new OCR Rust incl. `workspace.rs`)* | **`8,763` / `8,005`** | **`8,845` / `8,378`** | **`+0.9%`** | **`+4.7%`** | `+82` prod lines across the full OCR stack including OvisOCR 3.0, native PDF fast-path, JPEG rendering, and 2-slot scheduling |

Inline + dedicated OCR unit/integration tests expanded (`local_server.rs` `+418`, `ocr/vlm.rs` `+286`, `live_ovisocr3_e2e.rs` `+214`, plus desktop JPEG/E2E tests in `pdf_bridge.rs` & `workspace.rs`; full workspace suite: `folio-core` `209 passed`, `folio-mac --lib` `49 passed`, Vitest `108 passed`).

---

## 4. Historical MinerU 4.5.6 baseline (Apple M5, 16 GB, macOS 27.3.1)

> Preserved unchanged from `v0.1.0-alpha.6`/`v0.1.0-alpha.7` as the MinerU 4.5.6 hardware reference baseline, alongside fresh `v0.1.1-alpha.1` verification in [`docs/E2E_VERIFICATION_REPORT.md`](E2E_VERIFICATION_REPORT.md).

### Test environment and exact versions

| Category | Measured value |
| :--- | :--- |
| OS and kernel | macOS `27.3.1` (`26C91`), Darwin `27.3.0` (`arm64`) |
| CPU and unified memory | Apple M5 (10 cores), `16.0 GiB` (`17,179,869,184 B`) |
| Python and MinerU core | Python `3.12.12` (`~/mineru-venv`), `mineru==4.5.6`, `docvortex==0.10.0`, `mineru-vl-utils==2.1.2`, `mineru-llama-cpp==0.2.4`, `onnxruntime==1.32.0` |
| PDF and image stack | `pypdfium2==5.16.1`, `pillow==13.0.0`, `numpy==2.5.5`, `reportlab==5.2.0`, `pypdf==7.2.0` |
| Offline flags | `MINERU_MODEL_SOURCE=local`, `MINERU_TELEMETRY_DISABLED=1`, `MINERU_PROFILE_STAGES=1`, `HF_HUB_OFFLINE=1` |
| Model packs | `OvisOCR3-GGUF` (2 files, `736,644,000 B`), `MinerU-4.5_models_onnx` (15 files, `433,220,824 B`), and `MinerU2.5-Pro-2605-1.2B-GGUF` (2 files, `1,240,476,096 B`) |
| Raw outputs | [`ovisocr3_q4km_apple_silicon.json`](../tests/ocr_cases/results/ovisocr3_q4km_apple_silicon.json), [`mineru_4_5_6_apple_silicon_onnx.json`](../tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json), [`mineru_4_5_6_apple_silicon_standard_simple.json`](../tests/ocr_cases/results/mineru_4_5_6_apple_silicon_standard_simple.json) |

<details>
<summary><b>Model pack SHA-256 inventory (<code>OvisOCR3-GGUF</code> + <code>MinerU-4.5_models_onnx</code>)</b></summary>

| Relative path | Bytes | SHA-256 |
| :--- | ---: | :--- |
| `OvisOCR3-GGUF/OvisOCR3.Q4_K_M.gguf` | 529,297,568 | `c7b0faf006f146883dedaf1e3c886088e3a36eb8abbbb21f95122ec5c0166e1e` |
| `OvisOCR3-GGUF/OvisOCR3.mmproj-bf16.gguf` | 207,346,432 | `b75172bce7c24944f02b8dd6cf434b3d027b7cd89f94cde73dfd07f863d281ec` |
| `Layout/PP-DocLayoutV4/inference.onnx` | 136,832,715 | `47e158c877ba082674a00463e01a52aa84917f3ba5a2c77731688c85eb4b6e75` |
| `Layout/PP-DocLayoutV4/inference.yml` | 1,482 | `12073ce49d0f7c96fc5ad5ebda2098267913b6b4a21fe453a9085765034ee408` |
| `MFR/pp_formulanet_plus_m_lite/graphs.zip` | 20,678,475 | `531ad1c92aaa1fa84f7f0f30f5344bed5b085e021354a3fd73241b350162857d` |
| `MFR/pp_formulanet_plus_m_lite/weights.data` | 181,646,464 | `1a06e1d27c810ffece90908b51af070c5ee066280cc970939d62a7c00a3893dd` |
| `OCR/paddleocr/ch_PP-OCRv6_small_det_infer.onnx` | 9,880,512 | `d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e` |
| `OCR/paddleocr/ch_PP-OCRv6_small_det_inference.yml` | 1,070 | `ec3a7a04155cfe4393d1cdac866da47cbfafc7f2ee202d684d04d281f80427c6` |
| `OCR/paddleocr/ch_PP-OCRv6_small_rec_infer.onnx` | 21,159,378 | `5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634` |
| `OCR/paddleocr/ch_PP-OCRv6_small_rec_inference.yml` | 150,752 | `c0541b06832948d7d3052e9ac6b572c6063d79ecd800493f4ec14d1b901c16d7` |
| `OCR/paddleocr/ch_PP-OCRv6_tiny_det_infer.onnx` | 1,780,590 | `193bab7a04fca699a6c82e6abb5b81bdb28177f0abd4062552b04908dafb19f8` |
| `OCR/paddleocr/ch_PP-OCRv6_tiny_det_inference.yml` | 1,068 | `a1fa68ab31e29252936328e728633180908f997023d9eacb81f175e326676554` |
| `OCR/paddleocr/seal_PP-OCRv4_det_infer.onnx` | 4,769,171 | `3e190df84542c2756975febe8f73603b587a23c7f7badfdd3fc8a986540d5bc0` |
| `OCR/paddleocr/seal_PP-OCRv4_det_inference.yml` | 711 | `e5b8dd5a727602bdd526d9db152cc767bc761198c453460df7c8f7ae59d2ea3c` |
| `Table/LynxTSR/eyes_splitter.onnx` | 43,789,130 | `49fce9ac7aed286352c6590e5e3fd954039b309ada764f92d6a0c49566402198` |
| `Table/LynxTSR/head.onnx` | 4,194,299 | `f1e88cd6255c7083ce0a49fbd0210949686a0be921984e21e5507d9b114103bb` |
| `Table/unet.onnx` | 8,335,007 | `0ea48d3a17e35ef5c2e498a5e799566073234d39b1079ca21d9f4fafe73c6d20` |

</details>

### Dataset inventory (`CC0-1.0` synthetic)

All 10 inputs are generated deterministically by [`scripts/generate_ocr_cases.py`](../scripts/generate_ocr_cases.py) with no copyrighted third-party documents. Committed golden fixtures under `tests/ocr_cases/golden/mineru_4_5_3_{flash,basic_auto,basic_ocr}/` stay intact for offline Rust `ocr_cases_integration` and `perf_bench` tests.

| Case ID | Format | Pages | Size (B) | Text layer | Coverage focus |
| :--- | :--- | :---: | ---: | :---: | :--- |
| `01_en_two_col_academic` | PDF | 1 | 68,977 | 1,638 chars | Two-column order, headings, KaTeX display equation, 5x3 table, caption, footer |
| `02_zh_en_bilingual` | PDF | 1 | 386,602 | 607 chars | Mixed ZH/EN prose, inline math symbols, `，。；「」` punctuation |
| `03_scanned_en_zh_raster` | PDF (raster) | 1 | 146,687 | 0 chars | 150 DPI image-only scan forcing OCR |
| `04_multipage_reading_order` | PDF | 3 | 55,701 | 1,762 chars | Page order `0,1,2`, interior table, `--pages 2`, per-page bbox |
| `05_img_clean_printed` | PNG | 1 | 28,280 | image | Clean English text and numbers (`16,384`, `99.42%`, `$42.50`, `433,220,824`) |
| `06_img_math_block` | PNG | 1 | 21,568 | image | 4 KaTeX display equations (fraction, sum with norm, integral, 2x2 matrix) |
| `07_img_table_grid` | PNG | 1 | 23,602 | image | Bordered 6x4 table (`LynxTSR`) |
| `08_img_bilingual_para` | PNG | 1 | 30,846 | image | Mixed ZH/EN paragraph with fullwidth punctuation and version tokens |
| `09_img_rotated_90` | PNG | 1 | 24,607 | image | 90-degree clockwise rotated EN+ZH card |
| `10_img_low_contrast_small` | JPEG (q=75) | 1 | 18,934 | image | 9 pt `#727272` on `#d8d8d8` with light blur and JPEG compression |

### Mode aggregate summary (Apple M5 16 GB, MinerU 4.5.6)

| Mode | Scope | Pass | Mean Sim | Mean CER | Key terms | Table F1 | Formula Sim\* | Inv | BBox Err | Warm ms/page | Warm p/min | Peak Self RSS | Peak Tree RSS |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | ---: | ---: |
| `flash` | Full 10 cases (12p) | 10/10 | `0.901` | `0.099` | `59/70` (`84.3%`) | `0.500`† | `0.000` (crop) | `0` | `0` | `1,426.4` | `42.1` | `1,017.5 MB` | `1,038.6 MB` |
| `basic_auto` | Full 10 cases (12p) | 10/10 | `0.985` | `0.015` | `68/70` (`97.1%`) | `1.000` | `0.804` | `0` | `0` | `1,073.2` | `55.9` | `1,912.0 MB` | `1,936.8 MB` |
| `basic_ocr` | Full 10 cases (12p) | 10/10 | `0.982` | `0.018` | `66/70` (`94.3%`) | `1.000` | `0.804` | `0` | `0` | `1,622.4` | `37.0` | `2,121.7 MB` | `2,158.9 MB` |
| `standard` (`--local-vlm`) | Simple single-page (`05`, `08`) | 2/2 | `0.995` | `0.005` | `15/17` (`88.2%`) | - | - | `0` | `0` | `3,825.7` | `15.7` | `1,911.2 MB` | `1,913.8 MB` |

\* Raw token similarity against unbraced ground-truth LaTeX; all 5 KaTeX equations in `01` and `06` parsed with equivalent mathematical meaning.
† `flash` scores `1.000` on native PDF tables (`01`, `04`) and `0.000` on HTML table markup for raster/image tables (`03`, `07`) because it emits whitespace-aligned plain text plus WebP crops.

### Reproduce commands

```bash
# 1. Regenerate 10 deterministic CC0 test cases and ground truth
python3 scripts/generate_ocr_cases.py

# 2. Run OvisOCR 3.0 evaluation on Apple Silicon (Q4_K_M + mmproj-bf16, 2-slot Metal)
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --engine ovis_ocr3 \
  --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
  --modes structured,markdown \
  --parallel 2 \
  --dpi 120 \
  --image-max-tokens 1024 \
  --output-json tests/ocr_cases/results/ovisocr3_q4km_apple_silicon.json

# 3. Run live Rust OvisOCR 3.0 E2E tests (standalone images + full macOS PDFKit JPEG desktop chain)
cargo test -p folio-core --test live_ovisocr3_e2e -- --ignored --nocapture
cargo test -p folio-mac --lib live_ovisocr3_desktop_pdf_jpeg_e2e -- --ignored --nocapture

# 4. Run local MinerU 4.5.6 ONNX evaluation (flash, basic_auto, basic_ocr)
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
  --modes flash,basic_auto,basic_ocr \
  --output-json tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json

# 5. Run live Rust MinerUV1Driver + FTS5 end-to-end test against a running mineru-api
MINERU_LIVE_URL=http://127.0.0.1:8000/v1 \
MINERU_LIVE_TIERS=flash,basic \
  cargo test -p folio-core --test live_mineru_e2e -- --ignored --nocapture
```
