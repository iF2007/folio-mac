# folio-mac

`folio-mac` is a desktop reading, OCR reflow, and document Q&A workbench built for Apple Silicon macOS (`arm64`). It targets a 16 GB M1 Pro MacBook Pro (200 GB/s unified memory, 14-core or 16-core GPU) and runs on macOS 14.0 or newer.

The project removes flashcard review, FSRS scheduling, AI quiz generation, daily summaries, and mobile remote control. It focuses on document import, high-accuracy layout parsing, bidirectional original/reflow reading, grounded Q&A with citation checking, bilingual translation, excerpts, and offline `.mdx` dictionary lookup.

## Capabilities

All 8 capabilities live under one settings view (`设置 -> 服务与模型`). Each capability routes independently to a local runtime or a cloud API.

| Capability | Local runtime | Cloud providers | Default on 16 GB M1 Pro |
| :--- | :--- | :--- | :--- |
| OCR and layout parsing (`ocr`) | MinerU 4.5.3 (PyTorch MPS + `llama.cpp` Metal `Q8_0` or `mlx-vlm` 8-bit) | MinerU `/api/v4`, PaddleOCR-VL 1.8, TextIn xParse, LlamaParse v2, Mistral OCR 4.1, Reducto, Azure v4, or vision LLMs | Local MinerU 4.5.3 (`standard`, `auto`) |
| Primary Q&A (`chat`) | `oMLX`, `llama.cpp`, `mlx-lm`, Ollama | DeepSeek, Qwen, Zhipu GLM, Kimi, Doubao, MiniMax, SiliconFlow, OpenAI, Anthropic, Gemini, xAI Grok, OpenRouter, Fireworks, Together, Mistral | Unset until the user adds a key or connects local `oMLX` |
| Region visual Q&A (`vision_qa`) | `oMLX`, `mlx-vlm`, `llama.cpp` (`mmproj`) | Any configured vision model | Follows `chat` |
| Interleaved bilingual translation (`translation`) | `Hy-MT2-1.8B-GGUF`, `Hy-MT3-7B`, `PLaMo 3 Translate`, or chat model | DeepSeek Flash, Qwen Flash, GLM Flash, OpenAI, Claude, Gemini | Follows `chat`, prefetches 1 page ahead |
| Embeddings (`embedding`) | `EmbeddingGemma 2` (768d, 191 MB download), `Qwen3-Embedding-0.6B` | OpenAI, DashScope, SiliconFlow, Jina, Voyage | `EmbeddingGemma 2` on demand; falls back to FTS5 only |
| Reranker (`reranker`) | `Qwen3-Reranker-0.6B` | SiliconFlow, DashScope, Jina, Cohere, Voyage | Disabled (uses RRF fusion) |
| Dictionary (`dictionary`) | Read-only `memmap2` `.mdx` (v1.2 and v2.0) | Manual companion explanation on miss | Local `.mdx` only; never sends automatic cloud requests |
| Document postprocessing (`postprocess`) | Reuses local LLM | Reuses cloud LLM | Disabled |

## Quick start for users

### Scene presets

Open `设置 -> 服务与模型` and pick one preset:

- **全本地离线 (`local_offline`)**. Runs all 8 capabilities locally and turns on the strict offline lock.
- **混合极速 (`hybrid_fast`)**. Runs MinerU, embeddings, and `.mdx` dictionaries locally. Routes Q&A and translation to cloud providers when configured.
- **全云端轻装 (`cloud_lite`)**. Keeps zero large local models in memory and retains only the local `.mdx` dictionary.
- **自定义组合 (`custom`)**. Overrides any single capability independently.

### Model download sources

Local models live in `~/Library/Application Support/Folio/models`. The default source is `huggingface`. Switch to `hf-mirror`, `ModelScope`, or `local` inside `设置 -> 服务与模型`. Selecting `hf-mirror` injects `HF_ENDPOINT=https://hf-mirror.com` and `HF_HUB_DISABLE_XET=1`. Every download streams to a temporary `.part` file, verifies SHA-256 and byte length, and renames atomically.

