# folio-mac project notes

Target: Apple Silicon macOS (`aarch64-apple-darwin`, macOS 14.0+, 16 GB M1 Pro baseline). Default UI language is Simplified Chinese.

Workspace version: `0.1.0-alpha.8` (synchronized across all version manifests when tagging).

## Layout

- `crates/folio-core/`: Pure Rust domain core (SQLite WAL + FTS5 + trigram storage with schema migrations through v3, parse scheduler, 30 built-in provider profiles including free Google Translate, OCR/LLM/Reranker providers, hybrid RAG, EPUB, `.mdx`, memory guard, encrypted secret vault, backup with sensitive header scrubbing, read-only loopback MCP server). Zero Tauri dependency.
- `src-tauri/`: Tauri 2.13.1 shell (`crate-type = ["rlib"]`), **66 IPC commands** (including `reveal_model_in_finder`), 4 Tauri events (`companion-stream`, `parse-job-updated`, `mineru-install-progress`, `model-download-progress`), async `folio://` URI protocol (`tauri::async_runtime::spawn_blocking`), and macOS CoreGraphics/PDFKit Swift bridge (`MacOsPdfBridge` with per-document lock, `-whole-module-optimization`, streaming PNG encoding).
- `src/`: React 19.3.1, Vite 8.4.6 (`target: 'safari17'`, `.woff2`-only KaTeX fonts), Tailwind CSS v4.

## Runtime contracts

