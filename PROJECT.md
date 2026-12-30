# folio-mac project notes

The workspace version is `0.2.0`. Folio targets Apple Silicon macOS (`aarch64-apple-darwin`, macOS 14.0 or later) with 16 GB unified memory recommended. The UI defaults to Simplified Chinese (`zh-CN`) and switches to English (`en`) from the top-right header menu.

## Workspace layout

| Layer | Path | Scope |
| :--- | :--- | :--- |
| Domain core | `crates/folio-core/` | Pure Rust core without Tauri: SQLite v4 WAL with `rowid` FTS5 and trigram indexes, `CFStringTokenizer`, scheduler, 28 built-in and `custom_cloud_*` providers, 4-layer OCR drivers, `local_server.rs`, `model_hub.rs`, LLM and reranker clients, RAG, fast EPUB TOC, `.mdx`, `ByteLruCache`, native macOS memory guard, `SecretVault`, backup, updater, and read-only MCP |
| Desktop shell | `src-tauri/` | Tauri 2.13.1 (`crate-type = ["rlib"]`), 64 IPC commands, 5 events (`parse-job-updated`, `companion-stream`, `app-update-progress`, `model-download-progress`, `mineru-install-progress`), async `folio://`, per-engine semaphores (`mineru_local = 1`, `ovis_ocr3 = recommended_vlm_parallel`), `ocr_accel.rs`, `FolioPdfBridge.swift` |
| Frontend | `src/` | React 19.3.1, Vite 8.4.6 (`target: 'safari17'`, `.woff2`-only KaTeX), Tailwind CSS v4, `src/lib/i18n/`, `HeaderOptionMenu.tsx`, `useHoverTooltip`, collapsible `108px`/`48px` sidebar (`localStorage`), resizable `316px` (`240px` to `480px`) provider sidebar, `streamStore.ts`, memoized `MarkdownContent.tsx`, LRU `sanitizeHtml` |

## Runtime contracts

- **HTTP, proxy, and offline lock** (`core/http.rs`, `commands/workspace.rs`). One `HttpClient` (`tcp_nodelay`, 90 s idle pool, `RwLock<ProxyRuntime>`) supports `direct`, `system` (environment variables, macOS HTTP/HTTPS, and 30 s cached `scutil --proxy` SOCKS5), and `custom` (password stored under `"proxy_password"` in `SecretVault`). Loopback bypasses proxies, and `LOCAL_PROBE_TIMEOUT` is `300 ms`. The offline lock blocks non-loopback requests on send and every redirect hop, strips cross-origin auth headers, binds `llama-server` to `127.0.0.1`, and sets `MINERU_MODEL_SOURCE=local` and `HF_HUB_OFFLINE=1` for `mineru-api`.
- **4-layer OCR** (`commands/ocr_accel.rs`, `workspace.rs`, `providers/ocr/`, `local_server.rs`).
  - `FlashPreIndex` (`pdfkit-native-1.0`) extracts PDFKit lines on digital PDFs in the background.
  - Layers 1 and 1A+ (`folio-native-digital-1.0`, `folio-hybrid-digital-1.0`) track math fonts with `CGPDFScanner` and rebuild vector-grid HTML `<table><tbody>` tables in under `2 ms`. Remaining formulas and figures crop to Metal VLM in parallel.
  - Layer 2 (`apple-vision-ane-1.0`) warms up asynchronously at boot (`folio_vision_warmup`). Zero-copy `CGImage` runs `RecognizeDocumentsRequest` on macOS 26 or later, or `VNRecognizeTextRequest` on macOS 14 to 15, gated by `has_uncovered_ink_region` and confidence checks.
  - Layer 3 (`ovisocr-3.0`, MinerU 4.5.6, and 6 cloud APIs) renders cropped JPEGs through `folio_pdf_render_page_cropped_jpeg`. `OVIS_OCR3_PROFILE` (`Q4_K_M` and `mmproj-bf16`, `702.5 MiB`, `1,260 MB`) runs `llama-server` on Metal with `4`, `6`, or `8` slots, `ctx` `10,240`, `12,288`, or `16,384`, `-ctk/-ctv q8_0`, `-ub 512`, `--cache-reuse 256`, `--cache-ram 512/1024`, text before `image_url`, `cache_prompt: true`, SSE repeat-abort, XY-cut bounding boxes in under `3 ms`, and `90 s` idle unload. MinerU 4.5.6 runs ONNX CPU with `processing_window_size = 8` by default and `15 ms` poll backoff.
