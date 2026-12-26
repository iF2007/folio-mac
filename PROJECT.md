# Project: folio-mac

> Target: Apple Silicon macOS (`arm64`), baseline **16GB M1 Pro MacBook Pro** (200 GB/s unified memory, 14/16-core GPU).  
> Scope: **Phase 0 through Phase 4** of the finalized v6 implementation plan. **Phase 5 is explicitly excluded.**  
> Forbidden scope: Zero review/FSRS/flashcard/AI-quiz/daily-summary/remote-control/mobile code or UI.  
> Language & Copy: Simplified Chinese default (`简体中文`), concise verb+object buttons (2–6 chars), factual descriptions with numbers, zero banned words / defensive / AI-fluff phrasing (plan §1.4).  
> Repository: Private GitHub repo `iF2007/folio-mac` at `/home/antigravity/folio-mac`.

## Architecture

- **Cargo Workspace** (enables fast, headless Linux unit/contract testing without GUI dev headers):
  - `crates/folio-core/` — Pure Rust domain library (`core/`, `providers/`, `engine/`). Zero `tauri`/`webkit2gtk` dependencies. Runs `cargo test -p folio-core` directly on Linux and macOS.
  - `src-tauri/` — Thin Tauri 2.13.1 shell (`main.rs`, `lib.rs`, `protocol.rs` for `folio://` zero-copy Range serving, `commands/` thin IPC forwarders, `swift-bridge/` <200 LOC `CoreGraphics`/`PDFKit` bridge compiled only under `#[cfg(target_os = "macos")]`).
- **Frontend (`src/`)**:
  - React 19.3.1 + React Compiler 1.0 (`@rolldown/plugin-babel` + `@babel/core@^7.29.21` + `reactCompilerPreset()`) + Vite 8.4.6 + Tailwind CSS v4.3.5 + `@base-ui/react@1.10.0` + `lucide-react` + `react-resizable-panels@4.28.1` (`Group`/`Panel`/`Separator`) + `cmdk` + `sonner` + `katex@~0.16.47` + `@tanstack/react-virtual` + `react-markdown`/`remark-gfm`/`remark-math`/`rehype-katex`/`shiki` + `dompurify@3.5.2` + `pdfjs-dist@6.5.438` + `foliate-js@1.0.1` (isolated in sandboxed iframe without `allow-same-origin` or Tauri IPC).
- **Four Reuse Laws**:
  1. Single outbound HTTP gateway: `core/http.rs` (transport-level strict offline lock rejecting all non-`127.0.0.1`/UDS requests).
  2. Single AI gateway: `providers/llm.rs` (chat, translation, vision OCR, embeddings, rerank, optional postprocess).
  3. Single viewport-preempting scheduler: `engine/scheduler.rs`.
  4. Single rich-text pipeline (`src/lib/markdown.ts`) & declarative provider form (`src/features/settings/ProviderEditor.tsx`).
- **Design System — Quiet Atelier (`静谧研读`)**:
  - Default **Obsidian Dark** (`#0F1012` / `#17181B` / `#1F2127` / hairline `#292C33`), **Warm Paper Light** (`#FAF8F4` / `#F2EFE9` / `#FFFFFF`), System follow.
  - **Amber** exclusive to 5-way synchronized highlights; **Crisp Blue** for focus/selection/streaming state.
  - `SF Pro` + `PingFang SC` (`tabular-nums`), reflow serif/sans toggle, macOS Overlay hidden titlebar + 48px rail (`书库 / 阅读 / 摘录 / 设置`).

## Code Layout

