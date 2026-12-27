# 📐 Project: folio-mac

![Target](https://img.shields.io/badge/target-macOS%20arm64%20(16GB%20M1%20Pro)-informational)
![Fallback](https://img.shields.io/badge/fallback-Linux%20x86__64%20(pdfjs--dist)-lightgrey)
![Repo](https://img.shields.io/badge/repo-iF2007%2Ffolio--mac%20(private)-black)
![MSRV](https://img.shields.io/badge/MSRV-1.94%20%7C%20CI%201.100.0-DEA584)

Target platform is Apple Silicon macOS (`arm64`, 16 GB M1 Pro baseline: 200 GB/s unified memory, 14/16-core GPU). Scope covers Phase 0 through Phase 5 plus Wave 1 hardening. Excluded scope: review, FSRS scheduling, flashcards, AI quiz generation, daily summaries, and mobile remote control. Default UI language is Simplified Chinese (`简体中文`).

## 🧱 Architecture

- **`crates/folio-core/`**: pure Rust domain logic (`core/`, `providers/`, `engine/`) with zero `tauri` or `webkit2gtk` dependencies. Runs headless via `cargo test -p folio-core` (**127 tests**: 123 unit + 4 golden OCR integration).
- **`src-tauri/`**: thin Tauri `2.13.1` shell registering **56 IPC commands** (`src-tauri/src/lib.rs`), `folio://` protocol handler, and macOS-only `src-tauri/swift-bridge/FolioPdfBridge.swift` (**233 lines**).
- **`src/`**: React `19.3.1`, React Compiler `1.0.0`, Vite `8.4.6`, Tailwind CSS `v4.3.5`, `@base-ui/react`, `lucide-react`, `react-resizable-panels`, `cmdk`, `katex`, `@tanstack/react-virtual`, `dompurify`, `pdfjs-dist` (Linux fallback), `react-markdown`, `remark-gfm`, `remark-math`, `rehype-katex`, `sonner`, and `@tauri-apps/plugin-opener` (all actively wired; `foliate-js` removed; **`28/28` Vitest tests across 5 files**).

### Four Reuse Rules

1. Outbound HTTP goes through `crates/folio-core/src/core/http.rs` (offline lock checked on send and every redirect hop with `.no_proxy()`).
2. AI inference goes through `crates/folio-core/src/providers/llm.rs` (chat, vision Q&A, translation, embeddings, rerank, `VisionLlmOcrDriver`, `OverrideLlmGateway`).
3. Heavy parse jobs go through `crates/folio-core/src/engine/scheduler.rs` (viewport preemption, concurrency cap `1`, poison-safe locks).
4. Untrusted HTML and math go through `src/lib/markdown.ts` (preserves KaTeX SVG paths via `SAFE_URL_RE` while blocking `javascript:` / `data:text/html` / `vbscript:`); provider settings share `src/features/settings/ProviderEditor.tsx`.

## 🏁 Milestones

| Milestone | Scope | Status |
| :--- | :--- | :--- |
| M0 (Phase 0) | Workspace, HTTP offline lock, single-DEK vault, SQLite WAL, presets, `folio://`, dual CI | Done (`280ec1c`) |
| M1 (Phase 1) | ServiceHub, ProviderEditor, MemoryGuard, Scheduler, MinerU 4.5.3 manager, Model Hub, OCR adapters | Done (`7a09fbd`) |
| M2 (Phase 2) | Swift PDF bridge, `pdfjs-dist` fallback, virtual reflow, KaTeX Worker LRU, split/PiP, EPUB sandbox | Done (`627fbed`) |
| M3 (Phase 3) | `LlmGateway`, `VisionLlmOcrDriver`, hybrid RAG (`jieba-rs`, FTS5, trigram, `f16`+binary, RRF), Companion | Done (`627fbed`) |
| M4 (Phase 4) | LaTeX-shielded cached translation, TOC/excerpts drawer, Markdown export, `memmap2` `.mdx` dictionary | Done (`627fbed`) |
| M5 (Phase 5) | Benchmark analyzer, `Cmd+K` palette, shortcuts, MCP handler, backup/restore, packaging doc, README | Done (`f7aa7a0`) |
| Hardening & Release Prep | Wave 1 core/bridge fixes, 10-case MinerU 4.5.3 dataset + golden tests, release workflow, docs | In progress (uncommitted) |

## 📜 Module Contracts

| Module | Contract Summary |
| :--- | :--- |
| `core/http.rs` | `check_outbound_allowed` permits only `127.0.0.1`, `localhost`, `[::1]`, or `unix:` when `offline_lock == true`. Returns `严格离线锁已开启，已阻止请求 {host}。`. |
| `core/db.rs` | `ParsedBlockRow` persists `level` and `rotation_deg` with idempotent `ALTER TABLE` migration; `delete_book` cleans `translations` and `tasks`; `get_blocks_by_ids` chunks at 500 IDs. |
| `core/presets.rs` | Shared `hybrid_fast_routes()` and `cloud_profile(...)` helpers producing **8 local + 21 cloud = 29** provider presets, including `custom_local` (editable OpenAI-compatible URL + optional API Key). |
| `core/secrets.rs` | Single-DEK AES-256-GCM vault; `read_existing_dek` uses `symlink_metadata` to reject symlinks; `SecretVault.db` uses `RwLock<DbHandle>` with `replace_db` for restore swaps. |
| `core/types.rs` | `NormalizedRect` requires finite values in `[0.0, 1.0]`, top-left origin, `x1 > x0`, and `y1 > y0`. |
| `providers/ocr.rs` | `MinerUV1Driver::parse_with_assets` retains `images/*`, `markdown`, and raw `middle_json`. Enforces `same_origin` on auth redirects, streaming byte caps, math-safe `strip_html_tags`, Mistral equation `latex`, resilient Azure polygons, and 1-char-safe `BboxAligner`. |
| `providers/llm.rs` | `OpenAiCompatDriver` honors `base_url_override` in `rerank`, preserves typed `HttpError`, uses `SseLineReader` (trailing line + EOF `Done`), restricts GLM `disabled` guard to GLM-5.3+, and validates `embed()` finiteness/dim. `AnthropicDriver` forwards `req.thinking` and emits `StreamEvent::Error` on non-2xx. |
| `providers/mineru.rs` | Reads `folio.yaml`, spawns `mineru-api` with the configured tier ceiling (default `standard`), points `model.base_dir` at Folio's model directory, and writes the configured `small_backend` plus `vlm.engine`, re-resolves `mineru-api` on start, replaces a leftover `mineru-api` listener before launch, and captures a bounded 64×512 B stderr tail exposed via `last_stderr_tail()`. |
| `providers/model_hub.rs` | 9-entry registry; Torch and ONNX MinerU packs carry verified 15-file SHA-256 + byte-size pins (`411,642,191` B / `433,220,824` B). Catalog status also recognizes packs already installed under `~/.mineru/models`. `is_model_installed` rejects empty dirs, `.part`, dotfiles, symlinks, and stubs. |
| `engine/bench.rs` | Parses real MinerU 4.5.3 `MinerU stage: name=..., elapsed_s=..., pid=...` and `model_list infer finished ... cost=...s`, plus JSON and `[profile]`/`[stage]` formats; compares against `8704 MB` cap. |
| `engine/scheduler.rs` | `persist_parsed_document` writes `tokenize_for_fts(&blk.text)` to `blocks.tokenized_text` and `blocks_fts.content`; poison-recovering mutex guard. |
| `engine/rag.rs` | `f32_to_f16_bits` handles mantissa rounding carry; `validate_citations` preserves code/math/index brackets (`arr[0]`); propagates DB errors; rejects cross-space queries (`RagError::SpaceMismatch`). |
| `engine/translate.rs` | `shield_latex` skips currency ranges (`$5-$10`) and replaces math with `⟪M{i}⟫`; propagates `put_translation` errors. |
| `engine/dict.rs` | Read-only `memmap2` `.mdx` v1.2/v2.0 parser with offset-sorted unique ranges, multi-block reads (`16 MiB` cap), Unicode `.to_lowercase()`, XML entity attribute parsing, `0x02` RIPEMD-128 decrypt, Adler-32, `MAX_LINK_DEPTH = 8`. |
| `engine/backup.rs` | UUID temp DB with RAII guard, error-propagated `DELETE FROM secrets`, `entry.unix_mode()` symlink rejection, and staged-then-rename restore (`restore_library_backup_staged`). |
| `engine/mcp.rs` | Default OFF; strict `SocketAddr` loopback check; `start_mcp_http_server` serves `POST` JSON-RPC 2.0 (256 KiB cap, loopback `Origin`) with read-only `list_books`, `search_blocks`, `list_excerpts` and strips `file_path`. |
| `FolioPdfBridge.swift` | 233 lines; subtracts `box.origin` in `normalizeRect`, swaps 90°/270° rotated page dimensions in `page_info`/`render_tile`, guards `walkOutline` with `visited` set + max depth `32`. |
| `src-tauri/` | `protocol.rs` sets `Content-Security-Policy: sandbox` on SVG/HTML/JS; `workspace.rs` runs background flash job, multi-turn streaming `ask_companion`, `VisionLlmOcrDriver` fallback, `textin_app_id`, `mineru_cloud` override, staged `restore_backup`, and real loopback MCP lifecycle. |

## 📦 Dependency Pins & Toolchains

- **Rust workspace** (`Cargo.toml`: `version = "0.1.0-alpha.1"`, `rust-version = "1.94"`, CI: `1.100.0`): `tauri 2.13.1`, `tauri-plugin-dialog 2.9.0`, `tauri-plugin-opener 2.7.3` (wired in `ServiceHub` via `revealItemInDir`), `reqwest 0.13.5` (`rustls`), `rusqlite 0.44.0` (`bundled`), `zip 9.10.1`, `memmap2 0.9.12`, `jieba-rs 0.12.1`, `ripemd 0.2.0`, `zstd 0.14.6`, `sonic-rs 0.5.12`, `keyring-core 1.1.1` (macOS-only), `apple-native-keyring-store 1.0.3` (`keychain`). Removed unused `anyhow`, `cc`, `dispatch2`, `objc2`, `libc`, and `Accelerate`.
- **Frontend** (`package.json`: `version = "0.1.0-alpha.1"`): `react 19.3.1`, `vite 8.4.6`, `@base-ui/react 1.10.0`, `react-resizable-panels 4.28.1`, `dompurify 3.5.2`, `katex 0.16.47`, `pdfjs-dist 6.5.438`, `cmdk 1.1.1`, `react-markdown 10.1.0`, `remark-gfm 4.0.1`, `remark-math 6.0.0`, `rehype-katex 7.0.1`, `sonner 2.0.8`, `@tauri-apps/plugin-opener 2.7.3` (`foliate-js` removed).
- **CI / Release:** `.github/workflows/ci.yml` (`ubuntu-24.04`, `macos-15`, `concurrency` enabled, `clippy -D warnings`) and `.github/workflows/release.yml` (`.dmg`, `.app.tar.gz`, `.deb`, `.AppImage`, `SHA256SUMS.txt`).
