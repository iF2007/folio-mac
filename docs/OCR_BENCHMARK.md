# OCR benchmark: Apple Silicon engines and models

Measured accuracy, latency, memory, and installer size on **Apple M5 `Mac17,3`** (10 cores: 4P + 6E, 16.0 GiB unified memory, macOS `27.3.1` `arm64`) using the `CC0-1.0` 10-case / 12-page suite in [`tests/ocr_cases/README.md`](../tests/ocr_cases/README.md).

## 1. Host hardware and per-engine model performance matrix

### Active `v0.1.1-alpha.5` runtime matrix (this Mac: M5 16 GB, macOS `27.3.1`)

- **Host environment**: Bundled `~/mineru-venv` (`Python 3.12.12`, `mineru==4.5.6`, `onnxruntime==1.32.0`, `torch==2.16.0` MPS, `mineru-llama-cpp` Metal `llama-server`); no standalone `mlx`/`mlx-vlm` wheels in `~/mineru-venv`; macOS 26+ Vision `RecognizeDocumentsRequest` on ANE.
- **Installed local weights**: `OvisOCR3-GGUF` (`703 MB`, `Q4_K_M` + `mmproj-bf16`) and `MinerU-4.5_models_onnx` (`413 MB`).

| Model & Tier / State | Compute Engine | Latency | Throughput | Speed vs VLM Seq | Peak RSS | Accuracy & Notes |
| :--- | :--- | :--- | ---: | :---: | ---: | :--- |
| Native PDFKit + Vector-Grid (`flash` / Layer 1A+) | CPU (`PDFKit` + `CGPDFScanner`) | `1.3 to 34.8 ms/p` (`04`: `4.0 ms`/3p) | `1,724+ p/m` | **`80x to 2,140x`** | Base app | Deterministic text + HTML tables (`TableF1 1.000`) |
| **Apple Vision ANE** (`RecognizeDocumentsRequest`, warm) | **ANE** (Layer 2 zero-copy) | `82 to 263 ms/p` (scan+tbl `351 to 582 ms`) | **`249 to 413 p/m`** | **`10.6x to 34x`** | Base app | `MeanSim 0.995+`, extracts `doc.tables` (`07` in `140 to 217 ms`) |
| **OvisOCR 3.0 `Q4_K_M`** (`standard`, 6-slot batch) | **Metal GPU** (`llama-server`, `q8_0` KV) | `984 ms/p` (`11.81 s`/12p, cold `480 ms`) | `61.0 p/m` | `2.84x` | `1,203 MB` | `MeanSim 0.9951`, `TableF1 1.000`, `EqSim 0.972` |
| **OvisOCR 3.0 `Q4_K_M`** (`standard`, sequential) | **Metal GPU** (`llama-server`, `q8_0` KV) | `2,795 ms/p` warm (`36.44 s`/12p) | `21.5 p/m` | `1.00x` (ref) | `1,203 MB` | Single-stream Metal reference baseline |
| **OvisOCR 3.0 `Q8_0`** (`structured`, 2-slot, historical) | **Metal GPU** (`llama-server`) | `7,270 ms/p` warm (`97.5 s`/12p) | `8.2 p/m` | `0.38x` (`2.6x` slower) | `1,536 MB` | `MeanSim 0.9899`, `EqSim 0.980`; higher RAM vs `Q4_K_M` |
| **OvisOCR 3.0 BF16** (150 DPI, historical ref) | **MLX** (`mlx-vlm` GPU) | `10,421 ms/p` warm (`143.0 s`/12p) | `5.0 p/m` | `0.27x` (`3.7x` slower) | `2,771 MB` | Native accuracy ref (`MeanSim 0.9896`) |
| **OvisOCR 3.0 4-bit** (150 DPI, historical ref) | **MLX** (`mlx-vlm` GPU) | `5,825 ms/p` warm (`77.5 s`/12p) | `9.3 p/m` | `0.48x` (`2.1x` slower) | `1,859 MB` | Avoided ~400 MB extra Python dependencies |
| **MinerU 4.5.6** `flash` | **CPU** (`DocVortex`) | `1,426 ms/p` warm | `42.1 p/m` | `1.96x` | `1,039 MB` | `MeanSim 0.901`, `TableF1 0.500` (no HTML on scans) |
| **MinerU 4.5.6** `basic_auto` / `basic_ocr` | **CPU** (`onnxruntime` 4 threads) | `1,073 / 1,622 ms/p` warm | `55.9 / 37.0 p/m` | `2.6x / 1.7x` | `1,937 / 2,159 MB` | `MeanSim 0.985 / 0.982`, `TableF1 1.000`, `EqSim 0.804` |
| **MinerU 4.5.6** `standard` (1.2B Q8_0, simple) | **Metal GPU** (`mineru-llama-cpp`) | `3,826 ms/p` warm (`28.68 s` cold) | `15.7 p/m` | `0.73x` (`1.4x` slower) | `1,914 MB` | Tested on `05`/`08` only to stay inside 16 GB budget |

