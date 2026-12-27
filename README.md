# 📖 folio-mac

![Platform](https://img.shields.io/badge/platform-macOS%20arm64%20(primary)%20%7C%20Linux%20x86__64%20(fallback)-informational)
![Tauri](https://img.shields.io/badge/Tauri-2.13.1-24C8DB?logo=tauri&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-1.94%2B-DEA584?logo=rust&logoColor=black)
![React](https://img.shields.io/badge/React-19.3-61DAFB?logo=react&logoColor=black)
![MinerU](https://img.shields.io/badge/MinerU-4.5.5-blue)
![CI](https://img.shields.io/badge/CI-ubuntu--24.04%20%7C%20macos--15-brightgreen)
![Release](https://img.shields.io/badge/release-v0.1.0--alpha.3-orange)

Desktop reading, OCR reflow, and grounded document Q&A workbench built for Apple Silicon macOS (`arm64`, 16 GB M1 Pro baseline, macOS 14.0+).

> 🚫 **Scope:** focused exclusively on reading, layout reflow, translation, dictionary lookup, excerpts, and cited Q&A. No flashcard review, FSRS scheduling, AI quiz generation, daily summaries, or mobile remote control. Default UI language is Simplified Chinese (`简体中文`).

- [✨ Core Features](#-core-features) · [🎚️ Parse Effort Levels](#️-parse-effort-levels) · [🚀 Quick Install](#-quick-install) · [⚙️ 16 GB M1 Pro Defaults](#️-16-gb-m1-pro-defaults)
- [🏗️ Architecture](#️-architecture) · [📊 OCR Benchmark](#-ocr-benchmark-snapshot) · [🔒 Security & Privacy](#-security--privacy) · [💻 Build & CI](#-build--ci) · [📚 Docs](#-documentation-index)

---

## ✨ Core Features

All 8 capabilities route independently inside `设置 -> 服务与模型` across **8 local runtimes + 21 cloud providers** (29 presets total). Local LLM runtimes include a **自定义本地网关**: set an OpenAI-compatible base URL, model ID, and optional API Key.

| Capability | Local Runtime | Cloud Providers | Default (16 GB M1 Pro) |
| :--- | :--- | :--- | :--- |
| **OCR & Layout (`ocr`)** | MinerU 4.5.5 (PyTorch MPS + `llama.cpp` Metal `Q8_0` or `mlx-vlm` 8-bit) | MinerU `/api/v4`, PaddleOCR-VL 1.8, TextIn xParse, LlamaParse v2, Mistral OCR 4.1, Reducto, Azure v4, Vision LLMs | Local MinerU 4.5.5 (`high`, `auto`) |
| **Primary Q&A (`chat`)** | `oMLX`, `llama.cpp`, `mlx-lm`, Ollama, 自定义本地网关 | DeepSeek, Qwen, Zhipu GLM, Kimi, Doubao, MiniMax, SiliconFlow, OpenAI, Anthropic, Gemini, xAI, OpenRouter, Fireworks, Together, Mistral | Unset until key added or local `oMLX` / custom gateway connected |
| **Region Vision Q&A (`vision_qa`)** | `oMLX`, `mlx-vlm`, `llama.cpp` (`mmproj`) | Any configured vision model | Follows `chat` |
| **Bilingual Translation (`translation`)** | `Hy-MT2-1.8B-GGUF`, `Hy-MT3-7B`, `PLaMo 3`, or chat model | DeepSeek Flash, Qwen Flash, GLM Flash, OpenAI, Claude, Gemini | Follows `chat` with `⟪M0⟫` LaTeX shield |
| **Embeddings (`embedding`)** | `EmbeddingGemma 2` (768d), `Qwen3-Embedding-0.6B` | OpenAI, DashScope, SiliconFlow, Jina, Voyage | On demand; FTS5 fallback when unset |
| **Reranker (`reranker`)** | `Qwen3-Reranker-0.6B` | SiliconFlow, DashScope, Jina, Cohere, Voyage | Disabled (RRF fusion) |
| **Dictionary (`dictionary`)** | Read-only `memmap2` `.mdx` (v1.2 / v2.0) | Manual companion explanation on miss | Local `.mdx` only; no auto cloud lookup |
| **Postprocessing (`postprocess`)** | Reuses local LLM | Reuses cloud LLM | Disabled |

- **Presets:** `local_offline` (all local + strict offline lock), `hybrid_fast` (local OCR/embeddings/`.mdx`, cloud Q&A/translation), `cloud_lite` (zero heavy local models, keeps `.mdx`), `custom`.
- **Model downloads:** stored in `~/Library/Application Support/Folio/models` (`huggingface` default; switchable to `hf-mirror`, `ModelScope`, `local`). MinerU packs already present in `~/.mineru/models` are detected and linked into that directory. Folio starts `mineru-api` from `folio.yaml` in the app data directory. The default ceiling is `--tier standard`, the small-model backend is `onnx`, and the VLM engine is `llama-cpp`. Edit that file and restart Folio to change those values. `--tier auto` can hide `standard` on Apple Silicon when ONNX runs on CPU and the host has fewer than 12 cores. If a previous session left `mineru-api` listening on the local port, Folio replaces that leftover process before OCR, because a surviving health check can still fail parsing with a broken worker pipe. The ONNX small-model backend is the path that OCRs scanned PDFs and page images on this Apple Silicon host. Downloads write to `.part`, verify SHA-256 and byte length, and rename atomically.
- **Shortcuts:** `Cmd+K` palette · `Cmd+O` import PDF/EPUB/images · `Cmd+F` search blocks · `Cmd+\` split/PiP · `Cmd+L` companion panel · `Option` + drag region crop.

---

## 🎚️ Parse Effort Levels

User-facing settings, IPC, SQLite, and CLI arguments use MinerU 4.5 effort names (`flash` / `medium` / `high` / `xhigh`), mapped internally to MinerU API `--tier` values.

| App Effort | MinerU `--tier` | Pipeline | Recommended Use |
| :--- | :--- | :--- | :--- |
| **`flash`** | `flash` | Native text layer + lightweight image OCR | Instant import indexing & plain-text preview (formulas remain cropped) |
| **`medium`** | `basic` | Local small models (`PP-DocLayoutV4` + `PP-OCRv6` + `LynxTSR` + `Plus-M Lite`, 412 MB Torch / 433 MB ONNX) | Low-memory local parsing without VLM |
| **`high` (default)** | `standard` | Small models + **1.2B VLM** hybrid refinement | Default for textbooks, papers, multi-column & scanned PDFs |
| **`xhigh`** | `advanced` | Full VLM layout & structure recognition | On-demand single-page reparse for dense/ambiguous pages |

- **Geometry accuracy:** when MinerU 4.5 emits `extensions.mineru_source_transforms` for skewed or perspective-rectified scans, `folio-core` applies the 3×3 inverse homography to project bounding boxes back onto the original page coordinates.
- **Apple Silicon stability:** MinerU `4.5.5` resolves the MPS + `safetensors 0.8.x` first-load layout model deadlock (`#5941`).
- **Tier fallback:** import flash-indexes every page. If the local MinerU runtime does not expose the requested refine tier, Folio retries that page at the best available lower tier (`medium`, then `flash`) so scanned PDFs and images keep the strongest local result this machine can produce.
- **Native text repair:** after a PDF page is parsed, Folio compares inline formulas with the PDF text layer and restores short punctuation spans that the small model rewrote as math.
- **OCR text repair:** Chinese OCR output restores fullwidth punctuation beside Chinese text and reinserts spaces the small model dropped between Chinese and Latin tokens, so reader search can still match terms such as `「；」` and `ONNX Runtime 1.32.0`. Intentional ASCII examples such as `「.」` stay unchanged.
- **EPUB reading:** chapter HTML is shown in the sandboxed reader for reflow, split, and original views. Extracted chapter text skips the XHTML `<title>` so search does not repeat the chapter heading.
- **Custom local gateway:** chat/vision/translation can point at any OpenAI-compatible URL with an optional API Key. Folio does not bundle or launch an LLM engine.

---

## 🚀 Quick Install

> **Platform priority:** **macOS Apple Silicon (`arm64`)** is the primary target. Linux `x86_64` bundles run with the `pdfjs-dist` fallback and omit native `CoreGraphics`/`PDFKit`, MPS, and Metal.

### macOS Apple Silicon (ad-hoc signed alpha)

Release builds are ad-hoc signed with `--pagesize=4096` (prevents `tauri#15801` AMFI kills on macOS 26.5+) without Apple notarization. Move `Folio.app` into `/Applications`, then clear Gatekeeper quarantine:

```bash
xattr -dr com.apple.quarantine /Applications/Folio.app
# If macOS still reports damaged or unidentified developer:
xattr -cr /Applications/Folio.app
```

### Linux `x86_64` & checksums

```bash
# AppImage (or Debian/Ubuntu: sudo dpkg -i Folio_*_amd64.deb)
chmod +x Folio_*_amd64.AppImage && ./Folio_*_amd64.AppImage

# Verify download integrity (macOS: shasum -a 256 -c SHA256SUMS.txt)
sha256sum -c SHA256SUMS.txt
```

---

## ⚙️ 16 GB M1 Pro Defaults

| Parameter | Default | Reason |
| :--- | :--- | :--- |
| Parse effort | `high` (`standard`) · `flash` for initial preview | Balances table/formula fidelity and throughput |
| Small models | `MinerU-4.5_models_onnx` on CPU | Scanned PDF and image OCR keeps layout text; torch MPS remains in the catalog |
| VLM backend | `llama.cpp` Metal `Q8_0` (`--parallel 2`) | Avoids `bf16` overhead and 4-bit quality loss |
| Windowing | `PROCESSING_WINDOW_SIZE=16`, `MAX_CONCURRENT_WINDOWS=1` | Caps peak RAM on long scanned PDFs |
| Rendering | `PDF_RENDER_THREADS=min(P_cores, 6)`, `DPI=168`, `auto_upscale=true` | Smooth scrolling and legible subscripts |
| MPS guards | `PYTORCH_MPS_HIGH_WATERMARK_RATIO=0.7`, `PYTORCH_MPS_LOW_WATERMARK_RATIO=0.6`, `PYTORCH_ENABLE_MPS_FALLBACK=1` | Bounds MPS cache and avoids CPU-op crashes |
| Memory ceiling | `8704 MB` (8.5 GiB) | Prevents unified-memory swap alongside macOS |
| Idle eviction | VLM `90 s`, translator `180 s` | Avoids stacking VLM, 8B chat, and 7B translator |

---

## 🏗️ Architecture

```mermaid
flowchart LR
  UI["src/ (React 19 + Vite 8 + Tailwind v4)"] -->|"56 typed IPC cmds + folio://"| SHELL["src-tauri/ (Tauri 2.13.1)"]
  SHELL --> CORE["crates/folio-core/ (Pure Rust)"]
  SHELL -->|"macOS arm64 only"| SWIFT["FolioPdfBridge.swift"]
  CORE --> DB["SQLite WAL + zstd + sonic-rs"]
  CORE --> HTTP["HttpClient (Offline Lock)"]
  CORE --> MIN["MinerU 4.5.5 / Cloud OCR / LLM"]
```

- **Pure core split:** `crates/folio-core` has zero `tauri` or `webkit2gtk` dependencies and runs headless on Linux and macOS.
- **Native PDF bridge:** macOS uses a thin Swift `CoreGraphics`/`PDFKit` bridge instead of bundling PDFium; Linux uses `pdfjs-dist`.
- **Custom vector scan:** stores `f16` + sign-bit binary blobs in SQLite keyed by `(embedding_model_id, dim, space_version)`.
- **Single-path reuse:** single `HttpClient` (`core/http.rs`) · single `LlmGateway` (`providers/llm.rs`) · single `PriorityScheduler` (`engine/scheduler.rs`, concurrency `1`) · single `DOMPurify` + LRU KaTeX Worker pipeline (`src/lib/markdown.ts`) & shared `ProviderEditor.tsx`.

---

## 📊 OCR Benchmark Snapshot

Baseline recorded against 10 deterministic `CC0-1.0` synthetic cases (12 pages) on **MinerU 4.5.3 CPU ONNX** (`onnxruntime 1.32.0`, `docvortex 0.9.5`, 15-file pack = `433,220,824` B / `413.15 MiB` SHA-256 verified). Full dataset & methodology: [`docs/OCR_BENCHMARK.md`](docs/OCR_BENCHMARK.md).

| Effort / Mode | Pass | Mean Sim | CER | Key Terms | Table F1 | Formula Sim | Order Inv | BBox Err | Warm ms/p | Peak RSS\* |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: |
| `flash` (`flash`) | 10/10 | `0.901` | `0.099` | `59/70` | `0.500`† | `0.000` (crop) | `0` | `0` | `1,853.3` | `1,268.2 MB` |
| `medium` (`basic_auto`) | 10/10 | **`0.985`** | **`0.015`** | **`68/70`** | **`1.000`** | `0.804` | `0` | `0` | `2,703.1` | `3,943.5 MB` |
| `medium` (`basic_ocr`) | 10/10 | `0.982` | `0.018` | `66/70` | **`1.000`** | `0.804` | `0` | `0` | `3,866.0` | `3,943.5 MB` |

\* Cumulative `ru_maxrss` across one process (`flash` native PDFs stayed at `130.7–149.3 MB`; ONNX MFR added ~`2.7 GiB` RSS).  
† `flash` achieved `1.000` HTML F1 on native PDF tables (`01`, `04`) and plain text on image/raster tables (`03`, `07`).

---

## 🔒 Security & Privacy

- **Strict offline lock:** blocks non-loopback requests at send time and on every redirect hop (`.no_proxy()`), raising `HttpError::BlockedByOfflineLock`.
- **Single-DEK vault:** release macOS stores one master key in Keychain (`com.folio-mac.app` / `master-dek-v1`, `keychain` feature); API keys use AES-256-GCM + AAD in SQLite. Dev/Linux uses a `0600` file key.
- **EPUB & `folio://` isolation:** EPUBs run inside `<iframe sandbox="allow-scripts">` without `allow-same-origin`; `folio://` guards traversal, symlinks, Range headers, and sets `Content-Security-Policy: sandbox` on SVG/HTML/JS.
- **Credential-free backup & staged restore:** `VACUUM INTO`, deletes `secrets` rows, rejects symlinks and zip-slip, and swaps staged SQLite atomically.
- **Optional read-only MCP server:** disabled by default; loopback-only (`127.0.0.1:47120`), `POST` + 256 KiB cap + loopback `Origin`, exposing `list_books`, `search_blocks`, and `list_excerpts` with local `file_path` stripped.

---

## 💻 Build & CI

**Prerequisites:** Node 22 · Rust `1.94+` (`aarch64-apple-darwin` on macOS) · Xcode CLT on macOS · on Linux: `libwebkit2gtk-4.1-dev libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev patchelf cmake libfuse2t64`.

```bash
npm ci
./scripts/verify_local_mac.sh                       # fmt, clippy, folio-core tests, frontend checks
./scripts/verify_local_mac.sh --build-app           # + macOS arm64 .app build & --pagesize=4096 codesign check
./scripts/verify_local_mac.sh --bench-mineru <venv> <mineru_home> [vlm_url]
```

- **Workflows:** [`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs `ubuntu-24.04` + `macos-15` (`arm64` `.app` + `codesign --pagesize=4096`). [`.github/workflows/release.yml`](.github/workflows/release.yml) builds `.dmg`, `.app.tar.gz`, `.deb`, `.AppImage`, and `SHA256SUMS.txt` on `v*` tags or `workflow_dispatch`.

---

## 📚 Documentation Index

| Document | Contents |
| :--- | :--- |
| [`PROJECT.md`](PROJECT.md) | Architecture contracts, milestones, and dependency pins |
| [`docs/UI_UX_PLAN.md`](docs/UI_UX_PLAN.md) | Quiet Atelier design system, contrast audit, and layout specs |
| [`docs/OCR_BENCHMARK.md`](docs/OCR_BENCHMARK.md) | CPU ONNX OCR benchmark report, SHA-256 inventory, stage logs |
| [`docs/REVIEW_REPORT.md`](docs/REVIEW_REPORT.md) | Detailed engineering review, verification matrix, and optimization roadmap |
| [`docs/PACKAGING_MACOS.md`](docs/PACKAGING_MACOS.md) | macOS signing, notarization, quarantine commands, Linux bundles |
| [`docs/RELEASE.md`](docs/RELEASE.md) | Release tag convention, workflow, and pre-release checklist |
| [`config/folio.yaml`](config/folio.yaml) | Default MinerU engine config copied to the app data directory |
| [`tests/ocr_cases/README.md`](tests/ocr_cases/README.md) | Deterministic `CC0-1.0` OCR dataset layout and regeneration |