1. **Outbound HTTP and global proxy (`crates/folio-core/src/core/http.rs`)**: Single shared `HttpClient` supports dynamic hot-reloaded `ProxyConfig` (`direct`, `system` honoring env vars plus macOS HTTP/HTTPS and `/usr/sbin/scutil --proxy` SOCKS5 fallback, and `custom` HTTP or SOCKS5 via `reqwest`'s built-in `socks` feature with optional password in encrypted `SecretVault` under `"proxy_password"`, never written to `app_settings_v1` or backup exports). Loopback (`127.0.0.1`, `localhost`, `[::1]`) and Unix sockets always bypass proxies directly. Subprocess proxy env (`subprocess_proxy_env`) propagates to in-app `install_mineru` (`uv`/`pip`) and `mineru-api`. Strict offline lock checks send and every redirect hop before network I/O, and forces local `mineru-api` to `source: local`, `MINERU_MODEL_SOURCE=local`, and `HF_HUB_OFFLINE=1`. Shared client enables `tcp_nodelay(true)` and `pool_idle_timeout(90s)` with no global 60 s read timeout so long LLM and OCR requests succeed.
2. **Model downloads and Finder reveal (`crates/folio-core/src/providers/model_hub.rs`)**: Streamed through a 256 KiB `BufWriter` with per-header and per-chunk 60 s timeouts, up to 2 exponential-backoff retries on transient errors against the **same selected source URL only** (strict no-fallback across sources), throttled `model-download-progress` events, and immediate `.mineru_complete` manifest writing. `resolve_installed_model_dir` validates model IDs, rejects symlinks and executable bundles, and powers `reveal_model_in_finder` (`tauri-plugin-opener` `reveal_item_in_dir`).
3. **Model calls and custom local gateway (`crates/folio-core/src/providers/llm.rs`)**: Chat, vision Q&A, translation, embeddings, and optional Reranker (18 to 6 rerank with RRF fallback in `ask_companion`). `build_llm_gateway_with_override` wires `ProviderOverride` across all gateway call sites, supporting `CustomGatewayProtocol::ChatCompletions` (`/chat/completions`) and `CustomGatewayProtocol::Responses` (`/responses`, with SSE `event:`-frame parsing), validated custom HTTP headers (`custom_headers`), deep-merged `extra_body` JSON objects (chat/responses only, with authoritative `stream` and `model`), `GET /models` listing, and `default_model` fallback.
4. **Translation (`crates/folio-core/src/engine/translate.rs`)**: Supports LLM translation and built-in free Google Translate (`google_translate`, `ProviderProtocol::GoogleTranslateFree`, no API key). Resolves `source_lang="auto"` and `target_lang="auto"` (bidirectional ZH↔EN default) plus explicit target codes (`zh-CN`, `zh-TW`, `en`, `ja`, `ko`, `fr`, `de`, `es`, `ru`), uses Google-safe LaTeX placeholders (`[[FM{i}]]`), chunks queries to `<= 1400` percent-encoded bytes, handles HTTP 429/CAPTCHA without poisoning SQLite cache, and is explicitly excluded from `pick_fallback_cloud_provider` (`NeverEscalateToCloud`).
5. **Storage and backup (`crates/folio-core/src/core/db.rs`, `crates/folio-core/src/engine/backup.rs`)**: SQLite WAL with `PRAGMA temp_store = MEMORY`, v2 parse-tier normalization, v3 query indexes (`idx_conversations_book_updated`, `idx_translations_book`, `idx_tasks_book`), and single-transaction `prepare_cached` batch block replacement (`replace_book_blocks_batch`) for OCR and EPUB. `DbHandle::call` relies on `std::panic::catch_unwind` for actor fault isolation, so `[profile.release]` keeps `panic = "unwind"`. `export_library_backup` clears `secrets` and scrubs sensitive `custom_headers` (e.g., `Authorization`, API key/token/secret headers) and any proxy password fields from exported settings; `restore_backup` hot-reloads the restored `ProxyConfig`.
6. **Parse scheduler (`crates/folio-core/src/engine/scheduler.rs`)**: Concurrency 1 with `CancellationToken` propagation, `flash` first-pass indexing, and targeted page reparses.
7. **Untrusted content and UI ergonomics**: HTML and math pass through `src/lib/markdown.ts::sanitizeHtml` with synchronous LRU-cached KaTeX rendering; EPUB renders inside `<iframe sandbox="allow-scripts">`. Top-bar `QuickRoutingPopover` switches all 8 capability routes outside Settings; tooltips use `100ms` open delay (`0ms` close delay); Reader provides `blockCopy.ts` rich copy formats (plain, Markdown, LaTeX, HTML table → Markdown/TSV/HTML with `colspan`/`rowspan`, bilingual, per-block quick copy + portal format menu, selection copy, and page copy) and a draggable/keyboard-accessible companion pane (`260px`–`720px`, clamped with `ResizeObserver`, persisted under `folio:companion-width`).
8. **Unified-memory safe ceiling**: `folio_core::recommended_app_safe_limit_mb(total_mb)` scales proportionally from `8,704 MB` (min `2,048 MB`, exact `8,704 MB` at 16 GB) on `<= 16,384 MB` Macs and uses `60%` on `> 16,384 MB` Macs.
9. **Parse tiers**: Unified on MinerU 4.5.x names (`flash`, `basic`, `standard` default, `advanced`).
10. **Process lifecycle**: `mineru-api` and in-app `install_mineru` spawn in isolated Unix process groups (`process_group(0)`). `SIGTERM` and `SIGINT` cancel active installs and MinerU startup, terminate process groups cleanly within 2 s, and stop the loopback MCP server before exit.

## MinerU and network defaults

- **Model directory**: `~/Library/Application Support/com.folio-mac.app/models` (displayed read-only in **引擎与供应商** with pack-level cards hiding individual filenames and **在访达中查看** for installed models). When targeting the default directory, `sync_mineru_packs_from_sources` reuses existing packs from `~/Library/Application Support/Folio/models` via hardlinks without copying.
- **Network defaults**: `model_source = huggingface` (UI order `Hugging Face` → `hf-mirror` → `ModelScope` → `本地离线`, strict no-fallback on download failure), `pypi_mirror = aliyun` (`tsinghua`, `official` selectable), and `proxy.mode = system` (`direct`, `system`, `custom` HTTP/SOCKS5 selectable in **设置 -> 预设与概览**).
- **Engine config**: `folio.yaml` in `~/Library/Application Support/com.folio-mac.app/` (template in `config/folio.yaml`). Defaults: `tier_ceiling = standard`, `small_backend = onnx`, `vlm_engine = llama-cpp`.
- **Effective ceiling**: `effective_mineru_tier_ceiling` tightens to `basic` (or `flash` when small models are missing) if no external VLM URL is configured, VLM models are absent, and either `small_only` or `offline_lock` is active. Otherwise it uses `max(engine.mineru.tier_ceiling, settings.service_hub.default_parse_tier)`.
- **Startup and setup**: `parse_worker::bootstrap_runtime` populates `book_paths` before starting MCP, MinerU, and the parse worker, and polls MinerU readiness without holding the `mineru` mutex. `setup.rs` scans macOS candidate paths for host Python 3.11 to 3.14 (`3.12 > 3.13 > 3.11 > 3.14`, excluding `~/mineru-venv`) and `uv`. `resolve_install_command_spec` drives both the in-app `install_mineru` command (with `mineru-install-progress` events and `cancel_mineru_install`) and the copyable shell preview. Pack sync is serialized under `AppState.pack_sync`, and concurrent model downloads (up to 4 files) restart `mineru-api` once after completion.

## Build profile and pins

- Workspace version `0.1.0-alpha.8`, `rust-version = "1.94"`, CI toolchain `1.100.0` (`aarch64-apple-darwin`, components `rustfmt, clippy`)
- `[profile.release]`: `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, `panic = "unwind"`
- Rust: `tauri 2.13.1`, `reqwest 0.13.5` (with `system-proxy` + `socks`), `rusqlite 0.44.0`, `zip 9.10.1`
- Frontend: `react 19.3.1`, `vite 8.4.6`, `katex 0.16.47`

## Checks

```bash
cargo fmt --all -- --check
cargo clippy -p folio-core -p folio-mac --all-targets -- -D warnings
cargo test -p folio-core
cargo test -p folio-mac --lib
npm run typecheck
npm run test
npm run build
```