### Why MinerU ONNX skips `CoreMLExecutionProvider`

- **Graph compile failures**: `PP-DocLayoutV4` fails MLProgram validation (`MaxPool ceil_mode`), and `LynxTSR/eyes_splitter.onnx` and `Table/unet.onnx` fail CoreML plan creation.
- **Measured CPU vs CoreML regression on `PP-OCRv6`**:

| ONNX Model & Shape | CPU ONNX | CoreML ALL (`init`) | CoreML ANE (`init`) | Result |
| :--- | ---: | ---: | ---: | :--- |
| `ch_PP-OCRv6_small_det_infer` `(1,3,640,640)` | `36.3 ms` (`48 ms`) | **`21.9 ms`** (`810 ms`) | `66.0 ms` (`571 ms`) | `1.66x` on GPU+ANE, `0.55x` ANE-only |
| `ch_PP-OCRv6_small_rec_infer` `(1,3,48,320)` | **`4.8 ms`** (`22 ms`) | `17.4 ms` (`1,221 ms`) | `14.0 ms` (`1,147 ms`) | **`0.28x` to `0.34x`** (CoreML 2.9x to 3.6x slower) |
| `ch_PP-OCRv6_tiny_det_infer` `(1,3,640,640)` | **`17.8 ms`** (`6 ms`) | `36.3 ms` (`571 ms`) | `33.3 ms` (`517 ms`) | **`0.49x` to `0.53x`** (CoreML ~2x slower) |

- **Routing decision**: MinerU keeps ONNX CPU with contiguous-page batching (`processing_window_size = 16`) and `15 ms` poll backoff; Folio routes fast paths directly to native PDFKit and Apple Vision ANE.

## 2. `v0.1.1-alpha.5` end-to-end OCR, non-OCR, size, and LOC

### End-to-end 4-layer OCR results (`--release`, idle M5 `uptime` load `3.56`, 0 errors)

| Workload (12 pages) | `d144a9e` (`alpha.2`) | `v0.1.1-alpha.3` (seq) | `v0.1.1-alpha.4` | `v0.1.1-alpha.5` | Speedup vs `alpha.4` / `alpha.3` / `d144a9e` | Quality & Invariants |
| :--- | ---: | ---: | ---: | ---: | :---: | :--- |
| **4-Layer `Auto`** (`live_single_pdf_4layer_e2e_benchmark`) | `167.95 s` | `82.96 s` | `12.35 s` | **`5.03 s`** (`419.4 ms/p`, `143.0 p/m`) | **`2.45x`** / **`16.5x`** / **`33.4x`** | `MeanSim 0.9968`, `KeyTerms 70/70`, `TableF1 1.000`, `EqSim 0.972`, `Inv 0`, `BBoxErr 0` |
| **4-Layer Strict `Ocr`** (`live_single_pdf_4layer_e2e_benchmark`) | `167.95 s` | `82.96 s` | `18.31 s` | **`12.20 s`** (`1,016.8 ms/p`, `59.0 p/m`) | **`1.50x`** / **`6.80x`** / **`13.77x`** | `MeanSim 0.9933`, `KeyTerms 70/70`, `TableF1 1.000`, `EqSim 0.972`, `Inv 0`, `BBoxErr 0` |