```text
folio-mac/
├── Cargo.toml                   # Workspace root (members: crates/folio-core, src-tauri)
├── package.json                 # React 19 + Vite 8 + Tailwind v4 + Vitest
├── vite.config.ts               # Tailwind v4 + react() + babel(reactCompilerPreset())
├── tsconfig.json
├── index.html
├── crates/
│   └── folio-core/
│       ├── Cargo.toml
│       ├── tests/fixtures/      # Golden JSON samples (MinerU 4.5.3, PaddleOCR-VL, TextIn, LlamaParse, Mistral, Reducto, Azure, .mdx)
│       └── src/
│           ├── lib.rs
│           ├── core/            # http.rs · secrets.rs · db.rs · presets.rs · types.rs · copy_guard.rs (optional)
│           ├── providers/       # llm.rs · ocr.rs · mineru.rs · model_hub.rs
│           └── engine/          # pdf_native.rs · rag.rs · translate.rs · dict.rs · scheduler.rs · memory_guard.rs
├── src/
│   ├── main.tsx / App.tsx / index.css
│   ├── components/ui/           # Base UI primitives (zero business logic)
│   ├── features/
│   │   ├── library/             # Import, search, parse queue, tier/source badges
│   │   ├── reader/              # Native tile / pdfjs layer, bbox overlay, virtual reflow, bilingual, PiP, compare, sandboxed EPUB
│   │   ├── companion/           # Ask-on-select bar, region capture, rAF streaming chat, [n] citation pills
│   │   └── settings/            # Single entry ServiceHub + ProviderEditor
│   ├── lib/                     # ipc.ts · markdown.ts · theme.ts · copy.ts
│   └── workers/katex.worker.ts  # Off-main-thread KaTeX LRU renderer
├── src-tauri/
│   ├── Cargo.toml
│   ├── build.rs                 # macOS-only swift-bridge + Accelerate link
│   ├── tauri.conf.json          # Strict CSP, overlay titlebar, folio:// scheme
│   ├── capabilities/default.json
│   ├── icons/                   # App icons (valid PNG/ICNS for Tauri build)
│   ├── src/
│   │   ├── main.rs / lib.rs
│   │   ├── protocol.rs          # folio:// zero-copy Range + tile protocol
│   │   └── commands/            # Thin Command forwarders to folio-core
│   └── swift-bridge/            # <200 LOC CoreGraphics/PDFKit tile & char-rect bridge (macOS only)
└── .github/workflows/ci.yml     # ubuntu-24.04 (folio-core tests + frontend + Tauri check) + macos-15 (arm64 build + codesign --pagesize=4096)
```

## Feature Inventory