### Keyboard shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Cmd+K` | Open command palette |
| `Cmd+O` | Import a PDF or EPUB file |
| `Cmd+F` | Search parsed blocks in the current document |
| `Cmd+\` | Toggle split view and picture-in-picture mode |
| `Cmd+L` | Toggle the companion Q&A panel |
| `Option` + drag | Draw a crop box on the original PDF page for visual Q&A |

### Reader views and workflows

- **Original and reflow split**. Click any block in the reflow pane or any overlay rectangle on the original page to apply the amber highlight on both sides.
- **Formula fallback**. KaTeX renders equations in a Web Worker with a 512-entry LRU cache. If a formula fails to parse, the block displays the original image crop and an `用 Advanced 重排` button.
- **Per-page re-parse and compare**. Pick `flash`, `basic`, `standard`, or `advanced` in the reader toolbar and click `重解析`. Stored snapshots appear as a strip beneath the toolbar.
- **Bilingual mode**. Toggle `双语` to translate visible blocks with `⟪M0⟫` LaTeX placeholder protection. Results cache in SQLite keyed by source text, model, language pair, and glossary hash.
- **Companion citations**. Replies run through a Rust validator that removes any `[n]` marker outside the retrieved candidate set. Valid chips jump directly to the source page and bounding box.
- **Excerpts and TOC**. Toggle `目录` in the reader toolbar to browse the PDF outline and book excerpts. Open `摘录` in the left rail to filter across books and export Markdown.

## 16 GB M1 Pro defaults

| Parameter | Default value | Reason |
| :--- | :--- | :--- |
| Parse tier | `standard` (`flash` is used only for initial preview indexing) | Preserves table and multi-line formula accuracy |
| Small model backend | `MinerU-4.5_models_torch` on MPS (~1.3 GB runtime RAM) | Full precision with `det_mps.py` shaders |
| VLM backend | `llama.cpp` Metal `Q8_0` with `--parallel 2` | Avoids `bf16` (no native M1 Pro unit) and aggressive 4-bit loss |
| Sliding window | `PROCESSING_WINDOW_SIZE=16`, `MAX_CONCURRENT_WINDOWS=1` | Caps peak memory on long scanned PDFs |
| Render threads and DPI | `PDF_RENDER_THREADS=min(P_cores, 6)`, `DPI=168`, `auto_upscale=true` | Leaves CPU headroom for scrolling and keeps subscripts readable |
| PyTorch MPS guards | `PYTORCH_MPS_HIGH_WATERMARK_RATIO=0.7`, `PYTORCH_ENABLE_MPS_FALLBACK=1` | Prevents unbounded MPS cache growth and CPU-op crashes |
| App memory ceiling | `8704 MB` (8.5 GiB) | Prevents unified-memory swap alongside macOS |
| Idle eviction | VLM after 90 s, translator after 180 s | Avoids holding MinerU VLM, an 8B chat model, and a 7B translator at once |

## Architecture and design rationale

### Cargo workspace split

`folio-core` holds all domain logic with zero dependency on `tauri` or `webkit2gtk`. Tests run headlessly on Linux and macOS in under 2 seconds via `cargo test -p folio-core`. `src-tauri` is a thin desktop shell that exposes typed commands, registers the `folio://` protocol handler, and links the macOS Swift PDF bridge only on `target_os = "macos"`.

### Native PDF bridge instead of bundled PDFium

Static PDFium adds roughly 40 MB to the application binary. On macOS, `src-tauri/swift-bridge/FolioPdfBridge.swift` calls `CoreGraphics` and `PDFKit` directly in 216 lines. It renders normalized PNG tiles over `folio://tile/<doc_id>/<page_idx>`, applies a luminance- and chroma-aware dark filter that leaves color photos untouched, and extracts rotated line rectangles and outlines. Non-macOS environments fall back to `pdfjs-dist` with render-task cancellation and canvas region cropping.

### Custom vector scan instead of `sqlite-vec`

`sqlite-vec` remains pre-1.0. Folio stores embeddings in standard SQLite as little-endian IEEE 754 `f16` blobs plus sign-bit binary blobs, keyed strictly by `(embedding_model_id, dim, space_version)`. Retrieval runs a binary XOR+POPCNT coarse filter followed by exact `f16` cosine scoring. Queries reject cross-space mixing with `RagError::SpaceMismatch`.

### Four reuse rules

1. **One outbound HTTP client (`crates/folio-core/src/core/http.rs`)**. Enforces the strict offline lock at send time and on every HTTP redirect hop. Loopback and locked requests use `.no_proxy()`.
2. **One AI gateway (`crates/folio-core/src/providers/llm.rs`)**. Serves chat, vision Q&A, translation, embeddings, reranking, and `VisionLlmOcrDriver`. Buffers raw SSE bytes before UTF-8 decoding so split CJK characters never corrupt.
3. **One viewport-preempting scheduler (`crates/folio-core/src/engine/scheduler.rs`)**. Promotes visible pages and keeps concurrency capped at 1 heavy parse slot until cancellation completes.
4. **One rich-text pipeline (`src/lib/markdown.ts`) and one provider form (`src/features/settings/ProviderEditor.tsx`)**. Routes all untrusted HTML, tables, dictionary entries, and math output through `DOMPurify` and the LRU KaTeX renderer.