- **`Auto` breakdown**: Layer 1 + 1A+ handles `02` (`34.8 ms`) and `04` 3p (`4.0 ms`); Layer 1 + VLM crop handles `01` (`1,515.8 ms`); Layer 2 ANE handles `03`, `05`, `07` to `10` (`83.4 to 582.4 ms`, `241.1 ms/p` mean); Layer 3 Metal VLM handles `06` (`2,032.3 ms`).
- **Primary limiter**: Residual wall time is bounded by Metal VLM decoding on dense or formula pages escalating to Layer 3 and fanless thermal headroom.

### Installer bundle size (`v0.1.1-alpha.4` -> `v0.1.1-alpha.5`)

| Artifact | `v0.1.1-alpha.4` | `v0.1.1-alpha.5` | Delta | Levers |
| :--- | ---: | ---: | ---: | :--- |
| `Folio.app` | `21.58 MiB` | **`9.54 MiB`** | **`-55.8%`** | System `libsqlite3.dylib`, `CFStringTokenizer`, zero `jieba-rs`/`serde_yaml`/`sonic-rs`/`reqwest` `charset`+`zstd`, `opt-level="z"`, `lto="fat"` |
| Mach-O binary (`folio-mac`) | `21.56 MiB` | **`9.52 MiB`** | **`-55.8%`** | Same binary slimming levers above |
| `.app.tar.gz` | `10.84 MiB` | **`5.27 MiB`** | **`-51.4%`** | Gzipped slim `.app` (preserved for updater) |
| `.dmg` | `11.61 MiB` (`UDZO`) | **`4.31 MiB`** (`ULMO`) | **`-62.8%`** | Switched DMG codec from zlib `UDZO` to LZMA `ULMO` (macOS 10.15+) |

### Non-OCR core throughput, codebase LOC, and docs

| Metric | Measurement (`--release`, Apple M5) | Notes |
| :--- | :--- | :--- |
| `hybrid_retrieve` | **`p50 0.45 ms` / `p95 1.05 ms` (`1,714 q/s`)** | SQLite v4 rowid-aligned FTS5 + `CFStringTokenizer` + vectors |
| `search_vectors_two_stage` | **`p50 0.33 ms` / `p95 0.63 ms` (`2,664 q/s`)** | `10,000 x 768-dim` two-stage binary + exact cosine |
| `epub_extract_chapter_at` | **`5,992 ch/s` (`0.17 ms/ch`)** | Cached EPUB container/OPF manifest |
| `mdx_lookup` | **`656,437 lookups/s`** (`3.85 ms` open) | `memmap2` + shared `ByteLruCache` |
| `parse_docvortex_middle_json` | **`34,049 docs/s`** (`88.1 ms` / 3,000 docs) | `serde_json` (`sonic-rs` removed) |
| Production LOC (`.rs/.ts/.tsx/.swift`) | `47,389` (`alpha.3`) -> `41,818` (`alpha.4`) -> **`34,381`** (`alpha.5`) | **`-17.8%` vs `alpha.4`**, **`-27.4%` vs `alpha.3`** |
| Documentation | `8` files / `1,061` lines -> **`5` files / `510` lines** | **`-51.9%`** lines, zero duplicated tables |

## 3. Historical progression (`alpha.1` -> `alpha.4`)