| # | Feature | Description | Milestone | Source |
|---|---------|-------------|-----------|--------|
| 1 | Private repo & workspace scaffold | Create `iF2007/folio-mac`, Cargo workspace (`folio-core` + `src-tauri`), React 19/Vite 8/Tailwind v4 | M0 | ORIGINAL_REQUEST, v6 §5 |
| 2 | Outbound HTTP & Strict Offline Lock | `core/http.rs` single client rejecting all non-loopback/UDS requests when locked | M0 | v6 §1.1, §2#7 |
| 3 | Single-DEK Secret Vault | `core/secrets.rs` AES-256-GCM encrypted API keys + Keychain DEK (`keyring-core` + `apple-native-keyring-store` keychain feature) + `0600` dev file fallback | M0 | v6 §2#1, Survey 2 |
| 4 | SQLite WAL Storage Core | `core/db.rs` bundled `rusqlite` 0.44 + FTS5 + WAL + `mmap(256MB)` + `cache(64MB)` + single-writer actor + migrations + `sonic-rs` + `zstd` | M0 | v6 §3, Survey 2 |
| 5 | Defaults, Presets & Provider Registry | `core/presets.rs` 16GB M1 Pro defaults, 4 presets, 7 CN + 8 US providers, UI copy constants | M0 | v6 §1.2–1.4, Survey 3 |
| 6 | `folio://` Protocol & Quiet Atelier Shell | Zero-copy Range asset/tile protocol, strict CSP/ACL, Obsidian/Warm Paper themes, 48px rail | M0 | v6 §4, §5 |
| 7 | Dual CI Workflow | `ubuntu-24.04` + `macos-15 arm64` CI with official Tauri v2 apt deps and `--pagesize=4096` codesign | M0 | v6 §4, Survey 2 |
| 8 | Unified ServiceHub UI | Presets bar, strict offline lock switch, memory budget bar, 8-row routing table, declarative `ProviderEditor` | M1 | v6 §1.1–1.2 |
| 9 | `MemoryGuard` & `PriorityScheduler` | Unified memory budget tracker + idle VLM/translator eviction + macOS memory-pressure hook + viewport-preempting queue | M1 | v6 §2#4, §4 |
| 10 | MinerU 4.5.3 Manager & Model Hub | Managed `mineru-api` (`--preload-models`, `--api-key`, `--parallel 2`, 16GB M1 Pro `MINERU_*` env), `uv.lock` blue-green upgrade/rollback, HF/`hf-mirror`/`ModelScope`/`local` download (`HF_HUB_DISABLE_XET=1`, `.part` SHA-256 atomic rename) | M1 | v6 §1.3, Survey 1 & 3 |
| 11 | OCR Drivers & `BboxAligner` | `DocumentParser`, `NormalizedRect`, `MinerUV1Driver` (local 4.5.3 JSON Tasks + cloud `/api/v4`), `StructuredDocApiDriver` (PaddleOCR-VL 1.8, TextIn, LlamaParse v2, Mistral OCR 4.1, Reducto, Azure v4) + golden-sample tests + Flash pre-index / refine | M1 | v6 §1.2, §2#6, Survey 1 & 3 |
| 12 | Native PDF Bridge & Linux Fallback | `<200 LOC` Swift `CoreGraphics`/`PDFKit` tile + dark filter + char-rect bridge (macOS) + `pdfjs-dist` fallback | M2 | v6 §2#2, §2#9 |
| 13 | Virtualized Reflow Reader | `bbox` estimated heights, `content-visibility: auto`, KaTeX Worker LRU, `DOMPurify` tables, formula image fallback + `用 Advanced 重排` | M2 | v6 §1.3, §4 |
| 14 | 50/50 Highlight, PiP & Compare Mode | Amber 5-way sync highlight, single-pane + PiP verify window, multi-tier/multi-engine page compare & re-parse | M2 | v6 Phase 2 |
| 15 | Library & Sandboxed EPUB | Library import/search/queue/badges + `foliate-js` sandboxed iframe (no `allow-same-origin`, no Tauri IPC, CSP, `postMessage`) | M2 | v6 §2#10, Phase 2 |
| 16 | Unified `LlmGateway` & `VisionLlmOcrDriver` | `OpenAiCompatDriver` (GLM `clear_thinking`/5.3+ guard, OpenRouter pin/`content:null`, `oMLX`, embeddings, multi-schema rerank), `AnthropicDriver`, zero-duplication `VisionLlmOcrDriver` | M3 | v6 §1.2, §2#12, Survey 3 |
| 17 | Tri-Signal Hybrid RAG | `jieba-rs` `OnceLock` + FTS5 BM25 + `trigram` + binary XOR+POPCNT + `f16` NEON/`Accelerate` exact scan + `(embedding_model_id, dim, space_version)` check + RRF + optional reranker + `[n]` hard citation validator | M3 | v6 §1.3, §2#3, §2#5, §2#11 |
| 18 | Companion UI & Ask-on-Select | Selection floating bar (text + region screenshot), `rAF` streaming chat, `[n]` citation pills jumping to exact `bbox` | M3 | v6 Phase 3 |
| 19 | Interleaved Bilingual Translation | `⟪M0⟫` LaTeX shield + verification fallback, viewport batch prefetch, glossary cache key, SQLite hash cache, `Hy-MT2/3`/`PLaMo 3` presets, 3-way highlight | M4 | v6 §1.3, Phase 4 |
| 20 | TOC, Excerpts Drawer & Export | Left `目录 | 摘录` drawer, excerpt CRUD linked to `bbox`, Markdown + images export | M4 | v6 Phase 4 |
| 21 | Clean-Room `.mdx` Dictionary | `memmap2` `.mdx` v1.2/v2.0 parser (zlib, `0x02` ripemd128, Adler-32, bounded decomp, `@@@LINK=` cycle guard) + quick lookup popover (manual `用伴读解释` on miss) | M4 | v6 §1.2, §1.4, Survey 3 |

## Milestones

| # | Name | Scope | Dependencies | Status |
|---|------|-------|-------------|--------|
| M0 | Phase 0: Repo, Core Safety/DB, Shell & CI | Features #1–#7 | none | DONE (`280ec1c`, CI `51930283965` green) |
| M1 | Phase 1: ServiceHub, MinerU 4.5.3, OCR & Scheduler | Features #8–#11 | M0 | DONE (`7a09fbd`, CI `51935006874` green) |
| M2 | Phase 2: Native/Fallback PDF Reader, Reflow & EPUB | Features #12–#15 | M1 | DONE |
| M3 | Phase 3: LlmGateway, Hybrid RAG & Companion | Features #16–#18 | M1, M2 | DONE |
| M4 | Phase 4: Translation, Excerpts/TOC & `.mdx` Dict | Features #19–#21 | M2, M3 | DONE |
| M5 | Final Verification, Audit & CI Green | Full E2E/unit/copy/scope check + Forensic Audit + push & CI status | M0–M4 | IN_PROGRESS |

## Interface Contracts

### `core/http.rs`
- `HttpClient::new(offline_lock: Arc<AtomicBool>) -> Result<Self>`
- `check_outbound_allowed(url: &Url, offline_lock: bool) -> Result<(), HttpError>` — allows only `127.0.0.1`, `localhost`, `[::1]`, or `unix:` when `offline_lock == true`; returns `HttpError::BlockedByOfflineLock { host }` with UI message `严格离线锁已开启，已阻止请求 {host}。`.

