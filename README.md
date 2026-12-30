# folio-mac

![macOS Apple Silicon](https://img.shields.io/badge/macOS-Apple%20Silicon%2014%2B-111827?style=flat)
![OvisOCR 3.0](https://img.shields.io/badge/OvisOCR-3.0%20Metal-111827?style=flat)
![MinerU 4.5.6](https://img.shields.io/badge/MinerU-4.5.6-1f2937?style=flat)
![Tauri 2](https://img.shields.io/badge/Tauri%202-Rust%20%2B%20React%2019-374151?style=flat)

Local-first desktop reader for Apple Silicon macOS (`aarch64-apple-darwin`, macOS 14.0+, 16 GB M1 Pro baseline). Opens PDF, EPUB, and image files, renders PDF pages natively with CoreGraphics and PDFKit, reflows text, tables, and equations through a 4-layer ANE-first OCR pipeline, and answers document questions with cited passages. Default UI language is Simplified Chinese.

## Core capabilities

- **8 routed capabilities** in **设置 -> 服务与模型** and top-bar **能力路由**: `Ocr`, `Chat`, `VisionQa`, `Translation`, `Embedding`, `Reranker`, `Dictionary`, `Postprocess`.
- **28 built-in providers** plus custom gateways: 9 local, 6 CN LLM, 6 US LLM, 1 keyless Google Translate, 6 dedicated cloud OCR, and user-defined `custom_cloud_*` gateways (`ChatCompletions` and `Responses`, `GET /models`, `custom_headers`, `extra_body`).
- **4 scene presets**: `local_offline`, `hybrid_fast`, `cloud_lite`, `custom`.
- **Network and strict offline lock**: Global proxy (`direct`, `system`, `custom` HTTP or SOCKS5; loopback bypass). Offline lock blocks non-loopback requests on send and redirect hops, runs `llama-server` on `127.0.0.1`, and pins `mineru-api` to `MINERU_MODEL_SOURCE=local` and `HF_HUB_OFFLINE=1`.
- **Reader and in-app updater**: Cursor-anchored floating selection toolbar, companion message quotes with inline model fetch/switch, per-block/selection/page copy (Plain Text, Markdown, raw LaTeX, HTML table to Markdown/TSV/HTML, Bilingual), resizable companion pane (`260px` to `720px`), live 5s RSS memory meter, and GitHub auto-updater (`SHA256SUMS.txt` + `CFBundleIdentifier` + `codesign --verify --deep --strict`).

| Capability | Local runtime | Default |
| :--- | :--- | :--- |
| OCR and layout | **OvisOCR 3.0** (`OvisOCR3-GGUF`, Metal `llama-server`, `1,260 MB`), **Apple Vision ANE**, **MinerU 4.5.6** (ONNX CPU, optional) | `OvisOCR 3.0（本地 Metal）` (`Q4_K_M`, `standard`), optional switch to MinerU 4.5.6 |
| Chat | oMLX, llama.cpp, mlx-lm, Ollama, custom local gateway | Unset until a local runtime or API key is configured |
| Region vision Q&A | oMLX, llama.cpp, mlx-vlm, Ollama, custom local gateway | Follows chat |
| Translation | Hy-MT3 1.8B or local chat model | Follows chat, or keyless `google_translate` with LaTeX protection |
| Embeddings | EmbeddingGemma 2, Qwen3-Embedding-0.6B | On demand, FTS5 fallback |
| Reranker | Qwen3-Reranker-0.6B | Off, RRF fusion (`18 -> 6` when enabled) |
| Dictionary | Read-only `.mdx` | Local `.mdx` only |
| Postprocess | Reuses chat model | Off |

## Architecture and 4-layer OCR pipeline

```mermaid
flowchart LR
  Input["PDF / Image Input"] --> Flash["FlashPreIndex (pdfkit-native-1.0)"]
  Input --> L1["Layer 1: Native PDFKit + Vector-Grid Tables (folio-native-digital-1.0)"]
  L1 -->|"remaining formula/image crops"| L1H["Hybrid Metal VLM Crops (folio-hybrid-digital-1.0)"]
  L1 -->|"scanned or uncovered ink"| L2["Layer 2: Apple Vision ANE (apple-vision-ane-1.0)"]
  L2 -->|"math, dense CJK, low conf, or strict OCR"| L3["Layer 3: OvisOCR 3.0 Metal / MinerU 4.5.6 ONNX CPU / Cloud"]
  L1H --> DB["SQLite v4 WAL + Rowid FTS5 / Trigram"]
  L2 --> DB
  L3 --> DB
  Flash --> DB
```

- **Fast-path (`pdfkit-native-1.0`)**: Background `Flash` extracts native PDFKit lines on born-digital PDFs.
- **Layer 1 & 1A+ (`folio-native-digital-1.0`, `folio-hybrid-digital-1.0`)**: Extracts PDFKit lines with per-line `CGPDFScanner` math-font tracking and deterministic vector-grid HTML table reconstruction (`< 2 ms`); crops only remaining formulas and images to Metal VLM in parallel.
- **Layer 2 (`apple-vision-ane-1.0`)**: Warms ANE asynchronously at boot (`folio_vision_warmup`). Zero-copy `CGImage` Vision runs `RecognizeDocumentsRequest` on macOS 26+ (tables, lists, titles, paragraphs) or `VNRecognizeTextRequest` on macOS 14 to 15, gated by `has_uncovered_ink_region` and confidence checks.
- **Layer 3 (`ovisocr-3.0`, MinerU 4.5.6, cloud)**: Single-pass CoreGraphics render and margin auto-crop JPEG (`folio_pdf_render_page_cropped_jpeg`). **OvisOCR 3.0** (`702.5 MiB`) runs on `llama-server` Metal (`4/6/8` slots by RAM, `q8_0` KV, prefix caching, SSE repeat-abort, `< 3 ms` XY-cut bbox). **MinerU 4.5.6** runs ONNX CPU with contiguous-page batching.

| Tier | MinerU 4.5.6 (`mineru_local`) | OvisOCR 3.0 (`ovis_ocr3`) |
| :--- | :--- | :--- |
| `flash` | Background born-digital PDFs use PDFKit; scans/images/manual use MinerU `flash` | Background born-digital PDFs use PDFKit; manual/scans/images run `document_markdown` + XY-cut / `BboxAligner` |
| `basic` | ONNX small models (`PP-DocLayoutV4`, `PP-OCRv6`, `PP-FormulaNet_plus-M_lite`, `LynxTSR`) | `document_markdown` + `< 3 ms` XY-cut visual bbox / `BboxAligner` |
| `standard` (default) | Small models + 1.2B Metal VLM (`MinerU2.5-Pro-2605-1.2B-GGUF`) | 4-layer ANE-first router (Layer 1A+ native tables -> Layer 2 Vision ANE -> Layer 3 `document_markdown` + XY-cut / `BboxAligner`) |
| `advanced` | Full VLM path | Direct `document_structured` JSON layout with `[0, 1000)` bboxes, LaTeX, HTML tables |

## Hardware, engine matrix, and limits

### System baseline and chip matrix

| Requirement | Baseline |
| :--- | :--- |
| Hardware | Apple Silicon Mac (`arm64`), 16 GB unified memory recommended |
| Operating system | macOS 14.0+ (macOS 26+ enables `RecognizeDocumentsRequest` structured tables on ANE) |
| Local OCR runtime | `llama-server` (`~/mineru-venv` or `brew install llama.cpp`) for OvisOCR 3.0; Python 3.11 to 3.14 (3.12 recommended) for `mineru==4.5.6` |
| Local OCR disk | `702.5 MiB` (`OvisOCR3-GGUF`), `433 MB` (MinerU ONNX small pack), `1.67 GB` (MinerU recommended pack) |

- **Memory guard**: Safe ceiling is `8,704 MB` on 16 GB Macs (`2,048 MB` floor below 16 GB; `60%` above 16 GB). On `<= 16 GB` Macs, Folio keeps `mineru-api` (`3,900 MB`) and `llama-server` (`1,260 MB`) mutually exclusive and unloads idle heavy models (`>= 2,800 MB`).

| Chip | Bandwidth | Common RAM | Recommended setup |
| :--- | :--- | :--- | :--- |
| M1 Pro | 200 GB/s | 16 / 32 GB | Baseline. On 16 GB, OvisOCR 3.0 (`Q4_K_M`) or MinerU `basic`/`standard` + Hy-MT3 1.8B; keep one heavy chat model |
| M4 / M6 | 120 to 170 GB/s | 16 to 32 GB | Same envelope as M1 Pro; OvisOCR 3.0 keeps VLM RAM and cold start low on 16 GB |
| M4 Pro / M5 Pro | 273 / 307 GB/s | 24 to 64 GB | `standard` default (`Q4_K_M` or optional `Q8_0`); 48 to 64 GB keeps OCR, translation, and chat resident |
| M5 | 153 GB/s | 16 to 32 GB | Reference benchmark host (`8,704 MB` safe ceiling on 16 GB) |
| M1 / M4 / M5 Max | 400 to 614 GB/s | 32 to 128 GB | Fast Metal decode; 64 GB+ supports multiple resident models and `advanced` scans |

### Measured engine performance (Apple M5 16 GB, macOS 27.3.1)

Measured on the 10-case / 12-page `CC0-1.0` suite (`v0.1.1-alpha.5` release binary; full data in [`docs/OCR_BENCHMARK.md`](docs/OCR_BENCHMARK.md)):

| Model & Tier / State | Compute Engine | Measured Latency | Throughput | Relative Speed vs VLM Seq | Quality & Notes |
| :--- | :--- | :--- | :--- | :---: | :--- |
| Native PDFKit + Vector-Grid (`flash` / Layer 1A+) | CPU (macOS PDFKit + CGPDFScanner) | `1.3 to 34.8 ms/p` (`04`: `4.0 ms` / 3p) | `1,724+ p/m` | **`80x to 2,140x`** | Born-digital prose + deterministic HTML tables (`TableF1 1.000`) |
| **Apple Vision ANE** (`RecognizeDocumentsRequest`, warm) | **ANE** (Layer 2 zero-copy) | `82 to 263 ms/p` (scanned w/ table `351 to 582 ms`) | **`~249 to 413 p/m`** | **`10.6x to 34x`** | `MeanSim 0.995+`, extracts `doc.tables` (`6x4` in `140 to 217 ms`) |
| **OvisOCR 3.0 `Q4_K_M`** (`standard`, 6-slot batch) | **Metal GPU** (`llama-server`, `q8_0` KV) | `984 ms/p` (`11.81 s` / 12p, cold `480 ms`) | `61.0 p/m` | `2.84x` (vs own seq) | `MeanSim 0.9951`, `TableF1 1.000`, `EqSim 0.972`, `1,203 MB` RSS |
| **OvisOCR 3.0 `Q4_K_M`** (`standard`, sequential) | **Metal GPU** (`llama-server`) | `2,795 ms/p` warm (`36.44 s` / 12p) | `21.5 p/m` | `1.00x` (ref) | `MeanSim 0.9951`, `EqSim 0.972`; baseline ref for single-stream VLM |
| **OvisOCR 3.0 BF16** (150 DPI, historical ref) | **MLX** (`mlx-vlm` GPU) | `10,421 ms/p` warm (`143.0 s` / 12p) | `5.0 p/m` | `0.27x` (`3.73x` slower) | `2,771 MB` peak MLX RAM; replaced by `Q4_K_M` Metal |
| **OvisOCR 3.0 4-bit** (150 DPI, historical ref) | **MLX** (`mlx-vlm` GPU) | `5,825 ms/p` warm (`77.5 s` / 12p) | `9.3 p/m` | `0.48x` (`2.08x` slower) | `1,859 MB` MLX RAM; omitted to avoid ~400 MB Python wheels |
| **MinerU 4.5.6** `basic_auto` / `basic_ocr` | **CPU** (`onnxruntime`, ORT CoreML off) | `1,073 / 1,622 ms/p` warm | `55.9 / 37.0 p/m` | `2.6x / 1.7x` | `1,937 / 2,159 MB` RSS; ORT CoreML slows `PP-OCRv6` `2 to 3.5x` |
| **MinerU 4.5.6** `standard` (1.2B Q8_0, simple) | **Metal GPU** (`mineru-llama-cpp`) | `3,826 ms/p` warm (`28.68 s` cold) | `15.7 p/m` | `0.73x` (`1.37x` slower) | `1,914 MB` RSS; simple single-page `05`/`08` only on 16 GB |
| **4-Layer `Auto` Combined (`alpha.5` default)** | **CPU + ANE + Metal** | **`419.4 ms/p`** (`5.03 s` / 12p) | **`143.0 p/m`** | **`6.66x`** | `MeanSim 0.9968`, `KeyTerms 70/70`, `TableF1 1.000`, `EqSim 0.972` |
| **4-Layer Strict `Ocr` (`alpha.5`)** | **ANE + Metal** | **`1,016.8 ms/p`** (`12.20 s` / 12p) | **`59.0 p/m`** | **`2.75x`** | `MeanSim 0.9933`, `KeyTerms 70/70`, `TableF1 1.000`, `EqSim 0.972` |

- **Known limits**: Release builds are ad-hoc signed (`--pagesize=4096`) and un-notarized. M6 Pro/Max/Ultra are unannounced and omitted. Benchmarks reflect a fanless 16 GB M5; per-chip `advanced` timings are unpublished.

## Quick start and macOS install

1. Download `Folio_<tag>_aarch64.dmg` (or `.app.tar.gz`) and `SHA256SUMS.txt` from GitHub Releases.
2. Verify checksums, move `Folio.app` into `/Applications`, and clear Gatekeeper quarantine (details in [`docs/RELEASE.md`](docs/RELEASE.md)):

```bash
shasum -a 256 -c SHA256SUMS.txt
xattr -dr com.apple.quarantine /Applications/Folio.app
# If macOS still reports damaged or unidentified developer:
xattr -cr /Applications/Folio.app
```

3. On first launch, Folio probes host Python (3.11 to 3.14), `mineru-api` (`>= 4.5.0`), `llama-server`, and `~/Library/Application Support/com.folio-mac.app/models`. If local OCR is ready, **资源库** opens directly; otherwise **准备本地解析** guides setup.

## Daily usage and shortcuts

- Import PDF, EPUB, or images via `Cmd+O` or drag-and-drop into **资源库**.
- Read in single, split, or reflow view; press `Option` and drag on original PDF pages for vision Q&A.
- Open in-app update settings in **设置 -> 高级与工具** (`auto_check` and `auto_update`).

| Shortcut | Action |
| :--- | :--- |
| `Cmd+K` | Open command palette |
| `Cmd+O` | Import PDF, EPUB, or image |
| `Cmd+F` | Search in current document |
| `Cmd+\` | Toggle split and picture-in-picture views (PDF) |
| `Cmd+L` | Toggle companion Q&A panel |
| `Cmd+,` | Open **服务与模型** settings |
| `Option` + drag | Select region on original PDF for vision Q&A |
| `Esc` | Close active popover, selection bar, or search bar |

## Local and cloud model setup

- **Read-only model store**: `~/Library/Application Support/com.folio-mac.app/models` (never accesses `~/.cache/huggingface/hub`; exposes pack cards and **在访达中查看**).
- **Catalog (`10` entries, `5` downloadable in-app)**:
  - `4` `ManagedLocal` packs: `OvisOCR3-GGUF` (`702.5 MiB` `Q4_K_M` + `mmproj-bf16`, optional `Q8_0`), `MinerU-4.5_models_onnx` (`433 MB`), `MinerU-4.5_models_torch` (`412 MB`), `MinerU2.5-Pro-2605-1.2B-GGUF` (`1.24 GB`).
  - `1` `ExternalRuntime` pack: `tencent/Hy-MT3-1.8B-GGUF` (`1.91 GB`, downloaded in-app for external `llama-server`).
  - `5` `Unsupported` entries with setup hints.
- **Mirrors and templates**: Downloads default to `Hugging Face` (`hf-mirror` -> `ModelScope` -> `本地离线`) with strict no-fallback on failure; MinerU installation defaults to `Aliyun` PyPI (`Tsinghua TUNA`, `PyPI Official` selectable). Engine defaults live in [`config/folio.yaml`](config/folio.yaml).

## Installer size snapshot (`v0.1.1-alpha.5`)

- **`Folio.app`**: `21.58 MiB` -> **`9.54 MiB`** (`-55.8%`; Mach-O binary `21.56 MiB` -> `9.52 MiB`).
- **`.app.tar.gz`**: `10.84 MiB` -> **`5.27 MiB`** (`-51.4%`).
- **`.dmg`**: `11.61 MiB` (`UDZO`) -> **`4.31 MiB`** (`ULMO` LZMA, `-62.8%`).

## Build from source

Prerequisites: Apple Silicon macOS 14.0+, Xcode Command Line Tools, Rust 1.94+ (`aarch64-apple-darwin`), Node.js 22.

```bash
npm ci
./scripts/verify_local_mac.sh
./scripts/verify_local_mac.sh --build-app
```

CI and Release workflows run on `macos-15`.

## Documentation

| Document | Contents |
| :--- | :--- |
| [`PROJECT.md`](PROJECT.md) | Workspace layout, runtime contracts, build profile, and dependency pins |
| [`docs/OCR_BENCHMARK.md`](docs/OCR_BENCHMARK.md) | Hardware/engine performance matrix, installer sizes, historical baselines, and repro commands |
| [`docs/RELEASE.md`](docs/RELEASE.md) | macOS signing, notarization, Keychain notes, version checklist, and release runbook |
| [`tests/ocr_cases/README.md`](tests/ocr_cases/README.md) | CC0-1.0 10-case dataset inventory and committed result JSON files |
