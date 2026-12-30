# folio-mac project notes

The workspace version is `0.1.1-alpha.7`. Folio targets Apple Silicon macOS (`aarch64-apple-darwin`, macOS 14.0+) with 16 GB unified memory recommended. The UI supports Simplified Chinese (`zh-CN`, default) and English (`en`) via the header language switcher.

## Workspace layout

| Layer | Path | Scope |
| :--- | :--- | :--- |
| Domain core | `crates/folio-core/` | Pure Rust core (no Tauri): SQLite v4 WAL + rowid FTS5/trigram, `CFStringTokenizer`, scheduler, 28 built-in + `custom_cloud_*` providers, 4-layer OCR drivers, `local_server.rs`, `model_hub.rs`, LLM/Reranker, RAG, EPUB fast TOC, `.mdx`, `ByteLruCache`, memory guard, `SecretVault`, backup, updater, read-only MCP |
| Desktop shell | `src-tauri/` | Tauri 2.13.1 (`crate-type = ["rlib"]`), 64 IPC commands, 5 events (`parse-job-updated`, `companion-stream`, `app-update-progress`, `model-download-progress`, `mineru-install-progress`), async `folio://`, per-engine semaphores (`mineru_local = 1`, `ovis_ocr3 = recommended_vlm_parallel`), `ocr_accel.rs`, `FolioPdfBridge.swift` |
| Frontend | `src/` | React 19.3.1, Vite 8.4.6 (`target: 'safari17'`, `.woff2`-only KaTeX), Tailwind CSS v4, `streamStore.ts`, memoized `MarkdownContent.tsx`, LRU `sanitizeHtml` |

## Runtime contracts

- **HTTP, proxy, and offline lock** (`core/http.rs`, `commands/workspace.rs`): Single `HttpClient` (`tcp_nodelay`, 90s idle pool, atomic `RwLock<ProxyRuntime>`) supports `direct`, `system` (env + macOS HTTP/HTTPS + 30s-cached `scutil --proxy` SOCKS5), and `custom` (password in `SecretVault` `"proxy_password"`). Loopback bypasses proxies; `LOCAL_PROBE_TIMEOUT` is `300 ms`. Offline lock blocks non-loopback requests on send and every redirect hop, strips cross-origin auth headers, runs `llama-server` on `127.0.0.1`, and pins `mineru-api` to `MINERU_MODEL_SOURCE=local` and `HF_HUB_OFFLINE=1`.
- **4-layer ANE-first OCR** (`commands/ocr_accel.rs`, `workspace.rs`, `providers/ocr/`, `local_server.rs`):
  - Fast-path `FlashPreIndex` (`pdfkit-native-1.0`): Background `Flash` extracts PDFKit lines on born-digital PDFs.
  - Layer 1 & 1A+ (`folio-native-digital-1.0`, `folio-hybrid-digital-1.0`): Per-line `CGPDFScanner` math-font tracking + `< 2 ms` deterministic vector-grid HTML `<table><tbody>` reconstruction; only remaining formulas/images crop to Metal VLM in parallel.
  - Layer 2 (`apple-vision-ane-1.0`): Async boot warmup (`folio_vision_warmup`). Zero-copy `CGImage` runs `RecognizeDocumentsRequest` (`doc.tables`, `doc.lists`, `doc.title`, `doc.paragraphs` on macOS 26+) or `VNRecognizeTextRequest` (macOS 14 to 15), gated by `has_uncovered_ink_region` and confidence checks.
  - Layer 3 (`ovisocr-3.0`, MinerU 4.5.6, 6 cloud APIs): Single-pass cropped JPEG (`folio_pdf_render_page_cropped_jpeg`). `OVIS_OCR3_PROFILE` (`Q4_K_M` + `mmproj-bf16`, `702.5 MiB`, `1,260 MB`) runs `llama-server` Metal with `4/6/8` slots, `ctx` `10,240/12,288/16,384`, `-ctk/-ctv q8_0`, `-ub 512`, `--cache-reuse 256`, `--cache-ram 512/1024`, `text`-before-`image_url` + `cache_prompt: true`, SSE repeat-abort, `< 3 ms` XY-cut bbox, and `90 s` idle unload. MinerU 4.5.6 runs ONNX CPU (`CoreMLExecutionProvider` fails on `PP-DocLayoutV4`/`LynxTSR` and slows `PP-OCRv6` `2 to 3.5x`) with contiguous-page batching and `15 ms` poll backoff.
