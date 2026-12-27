# OCR Benchmark Report: MinerU 4.5.3 Baseline & MinerU 4.5.6 Apple Silicon

This report preserves the original **MinerU 4.5.3 CPU ONNX baseline** (Ubuntu 24.04 x86_64) and adds **MinerU 4.5.6 Apple Silicon (Apple M5, 16 GB)** measurements covering full `flash`/`basic_auto`/`basic_ocr` ONNX runs, simple single-page `standard` (`llama-cpp` Metal VLM) runs with process-tree RSS tracking, and live `mineru-api` HTTP + Rust `MinerUV1Driver` + SQLite FTS5 end-to-end tests. The fixture set and scoring method are unchanged.

---

## Goal & Scope

Independently validate `folio-mac`'s local OCR parsing layer against real **MinerU 4.5.3** (x86_64 CPU ONNX baseline) and **MinerU 4.5.6** (Apple M5 16 GB ONNX + local `llama-cpp` Metal VLM) execution using a compact, self-authored, license-safe (`CC0-1.0`) test suite committed under [`tests/ocr_cases/`](../tests/ocr_cases/):

- Verify end-to-end parsing accuracy across **PDFs** (2-column academic, ZH/EN bilingual, image-only scanned raster, 3-page handout) and **standalone images** (clean English, KaTeX math, bordered table, bilingual paragraph, 90° rotated, low-contrast JPEG).
- Verify `docvortex.middle 2.0` schema compliance, normalized `[0, 1]` bounding boxes, reading order, `--pages` range slicing, and `<table>` / `equation` block structures.
- Preserve the x86_64 CPU-only ONNX latency (cold vs. warm), per-stage breakdown (`MINERU_PROFILE_STAGES=1`), and RSS baseline alongside Apple M5 16 GB MinerU 4.5.6 ONNX (`flash`, `basic_auto`, `basic_ocr`), local Metal VLM (`standard` simple single-page cases with process-tree RSS), and live `mineru-api` HTTP + Rust `MinerUV1Driver` + SQLite FTS5 end-to-end measurements.

---

## Test Environment & Exact Versions

| Category | Measured Value |
| :--- | :--- |
| **OS / Kernel** | Ubuntu 24.04.5 LTS · Linux `6.18.65` (`x86_64`) |
| **CPU / RAM** | 4 vCPU (`Intel(R) Xeon(R) CPU @ 2.30GHz`) · `15.64 GiB` RAM (8 GiB swap) |
| **Execution Mode** | In-process `MinerUParser`, CPU-only ONNX (`providers=['CPUExecutionProvider']`, no GPU/MPS/VLM) |
| **Offline Flags** | `MINERU_MODEL_SOURCE=local` · `MINERU_TELEMETRY_DISABLED=1` · `MINERU_PROFILE_STAGES=1` · `HF_HUB_OFFLINE=1` |
| **Python / Core** | Python `3.12.16` · `mineru==4.5.3` · `docvortex==0.9.5` · `onnxruntime==1.32.0` |
| **PDF / Image Stack** | `pypdfium2==5.16.0` · `pillow==13.0.0` · `numpy==2.5.5` · `reportlab==5.2.0` · `pypdf==7.2.0` |
| **Support Packages** | `loguru==0.8.0` · `fastapi==0.168.5` · `uvicorn==0.58.0` · `pydantic==2.14.4` |
| **Generator Assets** | Headless Google Chrome (`--print-to-pdf`, local `node_modules/katex/dist`, zero network) + `Noto Sans/Serif CJK SC` |
| **Model Pack** | `MinerU-4.5_models_onnx` — **15 files**, **`433,220,824` B** (`413.15 MiB`) |
| **Run Timestamp** | `2026-12-26T14:44:11Z` (raw output: [`tests/ocr_cases/results/mineru_4_5_3_cpu_onnx.json`](../tests/ocr_cases/results/mineru_4_5_3_cpu_onnx.json)) |

<details>
<summary><b> Model Pack SHA-256 Inventory (<code>MinerU-4.5_models_onnx</code>, 15 files, 433,220,824 B)</b></summary>

| Relative Path | Bytes | SHA-256 |
| :--- | ---: | :--- |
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

---

## Dataset Inventory (`CC0-1.0` Synthetic)

All 10 inputs are deterministically generated by [`scripts/generate_ocr_cases.py`](../scripts/generate_ocr_cases.py) with zero copyrighted third-party content. Committed directory breakdown (**56 files, `1,250,818` B / `1.19 MiB`**; no binary WebP crops committed):

- Root metadata: `README.md` (`5,062` B) + `manifest.json` (`3,013` B) — 2 files (`8,075` B / `7.9 KiB`)
- `inputs/`: 10 files (`805,804` B / `786.9 KiB`)
- `gt/`: 10 ground-truth JSON files (`19,281` B / `18.8 KiB`)
- `golden/`: 30 compact `middle_json.json` files + `sample_profile_stages.log` — 31 files (`168,363` B / `164.4 KiB`)
- `results/`: 3 files (`249,295` B / `243.5 KiB`)
  - `mineru_4_5_3_cpu_onnx.json` (`118,327` B)
  - `mineru_4_5_6_apple_silicon_onnx.json` (`122,091` B)
  - `mineru_4_5_6_apple_silicon_standard_simple.json` (`8,877` B)

