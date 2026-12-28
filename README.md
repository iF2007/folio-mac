# folio-mac

![macOS Apple Silicon](https://img.shields.io/badge/macOS-Apple%20Silicon%2014%2B-111827?style=flat)
![OvisOCR 3.0](https://img.shields.io/badge/OvisOCR-3.0%20Metal-111827?style=flat)
![MinerU 4.5.6](https://img.shields.io/badge/MinerU-4.5.6-1f2937?style=flat)
![Tauri 2](https://img.shields.io/badge/Tauri%202-Rust%20%2B%20React%2019-374151?style=flat)

Local-first desktop reader for Apple Silicon macOS (16 GB M1 Pro baseline, macOS 14.0+). Folio opens PDF, EPUB, and image files, renders PDF pages natively with CoreGraphics and PDFKit, reflows OCR text, tables, and equations locally through **OvisOCR 3.0 (Metal `llama-server`)** or **MinerU 4.5.6**, and answers document questions with verified citations.

Default UI language is Simplified Chinese.

## System requirements

| Requirement | Baseline |
| :--- | :--- |
| Hardware | Apple Silicon Mac (`arm64`), 16 GB unified memory recommended |
| Operating system | macOS 14.0 or later |
| Local OCR runtime | Bundled `llama-server` (via `~/mineru-venv` or `brew install llama.cpp`) for **OvisOCR 3.0**, and Python 3.11 to 3.14 (3.12 recommended) for `mineru==4.5.6` |
| Disk for local OCR models | **702.5 MiB** (`OvisOCR3-GGUF` for OvisOCR 3.0), 433 MB (MinerU ONNX small pack), or 1.67 GB (MinerU recommended pack) |

On Macs with 16 GB or less unified memory, Folio enforces an in-app safe memory ceiling of `8,704 MB` (proportional below 16 GB with a `2,048 MB` floor). Above 16 GB, the ceiling is `60%` of total unified memory.

## Core capabilities

Eight capabilities route independently in **设置 -> 服务与模型** (31 built-in providers across local runtimes, cloud APIs, and specialized OCR services), and can also be switched on the fly from the top-bar **能力路由** quick popover outside Settings:

| Capability | Local runtime | Default |
| :--- | :--- | :--- |
| OCR and layout | **OvisOCR 3.0** (`OvisOCR3-GGUF`, Metal `llama-server`, `1.39 GB` RSS, 2 concurrent slots) & **MinerU 4.5.6** (`>= 4.5.0`) | Local MinerU (`standard`), 1-click switch to `OvisOCR 3.0（本地 Metal）` |
| Chat | oMLX, llama.cpp, mlx-lm, Ollama, custom local gateway | Unset until a local runtime or API key is configured |
| Region vision Q&A | oMLX, llama.cpp, mlx-vlm, Ollama, custom local gateway | Follows chat |
| Translation | Hy-MT3 1.8B or local chat model | Follows chat (or optional keyless cloud `google_translate`); supports LaTeX placeholder protection, automatic source detection, default ZH↔EN bidirectional translation, and explicit target language selection |
| Embeddings | EmbeddingGemma 2, Qwen3-Embedding-0.6B | On demand, FTS5 fallback |
| Reranker | Qwen3-Reranker-0.6B | Off, RRF fusion (when enabled: 18 to 6 rerank with RRF fallback) |
| Dictionary | Read-only `.mdx` | Local `.mdx` only |
| Postprocess | Reuses chat model | Off |

Presets: `local_offline`, `hybrid_fast`, `cloud_lite`, and `custom`.

### Local OvisOCR 3.0 (Metal) & extensible multi-OCR architecture

- **Zero-friction OvisOCR 3.0 (`ovis_ocr3`)**: Select **OvisOCR 3.0（本地 Metal）** in the top-bar **能力路由** popover or **设置 -> 服务与模型 -> 引擎与供应商**. Folio auto-selects `OvisOCR3-Q4_K_M` (`702.5 MiB` total with BF16 vision projector, byte-identical across Hugging Face, HF-Mirror, and ModelScope; optional `Q8_0` supported via the variant picker), manages `llama-server` on loopback with `--parallel 2` Metal batching and `--image-max-tokens 1024`, rasterizes PDF pages directly to JPEG via CoreGraphics/ImageIO (`~15–40 ms/page`), auto-unloads after `90 s` idle, and mutually excludes idle `mineru-api` on `<= 16 GB` Macs.
- **Tier-adaptive prompting & native PDF pre-indexing**: `standard`/`advanced` (and all scans/images) run OvisOCR 3.0 `document_structured` for exact `[0, 1000)` per-block bounding boxes, LaTeX formulas, and HTML tables; `basic` on text-layer PDFs uses `document_markdown` (`2.9×` fewer decode tokens) paired with `BboxAligner`. Background `flash` pre-indexing of born-digital PDFs uses native PDFKit line extraction (`<15 ms/page`) so FTS5 search is ready immediately.
- **Extensible `VlmOcrProfile` boundary**: Shared process lifecycle (`providers/local_server.rs`), downloading (`model_hub.rs`), CoreGraphics JPEG rendering, `BboxAligner`, and UI routing are decoupled from per-model prompts and parsers (`providers/ocr/vlm.rs`), so adding a future local VLM OCR model requires only 3 small declarative entries.

### Custom local gateway, free Google Translate, and global proxy

- **Custom local gateway (`custom_local`)**: Configurable in **设置 -> 服务与模型 -> 引擎与供应商** with explicit protocol selection (`Chat Completions` `/chat/completions` or `Responses` `/responses`), live model list fetch (`GET /models`) plus dropdown picker and manual model ID input, custom HTTP request headers (validated key-value editor; sensitive headers are scrubbed on backup export), and an extra JSON object merged into chat/responses request bodies.
- **Free Google Translate (`google_translate`)**: Built-in cloud translation provider requiring no API key. Auto-detects the source language, defaults to bidirectional Chinese↔English (`auto`), and allows selecting an explicit target language (`简体中文`, `繁體中文`, `English`, `日本語`, `한국어`, `Français`, `Deutsch`, `Español`, `Русский`) in Settings and the Reader toolbar. Protects LaTeX formulas, chunks long blocks safely, obeys the global proxy and offline lock, and is never silently auto-selected for unconfigured local routes.
- **Global proxy (`设置 -> 服务与模型 -> 预设与概览`)**: Supports **直连** (`direct`), **系统代理** (`system`, honoring proxy environment variables plus macOS system HTTP/HTTPS and SOCKS5 proxies), and **自定义代理** (`custom`, HTTP or SOCKS5 with optional password stored in the encrypted `SecretVault`, never exported in backups). Applies to all external HTTP/HTTPS traffic while loopback addresses (`127.0.0.1`, `localhost`, `[::1]`) always connect directly.
- **Strict offline lock**: Blocks outbound non-loopback HTTP requests on send and every redirect hop, disables proxies for loopback and Unix sockets, runs managed `llama-server` strictly on `127.0.0.1`, and forces local `mineru-api` to `source: local`, `MINERU_MODEL_SOURCE=local`, and `HF_HUB_OFFLINE=1`.

### Reader copy formats and workspace ergonomics

- **Rich copy in Reader**: Per-block 1-click quick copy and format menu, text selection bar copy, and page-level copy supporting Plain Text, Markdown, raw LaTeX formulas, HTML tables converted to Markdown / TSV / sanitized HTML (preserving `colspan` and `rowspan`), and Bilingual output.
- **Resizable companion pane**: Drag the vertical resize handle (or use `ArrowLeft`/`ArrowRight`/`Home`/`End` and double-click to reset) to adjust the companion Q&A pane width (`260px` to `720px`, dynamically clamped to the window and persisted in `localStorage`).
- **Responsive tooltips and clear selection states**: UI tooltips appear after `100ms`, and active controls use stronger visual contrast across navigation, tabs, segmented switches, and provider lists.

## First launch

On startup, Folio checks host Python (3.11 to 3.14 across Homebrew, miniforge, conda, pyenv, Framework, and `uv` locations, including under Finder's default `PATH`), `mineru-api` (`>= 4.5.0`, preferring `~/mineru-venv/bin`), `llama-server`, and the model packs in `~/Library/Application Support/com.folio-mac.app/models`. Folio never reads or modifies `~/.cache/huggingface/hub`.

1. If the active local OCR route (`ovis_ocr3` or `mineru_local`) has its runtime and weights ready, Folio opens the library immediately (starting `mineru-api` in the background when MinerU is routed, or starting `llama-server` on demand when OvisOCR 3.0 is routed).
2. If MinerU is routed and missing components, Folio opens **准备本地解析** with three steps inside the app: verify Python and `uv`, install `mineru==4.5.6` into `~/mineru-venv`, and download the selected model pack.
3. **Download and mirror defaults:** Model downloads default to **Hugging Face** (`huggingface.co`), with UI source order **Hugging Face** → **hf-mirror** (`hf-mirror.com`) → **ModelScope** (`modelscope.cn`) (plus **本地离线** in **设置 -> 服务与模型**). Downloads strictly use the selected source without automatic fallback on failure. In-app MinerU installation defaults to the **Aliyun** PyPI mirror (`mirrors.aliyun.com/pypi/simple`), with **Tsinghua TUNA** and **PyPI Official** selectable in UI.
4. Both MinerU installation and model downloads stream live aggregate progress inside the app and can be canceled at any time. In **设置 -> 服务与模型 -> 引擎与供应商**, the default model path (`~/Library/Application Support/com.folio-mac.app/models`) is displayed read-only, individual model filenames are hidden behind pack-level cards, and installed models provide a **在访达中查看** button to reveal the model directory in Finder. A copyable shell command matching the selected Python and PyPI mirror is also available.
5. **稍后配置** closes the sheet and leaves **完成本地解析设置** on the library bar.

Model packs:

- **OvisOCR 3.0 pack** (`702.5 MiB`): `OvisOCR3-GGUF` (`OvisOCR3.Q4_K_M.gguf` + `OvisOCR3.mmproj-bf16.gguf`). Lightweight 0.8B local Metal VLM supporting `flash`, `basic`, `standard`, and `advanced`.
- **MinerU recommended pack** (~1.67 GB): `MinerU-4.5_models_onnx` (15 files, 433 MB) and `MinerU2.5-Pro-2605-1.2B-GGUF` (2 files, 1.24 GB). Supports `flash`, `basic`, and `standard`.
- **MinerU small-model pack** (~433 MB): `MinerU-4.5_models_onnx` only. Defaults to `basic`; you can switch back to the recommended pack later to add the 1.2B VLM.

Chip-level model guidance is in [`docs/HARDWARE_MODEL_GUIDE.md`](docs/HARDWARE_MODEL_GUIDE.md). Engine defaults live in `~/Library/Application Support/com.folio-mac.app/folio.yaml`, mirrored by [`config/folio.yaml`](config/folio.yaml) (`tier_ceiling: standard`, `small_backend: onnx`, `vlm_engine: llama-cpp`).

## Parse tiers

| Tier | MinerU 4.5.6 (`mineru_local`) | OvisOCR 3.0 (`ovis_ocr3`) |
| :--- | :--- | :--- |
| `flash` | Background born-digital PDFs use PDFKit native fast-path (`<15 ms/page`); scans/images/manual use MinerU `flash` | Background born-digital PDFs use PDFKit native fast-path; manual text-layer PDFs run `document_markdown` + `BboxAligner`, while standalone images and scanned PDFs (no text layer) run `document_structured` |
| `basic` | Local ONNX small models (`PP-DocLayoutV4`, `PP-OCRv6`, `PP-FormulaNet_plus-M_lite`, `LynxTSR`) | `document_markdown` + `BboxAligner` on text-layer PDFs; `document_structured` on scans/images |
| `standard` (default) | Small models plus 1.2B Metal VLM (`MinerU2.5-Pro-2605-1.2B-GGUF`) | `document_structured` JSON layout with `[0, 1000)` per-block bboxes, LaTeX equations, HTML tables |
| `advanced` | Full VLM path | Full `document_structured` VLM path |

Import indexes every page at `flash` first and refines to the target tier across 2 concurrent worker slots (gated to 1 permit for `mineru_local` and 2 permits for `ovis_ocr3`). Requesting a higher tier during page reparse reconfigures and restarts local `mineru-api` when the required models are installed.

## Keyboard shortcuts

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

## Install on macOS

Download `Folio_<tag>_aarch64.dmg` (or `Folio_<tag>_aarch64.app.tar.gz`) and `SHA256SUMS.txt` from GitHub Releases, then verify the archive digest:

```bash
shasum -a 256 -c SHA256SUMS.txt
```

Release builds are ad-hoc signed with `--pagesize=4096` (preventing macOS 26.5+ AMFI kills from `tauri#15801`) and are not notarized yet. After copying `Folio.app` to `/Applications`, clear the Gatekeeper quarantine attribute before launching:

```bash
xattr -dr com.apple.quarantine /Applications/Folio.app
# If macOS still reports damaged or unidentified developer:
xattr -cr /Applications/Folio.app
```

## Architecture

- `crates/folio-core/`: Pure Rust domain core containing SQLite WAL + FTS5 + trigram storage, parse scheduler, modular multi-OCR engine (`providers/ocr/` for OvisOCR 3.0 / `VlmOcrProfile`, MinerU v1, and 6 cloud APIs), shared local server lifecycle (`providers/local_server.rs`), LLM and Reranker gateways, hybrid RAG, EPUB and `.mdx` readers, memory guard, encrypted secret vault, backup, and read-only loopback MCP server.
- `src-tauri/`: Thin Tauri 2 shell (`rlib`) exposing 66 IPC commands, 4 events, an async `folio://` tile protocol, per-engine concurrent parse workers, a native CoreGraphics/PDFKit/ImageIO Swift bridge (with hardware JPEG rasterization), and process-group lifecycle cleanup on `SIGTERM`/`SIGINT`.
- `src/`: React 19, Vite 8 (`safari17` target with `.woff2`-only KaTeX fonts), and Tailwind CSS v4.

## Build from source

Prerequisites on Apple Silicon macOS: macOS 14.0+, Xcode Command Line Tools (`xcode-select --install`), Rust 1.94+ (`aarch64-apple-darwin`), and Node.js 22.

```bash
npm ci
./scripts/verify_local_mac.sh
./scripts/verify_local_mac.sh --build-app
```

CI and Release workflows run exclusively on `macos-15`. Pushing a `v*` tag builds and publishes the macOS `arm64` `.dmg`, `.app.tar.gz`, and `SHA256SUMS.txt`.

## Documentation

| Document | Contents |
| :--- | :--- |
| [`PROJECT.md`](PROJECT.md) | Workspace layout, runtime contracts, build profile, and dependency pins |
| [`config/folio.yaml`](config/folio.yaml) | Default MinerU 4.5.6 engine configuration template |
| [`docs/HARDWARE_MODEL_GUIDE.md`](docs/HARDWARE_MODEL_GUIDE.md) | Apple Silicon chip recommendations, OvisOCR 3.0 vs MinerU budgets, and 16 GB memory safe-line rules |
| [`docs/OCR_BENCHMARK.md`](docs/OCR_BENCHMARK.md) | OvisOCR 3.0 & MinerU 4.5.6 accuracy, latency, speed comparison, and LOC measurements on Apple Silicon |
| [`docs/PACKAGING_MACOS.md`](docs/PACKAGING_MACOS.md) | Ad-hoc signing, Gatekeeper quarantine, notarization, and Keychain notes |
| [`docs/RELEASE.md`](docs/RELEASE.md) | Version alignment checklist and pure-macOS pre-release runbook |
| [`docs/E2E_VERIFICATION_REPORT.md`](docs/E2E_VERIFICATION_REPORT.md) | Dual-tier (`v0.1.1-alpha.1`) & historical (`v0.1.0-alpha.7`) real-host end-to-end verification records |
| [`tests/ocr_cases/README.md`](tests/ocr_cases/README.md) | CC0-1.0 OCR fixtures and local reproduction commands |
