# folio-mac project notes

Target: Apple Silicon macOS, 16 GB M1 Pro baseline. Linux x86_64 is the fallback with `pdfjs-dist`. Default UI language is Simplified Chinese.

Current workspace version: `0.1.0-alpha.6` (release version bump is synchronized across all 6 manifests when tagging).

Current handoff: [`docs/HANDOFF.md`](docs/HANDOFF.md).

## Layout

- `crates/folio-core/`: domain logic (DB, scheduler, OCR/LLM providers, RAG, EPUB, `.mdx`, memory guard, backup). No Tauri or webkit2gtk dependency.
- `src-tauri/`: Tauri 2.13.1 shell, **60 IPC commands**, `folio://` protocol, macOS CoreGraphics/PDFKit Swift bridge (`MacOsPdfBridge` with per-document lock).
- `src/`: React 19.3.1, Vite 8.4.6, Tailwind CSS v4.

## Runtime contracts

1. Outbound HTTP goes through `crates/folio-core/src/core/http.rs`. Strict offline lock checks send and every redirect hop, disables proxies on loopback/Unix sockets, and forces local `mineru-api` to `source: local`, `MINERU_MODEL_SOURCE=local`, and `HF_HUB_OFFLINE=1`.
2. Model calls go through `crates/folio-core/src/providers/llm.rs` (including optional Reranker 18->6 reranking with RRF fallback in `ask_companion`).
3. Parse jobs go through `crates/folio-core/src/engine/scheduler.rs` with concurrency 1 and `CancellationToken` propagation.
4. Untrusted HTML and math go through `src/lib/markdown.ts::sanitizeHtml`; EPUB runs inside an iframe with `sandbox="allow-scripts"`.
5. Unified-memory safe ceiling uses `folio_core::recommended_app_safe_limit_mb(total_mb)`: on `<= 16,384 MB` Macs it scales proportionally from `8,704 MB` (min `2,048 MB`, exact `8,704 MB` on 16 GB); on `> 16,384 MB` Macs it uses `60%`.
6. Parse tiers are unified on MinerU 4.5.x names: `flash`, `basic`, `standard` (default), `advanced`. SQLite migration v2 normalizes legacy `medium`/`high`/`xhigh` values in `books.parse_tier` and `parse_snapshots.tier`.

## MinerU

Folio reads `folio.yaml`, writes MinerU `config.yaml`, and starts `mineru-api` with effective ceiling `max(engine.mineru.tier_ceiling, settings.service_hub.default_parse_tier)`. Defaults: ceiling `standard`, small backend `onnx`, VLM engine `llama-cpp`.

On startup `parse_worker::bootstrap_runtime` inspects Python (`>= 3.11, < 3.15`), `mineru-api` (`>= 4.5.0`, searching `~/mineru-venv/bin` ahead of global `PATH` and resolving symlinks/shebangs), and the packs required by the saved choice. A deferred choice still requires the recommended packs before Folio treats the runtime as ready. If the local runtime is ready and auto-start is on, the backend starts MinerU; otherwise, if setup is not deferred, the UI opens **准备本地解析**.

Pack sync is serialized under `AppState.pack_sync`. After the user picks a pack and download source, Folio downloads missing files up to 4 at a time (`src/lib/downloadPool.ts`) and restarts `mineru-api` once after the batch completes if it was already running. A leftover `mineru-api` on the local port is replaced before OCR.

## Pins

- Rust workspace version `0.1.0-alpha.6`, `rust-version = "1.94"`, CI toolchain `1.100.0`
- `tauri 2.13.1`, `reqwest 0.13.5`, `rusqlite 0.44.0`, `zip 9.10.1`
- Frontend: `react 19.3.1`, `vite 8.4.6`, `pdfjs-dist 6.5.438`, `katex 0.16.47`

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