## Security and data handling

- **Strict offline lock**. Blocks every non-loopback HTTP request when enabled and displays `严格离线锁已开启，已阻止请求 <host>。`.
- **Single-DEK secret vault**. Release macOS builds store one master data encryption key in macOS Keychain (`keyring-core` + `apple-native-keyring-store` `keychain` feature). API keys sit encrypted with AES-256-GCM and per-key AAD in SQLite. Debug and non-macOS builds fall back to a `0600` file key.
- **EPUB isolation**. `EpubSandbox.tsx` renders EPUB HTML inside `<iframe sandbox="allow-scripts">` without `allow-same-origin` and with a strict CSP. Communication uses `postMessage` checked against `evt.origin === 'null'`.
- **Local file protocol guards**. `folio://` rejects directory traversal, symlink escapes, non-Range requests above 64 MiB, and malformed Range headers. Tile caches enforce a 64 MiB byte budget and 2048 px edge cap.
- **Credential-free backups**. `export_library_backup` snapshots SQLite via `VACUUM INTO`, deletes all rows from `secrets`, skips `master.dek` and `.part` files, and writes a manifest. `restore_library_backup` rejects zip-slip paths, symlinks, and oversized archives.
- **Optional read-only MCP server**. Disabled by default. Binds only to `127.0.0.1:47120` (non-loopback addresses return an error). Exposes three read-only tools: `list_books`, `search_blocks`, and `list_excerpts`.

## Directory layout

```text
folio-mac/
├── Cargo.toml                              # Workspace root (crates/folio-core, src-tauri)
├── package.json                            # React 19, React Compiler, Vite 8, Tailwind v4, Vitest
├── vite.config.ts                          # Vite and React Compiler configuration
├── .github/workflows/ci.yml                # ubuntu-24.04 and macos-15 arm64 checks
├── docs/
│   └── PACKAGING_MACOS.md                  # Apple Silicon .dmg signing and notarization guide
├── crates/folio-core/
│   ├── tests/fixtures/                     # Golden JSON fixtures for MinerU and 6 cloud OCR APIs
│   └── src/
│       ├── lib.rs                          # Public re-exports plus sha256_hex and new_uuid
│       ├── core/
│       │   ├── db.rs                       # Bundled SQLite WAL actor, migrations, zstd, sonic-rs
│       │   ├── http.rs                     # Single HTTP gateway with send/redirect offline lock
│       │   ├── presets.rs                  # 16 GB M1 Pro defaults, 4 presets, CN/US provider registry
│       │   ├── protocol_util.rs            # Range header parser, safe path resolver, MIME map
│       │   ├── secrets.rs                  # Single-DEK AES-256-GCM vault and Keychain/file stores
│       │   └── types.rs                    # NormalizedRect, DocVortex block types, settings IR
│       ├── providers/
│       │   ├── llm.rs                      # OpenAiCompatDriver, AnthropicDriver, VisionLlmOcrDriver
│       │   ├── mineru.rs                   # Managed mineru-api args/env and blue-green slot swap
│       │   ├── model_hub.rs                # Mirror URL builder, SHA-256 atomic .part downloader
│       │   └── ocr.rs                      # DocumentParser, MinerUV1Driver, 6 cloud OCR adapters, BboxAligner
│       └── engine/
│           ├── backup.rs                   # Credential-stripping zip backup and safe restore
│           ├── bench.rs                    # MINERU_PROFILE_STAGES=1 parser and backend comparison
│           ├── dict.rs                     # Read-only memmap2 .mdx v1.2/v2.0 parser
│           ├── mcp.rs                      # Optional loopback read-only JSON-RPC 2.0 MCP handler
│           ├── memory_guard.rs             # Memory budget report, mutual exclusion, idle eviction
│           ├── pdf_native.rs               # TileRequest validation, LRU cache, dark filter, PNG encoder
│           ├── rag.rs                      # Lazy jieba-rs FTS5, trigram, f16+binary scan, RRF, citations
│           ├── scheduler.rs                # Viewport-preempting queue and snapshot persistence
│           └── translate.rs                # LaTeX shield (⟪M0⟫), currency guard, SQLite hash cache
├── src-tauri/
│   ├── build.rs                            # Compiles FolioPdfBridge.swift and links frameworks on macOS
│   ├── tauri.conf.json                     # Strict CSP, Overlay titlebar, bundle settings
│   ├── capabilities/default.json           # Minimal main-window ACL
│   ├── swift-bridge/
│   │   └── FolioPdfBridge.swift            # 216-line CoreGraphics/PDFKit tile and rect bridge
│   └── src/
│       ├── main.rs / lib.rs                # Tauri entry, AppState setup, command registration
│       ├── pdf_bridge.rs                   # macOS FFI wrapper and Linux fallback factory
│       ├── protocol.rs                     # folio:// Range and folio://tile/ handler
│       └── commands/
│           ├── mod.rs                      # Settings, secrets, memory, model hub, scheduler commands
│           └── workspace.rs                # Library, reparse, companion, translate, excerpts, dict, Phase 5
└── src/
    ├── main.tsx / App.tsx / index.css      # Shell, shortcuts, KaTeX CSS, Obsidian/Warm Paper themes
    ├── components/ui/                      # Base UI primitives (badge, button, switch, tooltip)
    ├── workers/katex.worker.ts             # Off-main-thread KaTeX renderer (512-entry LRU)
    ├── lib/
    │   ├── copy.ts                         # Centralized Simplified Chinese UI strings
    │   ├── ipc.ts                          # Typed Tauri invoke wrapper and DTOs
    │   ├── markdown.ts                     # DOMPurify, KaTeX LRU, citation filter, height estimator
    │   └── theme.ts                        # Dark, light, and system theme state
    └── features/
        ├── library/LibraryView.tsx         # Document grid, search, badges, progress, import/delete
        ├── reader/                         # ReaderView, OriginalPdfPane, ReflowPane, EpubSandbox, DictPopover
        ├── companion/CompanionPanel.tsx    # Grounded Q&A panel, rAF scroll, [n] citation pills
        ├── excerpts/ExcerptsView.tsx       # Cross-book excerpts filter, jump-to-source, Markdown export
        └── settings/                       # ServiceHub, ProviderEditor, SystemToolsSection, CommandPalette
```

