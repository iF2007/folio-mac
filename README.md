# 📖 folio-mac

![Platform](https://img.shields.io/badge/platform-macOS%20arm64%20(primary)%20%7C%20Linux%20x86__64%20(fallback)-informational)
![Tauri](https://img.shields.io/badge/Tauri-2.13.1-24C8DB?logo=tauri&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-1.94%2B%20(CI%201.100.0)-DEA584?logo=rust&logoColor=black)
![React](https://img.shields.io/badge/React-19.3-61DAFB?logo=react&logoColor=black)
![MinerU](https://img.shields.io/badge/MinerU-4.5.3-blue)
![CI](https://img.shields.io/badge/CI-ubuntu--24.04%20%7C%20macos--15-brightgreen)
![Release](https://img.shields.io/badge/release-v0.1.0--alpha.1-orange)

Desktop reading, OCR reflow, and grounded document Q&A workbench built for Apple Silicon macOS (`arm64`, 16 GB M1 Pro baseline, macOS 14.0+).

> 🚫 **Out of scope by design:** zero flashcard review, FSRS scheduling, AI quiz generation, daily summaries, or mobile remote control. Default UI language is Simplified Chinese (`简体中文`).

- [✨ Core Features](#-core-features) · [🚀 Quick Install](#-quick-install) · [⚙️ 16 GB M1 Pro Defaults](#️-16-gb-m1-pro-defaults) · [🏗️ Architecture](#️-architecture)
- [📊 OCR Benchmark](#-ocr-benchmark-snapshot) · [🔒 Security & Privacy](#-security--privacy) · [💻 Local Dev & CI](#-local-dev--ci) · [✅ Status Matrix](#-verified-vs-unverified) · [📚 Docs](#-documentation-index)

---

## ✨ Core Features

All 8 capabilities route independently inside `设置 -> 服务与模型` across **7 local runtimes + 21 cloud providers** (28 presets total).

| Capability | Local Runtime | Cloud Providers | Default (16 GB M1 Pro) |
| :--- | :--- | :--- | :--- |
| **OCR & Layout (`ocr`)** | MinerU 4.5.3 (PyTorch MPS + `llama.cpp` Metal `Q8_0` or `mlx-vlm` 8-bit) | MinerU `/api/v4`, PaddleOCR-VL 1.8, TextIn xParse, LlamaParse v2, Mistral OCR 4.1, Reducto, Azure v4, Vision LLMs | Local MinerU 4.5.3 (`standard`, `auto`) |
| **Primary Q&A (`chat`)** | `oMLX`, `llama.cpp`, `mlx-lm`, Ollama | DeepSeek, Qwen, Zhipu GLM, Kimi, Doubao, MiniMax, SiliconFlow, OpenAI, Anthropic, Gemini, xAI, OpenRouter, Fireworks, Together, Mistral | Unset until key added or local `oMLX` connected |
| **Region Vision Q&A (`vision_qa`)** | `oMLX`, `mlx-vlm`, `llama.cpp` (`mmproj`) | Any configured vision model | Follows `chat` |
| **Bilingual Translation (`translation`)** | `Hy-MT2-1.8B-GGUF`, `Hy-MT3-7B`, `PLaMo 3`, or chat model | DeepSeek Flash, Qwen Flash, GLM Flash, OpenAI, Claude, Gemini | Follows `chat` with `⟪M0⟫` LaTeX shield |
| **Embeddings (`embedding`)** | `EmbeddingGemma 2` (768d), `Qwen3-Embedding-0.6B` | OpenAI, DashScope, SiliconFlow, Jina, Voyage | On demand; FTS5 fallback when unset |
| **Reranker (`reranker`)** | `Qwen3-Reranker-0.6B` | SiliconFlow, DashScope, Jina, Cohere, Voyage | Disabled (RRF fusion) |
| **Dictionary (`dictionary`)** | Read-only `memmap2` `.mdx` (v1.2 / v2.0) | Manual companion explanation on miss | Local `.mdx` only; no auto cloud lookup |
| **Postprocessing (`postprocess`)** | Reuses local LLM | Reuses cloud LLM | Disabled |

- **Presets:** `local_offline` (all local + strict offline lock), `hybrid_fast` (local OCR/embeddings/`.mdx`, cloud Q&A/translation), `cloud_lite` (zero heavy local models, keeps `.mdx`), `custom`.
- **Model downloads:** stored in `~/Library/Application Support/Folio/models` (`huggingface` default; switchable to `hf-mirror`, `ModelScope`, `local`). Downloads write to `.part`, verify SHA-256 and byte length, and rename atomically.
- **Shortcuts:** `Cmd+K` palette · `Cmd+O` import PDF/EPUB · `Cmd+F` search blocks · `Cmd+\` split/PiP · `Cmd+L` companion panel · `Option` + drag region crop.

---

## 🚀 Quick Install

> **Platform priority:** **macOS Apple Silicon (`arm64`)** is the primary target. Linux `x86_64` bundles run with the `pdfjs-dist` fallback and omit native `CoreGraphics`/`PDFKit`, MPS, and Metal.

### macOS Apple Silicon (un-notarized alpha build)

Release builds are ad-hoc signed with `--pagesize=4096` (mitigates `tauri#15801` AMFI kills on macOS 26.5+) and are not notarized yet. Move `Folio.app` into `/Applications`, then clear Gatekeeper quarantine:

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
| Parse tier | `standard` (`flash` for preview indexing) | Keeps table and multi-line formula fidelity |
| Small models | `MinerU-4.5_models_torch` on MPS (~1.3 GB RAM) | Full precision with `det_mps.py` shaders |
| VLM backend | `llama.cpp` Metal `Q8_0` (`--parallel 2`) | Avoids `bf16` overhead and 4-bit quality loss |
| Windowing | `PROCESSING_WINDOW_SIZE=16`, `MAX_CONCURRENT_WINDOWS=1` | Caps peak RAM on long scanned PDFs |
| Rendering | `PDF_RENDER_THREADS=min(P_cores, 6)`, `DPI=168`, `auto_upscale=true` | Smooth scrolling and legible subscripts |
| MPS guards | `PYTORCH_MPS_HIGH_WATERMARK_RATIO=0.7`, `PYTORCH_ENABLE_MPS_FALLBACK=1` | Bounds MPS cache and avoids CPU-op crashes |
| Memory ceiling | `8704 MB` (8.5 GiB) | Prevents unified-memory swap alongside macOS |
| Idle eviction | VLM `90 s`, translator `180 s` | Avoids stacking VLM, 8B chat, and 7B translator |

---

## 🏗️ Architecture

```mermaid
flowchart LR
  UI["src/ (React 19 + Vite 8 + Tailwind v4)"] -->|"54 typed IPC cmds + folio://"| SHELL["src-tauri/ (Tauri 2.13.1)"]
  SHELL --> CORE["crates/folio-core/ (Pure Rust)"]
  SHELL -->|"macOS arm64 only"| SWIFT["FolioPdfBridge.swift (233 lines)"]
  CORE --> DB["SQLite WAL + zstd + sonic-rs"]
  CORE --> HTTP["HttpClient (Offline Lock)"]
  CORE --> MIN["MinerU 4.5.3 / Cloud OCR / LLM"]
```

- **Pure core split:** `crates/folio-core` has zero `tauri` or `webkit2gtk` dependencies and runs headless on Linux and macOS.
- **Native PDF bridge:** macOS uses 233 lines of Swift (`CoreGraphics`/`PDFKit`) instead of bundling ~40 MB PDFium; Linux falls back to `pdfjs-dist`.
- **Custom vector scan:** stores `f16` + sign-bit binary blobs in SQLite keyed by `(embedding_model_id, dim, space_version)` instead of pre-1.0 `sqlite-vec`.
- **Four reuse rules:** single `HttpClient` (`core/http.rs`) · single `LlmGateway` (`providers/llm.rs`) · single `PriorityScheduler` (`engine/scheduler.rs`, concurrency `1`) · single `DOMPurify` + LRU KaTeX Worker pipeline (`src/lib/markdown.ts`) & shared `ProviderEditor.tsx`.

---

## 📊 OCR Benchmark Snapshot

Evaluated against 10 deterministic `CC0-1.0` synthetic cases (12 pages) under **MinerU 4.5.3 CPU ONNX** (`onnxruntime 1.32.0`, `docvortex 0.9.5`, 15-file pack = `433,220,824` B / `413.15 MiB` SHA-256 verified). Full report: [`docs/OCR_BENCHMARK.md`](docs/OCR_BENCHMARK.md).

| Mode | Pass | Mean Sim | CER | Key Terms | Table F1 | Formula Sim | Order Inv | BBox Err | Warm ms/p | Peak RSS\* |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: |
| `flash` | 10/10 | `0.901` | `0.099` | `59/70` | `0.500`† | `0.000` (crop) | `0` | `0` | `1,853.3` | `1,268.2 MB` |
| `basic_auto` | 10/10 | **`0.985`** | **`0.015`** | **`68/70`** | **`1.000`** | `0.804` | `0` | `0` | `2,703.1` | `3,943.5 MB` |
| `basic_ocr` | 10/10 | `0.982` | `0.018` | `66/70` | **`1.000`** | `0.804` | `0` | `0` | `3,866.0` | `3,943.5 MB` |

\* Cumulative `ru_maxrss` across one process (`flash` native PDFs stayed at `130.7–149.3 MB`; ONNX MFR added ~`2.7 GiB` RSS and `28.1 s` cold init).  
† `flash` achieved `1.000` HTML F1 on native PDF tables (`01`, `04`) and plain text on image/raster tables (`03`, `07`).

---

## 🔒 Security & Privacy

- **Strict offline lock:** blocks non-loopback requests at send time and on every redirect hop (`.no_proxy()`), preserving typed `HttpError::BlockedByOfflineLock`.
- **Single-DEK vault:** release macOS stores one master key in Keychain (`com.folio-mac.app` / `master-dek-v1`, `keychain` feature); API keys use AES-256-GCM + AAD in SQLite. Dev/Linux falls back to a `0600` file key.
- **EPUB & `folio://` isolation:** EPUBs run inside `<iframe sandbox="allow-scripts">` without `allow-same-origin`; `folio://` guards traversal, symlinks, Range headers, and sets `Content-Security-Policy: sandbox` on SVG/HTML/JS.
- **Credential-free backup & staged restore:** `VACUUM INTO`, deletes `secrets` rows (error-propagated), rejects symlinks and zip-slip, and swaps staged SQLite atomically.
- **Optional read-only MCP server:** disabled by default; `start_mcp_http_server` parses `SocketAddr` strictly for loopback (`127.0.0.1:47120`), enforces `POST` + 256 KiB cap + loopback `Origin`, exposes only `list_books`, `search_blocks`, and `list_excerpts`, and strips local `file_path`.

---

## 💻 Local Dev & CI

**Prerequisites:** Node 22 · Rust `1.94+` (CI uses `1.100.0`, `aarch64-apple-darwin` on macOS) · Xcode CLT on macOS · on Linux: `libwebkit2gtk-4.1-dev libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev patchelf cmake libfuse2t64`.

```bash
npm ci
./scripts/verify_local_mac.sh                       # fmt, clippy, folio-core (124 tests), frontend checks
./scripts/verify_local_mac.sh --build-app           # + macOS arm64 .app build & --pagesize=4096 codesign check
./scripts/verify_local_mac.sh --bench-mineru <venv> <mineru_home> [vlm_url]
```

- **Rust core tests:** `cargo test -p folio-core` runs **124 tests** (`120` unit + `4` golden OCR integration tests over 30 MinerU 4.5.3 outputs and `sample_profile_stages.log`) in ~`1.9 s` once compiled.
- **Frontend tests:** `npm run typecheck && npm run test && npm run build` passes **`28/28` Vitest tests (5 files)** (`react-markdown`, `remark-gfm`, `remark-math`, `rehype-katex`, `sonner`, `@base-ui/react`, and `@tauri-apps/plugin-opener` wired; `foliate-js` removed; `src/lib/markdown.ts` safely preserves KaTeX SVG paths).
- **Workflows:** [`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs `ubuntu-24.04` + `macos-15` (`arm64` debug `.app` + `codesign --pagesize=4096`). [`.github/workflows/release.yml`](.github/workflows/release.yml) builds `.dmg`, `.app.tar.gz`, `.deb`, `.AppImage`, and `SHA256SUMS.txt` on `v*` tags or `workflow_dispatch`.

---

## ✅ Verified vs. Unverified

| Area | Status | Notes |
| :--- | :---: | :--- |
| `folio-core` unit + golden OCR integration + clippy | ✅ Verified | `124/124` passed, `0` warnings (`cargo clippy -D warnings`) |
| Frontend typecheck + Vitest + Vite build | ✅ Verified | `28/28` tests (5 files), KaTeX SVG path preservation verified |
| MinerU 4.5.3 `flash`/`basic_auto`/`basic_ocr` (CPU ONNX) | ✅ Verified | 10 cases / 30 runs, `0` order inversions, `0` bbox errors |
| `macOS arm64` build & `codesign --pagesize=4096` | 🟡 CI Only | `macos-15` runner verified (`f7aa7a0`, run `51960869226`) |
| `src-tauri` Linux check & tests | 🟡 CI Only | Dev VM lacks `libwebkit2gtk-4.1-dev` (`glib-2.0.pc`) |
| 16 GB M1 Pro MPS/Metal, `standard`/`advanced` VLM | ⏳ Unverified | Run `scripts/verify_local_mac.sh --bench-mineru` on device |
| Keychain `-34018` across upgrades & `PDFKit` rotated render | ⏳ Unverified | Requires physical macOS `arm64` + Developer ID signature |
| Live cloud OCR/LLM APIs & commercial `.mdx` dicts | ⏳ Unverified | Offline fixture-tested only |

---

## 📚 Documentation Index

| Document | Contents |
| :--- | :--- |
| [`PROJECT.md`](PROJECT.md) | Architecture contracts, milestones, and dependency pins |
| [`docs/UI_UX_PLAN.md`](docs/UI_UX_PLAN.md) | Quiet Atelier UI/UX redesign plan, contrast audit, and visual QA notes |
| [`docs/OCR_BENCHMARK.md`](docs/OCR_BENCHMARK.md) | MinerU 4.5.3 CPU ONNX report, SHA-256 inventory, stage logs |
| [`docs/REVIEW_REPORT.md`](docs/REVIEW_REPORT.md) | Full review, verified vs. unverified matrix, fixes, and optimization roadmap |
| [`docs/PACKAGING_MACOS.md`](docs/PACKAGING_MACOS.md) | macOS signing, notarization, quarantine commands, Linux bundles |
| [`docs/RELEASE.md`](docs/RELEASE.md) | Alpha tag convention (`v0.1.0-alpha.N`), release workflow, go-public checklist |
| [`tests/ocr_cases/README.md`](tests/ocr_cases/README.md) | Deterministic `CC0-1.0` OCR dataset layout and regeneration |
