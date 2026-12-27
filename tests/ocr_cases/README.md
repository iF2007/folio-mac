# OCR test dataset (`tests/ocr_cases`)

Self-authored, deterministic, `CC0-1.0` synthetic PDF and image fixtures for validating MinerU 4.5.6 OCR accuracy, `docvortex.middle 2.0` schema compliance, reading order, bounding-box normalization, and Apple Silicon ONNX/VLM performance. No copyrighted third-party documents or network downloads are used.

## Dataset inventory

| Case ID | Input file | Pages | Size (B) | Text layer | What it tests |
| :--- | :--- | :---: | ---: | :---: | :--- |
| `01_en_two_col_academic` | `inputs/01_en_two_col_academic.pdf` | 1 | 68,977 | 1,638 chars | Two-column reading order, KaTeX equation, table, caption, footer |
| `02_zh_en_bilingual` | `inputs/02_zh_en_bilingual.pdf` | 1 | 386,602 | 607 chars | Mixed ZH/EN prose, inline math symbols, `，。；「」` punctuation |
| `03_scanned_en_zh_raster` | `inputs/03_scanned_en_zh_raster.pdf` | 1 | 146,687 | 0 chars | 150 DPI image-only scanned PDF forcing OCR |
| `04_multipage_reading_order` | `inputs/04_multipage_reading_order.pdf` | 3 | 55,701 | 1,762 chars | Multi-page ordering (`0,1,2`), `--pages 2`, per-page bbox |
| `05_img_clean_printed` | `inputs/05_img_clean_printed.png` | 1 | 28,280 | image | Clean printed English plus numeric and currency tokens |
| `06_img_math_block` | `inputs/06_img_math_block.png` | 1 | 21,568 | image | 4 KaTeX display formulas (fraction, sum, integral, 2x2 matrix) |
| `07_img_table_grid` | `inputs/07_img_table_grid.png` | 1 | 23,602 | image | Bordered 6x4 structured table extraction (`LynxTSR`) |
| `08_img_bilingual_para` | `inputs/08_img_bilingual_para.png` | 1 | 30,846 | image | Mixed ZH/EN paragraph PNG with fullwidth punctuation |
| `09_img_rotated_90` | `inputs/09_img_rotated_90.png` | 1 | 24,607 | image | 90-degree clockwise rotated EN+ZH orientation test |
| `10_img_low_contrast_small` | `inputs/10_img_low_contrast_small.jpg` | 1 | 18,934 | image | 9 pt gray-on-gray, slight blur, JPEG q=75 degradation floor |
| Total (`inputs/`) | 4 PDFs + 6 images | 12 | 805,804 | - | 786.9 KiB (hashes in `manifest.json`) |

## Directory layout

No binary WebP crops are committed.

- `inputs/`: 10 generated PDF/PNG/JPG test inputs (`805,804 B` / `786.9 KiB`).
- `gt/`: 10 ground-truth JSON specs (`19,281 B` / `18.8 KiB`: `expected_text`, `expected_headings`, `expected_key_terms`, `expected_reading_order`, `expected_table_cells`, `expected_latex`, `bbox_invariants`).
- `manifest.json`: Byte counts, embedded text-layer char counts, and SHA-256 digests (`3,013 B`).
- `golden/`: 30 compact golden `middle_json.json` files under `mineru_4_5_3_{flash,basic_auto,basic_ocr}/` plus `sample_profile_stages.log` (`31` files, `168,363 B`), retained intact for offline Rust `ocr_cases_integration` and `perf_bench` regression tests.
- `results/`:
  - `mineru_4_5_6_apple_silicon_onnx.json`: MinerU 4.5.6 Apple Silicon ONNX (`flash`, `basic_auto`, `basic_ocr` full 10-case suite plus `--pages 2` slice).
  - `mineru_4_5_6_apple_silicon_standard_simple.json`: MinerU 4.5.6 Apple Silicon local `llama-cpp` Metal `standard` tier on simple single-page cases (`05_img_clean_printed`, `08_img_bilingual_para`).

Note: root `.gitignore` ignores `*.log`, so commit any regenerated `golden/sample_profile_stages*.log` with `git add -f`.

## Reproduce

1. **Regenerate inputs and ground truth** (requires local Chrome/Chromium, `npm ci` for local KaTeX assets, `pypdfium2`, `pillow`, `numpy`, and `reportlab`):
   ```bash
   python3 scripts/generate_ocr_cases.py
   ```
2. **Run local ONNX evaluation on Apple Silicon** (`flash`, `basic_auto`, `basic_ocr`; uses a clean temporary `MINERU_HOME` and never mutates `--model-dir`):
   ```bash
   ~/mineru-venv/bin/python scripts/eval_ocr.py \
     --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
     --modes flash,basic_auto,basic_ocr \
     --output-json tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json
   ```
3. **Run local `llama-cpp` Metal `standard` tier on simple single-page cases (16 GB hosts)**:
   ```bash
   ~/mineru-venv/bin/python scripts/eval_ocr.py \
     --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
     --modes standard \
     --cases 05_img_clean_printed,08_img_bilingual_para \
     --local-vlm \
     --output-json tests/ocr_cases/results/mineru_4_5_6_apple_silicon_standard_simple.json
   ```
4. **Run against an external OpenAI-compatible VLM server**:
   ```bash
   ~/mineru-venv/bin/python scripts/eval_ocr.py \
     --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
     --modes flash,basic_auto,basic_ocr,standard \
     --vlm-server-url http://127.0.0.1:18080/v1 \
     --vlm-model MinerU2.5-Pro-2605-1.2B \
     --output-json tests/ocr_cases/results/mineru_4_5_6_apple_silicon_vlm.json
   ```

See [`docs/OCR_BENCHMARK.md`](../../docs/OCR_BENCHMARK.md) for Apple Silicon MinerU 4.5.6 results, edge cases, and process-tree memory measurements.