## Development and testing

### Prerequisites

- Node.js 22 and npm
- Rust 1.100.0 (with `aarch64-apple-darwin` target on macOS)
- On Linux: `libwebkit2gtk-4.1-dev`, `libxdo-dev`, `libssl-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `cmake`
- On macOS: Xcode Command Line Tools (`swiftc` and macOS 14+ SDK)

### Commands

```bash
# Install frontend dependencies
npm ci

# Run frontend typecheck, Vitest unit tests, and Vite production build
npm run typecheck
npm run test
npm run build

# Run pure Rust core unit and contract tests (works headless on Linux and macOS)
cargo test -p folio-core

# Typecheck the Tauri shell (requires webkit2gtk headers on Linux)
cargo check -p folio-mac

# Run the desktop app in development mode on macOS
npx tauri dev
```

### Continuous integration

`.github/workflows/ci.yml` runs two jobs on every push and pull request to `main`:

- `ubuntu-24.04`: runs `typecheck`, `vitest`, `vite build`, `cargo test -p folio-core`, and `cargo check -p folio-mac`.
- `macos-15` (`arm64`): runs the same checks, builds an unsigned `aarch64-apple-darwin` `.app` bundle, ad-hoc signs with `--pagesize=4096` (workaround for `tauri#15801` AMFI kills), and verifies the signature with `codesign --verify --deep --strict`.

For release `.dmg` signing and notarization steps, see [docs/PACKAGING_MACOS.md](docs/PACKAGING_MACOS.md).

## Hardware verification notes

Automated CI runs on hosted `ubuntu-24.04` and `macos-15` runners without local MinerU weights, commercial `.mdx` dictionaries, or cloud API keys. Verify these items on a physical 16 GB M1 Pro MacBook Pro before cutting a public release:

1. MinerU 4.5.3 MPS small models plus `llama.cpp` Metal `Q8_0` (`--parallel 2`) peak unified memory and `MINERU_PROFILE_STAGES=1` throughput.
2. macOS Keychain prompt frequency across upgrades under your Developer ID signature.
3. Swift `PDFKit` tile rendering and line rectangle alignment on rotated and scanned PDFs.
4. End-to-end parsing, translation, and Q&A calls against live cloud provider API keys.