### `core/types.rs` (`NormalizedRect` & Document IR)
- `NormalizedRect { x0: f32, y0: f32, x1: f32, y1: f32 }` — invariants: finite, clamped `[0.0, 1.0]`, `x1 > x0`, `y1 > y0`, top-left origin.
- `DocumentBlock { id, page_idx: u32, index: u32, block_type: BlockType, bbox: NormalizedRect, content_html: Option<String>, text: String, latex: Option<String>, image_path: Option<String>, level: Option<u8>, rotation_deg: f32, spans: Vec<InlineSpan> }`
- `ParsedDocument { schema_version, doc_id, tier: ParseTier, parse_mode: ParseMode, engine_id: String, pages: Vec<ParsedPage> }`

### `providers/ocr.rs`
- `#[async_trait] pub trait DocumentParser: Send + Sync { fn id(&self) -> &str; async fn parse(&self, req: OcrRequest, http: &HttpClient, cancel: CancellationToken) -> Result<ParsedDocument, OcrError>; }`
- Drivers: `MinerUV1Driver` (local 4.5.3 JSON Tasks + cloud `/api/v4`), `StructuredDocApiDriver` (PaddleOCR-VL 1.8, TextIn, LlamaParse v2, Mistral OCR 4.1, Reducto, Azure v4), `VisionLlmOcrDriver` (reuses `LlmGateway`).

### `providers/llm.rs`
- `#[async_trait] pub trait LlmGateway: Send + Sync` supporting `stream_chat`, `complete`, `list_models`, `embed`, `rerank`.
- Error handling: GLM-5.3+ rejects `thinking.type:"disabled"` (guard in driver); OpenRouter HTTP 200 `content: null` treated as error; Voyage rerank maps `top_k` / `data[]`; DashScope compat rerank uses `/compatible-api/v1/reranks`.

### `engine/rag.rs`
- Vector metadata table strictly keys on `(embedding_model_id, dim, space_version)`. Querying rejects cross-space mixing with `RagError::SpaceMismatch`.
- `validate_citations(text: &str, allowed_ids: &HashSet<u32>) -> CitationValidationResult` — strips/flags any `[n]` not in `allowed_ids`.

### `engine/translate.rs`
- `shield_latex(input: &str) -> (String, Vec<String>)` replaces `$$...$$`, `$...$`, `\[...\]`, `\(...\)` with `⟪M{i}⟫`.
- `restore_latex(translated: &str, slots: &[String]) -> Result<String, ShieldError>` verifies exact 1-to-1 placeholder preservation; falls back to original source text on mismatch.

### `engine/dict.rs`
- `MdxDictionary::open(path: &Path) -> Result<Self, DictError>` (read-only `memmap2`, v1.2/v2.0, zlib, `0x02` ripemd128 decrypt, Adler-32 check, bounded decompression, explicit error on `Encrypted & 0x01`, LZO, v3.0).
- `lookup(&self, word: &str) -> Result<Option<DictEntry>, DictError>` with `MAX_LINK_DEPTH = 8` cycle guard for `@@@LINK=`.

### Critical Dependency Pins (Survey 2 Verified)
- `tauri = "2.13.1"`, `tauri-build = "2.8.1"`, `tauri-plugin-dialog = "2.9.0"`, `tauri-plugin-opener = "2.7.3"`
- `reqwest = { version = "0.13.5", default-features = false, features = ["rustls", ...] }` (NOT `rustls-tls`)
- `keyring-core = "1.1.1"` + macOS `apple-native-keyring-store = { version = "1.0.3", features = ["keychain"] }` (NOT `protected`, NOT `keyring` v3 feature)
- `rusqlite = { version = "0.44.0", features = ["bundled", ...] }` (includes FTS5)
- `zip = { version = "9.10.1", default-features = false, features = ["deflate-flate2-zlib-rs", "zstd-rs"] }`
- Vite `8.4.6` + `@vitejs/plugin-react@6.4.0` + `@rolldown/plugin-babel@0.3.2` + `@babel/core@^7.29.21` + `babel-plugin-react-compiler@1.0.0`
- `@base-ui/react@1.10.0` (NOT deprecated `@base-ui-components/react`), `dompurify@3.5.2` (no `@types/dompurify`), `katex@~0.16.47`, `typescript@~6.0.3`, `@testing-library/dom@^10.4.2`, `react-resizable-panels@4.28.1` (`Group`/`Panel`/`Separator`)
- CI runners pinned to `ubuntu-24.04` and `macos-15` (`arm64`), with `codesign --pagesize=4096` step (`tauri#15801`).
