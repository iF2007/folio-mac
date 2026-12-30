# OCR test dataset (`tests/ocr_cases`)

Self-authored `CC0-1.0` synthetic PDF and image fixtures for testing **OvisOCR 3.0**, **Apple Vision**, PDFKit extraction, and **MinerU 4.5.6** accuracy, reading order, bounding boxes, and Apple Silicon timings. No third-party documents or network downloads are used.

## Dataset inventory

| Case ID | Input file | Pages | Size (B) | Text layer | Focus |
| :--- | :--- | :---: | ---: | :---: | :--- |
| `01_en_two_col_academic` | `inputs/01_en_two_col_academic.pdf` | 1 | 68,977 | 1,638 chars | Two-column order, headings, KaTeX equation, 5x3 table, caption, footer |
| `02_zh_en_bilingual` | `inputs/02_zh_en_bilingual.pdf` | 1 | 386,602 | 607 chars | Mixed ZH/EN prose, inline math, fullwidth punctuation |
| `03_scanned_en_zh_raster` | `inputs/03_scanned_en_zh_raster.pdf` | 1 | 146,687 | 0 chars | 150 DPI image-only scan forcing OCR |
| `04_multipage_reading_order` | `inputs/04_multipage_reading_order.pdf` | 3 | 55,701 | 1,762 chars | Page order `0, 1, 2`, interior table, `--pages 2`, per-page bbox |
| `05_img_clean_printed` | `inputs/05_img_clean_printed.png` | 1 | 28,280 | image | Clean English prose and numeric tokens (`16,384`, `99.42%`, `$42.50`) |
| `06_img_math_block` | `inputs/06_img_math_block.png` | 1 | 21,568 | image | 4 KaTeX display formulas (fraction, sum, integral, 2x2 matrix) |
| `07_img_table_grid` | `inputs/07_img_table_grid.png` | 1 | 23,602 | image | Bordered 6x4 table |
| `08_img_bilingual_para` | `inputs/08_img_bilingual_para.png` | 1 | 30,846 | image | Mixed ZH/EN paragraph with fullwidth punctuation and version tokens |
| `09_img_rotated_90` | `inputs/09_img_rotated_90.png` | 1 | 24,607 | image | 90-degree clockwise rotated EN and ZH card |
| `10_img_low_contrast_small` | `inputs/10_img_low_contrast_small.jpg` | 1 | 18,934 | image | 9 pt `#727272` on `#d8d8d8`, light blur, JPEG quality 75 |
| Total (`inputs/`) | 4 PDFs, 6 images | 12 | 805,804 | - | 786.9 KiB (SHA-256 digests in `manifest.json`) |

## Layout

No binary WebP crops are committed.

- `inputs/`: 10 generated PDF, PNG, and JPG fixtures (`805,804 B`).
- `gt/`: 10 ground-truth JSON specs (`19,281 B`).
- `manifest.json`: Byte counts, text-layer character counts, and SHA-256 digests (`3,013 B`).
- `golden/`: 30 `middle_json.json` files under `mineru_4_5_3_{flash,basic_auto,basic_ocr}/` plus `sample_profile_stages.log` (`31` files, `168,363 B`) for offline Rust tests.
- `results/`: 5 committed Apple Silicon M5 JSON runs (`ovisocr3_v0.1.1_alpha4_m5.json`, `ovisocr3_v0.1.1_alpha3_m5.json`, `ovisocr3_q4km_apple_silicon.json`, `mineru_4_5_6_apple_silicon_onnx.json`, `mineru_4_5_6_apple_silicon_standard_simple.json`).

Root `.gitignore` ignores `*.log`. Add any regenerated `golden/sample_profile_stages*.log` with `git add -f`.

## Reproduce

Run benchmarks against the committed fixtures using the commands in [docs/OCR_BENCHMARK.md](../../docs/OCR_BENCHMARK.md#reproduce-commands).

Only run `python3 scripts/generate_ocr_cases.py` in a separate checkout if you intend to replace the dataset. It requires Chrome or Chromium, npm dependencies, `pypdfium2`, `pillow`, `numpy`, and `reportlab`. Generated PDFs embed timestamps, so hashes change on regeneration.