| Case ID | Format | Pages | Size (B) | Text Layer | Coverage Focus |
| :--- | :--- | :---: | ---: | :---: | :--- |
| `01_en_two_col_academic` | PDF | 1 | 68,977 | 1,638 chars | 2-column order, title/headings, KaTeX display eq, 5×3 table, caption, footer |
| `02_zh_en_bilingual` | PDF | 1 | 386,602 | 607 chars | Mixed ZH/EN prose, inline math symbols, `，。；「」` punctuation |
| `03_scanned_en_zh_raster` | PDF (raster) | 1 | 146,687 | **0 chars** | 150 DPI JPEG-in-PDF scan with grain (forces genuine OCR) |
| `04_multipage_reading_order` | PDF | 3 | 55,701 | 1,762 chars | Page order `0,1,2`, interior table, `--pages 2`, per-page bbox |
| `05_img_clean_printed` | PNG | 1 | 28,280 | image | Crisp English + numbers (`16,384`, `99.42%`, `$42.50`, `433,220,824`) |
| `06_img_math_block` | PNG | 1 | 21,568 | image | 4 KaTeX equations (fraction, sum+norm, integral, 2×2 matrix) |
| `07_img_table_grid` | PNG | 1 | 23,602 | image | Bordered 6×4 structured table (`LynxTSR`) |
| `08_img_bilingual_para` | PNG | 1 | 30,846 | image | Mixed ZH/EN paragraph with `「，」「。」「；」` and version tokens |
| `09_img_rotated_90` | PNG | 1 | 24,607 | image | 90° clockwise rotated EN+ZH card (orientation handling) |
| `10_img_low_contrast_small` | JPEG (q=75) | 1 | 18,934 | image | 9 pt `#727272` on `#d8d8d8`, blur `r=0.35`, grain (degradation floor) |

---

## Accuracy and performance results

### Mode Aggregate Summary (10 Cases / 12 Pages per Mode)

| Mode | Pass | Mean Sim | Mean CER | Key Terms | HTML Table F1 | Formula Token Sim\* | Order Inv | BBox Err | Warm ms/page | Warm pages/min | Cumulative Peak RSS\*\* |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | ---: |
| `flash` | 10/10 | `0.901` | `0.099` | `59/70` (`84.3%`) | `0.500`† | `0.000` (crop only) | `0` | `0` | `1,853.3` | `32.4` | `1,268.2 MB` |
| `basic_auto` | 10/10 | **`0.985`** | **`0.015`** | **`68/70`** (`97.1%`) | **`1.000`** | **`0.804`** | `0` | `0` | `2,703.1` | `22.2` | `3,943.5 MB` |
| `basic_ocr` | 10/10 | `0.982` | `0.018` | `66/70` (`94.3%`) | **`1.000`** | **`0.804`** | `0` | `0` | `3,866.0` | `15.5` | `3,943.5 MB` |