| Workload | `d144a9e` (`alpha.2`: `structured`, `p=2`) | `v0.1.1-alpha.3` (`markdown`, `p=3`, `q8_0`, crop) | `v0.1.1-alpha.4` (`p=6`, `text-first`, `cache-prompt`) | Quality & Peak RSS |
| :--- | ---: | ---: | ---: | :--- |
| **Pure Metal VLM Batch (12p)** (`eval_ocr.py`) | `101.45 s` (`8,454 ms/p`) | `31.91 s` (`2,659 ms/p`) | `11.81 s` (`984 ms/p`, `61.0 p/m`, cold `480 ms`) | `MeanSim 0.9951`, `KeyTerms 68/70`, `TableF1 1.000`, `EqSim 0.972`, srvRSS `1,203 MB` |
| **Sequential 12p** (`eval_ocr.py`) | `167.95 s` (`7,414` tok) | `82.96 s` (`2,547` tok) | `36.44 s` (`2,523` tok) | `2.91x` fewer decode tokens in `markdown` vs `structured` |
| **Live Rust Image E2E** (`6` images + FTS5) | `53.66 s` | `21.83 s` | `9.68 s` (cold `1,040 ms`) | `6/6` pass, RSS `1,282 MiB` |
| **Live Rust Desktop PDF E2E** (`4` PDFs / `6p`) | `147.46 s` | `50.62 s` | `17.29 s` | `4/4` pass, RSS `1,212 MiB` |
| **Real local PDF** (`1p`, single sample) | `14.64 to 15.71 s` | `4.91 to 5.24 s` | `277.9 ms` (`Auto`) / `232.0 ms` (`Ocr`) | `13` blocks, `535` chars, `0` errors |

- Raw JSON files: [`ovisocr3_v0.1.1_alpha4_m5.json`](../tests/ocr_cases/results/ovisocr3_v0.1.1_alpha4_m5.json), [`ovisocr3_v0.1.1_alpha3_m5.json`](../tests/ocr_cases/results/ovisocr3_v0.1.1_alpha3_m5.json), [`ovisocr3_q4km_apple_silicon.json`](../tests/ocr_cases/results/ovisocr3_q4km_apple_silicon.json), [`mineru_4_5_6_apple_silicon_onnx.json`](../tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json), [`mineru_4_5_6_apple_silicon_standard_simple.json`](../tests/ocr_cases/results/mineru_4_5_6_apple_silicon_standard_simple.json).
- OvisOCR 3.0 stack: `prithivMLmods/ATH-MaaS-OvisOCR3-GGUF` (Apache-2.0, `Qwen3.5-0.8B`), byte-identical SHA-256 across Hugging Face, HF-Mirror, and ModelScope. Dropping below `--image-max-tokens 1024` (`768` at `108 DPI`) regressed formula similarity (`0.972 -> 0.951`), confirming `120 DPI` + `1024` as the Pareto knee.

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

## 4. Reproduce commands

```bash
# 1. Regenerate the 10 CC0-1.0 inputs and ground truth
python3 scripts/generate_ocr_cases.py

# 2. OvisOCR 3.0 Metal batch benchmark
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --engine ovis_ocr3 \
  --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
  --modes markdown --parallel 6 --dpi 120 --image-max-tokens 1024 \
  --kv-cache-type q8_0 --ubatch-size 512 --auto-crop \
  --text-first --cache-prompt \
  --output-json /tmp/ovisocr3_m5.json

# 3. Live Rust 4-layer, image, desktop PDF E2E, and core micro-benchmarks
/usr/bin/time -l cargo test --release -p folio-mac --lib live_single_pdf_4layer_e2e_benchmark -- --ignored --nocapture
/usr/bin/time -l cargo test --release -p folio-core --test live_ovisocr3_e2e -- --ignored --nocapture
/usr/bin/time -l cargo test --release -p folio-mac --lib live_ovisocr3_desktop_pdf_jpeg_e2e -- --ignored --nocapture
cargo test --release -p folio-core --test perf_bench -- --ignored --nocapture

# 4. MinerU 4.5.6 ONNX CPU evaluation
~/mineru-venv/bin/python scripts/eval_ocr.py \
  --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models" \
  --modes flash,basic_auto,basic_ocr \
  --output-json /tmp/mineru_4_5_6_onnx.json
```
