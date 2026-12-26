# Project: folio-mac

Target platform is Apple Silicon macOS (`arm64`) with a 16 GB M1 Pro MacBook Pro baseline (200 GB/s unified memory, 14-core or 16-core GPU). Scope covers Phase 0 through Phase 5. The repository excludes review, FSRS scheduling, flashcards, AI quiz generation, daily summaries, and mobile remote control. Default UI language is Simplified Chinese. Private repository: `iF2007/folio-mac`.

## Architecture

- `crates/folio-core/` contains pure Rust domain logic (`core/`, `providers/`, `engine/`) with zero dependency on `tauri` or `webkit2gtk`. Tests run headlessly on Linux and macOS via `cargo test -p folio-core`.
- `src-tauri/` is a thin Tauri 2.13.1 shell (`main.rs`, `lib.rs`, `protocol.rs`, `pdf_bridge.rs`, `commands/`). `src-tauri/swift-bridge/FolioPdfBridge.swift` compiles only on `target_os = "macos"`.
- `src/` runs React 19.3.1, React Compiler 1.0, Vite 8.4.6, Tailwind CSS v4.3.5, `@base-ui/react`, `lucide-react`, `react-resizable-panels`, `cmdk`, `sonner`, `katex`, `@tanstack/react-virtual`, `dompurify`, `pdfjs-dist`, and `foliate-js`.

## Reuse rules

1. Outbound HTTP passes through `crates/folio-core/src/core/http.rs`, which enforces the strict offline lock at send time and on every redirect hop.
2. AI inference passes through `crates/folio-core/src/providers/llm.rs` (chat, vision Q&A, translation, embeddings, rerank, and `VisionLlmOcrDriver`).
3. Heavy parse jobs pass through `crates/folio-core/src/engine/scheduler.rs` with viewport preemption and a concurrency cap of 1.
4. Untrusted HTML and math pass through `src/lib/markdown.ts`, and provider settings share `src/features/settings/ProviderEditor.tsx`.

## Milestones

| Milestone | Scope | Status |
| :--- | :--- | :--- |
| M0 (Phase 0) | Workspace, HTTP offline lock, single-DEK vault, SQLite WAL core, presets, `folio://` protocol, dual CI | Done (`280ec1c`) |
| M1 (Phase 1) | ServiceHub, ProviderEditor, MemoryGuard, PriorityScheduler, MinerU 4.5.3 manager, Model Hub, OCR adapters | Done (`7a09fbd`) |
| M2 (Phase 2) | Swift CoreGraphics/PDFKit bridge, `pdfjs-dist` fallback, virtual reflow, KaTeX Worker LRU, split/PiP, EPUB sandbox, Library | Done (`627fbed`) |
| M3 (Phase 3) | `LlmGateway`, `VisionLlmOcrDriver`, hybrid RAG (`jieba-rs`, FTS5, trigram, `f16` + binary scan, RRF), Companion UI | Done (`627fbed`) |
| M4 (Phase 4) | LaTeX-shielded cached translation, TOC and excerpts drawer, Markdown export, read-only `memmap2` `.mdx` dictionary | Done (`627fbed`) |
| M5 (Phase 5) | Benchmark stage analyzer, `Cmd+K` command palette, shortcuts, read-only loopback MCP handler, credential-free backup/restore, packaging doc, README | Done |

## Module contracts

- `core/http.rs`: `check_outbound_allowed` permits only `127.0.0.1`, `localhost`, `[::1]`, or `unix:` when `offline_lock == true`. Returns `严格离线锁已开启，已阻止请求 {host}。` on block.
- `core/types.rs`: `NormalizedRect` invariants require finite values in `[0.0, 1.0]`, top-left origin, `x1 > x0`, and `y1 > y0`.
- `providers/ocr.rs`: `DocumentParser` implemented by `MinerUV1Driver`, `StructuredDocApiDriver` (PaddleOCR-VL 1.8, TextIn, LlamaParse v2, Mistral OCR 4.1, Reducto, Azure v4), and `VisionLlmOcrDriver`.
- `providers/llm.rs`: `OpenAiCompatDriver` (GLM `clear_thinking` and GLM-5.3+ `disabled` guard, OpenRouter `provider.order` pin and HTTP 200 `content: null` error check, embeddings, multi-schema rerank) and `AnthropicDriver`. Streams buffer raw bytes before UTF-8 decoding.
- `engine/rag.rs`: Vector queries reject mismatched `(embedding_model_id, dim, space_version)` tuples with `RagError::SpaceMismatch`. `validate_citations` strips any `[n]` outside `allowed_ids`.
- `engine/translate.rs`: `shield_latex` replaces `$$...$$`, `\[...\]`, `\(...\)`, and non-currency `$...$` with `⟪M{i}⟫`. `restore_latex` falls back to source text on mismatch.
- `engine/dict.rs`: Read-only `memmap2` `.mdx` v1.2/v2.0 parser with zlib, `0x02` RIPEMD-128 index decrypt, Adler-32 check, 16 MiB block cap, and `MAX_LINK_DEPTH = 8` cycle guard.
- `engine/bench.rs`: Parses `MINERU_PROFILE_STAGES=1` text and JSON lines and compares backends against the 8704 MB application limit.
- `engine/backup.rs`: Exports SQLite snapshots via `VACUUM INTO`, deletes all rows from `secrets`, skips `master.dek` and `.part` files, and rejects zip-slip, symlinks, and oversized archives on restore.
- `engine/mcp.rs`: Disabled by default. Allows loopback binds only and serves read-only JSON-RPC 2.0 tools (`list_books`, `search_blocks`, `list_excerpts`).

## Key dependency pins

- Rust: `tauri 2.13.1`, `reqwest 0.13.5` (`rustls`), `keyring-core 1.1.1`, `apple-native-keyring-store 1.0.3` (`keychain`), `rusqlite 0.44.0` (`bundled`), `zip 9.10.1`, `memmap2 0.9.12`, `jieba-rs 0.12.1`, `ripemd 0.2.0`, `zstd 0.14.6`, `sonic-rs 0.5.12`.
- Frontend: `react 19.3.1`, `vite 8.4.6`, `@base-ui/react 1.10.0`, `react-resizable-panels 4.28.1`, `dompurify 3.5.2`, `katex ~0.16.47`, `pdfjs-dist 6.5.438`, `foliate-js 1.0.1`, `cmdk 1.1.1`.
- CI: `ubuntu-24.04` and `macos-15` (`arm64`) with `codesign --pagesize=4096`.