- **Model hub** (`providers/model_hub.rs`). 10 catalog entries (`4` `ManagedLocal`, `1` `ExternalRuntime` `Hy-MT3-1.8B-GGUF`, `5` `Unsupported`). Downloads use a 256 KiB `BufWriter`, 60 s timeouts, 2 retries on the selected URL only, `.mineru_complete` and `.deleted` markers, symlink and bundle rejection, and `reveal_model_in_finder`. The UI hides unsupported local models absent from disk and shows short purpose notes for supported entries.
- **LLM, gateways, and translation** (`providers/llm.rs`, `core/presets.rs`, `engine/translate.rs`). 28 built-in providers and `custom_cloud_*` gateways serve 7 implemented routes (`ocr`, `chat`, `vision_qa`, `translation`, `embedding`, `reranker`, `dictionary`) across 4 presets. `postprocess` stays in Rust serde enums for backward compatibility but is hidden from routing UIs because it has no runtime handler. Supports `/chat/completions`, `/responses`, `custom_headers`, `extra_body`, `GET /models`, Reranker (`18` to `6` with RRF fallback), and keyless `google_translate` (`NeverEscalateToCloud`, `[[FM{i}]]` LaTeX shields, chunks up to `1400` bytes).
- **Storage, search, tiles, and EPUB** (`core/db.rs`, `engine/rag.rs`, `engine/pdf_native.rs`, `engine/epub.rs`, `core/setup.rs`, `core/engine_config.rs`, `engine/backup.rs`).
  - SQLite schema v4 uses system `/usr/lib/libsqlite3.dylib` on macOS (`bundled` elsewhere), WAL, a read-only WAL connection (`call_read`), `rowid`-aligned `blocks_fts` and `blocks_trigram`, slim IPC (`list_book_blocks_slim`), and macOS `CFStringTokenizer`. `panic = "unwind"` stays enabled for `DbHandle::call` actor isolation.
  - `export_library_backup` clears `secrets` and strips sensitive headers; `restore_backup` reloads `ProxyConfig`.
  - Single-pass `folio_pdf_render_tile_jpeg`, RAM-scaled `ByteLruCache` (`128` or `256 MiB`, shared with `.mdx`), `pageIdx` plus or minus `1` prefetch, `extract_epub_toc_fast` with cached manifest, 30 s runtime probe cache, cached `AppSettings`, zero-dependency `folio.yaml` parser, and lazy PDF open.
- **Frontend, window, memory, and updater** (`App.tsx`, `ServiceHub.tsx`, `QuickRoutingPopover.tsx`, `streamStore.ts`, `MarkdownContent.tsx`, `core/updater.rs`, `engine/memory_guard.rs`).
  - `src-tauri/tauri.conf.json` sets `trafficLightPosition` to `{ x: 14, y: 24 }` to center window buttons inside the `44px` header (`88px` left padding).
  - `HeaderOptionMenu.tsx` unifies `LanguageSwitcher` (inline SVG China and US flags) and `ThemeSwitcher`, matching `Select.tsx`. Both `Select` and `ModelCombobox` share `useHoverTooltip` (`100 ms` delay) for full labels on hover.
  - The Engines & Providers sidebar shows 6 ordered legend states (`running`, `enabled`, `ready`, `warning`, `missing`, `inactive`) and sorts entries inside each group by descending activity.
  - `CompanionStreamStore` isolates streaming deltas, `MemoMarkdownBlock` memoizes completed blocks, `sanitizeHtml` (128-LRU) and KaTeX (512-LRU) run synchronously, and EPUB renders inside `<iframe sandbox="allow-scripts">`.
  - `memory_guard.rs` samples macOS VM stats with `host_statistics64` and process-tree memory footprint with `libproc` (`proc_pid_rusage`, `ri_phys_footprint`) without spawning subprocesses. The safe ceiling is `8,704 MB` at 16 GB (`2,048 MB` floor; `60%` above 16 GB). `process_group(0)` cleanup finishes within 2 s on `SIGTERM` or `SIGINT`. The overview panel defaults to expanded with 2 s auto-refresh (`1s` to `30s`), pause/play, and manual refresh persisted in `localStorage`; MinerU health probes stay throttled to at least `5 s`.
  - The GitHub updater checks the latest non-draft release and verifies `SHA256SUMS.txt`, `CFBundleIdentifier`, version, and `codesign --verify --deep --strict`.

## Build profile, pins, and defaults

- **Build**. Requires `rust-version = "1.94"` (CI uses Rust `1.100.0`, Xcode 26.3, and macOS 26 SDK on `macos-15`, targeting macOS 14.0). `[profile.release]` prioritizes runtime speed first, then compile speed and bundle size: `opt-level = 3`, `lto = "thin"`, `codegen-units = 16`, `strip = "symbols"`, and `panic = "unwind"`.
- **Dependencies**. `tauri 2.13.1`, `reqwest 0.13.5` (`rustls`, `http2`, `system-proxy`, `socks`, `json`, `stream`, `gzip`), `rusqlite 0.44.0` (system SQLite on macOS), `zip 9.10.1`, `flate2 1.1.11` (used for PNG CRC-32 without direct `crc32fast`), `react 19.3.1`, `vite 8.4.6`, `katex 0.16.47`. Removed unused `@types/babel__core`.
- **Defaults**. Model dir `~/Library/Application Support/com.folio-mac.app/models`; `model_source = huggingface`; `pypi_mirror = aliyun`; `proxy.mode = system`; `processing_window_size = 8`; engine config in [`config/folio.yaml`](config/folio.yaml).

## Local OCR profiles

| Profile | MinerU 4.5.6 | OvisOCR 3.0 |
| :--- | :--- | :--- |
| Preview | Text and basic layout; digital PDFs pre-index with PDFKit. | Digital PDFs pre-index with PDFKit. |
| Basic | ONNX models extract text, layout, tables, and formulas. | Markdown output aligned to PDF text lines or image layout. |
| Standard | ONNX models plus optional 1.2B vision model for formulas and figures. | Uses native PDFKit, Apple Vision, and Metal VLM paths as eligible. |
| Advanced | Full-page parsing with the 1.2B vision model. | Structured JSON with normalized coordinates, LaTeX, and HTML tables. |

## Checks

```bash
./scripts/verify_local_mac.sh --build-app
```
