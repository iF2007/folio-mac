# OCR benchmark: MinerU 4.5.6 on Apple Silicon

> **Historical benchmark record:** All measurements in this file were captured on Apple M5 (16 GB, macOS `27.3.1`) against MinerU 4.5.6 during `v0.1.0-alpha.6`/`v0.1.0-alpha.7` and are preserved unchanged as the hardware reference baseline.

This document reports local MinerU 4.5.6 accuracy, latency, and process-tree memory measurements on Apple Silicon (Apple M5, 16 GB, macOS 27.3.1) using the self-authored `CC0-1.0` synthetic test suite in [`tests/ocr_cases/`](../tests/ocr_cases/).

## Scope

- Validate parsing accuracy across 4 PDFs (two-column academic, ZH/EN bilingual, image-only scanned raster, three-page handout) and 6 standalone images (clean printed English, KaTeX math, bordered table, bilingual paragraph, 90-degree rotated, low-contrast JPEG).
- Verify `docvortex.middle 2.0` schema compliance, normalized `[0, 1]` bounding boxes, reading order, `--pages` range slicing, and `<table>` / `equation` block structures.
- Measure cold and warm latency, process-tree RSS (including spawned `llama-server` workers), and live `mineru-api` HTTP + Rust `MinerUV1Driver` + SQLite FTS5 integration under strict offline lock.

## Test environment and exact versions

| Category | Measured value |
| :--- | :--- |
| OS and kernel | macOS `27.3.1` (`26C91`), Darwin `27.3.0` (`arm64`) |
| CPU and unified memory | Apple M5 (10 cores), `16.0 GiB` (`17,179,869,184 B`) |
| Python and MinerU core | Python `3.12.12` (`~/mineru-venv`), `mineru==4.5.6`, `docvortex==0.10.0`, `mineru-vl-utils==2.1.2`, `mineru-llama-cpp==0.2.4`, `onnxruntime==1.32.0` |
| PDF and image stack | `pypdfium2==5.16.1`, `pillow==13.0.0`, `numpy==2.5.5`, `reportlab==5.2.0`, `pypdf==7.2.0` |
| Offline flags | `MINERU_MODEL_SOURCE=local`, `MINERU_TELEMETRY_DISABLED=1`, `MINERU_PROFILE_STAGES=1`, `HF_HUB_OFFLINE=1` |
| Model packs | `MinerU-4.5_models_onnx` (15 files, `433,220,824 B`) and `MinerU2.5-Pro-2605-1.2B-GGUF` (2 files, `1,240,476,096 B`) |
| Raw outputs | [`mineru_4_5_6_apple_silicon_onnx.json`](../tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json), [`mineru_4_5_6_apple_silicon_standard_simple.json`](../tests/ocr_cases/results/mineru_4_5_6_apple_silicon_standard_simple.json) |

<details>
<summary><b>Model pack SHA-256 inventory (<code>MinerU-4.5_models_onnx</code>, 15 files, 433,220,824 B)</b></summary>

| Relative path | Bytes | SHA-256 |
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

## Dataset inventory (`CC0-1.0` synthetic)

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

## Mode aggregate summary (Apple M5 16 GB, MinerU 4.5.6)

`Peak Tree RSS` sums RSS across the Python process and all descendant processes (including spawned `llama-server` / `mineru-llama-cpp` workers) via continuous `ps -eo pid=,ppid=,rss=` sampling during every `parse()` call.

| Mode | Scope | Pass | Mean Sim | Mean CER | Key terms | Table F1 | Formula Sim\* | Inv | BBox Err | Warm ms/page | Warm p/min | Peak Self RSS | Peak Tree RSS |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | ---: | ---: |
| `flash` | Full 10 cases (12p) | 10/10 | `0.901` | `0.099` | `59/70` (`84.3%`) | `0.500`† | `0.000` (crop) | `0` | `0` | `1,426.4` | `42.1` | `1,017.5 MB` | `1,038.6 MB` |
| `basic_auto` | Full 10 cases (12p) | 10/10 | `0.985` | `0.015` | `68/70` (`97.1%`) | `1.000` | `0.804` | `0` | `0` | `1,073.2` | `55.9` | `1,912.0 MB` | `1,936.8 MB` |
| `basic_ocr` | Full 10 cases (12p) | 10/10 | `0.982` | `0.018` | `66/70` (`94.3%`) | `1.000` | `0.804` | `0` | `0` | `1,622.4` | `37.0` | `2,121.7 MB` | `2,158.9 MB` |
| `standard` (`--local-vlm`) | Simple single-page (`05`, `08`) | 2/2 | `0.995` | `0.005` | `15/17` (`88.2%`) | - | - | `0` | `0` | `3,825.7` | `15.7` | `1,911.2 MB` | `1,913.8 MB` |