- **Model hub** (`providers/model_hub.rs`): 10 catalog entries (`4` `ManagedLocal`, `1` `ExternalRuntime` `Hy-MT3-1.8B-GGUF`, `5` `Unsupported`). 256 KiB `BufWriter`, 60 s timeouts, 2 retries on selected URL only (strict no-fallback), `.mineru_complete`, `.deleted` markers, symlink/bundle rejection, `reveal_model_in_finder`.
- **LLM, gateways, and translation** (`providers/llm.rs`, `core/presets.rs`, `engine/translate.rs`): 28 built-in + `custom_cloud_*` gateways across 8 capabilities and 4 presets; supports `/chat/completions`, `/responses`, `custom_headers`, `extra_body`, `GET /models`, Reranker (`18 -> 6` w/ RRF fallback), and keyless `google_translate` (`NeverEscalateToCloud`, `[[FM{i}]]` LaTeX shields, `<= 1400`-byte chunks).
- **Storage, search, tiles, and EPUB** (`core/db.rs`, `engine/rag.rs`, `engine/pdf_native.rs`, `engine/epub.rs`, `core/setup.rs`, `core/engine_config.rs`, `engine/backup.rs`):
  - SQLite schema **v4** using system `/usr/lib/libsqlite3.dylib` on macOS (`bundled` elsewhere), WAL, dedicated read-only WAL connection (`call_read`), `rowid`-aligned `blocks_fts`/`blocks_trigram`, slim UI IPC (`list_book_blocks_slim`), and macOS `CFStringTokenizer`. Keeps `panic = "unwind"` for `catch_unwind` actor isolation.
  - `export_library_backup` clears `secrets` and scrubs sensitive headers; `restore_backup` hot-reloads `ProxyConfig`.
  - Single-pass `folio_pdf_render_tile_jpeg` (in-place dark LUT + ImageIO JPEG), RAM-scaled `ByteLruCache` (`128/256 MiB`, shared with `.mdx`), `pageIdx +- 1` prefetch, `extract_epub_toc_fast` + cached EPUB manifest, 30 s runtime probe cache, cached `AppSettings`, zero-dep `folio.yaml` parser, and lazy PDF open.
- **Frontend, updater, memory, and processes** (`streamStore.ts`, `MarkdownContent.tsx`, `core/updater.rs`, `engine/memory_guard.rs`, `providers/local_server.rs`):
  - `CompanionStreamStore` (`useSyncExternalStore`) isolates streaming deltas; `MemoMarkdownBlock` memoizes completed blocks; `sanitizeHtml` (128-LRU) and KaTeX (512-LRU) run synchronously; EPUB runs inside `<iframe sandbox="allow-scripts">`.
  - GitHub updater (`check_app_update`, `install_app_update`, `open_release_page`, 7-stage `app-update-progress`) checks latest non-draft release (incl. prereleases) and verifies `SHA256SUMS.txt` + `plutil` `CFBundleIdentifier` + `codesign --verify --deep --strict`.
  - Safe ceiling: `8,704 MB` at 16 GB (`2,048 MB` floor; `60%` above 16 GB); `process_group(0)` cleanup within 2 s on `SIGTERM`/`SIGINT`; idle exclusion on `<= 16 GB`.

## Build profile, pins, and defaults

- **Build** uses `rust-version = "1.94"` and Rust `1.100.0` in CI (`aarch64-apple-darwin`, `macos-15`). CI and Release select Xcode 26.3 for the macOS 26 SDK while targeting macOS 14. `[profile.release]` uses `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`, and `panic = "unwind"`.
- **Deps**: `tauri 2.13.1`, `reqwest 0.13.5` (`rustls`, `http2`, `system-proxy`, `socks`, `json`, `stream`, `gzip`; zero `charset`/`zstd`), `rusqlite 0.44.0` (system SQLite on macOS), `zip 9.10.1`, `react 19.3.1`, `vite 8.4.6`, `katex 0.16.47`; zero `jieba-rs`, `serde_yaml`, or `sonic-rs`.
- **Defaults**: Model dir `~/Library/Application Support/com.folio-mac.app/models` (hardlinks from legacy `Folio/models`); `model_source = huggingface`; `pypi_mirror = aliyun`; `proxy.mode = system`; engine config [`config/folio.yaml`](config/folio.yaml).

## Local OCR profiles

| Profile | MinerU 4.5.6 | OvisOCR 3.0 |
| :--- | :--- | :--- |
| Preview | Extracts text and basic layout. Background pre-indexing uses PDFKit for eligible digital PDFs. | Background pre-indexing uses PDFKit for eligible digital PDFs. |
| Basic | ONNX models extract text, layout, tables, and formulas. | Markdown output aligned to PDF text lines or image layout. |
| Standard | ONNX models with an optional 1.2B vision model for complex formulas and figures. | Uses the native, Vision, and Metal paths described above when eligible. |
| Advanced | Full-page parsing with the 1.2B vision model. | Structured JSON with normalized coordinates, LaTeX formulas, and HTML tables. |

## Checks

```bash
cargo fmt --all -- --check
npm run typecheck
npm run test
npm run build
cargo clippy -p folio-core -p folio-mac --all-targets -- -D warnings
cargo test -p folio-core
cargo test -p folio-mac --lib
```
