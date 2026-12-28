# folio-mac project notes

Target: Apple Silicon macOS (`aarch64-apple-darwin`, macOS 14.0+, 16 GB M1 Pro baseline). Default UI language is Simplified Chinese.

Workspace version: `0.1.0-alpha.8` (synchronized across all version manifests when tagging).

## Layout

- `crates/folio-core/`: Pure Rust domain core (SQLite WAL + FTS5 + trigram storage with schema migrations through v3, parse scheduler, OCR/LLM/Reranker providers, hybrid RAG, EPUB, `.mdx`, memory guard, encrypted secret vault, backup, read-only loopback MCP server). Zero Tauri dependency.
- `src-tauri/`: Tauri 2.13.1 shell (`crate-type = ["rlib"]`), **67 IPC commands**, 4 Tauri events (`companion-stream`, `parse-job-updated`, `mineru-install-progress`, `model-download-progress`), async `folio://` URI protocol (`tauri::async_runtime::spawn_blocking`), and macOS CoreGraphics/PDFKit Swift bridge (`MacOsPdfBridge` with per-document lock, `-whole-module-optimization`, streaming PNG encoding).
- `src/`: React 19.3.1, Vite 8.4.6 (`target: 'safari17'`, `.woff2`-only KaTeX fonts), Tailwind CSS v4.

## Runtime contracts

1. **Outbound HTTP & Global Proxy (`crates/folio-core/src/core/http.rs`)**: Strict offline lock checks send and every redirect hop, disables proxies on loopback (`127.0.0.1`, `localhost`, `::1`) and Unix sockets, and forces local `mineru-api` to `source: local`, `MINERU_MODEL_SOURCE=local`, and `HF_HUB_OFFLINE=1`. Hot-reconfigurable global proxy supports `direct`, `system`, and `custom` (`http` / `socks5` via `reqwest`'s `"socks"` feature, with optional password encrypted in `SecretVault` under `global_proxy_password`). Shared client enables `tcp_nodelay(true)` and `pool_idle_timeout(90s)` with no global 60 s read timeout so long LLM and OCR requests succeed.
2. **Model downloads (`crates/folio-core/src/providers/model_hub.rs`)**: Streamed through a 256 KiB `BufWriter` with per-header and per-chunk 60 s timeouts, up to 2 exponential-backoff retries on transient errors, throttled `model-download-progress` events, strictly zero automatic cross-source fallback, and immediate `.mineru_complete` manifest writing.
3. **Model calls (`crates/folio-core/src/providers/llm.rs`)**: Chat, vision Q&A, translation (including keyless Google Translate `google_translate_free` with auto-detect and explicit target language), embeddings, and optional Reranker (18 to 6 rerank with RRF fallback in `ask_companion`). Custom local gateway (`custom_local`) supports both Chat Completions (`/chat/completions`) and Responses (`/responses`) protocols, `/models` discovery + manual model ID, custom HTTP headers, and extra top-level JSON request body merging.
4. **Storage (`crates/folio-core/src/core/db.rs`)**: SQLite WAL with `PRAGMA temp_store = MEMORY`, v2 parse-tier normalization, v3 query indexes (`idx_conversations_book_updated`, `idx_translations_book`, `idx_tasks_book`), and single-transaction `prepare_cached` batch block replacement (`replace_book_blocks_batch`) for OCR and EPUB. `DbHandle::call` relies on `std::panic::catch_unwind` for actor fault isolation, so `[profile.release]` keeps `panic = "unwind"`.
5. **Parse scheduler (`crates/folio-core/src/engine/scheduler.rs`)**: Concurrency 1 with `CancellationToken` propagation, `flash` first-pass indexing, and targeted page reparses.
6. **Untrusted content**: HTML and math pass through `src/lib/markdown.ts::sanitizeHtml` with synchronous LRU-cached KaTeX rendering; EPUB renders inside `<iframe sandbox="allow-scripts">`.
7. **Unified-memory safe ceiling**: `folio_core::recommended_app_safe_limit_mb(total_mb)` scales proportionally from `8,704 MB` (min `2,048 MB`, exact `8,704 MB` at 16 GB) on `<= 16,384 MB` Macs and uses `60%` on `> 16,384 MB` Macs.
8. **Parse tiers**: Unified on MinerU 4.5.x names (`flash`, `basic`, `standard` default, `advanced`).
9. **Process lifecycle**: `mineru-api` and in-app `install_mineru` spawn in isolated Unix process groups (`process_group(0)`). `SIGTERM` and `SIGINT` cancel active installs and MinerU startup, terminate process groups cleanly within 2 s, and stop the loopback MCP server before exit.

## MinerU and network defaults

- **Model directory**: `~/Library/Application Support/com.folio-mac.app/models`. When targeting the default directory, `sync_mineru_packs_from_sources` reuses existing packs from `~/Library/Application Support/Folio/models` via hardlinks without copying.
- **Network defaults**: `model_source = huggingface` (UI order: `huggingface` -> `hf_mirror` -> `modelscope`, zero automatic cross-source fallback; `local` selectable), `pypi_mirror = aliyun` (`tsinghua`, `official` selectable), `proxy.mode = system` (`direct`, `system`, `custom` HTTP/SOCKS5), and `translation_target_lang = auto` (default zh↔en with auto-detect source and keyless Google Translate support).
- **Engine config**: `folio.yaml` in `~/Library/Application Support/com.folio-mac.app/` (template in `config/folio.yaml`). Defaults: `tier_ceiling = standard`, `small_backend = onnx`, `vlm_engine = llama-cpp`.
- **Effective ceiling**: `effective_mineru_tier_ceiling` tightens to `basic` (or `flash` when small models are missing) if no external VLM URL is configured, VLM models are absent, and either `small_only` or `offline_lock` is active. Otherwise it uses `max(engine.mineru.tier_ceiling, settings.service_hub.default_parse_tier)`.
- **Startup and setup**: `parse_worker::bootstrap_runtime` populates `book_paths` before starting MCP, MinerU, and the parse worker, and polls MinerU readiness without holding the `mineru` mutex. `setup.rs` scans macOS candidate paths for host Python 3.11 to 3.14 (`3.12 > 3.13 > 3.11 > 3.14`, excluding `~/mineru-venv`) and `uv`. `resolve_install_command_spec` drives both the in-app `install_mineru` command (with `mineru-install-progress` events and `cancel_mineru_install`) and the copyable shell preview. Pack sync is serialized under `AppState.pack_sync`, and concurrent model downloads (up to 4 files) restart `mineru-api` once after completion.

## Build profile and pins

- Workspace version `0.1.0-alpha.8`, `rust-version = "1.94"`, CI toolchain `1.100.0` (`aarch64-apple-darwin`, components `rustfmt, clippy`)
- `[profile.release]`: `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, `panic = "unwind"`
- Rust: `tauri 2.13.1`, `reqwest 0.13.5`, `rusqlite 0.44.0`, `zip 9.10.1`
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