\* Raw token similarity against unbraced ground-truth LaTeX; all 5 KaTeX equations in `01` and `06` parsed with equivalent mathematical meaning (exact `1.000` on the definite integral and 2x2 matrix).
† `flash` scores `1.000` on native PDF tables (`01`, `04`) and `0.000` on HTML table markup for raster/image tables (`03`, `07`) because it emits whitespace-aligned plain text plus WebP crops.

**Page-range check (`--pages 2` on `04_multipage_reading_order.pdf`, `basic_auto` warm):** `pages_returned=1`, `page_indices=[1]`, `MULTIPAGE-MARKER-P2=True`, `MULTIPAGE-MARKER-P3=False`, `bbox_violations=0`, `697.6 ms`.

## Per-case summary (Apple M5 16 GB)

| Case ID | `flash` wall (ms) | `basic_auto` wall (ms) | `basic_ocr` wall (ms) | `standard` wall (ms) | `basic_auto` Sim / Tree RSS | `standard` Sim / Tree RSS |
| :--- | ---: | ---: | ---: | ---: | :---: | :---: |
| `01_en_two_col_academic` | 14,559.6\* | 4,667.7\* | 3,922.3 | - | `0.998` / `1,936.8 MB` | - |
| `02_zh_en_bilingual` | 335.1 | 1,598.5 | 2,895.1 | - | `0.892` / `1,642.7 MB` | - |
| `03_scanned_en_zh_raster` | 10,071.0 | 1,503.0 | 1,941.1 | - | `0.985` / `1,610.5 MB` | - |
| `04_multipage_reading_order` (3p) | 186.8 | 1,935.9 | 4,112.2 | - | `0.998` / `1,613.2 MB` | - |
| `05_img_clean_printed` | 1,139.6 | 1,038.5 | 907.9 | 28,678.7\* | `1.000` / `1,425.8 MB` | `1.000` / `1,913.8 MB` |
| `06_img_math_block` | 669.5 | 1,712.0 | 1,578.6 | - | `1.000` / `1,759.5 MB` | - |
| `07_img_table_grid` | 849.4 | 1,243.7 | 1,333.4 | - | `1.000` / `1,828.5 MB` | - |
| `08_img_bilingual_para` | 818.1 | 884.2 | 894.0 | 3,825.7 | `0.985` / `1,773.4 MB` | `0.990` / `1,824.4 MB` |
| `09_img_rotated_90` | 708.2 | 883.4 | 837.6 | - | `0.996` / `1,701.5 MB` | - |
| `10_img_low_contrast_small` | 912.8 | 1,006.5 | 1,046.5 | - | `1.000` / `1,712.0 MB` | - |

\* First cold call of that tier (`basic_auto` includes lazy ONNX MFR initialization at ~3.4 s; `standard` includes `llama-cpp-engine` Metal model load at ~11.7 s).

## Live `mineru-api` HTTP and FTS5 end-to-end (`live_mineru_e2e`)

Executed against a real `~/mineru-venv/bin/mineru-api --host 127.0.0.1 --port <ephemeral> --tier standard --concurrency 1` process under `offline_lock=true`:

- `MINERU_LIVE_TIERS=flash,basic`: PASS (`25.66 s`). All 10 `flash` cases (preserving `image_path` WebP crops on `06_img_math_block`), all 10 `basic` cases, and `04_multipage_reading_order` `page_range="2"` (`MULTIPAGE-MARKER-P2` present, P1/P3 absent) passed with 0 bbox errors, persisted to SQLite, and retrieved via `hybrid_retrieve`.
- `MINERU_LIVE_TIERS=standard MINERU_LIVE_CASES=05_img_clean_printed,08_img_bilingual_para`: PASS (`6.01 s`). `05` (`3,250.0 ms`, 4 blocks) and `08` (`2,154.6 ms`, 3 blocks) passed with 0 bbox errors and retrieved via FTS5 `hybrid_retrieve`.
- **Offline pack manifest contract**: Under `model.source: local`, MinerU 4.5.6 validates `MinerU-4.5_models_onnx` via its built-in release manifest, whereas non-release-manifest repos such as `MinerU2.5-Pro-2605-1.2B-GGUF` require a v1 `.mineru_complete` JSON file (`{"version": 1, "files": {...}}`). Both Folio's model downloader and `scripts/eval_ocr.py` write `.mineru_complete` while keeping ONNX pack files in one real directory so ONNXRuntime's external-data (`weights.data`) check passes.

