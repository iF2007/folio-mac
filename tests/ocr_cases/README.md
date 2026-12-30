# OCR test dataset (`tests/ocr_cases`)

Self-authored, versioned, `CC0-1.0` synthetic PDF and image fixtures for validating **OvisOCR 3.0**, **Apple Vision ANE**, native PDFKit extraction, and **MinerU 4.5.6** accuracy, reading order, bounding-box normalization, and Apple Silicon performance. No copyrighted third-party documents or network downloads are used.

## Dataset inventory

| Case ID | Input file | Pages | Size (B) | Text layer | Coverage focus |
| :--- | :--- | :---: | ---: | :---: | :--- |
| `01_en_two_col_academic` | `inputs/01_en_two_col_academic.pdf` | 1 | 68,977 | 1,638 chars | Two-column order, headings, KaTeX equation, 5×3 table, caption, footer |
| `02_zh_en_bilingual` | `inputs/02_zh_en_bilingual.pdf` | 1 | 386,602 | 607 chars | Mixed ZH/EN prose, inline math symbols, `，。；「」` punctuation |
| `03_scanned_en_zh_raster` | `inputs/03_scanned_en_zh_raster.pdf` | 1 | 146,687 | 0 chars | 150 DPI image-only scan forcing OCR |
| `04_multipage_reading_order` | `inputs/04_multipage_reading_order.pdf` | 3 | 55,701 | 1,762 chars | Page order `0,1,2`, interior table, `--pages 2`, per-page bbox |
| `05_img_clean_printed` | `inputs/05_img_clean_printed.png` | 1 | 28,280 | image | Clean English text and numeric/currency tokens (`16,384`, `99.42%`, `$42.50`) |
| `06_img_math_block` | `inputs/06_img_math_block.png` | 1 | 21,568 | image | 4 KaTeX display formulas (fraction, sum, integral, 2×2 matrix) |
| `07_img_table_grid` | `inputs/07_img_table_grid.png` | 1 | 23,602 | image | Bordered 6×4 structured table |
| `08_img_bilingual_para` | `inputs/08_img_bilingual_para.png` | 1 | 30,846 | image | Mixed ZH/EN paragraph with fullwidth punctuation and version tokens |
| `09_img_rotated_90` | `inputs/09_img_rotated_90.png` | 1 | 24,607 | image | 90-degree clockwise rotated EN+ZH card |
| `10_img_low_contrast_small` | `inputs/10_img_low_contrast_small.jpg` | 1 | 18,934 | image | 9 pt `#727272` on `#d8d8d8`, light blur, JPEG q=75 degradation floor |
| Total (`inputs/`) | 4 PDFs + 6 images | 12 | 805,804 | - | 786.9 KiB (SHA-256 digests in `manifest.json`) |

## Directory layout

No binary WebP crops are committed.

- `inputs/`: 10 generated PDF/PNG/JPG inputs (`805,804 B` / `786.9 KiB`).
- `gt/`: 10 ground-truth JSON specs (`19,281 B`: `expected_text`, `expected_headings`, `expected_key_terms`, `expected_reading_order`, `expected_table_cells`, `expected_latex`, `bbox_invariants`).
- `manifest.json`: Byte counts, text-layer char counts, and SHA-256 digests (`3,013 B`).
- `golden/`: 30 compact golden `middle_json.json` files under `mineru_4_5_3_{flash,basic_auto,basic_ocr}/` plus `sample_profile_stages.log` (`31` files, `168,363 B`), retained for offline Rust `ocr_cases_integration` and `perf_bench` tests.
- `results/`: Committed Apple Silicon M5 benchmark outputs:
  - `ovisocr3_v0.1.1_alpha4_m5.json`: OvisOCR 3.0 `markdown`, 6-slot Metal, `--text-first --cache-prompt`, `q8_0` KV, `-ub 512`, `--auto-crop`. The batch took `11.81 s` for 12 pre-rendered pages. Quality scores come from the sequential run.
  - `ovisocr3_v0.1.1_alpha3_m5.json`: OvisOCR 3.0 `markdown`, 3-slot Metal, `q8_0` KV, `-ub 512`, `--auto-crop` (`31.91 s` 12p batch).
  - `ovisocr3_q4km_apple_silicon.json`: OvisOCR 3.0 `v0.1.1-alpha.1` `structured` + `markdown`, 2-slot Metal.
  - `mineru_4_5_6_apple_silicon_onnx.json`: MinerU 4.5.6 ONNX CPU (`flash`, `basic_auto`, `basic_ocr` + `--pages 2`).
  - `mineru_4_5_6_apple_silicon_standard_simple.json`: MinerU 4.5.6 local `llama-cpp` Metal `standard` on `05` and `08`.

Root `.gitignore` ignores `*.log`, so commit any regenerated `golden/sample_profile_stages*.log` with `git add -f`.

## Reproduce

Run the benchmarks against the committed fixtures. To change the dataset, run `python3 scripts/generate_ocr_cases.py` in a separate checkout with Chrome or Chromium, npm dependencies, pypdfium2, pillow, numpy, and reportlab. The generator rewrites inputs and ground truth. Generated PDFs contain timestamps, so their hashes can differ between runs.

```bash
# OvisOCR 3.0 Metal evaluation
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --engine ovis_ocr3 \
  --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
  --modes markdown --parallel 6 --dpi 120 --image-max-tokens 1024 \
  --kv-cache-type q8_0 --ubatch-size 512 --auto-crop \
  --text-first --cache-prompt \
  --output-json /tmp/ovisocr3_m5.json

# MinerU 4.5.6 ONNX CPU evaluation
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
  --modes flash,basic_auto,basic_ocr \
  --output-json /tmp/mineru_4_5_6_onnx.json
```

See [`docs/OCR_BENCHMARK.md`](../../docs/OCR_BENCHMARK.md) for measured results, installer size tables, and live Rust E2E commands.