\* Exact raw token similarity against unbraced GT LaTeX (see [Real findings and edge cases](#real-findings-and-edge-cases); all 5 KaTeX equations were semantically accurate).
\*\* Measured via `resource.getrusage(RUSAGE_SELF).ru_maxrss` across a single process executing `flash → basic_auto → basic_ocr`: native-PDF `flash` stayed at `130.7–149.3 MB`, image `flash` loaded OCR ONNX (`1,027.5–1,268.2 MB`), and `basic` loaded MFR ONNX (`2,975.8–3,519.9 MB` live RSS, **`3,943.5 MB`** peak).
† `flash` achieved **`1.000`** on native PDF tables (`01`, `04`) and **`0.000`** on HTML table parsing for image/raster tables (`03`, `07`) because it emitted whitespace-aligned plain text rather than `<table>` HTML (text itself remained readable inside `table_body.content`).

**Page-range check (`--pages 2` on `04_multipage_reading_order.pdf`, `basic_auto` warm):**
`pages_returned=1` · `page_indices=[1]` · `MULTIPAGE-MARKER-P2=True` · `MULTIPAGE-MARKER-P3=False` · `bbox_violations=0` · **`1,595.0 ms`**.

### Per-Case Matrix (`flash` / `basic_auto` / `basic_ocr`)

| Case ID | Mode | Wall (ms) | Sim | CER | Key Terms | Table F1 (`tbody`) | Formula Sim | Inv | BBox Err | Notes / Missing Terms |
| :--- | :--- | ---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| `01_en_two_col_academic` | `flash` | 3,749.9\* | 0.954 | 0.046 | 8/8 | 1.000 (`false`) | 0.000 (empty) | 0 | 0 | cold tier init; equation crop saved (20.6 KB) |
| `01_en_two_col_academic` | `basic_auto` | 30,800.7\* | 0.998 | 0.002 | 8/8 | 1.000 (`true`) | 0.778 | 0 | 0 | cold MFR init (`28.1 s` nested); semantically exact eq |
| `01_en_two_col_academic` | `basic_ocr` | 7,956.4 | 0.998 | 0.002 | 8/8 | 1.000 (`false`) | 0.778 | 0 | 0 | warm OCR across full 2-col page |
| `02_zh_en_bilingual` | `flash` | 830.4 | 0.944 | 0.056 | 12/12 | — | — | 0 | 0 | native text layer; `149.3 MB` RSS |
| `02_zh_en_bilingual` | `basic_auto` | 3,762.6 | 0.892 | 0.108 | 12/12 | — | — | 0 | 0 | `「。」` misflagged as `equation_inline` |
| `02_zh_en_bilingual` | `basic_ocr` | 5,450.7 | 0.863 | 0.137 | 10/12 | — | — | 0 | 0 | missed `O(n log n)` (`O(nlog n)`), `「；」` (`「;」`) |
| `03_scanned_en_zh_raster` | `flash` | 5,991.9 | 0.800 | 0.200 | 6/8 | 0.000 (`false`) | — | 0 | 0 | plain-text table; missed `413.15`, `MiB`; RSS→`1,027.5 MB` |
| `03_scanned_en_zh_raster` | `basic_auto` | 3,814.5 | 0.985 | 0.015 | 8/8 | 1.000 (`false`) | — | 0 | 0 | `LynxTSR` HTML table without `<tbody>` |
| `03_scanned_en_zh_raster` | `basic_ocr` | 3,442.3 | 0.985 | 0.015 | 8/8 | 1.000 (`false`) | — | 0 | 0 | identical accuracy to `basic_auto` (no text layer) |
| `04_multipage_reading_order` (3p) | `flash` | **433.4** | 0.998 | 0.002 | 6/6 | 1.000 (`false`) | — | 0 | 0 | **`144.5 ms/page`** warm native PDF |
| `04_multipage_reading_order` (3p) | `basic_auto` | 5,165.5 | 0.998 | 0.002 | 6/6 | 1.000 (`true`) | — | 0 | 0 | `1,721.8 ms/page` warm |
| `04_multipage_reading_order` (3p) | `basic_ocr` | 11,277.9 | 0.995 | 0.005 | 6/6 | 1.000 (`false`) | — | 0 | 0 | `3,759.3 ms/page` warm full OCR |
| `05_img_clean_printed` | `flash` | 2,663.9 | **1.000** | **0.000** | 8/8 | — | — | 0 | 0 | exact match (`$42.50`, `16,384`, `433,220,824`) |
| `05_img_clean_printed` | `basic_auto` | 2,008.1 | **1.000** | **0.000** | 8/8 | — | — | 0 | 0 | exact match |
| `05_img_clean_printed` | `basic_ocr` | 2,755.7 | **1.000** | **0.000** | 8/8 | — | — | 0 | 0 | exact match |
| `06_img_math_block` | `flash` | 1,524.0 | 1.000 | 0.000 | 4/4 | — | 0.000 (4 empty) | 0 | 0 | all 4 equation crops preserved (`15,896 B`) |
| `06_img_math_block` | `basic_auto` | 4,988.5 | 1.000 | 0.000 | 4/4 | — | 0.831 | 0 | 0 | Eq 3 & Eq 4 exact `1.000`; Eq 1–2 extra braces |
| `06_img_math_block` | `basic_ocr` | 5,415.6 | 1.000 | 0.000 | 4/4 | — | 0.831 | 0 | 0 | identical MFR predictions to `basic_auto` |
| `07_img_table_grid` | `flash` | 3,082.1 | 0.334 | 0.666 | 0/7 | 0.000 (`false`) | — | 0 | 0 | plain whitespace table text (no HTML `<td>`) |
| `07_img_table_grid` | `basic_auto` | 3,902.7 | **1.000** | **0.000** | 7/7 | **1.000** (`false`) | — | 0 | 0 | `24/24` cells matched (`LynxTSR`) |
| `07_img_table_grid` | `basic_ocr` | 3,342.7 | **1.000** | **0.000** | 7/7 | **1.000** (`false`) | — | 0 | 0 | `24/24` cells matched (`LynxTSR`) |
| `08_img_bilingual_para` | `flash` | 1,748.1 | 0.985 | 0.016 | 7/9 | — | — | 0 | 0 | `ONNX Runtime1.32.0`, `「;」` |
| `08_img_bilingual_para` | `basic_auto` | 2,241.4 | 0.985 | 0.016 | 7/9 | — | — | 0 | 0 | `ONNX Runtime1.32.0`, `「;」` |
| `08_img_bilingual_para` | `basic_ocr` | 2,445.1 | 0.985 | 0.016 | 7/9 | — | — | 0 | 0 | `ONNX Runtime1.32.0`, `「;」` |
| `09_img_rotated_90` | `flash` | 2,381.2 | 0.996 | 0.004 | 4/4 | — | — | 0 | 0 | 90° rotated image handled cleanly |
| `09_img_rotated_90` | `basic_auto` | 2,163.1 | 0.996 | 0.004 | 4/4 | — | — | 0 | 0 | 90° rotated image handled cleanly |
| `09_img_rotated_90` | `basic_ocr` | 1,728.4 | 0.996 | 0.004 | 4/4 | — | — | 0 | 0 | 90° rotated image handled cleanly |
| `10_img_low_contrast_small` | `flash` | 1,731.6 | **1.000** | **0.000** | 4/4 | — | — | 0 | 0 | 9 pt `#727272` on `#d8d8d8` q=75 exact match |
| `10_img_low_contrast_small` | `basic_auto` | 1,687.1 | **1.000** | **0.000** | 4/4 | — | — | 0 | 0 | exact match |
| `10_img_low_contrast_small` | `basic_ocr` | 2,576.9 | **1.000** | **0.000** | 4/4 | — | — | 0 | 0 | exact match |

\* First cold call of that tier (includes lazy ONNX session initialization).

### Aggregate Stage Breakdown (`MINERU_PROFILE_STAGES=1`, Total Across 10 Cases)

> Nesting caveat: MinerU wraps lazy `model.initialize` *inside* the triggering stage (e.g., `28,141.0 ms` of MFR init is nested inside `pdf.formulas: 28,831.6 ms` on `01` `basic_auto`). Do **not** sum all stage totals to estimate wall time.

| Stage Name | `flash` (ms) | `basic_auto` (ms) | `basic_ocr` (ms, warm) |
| :--- | ---: | ---: | ---: |
| `pdf.formulas` | — | 32,505.3 (incl. 28.1s init) | 5,945.3 |
| `model.initialize` | 1,962.6 | 28,278.5 | — |
| `pdf.layout` | 8,832.9 | 15,230.5 | 16,253.2 |
| `pdf.ocr_recognition` | 3,975.4 | 3,676.4 | 12,731.0 |
| `pdf.table_recognition` | — | 2,658.5 | 5,240.9 |
| `pdf.ocr_detection` | 1,255.1 | 2,505.7 | 3,179.5 |
| `pdf.cleanup` | 783.6 | 1,234.6 | 1,305.5 |
| `pdf.render` | 318.1 | 841.1 | 788.9 |
| `pdf.text_fill` | 12.9 | 609.8 | 100.6 |
| `pdf.prepare` | 2,311.3 | 338.6 | 1.0 |

<details>
<summary><b>📄 Sample Real <code>MINERU_PROFILE_STAGES=1</code> Output (<code>tests/ocr_cases/golden/sample_profile_stages.log</code>)</b></summary>

```text
2026-12-26 14:42:09.492 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.prepare, elapsed_s=0.016312, pid=168589
2026-12-26 14:42:09.587 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.render, elapsed_s=0.094808, pid=168589
2026-12-26 14:42:10.650 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.layout, elapsed_s=1.053663, pid=168589
2026-12-26 14:42:10.678 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.table_orientation, elapsed_s=0.027561, pid=168589
2026-12-26 14:42:10.710 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.native_tables, elapsed_s=0.031534, pid=168589
2026-12-26 14:42:38.852 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=model.initialize, elapsed_s=28.140970, pid=168589
2026-12-26 14:42:39.542 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.formulas, elapsed_s=28.831569, pid=168589
2026-12-26 14:42:39.543 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.table_recognition, elapsed_s=0.000037, pid=168589
2026-12-26 14:42:39.574 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.formula_numbers, elapsed_s=0.030754, pid=168589
2026-12-26 14:42:40.023 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.ocr_detection, elapsed_s=0.448823, pid=168589
2026-12-26 14:42:40.079 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.text_fill, elapsed_s=0.055638, pid=168589
2026-12-26 14:42:40.080 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.seals, elapsed_s=0.000017, pid=168589
2026-12-26 14:42:40.106 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.image_assets, elapsed_s=0.025291, pid=168589
2026-12-26 14:42:40.110 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.geometry, elapsed_s=0.000076, pid=168589
2026-12-26 14:42:40.262 | INFO     | mineru.utils.timing:stage_timer:23 - MinerU stage: name=pdf.cleanup, elapsed_s=0.151077, pid=168589
2026-12-26 14:42:40.262 | INFO     | mineru.backend.analyze:_log_infer_performance:27 - model_list infer finished, file_suffix=pdf, pages=1, cost=30.617949s, speed=0.033 page/s
```

</details>

---

## Real findings and edge cases

1. **Formula recognition (`pp_formulanet_plus_m_lite`) diverges sharply by typography:**
   - On **real KaTeX Computer Modern glyphs** (`01`, `06`), all **5/5** equations were semantically correct (Eq 3 definite integral and Eq 4 2×2 matrix matched verbatim at `1.000`).
   - On **non-TeX Helvetica/Symbol PDF glyphs** (earlier `sample_paper.pdf` generated with ReportLab), both `basic_auto` and `basic_ocr` corrupted the equation verbatim to:
     `L ( \Theta ) = \sum \log p ( y _ { \_ } i / x _ { \_ } i , c _ { \_ } i ) + \lambda / / \Theta / / ^ { 2 }`
     (`|` → `/`, `||` → `//`, `\theta` → `\Theta`, `_i` → `_ { \_ } i`).
   - In `flash` mode, all equation blocks emit `content: ""` while keeping `image_path` crops (`15.9–20.6 KB` total WebP per page).

<details>
<summary><b>∑ Verbatim Predicted LaTeX vs. Ground Truth (<code>basic_auto</code> &amp; <code>basic_ocr</code>)</b></summary>

| Case | Expected LaTeX | Predicted LaTeX (verbatim) | Token Sim | Exact |
| :--- | :--- | :--- | :---: | :---: |
| `01` Eq 1 | `L(\theta) = \sum \log p(y_i \| x_i, c_i) + \lambda \|\theta\|^2` | `L ( \theta ) = \sum \log p ( y _ { i } \| x _ { i } , c _ { i } ) + \lambda \| \theta \| ^ { 2 }` | `0.778` | No (braces) |
| `06` Eq 1 | `x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}` | `x = { \frac { - b \pm { \sqrt { b ^ { 2 } - 4 a c } } } { 2 a } }` | `0.607` | No (braces) |
| `06` Eq 2 | `\mathcal{L}(\theta) = \sum_{i=1}^{N} \log p(y_i \mid x_i) + \lambda \|\theta\|_2^2` | `\mathcal { L } ( \theta ) = \sum _ { i = 1 } ^ { N } \operatorname { l o g } p ( y _ { i } \mid x _ { i } ) + \lambda \| \theta \| _ { 2 } ^ { 2 } ,` | `0.717` | No (braces + trailing `,`) |
| `06` Eq 3 | `I = \int_{0}^{\infty} e^{-x^2} \, dx = \frac{\sqrt{\pi}}{2}` | `I = \int_{0}^{\infty} e^{-x^2}   dx = \frac{\sqrt{\pi}}{2}` | **`1.000`** | **Yes** |
| `06` Eq 4 | `A = \begin{bmatrix} 1 & 2 \\ 3 & 4 \end{bmatrix}` | `A = \begin{bmatrix} 1 & 2 \\ 3 & 4 \end{bmatrix}` | **`1.000`** | **Yes** |
| `sample_paper` | `L(\theta) = \sum \log p(y_i \| x_i, c_i) + \lambda \|\theta\|^2` | `L ( \Theta ) = \sum \log p ( y _ { \_ } i / x _ { \_ } i , c _ { \_ } i ) + \lambda / / \Theta / / ^ { 2 }` | — | **No (corrupted)** |

</details>

2. **CJK inline-formula false positive (`02_zh_en_bilingual.pdf`):**
   Both `basic_auto` and `basic_ocr` misclassified **`「。」`** (Chinese period in corner brackets) as `equation_inline`: `\Gamma _ { \mathrm { ~ o ~ l ~ v ~ } }`. It also converted `bbox ∈ [0, 1]` to `equation_inline` (`\mathtt { b b o x } \in [ 0 , 1 ]`). That explains why prose similarity dropped to `0.892` (`basic_auto`) and `0.863` (`basic_ocr`).
3. **`flash` emits plain monospace text instead of HTML `<table>` for image/raster tables (`03`, `07`):**
   On native PDFs (`01`, `04`), `flash` returned HTML tables with `F1 = 1.000`. On rasterized PDF (`03`) and PNG (`07`), `flash` returned whitespace-aligned plain text inside `table_body.content` (HTML cell `F1 = 0.000`) plus `image_path` WebP crop, and jumped RSS from `149.3 MB` to `1,027.5–1,268.2 MB` by lazily initializing OCR ONNX.
4. **`<table><tbody>` vs. `<table><tr>` inconsistency:**
   `basic_auto` included `<tbody>` only for native PDF tables (`01`, `04`). `LynxTSR` image/scanned tables (`03`, `07`), all `basic_ocr` tables, and all `flash` tables emitted `<table><tr>...` without `<tbody>`. HTML consumers and Rust tests must accept both shapes.
5. **Bilingual spacing & fullwidth punctuation folding (`02`, `08`):**
   `PP-OCRv6_small` dropped ASCII/digit boundary spaces (`ONNX Runtime1.32.0`, `O(nlog n)`) and folded fullwidth semicolon/colon (`「；」` → `「;」`, `：` → `:`) in image/OCR modes.
6. **Stress cases passed cleanly:**
   `09_img_rotated_90.png` (90° clockwise EN+ZH) scored `0.996` (`4/4` terms, `0` inversions, `0` bbox errors) and `10_img_low_contrast_small.jpg` (9 pt gray-on-gray, JPEG q=75) scored **`1.000`** (`4/4` terms) across all three modes.
7. **Profiling log format gap (`bench.rs`):**
   MinerU 4.5.3 outputs `MinerU stage: name=<stage>, elapsed_s=<sec>, pid=<pid>` and `model_list infer finished, file_suffix=<ext>, pages=<n>, cost=<sec>s, speed=<p/s> page/s`. `crates/folio-core/src/engine/bench.rs` previously only parsed JSON lines and `[profile] name: 123ms` syntax.

---

## Verified vs. not verified locally

| Area | Status | Notes |
| :--- | :---: | :--- |
| MinerU 4.5.3 `flash` & `basic` (`auto`/`ocr`) on x86_64 CPU ONNX | Verified | 10/10 cases baseline preserved in `results/mineru_4_5_3_cpu_onnx.json` |
| MinerU 4.5.6 `flash` & `basic` (`auto`/`ocr`) on Apple M5 16 GB | Verified | 10/10 cases, `0` inversions, `0` bbox errors (`results/mineru_4_5_6_apple_silicon_onnx.json`) |
| MinerU 4.5.6 `standard` (`llama-cpp` Metal VLM, simple cases) on Apple M5 16 GB | Verified | 2/2 simple single-page cases (`05`, `08`), Mean Sim `0.995`, Peak Tree RSS `1,913.8 MB` (`results/mineru_4_5_6_apple_silicon_standard_simple.json`) |
| Live `mineru-api` HTTP `/v1/tasks` + Rust `MinerUV1Driver` + FTS5 (`live_mineru_e2e`) | Verified | `flash` (10/10) + `basic` (10/10 + `pages=2` slice) + `standard` (`05`, `08`) under strict `offline_lock=true` |
| Multi-page `--pages 2` range slicing (`page_idx=[1]`) | Verified | `697.6 ms` on Apple M5 (`1,595.0 ms` on x86_64 baseline), `p2=True`, `p3=False`, `0` bbox errors |
| `MinerU-4.5_models_onnx` (15 files, `433,220,824 B`) & `MinerU2.5-Pro-2605-1.2B-GGUF` (2 files, `1,240,476,096 B`) | Verified | Exact size & SHA-256 verified, zero network during eval |
| `advanced` tier (full VLM on complex multi-page PDFs) | Not verified | Deferred on 16 GB base hosts to stay within the `8,704 MB` safe line |
| Cloud OCR APIs (PaddleOCR-VL, TextIn, LlamaParse, Mistral, Reducto, Azure) | Not verified | Offline evaluation; fixture-tested in `folio-core` |

---

## Apple M5 (16 GB) + MinerU 4.5.6 Real Measurements

### Test Environment & Exact Versions

| Category | Measured Value |
| :--- | :--- |
| **OS / Kernel** | macOS `27.3.1` (`26C91`) · Darwin `27.3.0` (`arm64`) |
| **CPU / Unified Memory** | `Apple M5` (10 cores) · `16.0 GiB` (`17,179,869,184 B`) |
| **Python / MinerU Core** | Python `3.12.12` (`~/mineru-venv`) · `mineru==4.5.6` · `docvortex==0.10.0` · `mineru-vl-utils==2.1.2` · `mineru-llama-cpp==0.2.4` · `onnxruntime==1.32.0` |
| **PDF / Image Stack** | `pypdfium2==5.16.1` · `pillow==13.0.0` · `numpy==2.5.5` · `reportlab==5.2.0` · `pypdf==7.2.0` |
| **Offline Flags** | `MINERU_MODEL_SOURCE=local` · `MINERU_TELEMETRY_DISABLED=1` · `MINERU_PROFILE_STAGES=1` · `HF_HUB_OFFLINE=1` |
| **Model Packs** | `MinerU-4.5_models_onnx` (15 files, `433,220,824 B`) + `MinerU2.5-Pro-2605-1.2B-GGUF` (2 files, `1,240,476,096 B`) |
| **Raw Outputs** | [`tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json`](../tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json) · [`tests/ocr_cases/results/mineru_4_5_6_apple_silicon_standard_simple.json`](../tests/ocr_cases/results/mineru_4_5_6_apple_silicon_standard_simple.json) |

### Mode Aggregate Summary (Apple M5 16 GB, MinerU 4.5.6)

> `Peak Tree RSS` sums RSS across the Python process and all descendant processes (including any spawned `llama-server` / `mineru-llama-cpp` worker) via continuous `ps -eo pid=,ppid=,rss=` sampling during every `parse()` call.

| Mode | Scope | Pass | Mean Sim | Mean CER | Key Terms | Table F1 | Formula Sim | Inv | BBox Err | Warm ms/page | Warm p/min | Peak Self RSS | Peak Tree RSS |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | ---: | ---: |
| `flash` | Full 10 cases (12p) | 10/10 | `0.901` | `0.099` | `59/70` (`84.3%`) | `0.500` | `0.000` (crop) | `0` | `0` | `1,426.4` | `42.1` | `1,017.5 MB` | `1,038.6 MB` |
| `basic_auto` | Full 10 cases (12p) | 10/10 | **`0.985`** | **`0.015`** | **`68/70`** (`97.1%`) | **`1.000`** | **`0.804`** | `0` | `0` | **`1,073.2`** | **`55.9`** | `1,912.0 MB` | `1,936.8 MB` |
| `basic_ocr` | Full 10 cases (12p) | 10/10 | `0.982` | `0.018` | `66/70` (`94.3%`) | **`1.000`** | **`0.804`** | `0` | `0` | `1,622.4` | `37.0` | `2,121.7 MB` | `2,158.9 MB` |
| `standard` (`--local-vlm`) | Simple single-page (`05`, `08`) | 2/2 | **`0.995`** | **`0.005`** | `15/17` (`88.2%`) | — | — | `0` | `0` | `3,825.7` | `15.7` | `1,911.2 MB` | **`1,913.8 MB`** |

- **Speedup vs. MinerU 4.5.3 x86_64 baseline:** `basic_auto` warm latency dropped from `2,703.1 ms/p` to **`1,073.2 ms/p`** (**2.52× faster**), `basic_ocr` from `3,866.0 ms/p` to **`1,622.4 ms/p`** (**2.38× faster**), 3-page native PDF `04` in `flash` dropped from `144.5 ms/p` to **`62.3 ms/p`** (`186.8 ms` total), and `--pages 2` slicing dropped from `1,595.0 ms` to **`697.6 ms`**.
- **Memory safety on 16 GB:** `basic_auto`/`basic_ocr` peak tree RSS stayed at `1,936.8–2,158.9 MB` (vs. `3,943.5 MB` on Linux x86_64); `standard` with local `llama-cpp` Metal VLM peaked at **`1,913.8 MB`** process-tree RSS, well below Folio's `8,704 MB` 16 GB safe line.
- **VLM spacing fix on `08_img_bilingual_para`:** `standard` recovered the ASCII/digit boundary space (`ONNX Runtime 1.32.0`) that `PP-OCRv6_small` dropped in `basic` (`ONNX Runtime1.32.0`), lifting text similarity from `0.985` to **`0.990`** (`cer=0.010`); only two fullwidth punctuation tokens (`「，」`, `「；」`) were folded to ASCII `,`/`;`.

### Apple M5 Per-Case Summary (`flash` / `basic_auto` / `basic_ocr` / `standard`)

| Case ID | `flash` Wall (ms) | `basic_auto` Wall (ms) | `basic_ocr` Wall (ms) | `standard` Wall (ms) | `basic_auto` Sim / Tree RSS | `standard` Sim / Tree RSS |
| :--- | ---: | ---: | ---: | ---: | :---: | :---: |
| `01_en_two_col_academic` | 14,559.6\* | 4,667.7\* | 3,922.3 | — | `0.998` / `1,936.8 MB` | — |
| `02_zh_en_bilingual` | 335.1 | 1,598.5 | 2,895.1 | — | `0.892` / `1,642.7 MB` | — |
| `03_scanned_en_zh_raster` | 10,071.0 | 1,503.0 | 1,941.1 | — | `0.985` / `1,610.5 MB` | — |
| `04_multipage_reading_order` (3p) | **186.8** | 1,935.9 | 4,112.2 | — | `0.998` / `1,613.2 MB` | — |
| `05_img_clean_printed` | 1,139.6 | 1,038.5 | 907.9 | 28,678.7\* | `1.000` / `1,425.8 MB` | **`1.000`** / `1,913.8 MB` |
| `06_img_math_block` | 669.5 | 1,712.0 | 1,578.6 | — | `1.000` / `1,759.5 MB` | — |
| `07_img_table_grid` | 849.4 | 1,243.7 | 1,333.4 | — | `1.000` / `1,828.5 MB` | — |
| `08_img_bilingual_para` | 818.1 | 884.2 | 894.0 | **3,825.7** | `0.985` / `1,773.4 MB` | **`0.990`** / `1,824.4 MB` |
| `09_img_rotated_90` | 708.2 | 883.4 | 837.6 | — | `0.996` / `1,701.5 MB` | — |
| `10_img_low_contrast_small` | 912.8 | 1,006.5 | 1,046.5 | — | `1.000` / `1,712.0 MB` | — |

\* First cold call of that tier (`basic_auto` includes lazy ONNX MFR init `~3.4 s`; `standard` includes `11.7 s` `llama-cpp-engine` Metal model load).

### Live `mineru-api` HTTP + Rust `MinerUV1Driver` + SQLite FTS5 End-to-End (`live_mineru_e2e`)

Executed against a real `~/mineru-venv/bin/mineru-api --host 127.0.0.1 --port <ephemeral> --tier standard --concurrency 1` instance under strict `offline_lock=true` and temporary `MINERU_HOME`:

- `MINERU_LIVE_TIERS=flash,basic`: **PASS (`25.66 s`)** — 10/10 `flash` cases (including `06_img_math_block` preserving `image_path` on all equation blocks), 10/10 `basic` cases, `04_multipage_reading_order` `page_range="2"` slice (`MULTIPAGE-MARKER-P2` present, P1/P3 absent), `0` bbox violations, all persisted to SQLite and retrieved via `hybrid_retrieve`.
- `MINERU_LIVE_TIERS=standard MINERU_LIVE_CASES=05_img_clean_printed,08_img_bilingual_para`: **PASS (`6.01 s`)** — `05` (`3,250.0 ms`, 4 blocks) and `08` (`2,154.6 ms`, 3 blocks), `0` bbox violations, persisted and retrieved via FTS5 `hybrid_retrieve`.
- **MinerU 4.5.6 offline discovery:** Under `model.source: local`, MinerU 4.5.6 validates `MinerU-4.5_models_onnx` via its built-in release manifest, whereas non-release-manifest repos such as `MinerU2.5-Pro-2605-1.2B-GGUF` require a v1 `.mineru_complete` JSON file (`{"version": 1, "files": {...}}`) in the repo directory. `scripts/eval_ocr.py` synthesizes `.mineru_complete` inside its temporary `MINERU_HOME` for VLM packs while keeping ONNX packs symlinked at directory level so ONNXRuntime's external-data (`weights.data`) realpath check stays inside the model directory.

---

## Reproduce Commands

```bash
# 1. Regenerate 10 deterministic CC0 test cases & ground truth
python3 scripts/generate_ocr_cases.py

# 2. Run local ONNX evaluation on Apple Silicon (flash, basic_auto, basic_ocr)
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --model-dir "$HOME/Library/Application Support/Folio/models" \
  --modes flash,basic_auto,basic_ocr \
  --output-json tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json

# 3. Run local llama-cpp Metal standard tier on simple single-page cases (16 GB hosts)
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --model-dir "$HOME/Library/Application Support/Folio/models" \
  --modes standard \
  --cases 05_img_clean_printed,08_img_bilingual_para \
  --local-vlm \
  --output-json tests/ocr_cases/results/mineru_4_5_6_apple_silicon_standard_simple.json

# 4. Run live Rust MinerUV1Driver + FTS5 end-to-end test against a running mineru-api
MINERU_LIVE_URL=http://127.0.0.1:8000/v1 \
MINERU_LIVE_TIERS=flash,basic \
  cargo test -p folio-core --test live_mineru_e2e -- --ignored --nocapture
```

> Note: root `.gitignore` excludes `*.log`; if regenerating golden logs, stage with `git add -f tests/ocr_cases/golden/sample_profile_stages.log`. Existing `mineru_4_5_3_*` golden directories are preserved by default unless `--golden-prefix mineru_4_5_3` is explicitly passed.

---

## Conclusions & Optimization Recommendations

1. **Keep `standard` (VLM) as default for accuracy + preserve `image_path` crops as fallback.**
   ONNX MFR handles textbook KaTeX cleanly but corrupts non-TeX typography (`|`→`/`, `||`→`//`), misclassifies Chinese `「。」` as inline math (`\Gamma_{\mathrm{~o~l~v~}}`), and drops CJK/ASCII spaces (`ONNX Runtime1.32.0`). Always persisting extracted `images/*.webp` crops lets `ReflowPane` show original equations safely whenever MFR is unavailable or low-confidence.
2. **Guard the `8,704 MB` M1 Pro memory ceiling against ONNX MFR (`3,943.5 MB` peak RSS).**
   CPU ONNX MFR alone added **`~2.7 GiB` RSS** and **`28.1 s` cold init** (`decoder.draft.onnx`). Never keep `basic` ONNX MFR resident simultaneously alongside a local `1.2B` VLM server (`~4.1 GB`). Keep `flash` pure-native (`130–149 MB`, `144 ms/page`) for initial indexing and unload idle ONNX sessions before escalating to VLM.
3. **Auto-upgrade `flash` when `table_body.content` lacks HTML `<table>` markup.**
   On scanned PDFs (`03`) and table images (`07`), `flash` returned plain whitespace-aligned text (`tblF1=0.000`). Triggering a targeted `basic`/`standard` page reparse when a table block has no `<td`/`<th` tags improves structured rendering without full-book overhead.
4. **MinerU 4.5 stage log parsing in `crates/folio-core/src/engine/bench.rs` (completed):**
   `crates/folio-core/src/engine/bench.rs` now parses real MinerU 4.5 `MinerU stage: name=<stage>, elapsed_s=<sec>, pid=<pid>` and `model_list infer finished` lines (verified by `parses_real_mineru_45_stage_and_summary_logs`), while keeping nested `model.initialize` timings separate from wall time.
5. **Normalize FTS/table queries carefully.**
   Accept both `<table><tbody><tr>` and `<table><tr>` shapes, strip/tolerate fullwidth-vs-halfwidth `;`/`:` drift, and tokenize CJK+ASCII transitions (e.g., `Runtime1.32.0`) so `PP-OCRv6_small` spacing drops do not hurt recall.
6. **Apple Silicon cold-start & `--local-vlm` measurements (completed on Apple M5 16 GB):**
   On Apple M5 16 GB with MinerU 4.5.6, cold ONNX MFR initialization dropped from `28.1 s` (4 x86_64 Xeon vCPUs) to `~3.4 s`, and `--local-vlm` (`llama-cpp-engine` Metal) loaded `MinerU2.5-Pro-2605-1.2B-GGUF` in `11.7 s` with `3,825.7 ms/page` warm inference and `1,913.8 MB` peak process-tree RSS (within the `8,704 MB` safe ceiling). Keep ONNX/VLM sessions warm during active reading sessions and unload idle sessions before switching heavy backends.