## Observed edge cases and runtime rules

1. **Formula crops and ONNX MFR**: `pp_formulanet_plus_m_lite` handles KaTeX Computer Modern glyphs accurately (`01`, `06`), while non-TeX typography can degrade. In `flash` mode, equation blocks emit empty LaTeX with preserved `image_path` WebP crops so `ReflowPane` renders the original formula crop with an upgrade button.
2. **CJK inline-formula false positive (`02_zh_en_bilingual.pdf`)**: ONNX small models classify `「。」` as `equation_inline`, lowering prose similarity on that page (`0.892` in `basic_auto`).
3. **Table HTML shapes**: Native PDF tables in `basic_auto` include `<tbody>`, whereas `LynxTSR` image tables (`03`, `07`), `basic_ocr` tables, and `flash` native tables emit `<table><tr>` without `<tbody>`. Folio's parser accepts both shapes.
4. **Bilingual spacing**: `PP-OCRv6_small` drops ASCII/digit boundary spaces (`ONNX Runtime1.32.0`) and folds fullwidth `;` and `:`. Running `standard` VLM on `08_img_bilingual_para` restores `ONNX Runtime 1.32.0` and raises text similarity from `0.985` to `0.990`.
5. **Memory headroom on 16 GB**: `basic_auto` (`1,936.8 MB`), `basic_ocr` (`2,158.9 MB`), and local Metal `standard` (`1,913.8 MB` peak tree RSS on simple pages) stay well below Folio's `8,704 MB` 16 GB safe ceiling.
6. **Stage profiling logs**: `crates/folio-core/src/engine/bench.rs` parses MinerU 4.5 `MinerU stage: name=<stage>, elapsed_s=<sec>, pid=<pid>` and `model_list infer finished` log lines while keeping nested `model.initialize` timings separate from total wall time.

## Verification coverage

| Area | Status | Notes |
| :--- | :---: | :--- |
| MinerU 4.5.6 `flash` and `basic` (`auto`, `ocr`) on Apple M5 16 GB | Verified | 10/10 cases, 0 reading-order inversions, 0 bbox errors |
| MinerU 4.5.6 `standard` (`llama-cpp` Metal VLM, simple single-page) on Apple M5 16 GB | Verified | 2/2 cases (`05`, `08`), Mean Sim `0.995`, Peak Tree RSS `1,913.8 MB` |
| Live `mineru-api` HTTP + Rust `MinerUV1Driver` + SQLite FTS5 (`live_mineru_e2e`) | Verified | `flash`, `basic`, `--pages 2`, and simple `standard` under `offline_lock=true` |
| `advanced` tier (full VLM on complex multi-page PDFs) | Not verified | Deferred on 16 GB base hosts to stay within the `8,704 MB` safe ceiling |
| Cloud OCR APIs (PaddleOCR-VL, TextIn, LlamaParse, Mistral, Reducto, Azure) | Fixture-tested | Tested offline with deterministic fixtures in `folio-core` |

## Reproduce commands

```bash
# 1. Regenerate 10 deterministic CC0 test cases and ground truth
python3 scripts/generate_ocr_cases.py

# 2. Run local ONNX evaluation on Apple Silicon (flash, basic_auto, basic_ocr)
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
  --modes flash,basic_auto,basic_ocr \
  --output-json tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json

# 3. Run local llama-cpp Metal standard tier on simple single-page cases (16 GB hosts)
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
  --modes standard \
  --cases 05_img_clean_printed,08_img_bilingual_para \
  --local-vlm \
  --output-json tests/ocr_cases/results/mineru_4_5_6_apple_silicon_standard_simple.json

# 4. Run live Rust MinerUV1Driver + FTS5 end-to-end test against a running mineru-api
MINERU_LIVE_URL=http://127.0.0.1:8000/v1 \
MINERU_LIVE_TIERS=flash,basic \
  cargo test -p folio-core --test live_mineru_e2e -- --ignored --nocapture
```
