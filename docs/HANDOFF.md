# Engineering Handoff

Snapshot date: 2026-12-27.

Current workspace version: `0.1.0-alpha.6` on `main` (private repository `iF2007/folio-mac`, release tag `v0.1.0-alpha.6`).

## Current architecture & runtime contracts

- **Workspace layout**:
  - `crates/folio-core/`: domain logic (SQLite v2 migrations, scheduler, OCR/LLM gateways, hybrid RAG + Reranker, EPUB, `.mdx`, memory guard, backup). Zero Tauri or webkit2gtk dependency.
  - `src-tauri/`: Tauri 2.13.1 shell, **60 IPC commands**, `folio://` protocol, macOS CoreGraphics/PDFKit Swift bridge (`MacOsPdfBridge` with per-document `Arc<Mutex<SendHandle>>` lock and lock-free PNG encoding).
  - `src/`: React 19.3.1, Vite 8.4.6, Tailwind CSS v4. Simplified Chinese default UI.
- **Unified parse tiers**: Standardized on MinerU 4.5.x names (`flash`, `basic`, `standard`, `advanced`) across Rust, SQLite (v2 migration normalizes legacy `medium`/`high`/`xhigh`), TypeScript, UI, config, and docs. Effective `mineru-api --tier` ceiling is `max(engine.mineru.tier_ceiling, settings.service_hub.default_parse_tier)`; reparsing at a higher tier reconfigures and restarts local `mineru-api` rather than silently downgrading.
- **16 GB unified-memory safe line**: Single authoritative formula `folio_core::recommended_app_safe_limit_mb(total_mb)` (`8,704 MB` on `16,384 MB` Macs; `60%` on `> 16 GB` Macs), used consistently by `src-tauri/src/lib.rs` and `src-tauri/src/commands/mod.rs`.
- **Strict offline lock**: Enforced on outbound HTTP send and every redirect hop (`crates/folio-core/src/core/http.rs`), and propagated to local `mineru-api` (`source: local`, `MINERU_MODEL_SOURCE=local`, `HF_HUB_OFFLINE=1`, restarting a running `mineru-api` when toggled on).
- **First-run setup & model downloads**:
  - `resolve_mineru_api_binary` prefers `MINERU_API_BIN`, then searches `~/mineru-venv/bin` ahead of global `PATH` and selects the first binary with version `>= 4.5.0` (following symlinks and `#!` shebangs).
  - `python_version_supported(None)` returns `false`; `LocalRuntimeStatus.mineru_version_ok` gates readiness and first-run downloads.
  - Pack sync is serialized under `AppState.pack_sync`. Concurrent downloads (`SETUP_DOWNLOAD_CONCURRENCY = 4` in `src/lib/downloadPool.ts`) restart a running `mineru-api` once after the batch finishes.
- **Core reading & Q&A flows**:
  - Mistral OCR routes cleanly to `StructuredOcrKind::MistralOcr41` (`engine_id = "mistral"`, backward-compatible with legacy `"mistral_ocr"` snapshots) without leaking unrelated `model_override`.
  - `flash` equation blocks without LaTeX render their preserved WebP `image_path` crop in `ReflowPane` with an upgrade prompt.
  - Single-page reparses rewrite block IDs (`{book_id}-p{page_idx}-b{index}`), propagate `CancellationToken`, and prevent delayed `flash` jobs from downgrading higher-tier books.
  - EPUB chapters extract on demand (`extract_epub_chapter_at`, 16 MiB cap, `spawn_blocking`) without re-indexing the full book on page turn, and render a single `<EpubSandbox>` in split view.
  - `ask_companion` supports optional Reranker (`18 -> 6` rerank with `ref_id` renumbering `1..=N` and automatic fallback to RRF when offline or on error).
  - `export_backup` / `restore_backup` run heavy IO in `spawn_blocking`, close all open PDF handles before restoring, atomically swap `asset_root` with rollback, clear `source_bytes`, remap `books.file_path`, and restart enabled loopback MCP servers.

## Code simplification & performance / memory optimizations

- **Rust core & Tauri/Swift deduplication**:
  - Unified HTML/XML entity decoding into `folio_core::core::decode_entity_at` across `ocr.rs`, `dict.rs`, and `epub.rs`.
  - Consolidated host memory detection, settings loading, and MinerU startup/error helpers across `src-tauri/src/{lib,parse_worker,commands/mod,commands/workspace}.rs`.
  - Removed duplicate `applyDarkPreserveImages` from `FolioPdfBridge.swift`; Swift returns RGBA and Rust applies the dark filter and PNG encoding outside the per-document lock.
- **Rust latency & peak-memory reductions**:
  - `pdf_native.rs`: streaming row-by-row PNG encoding (`ZlibEncoder`) eliminates full-tile temporary RGBA buffers, and fixed-point integer luminance `(77*r + 150*g + 29*b) >> 8` speeds up dark-mode tile rendering.
  - `epub.rs`: single-pass `html_to_text` state machine removes per-character heap allocations and duplicate `Vec<char>` copies.
  - `dict.rs`: chunked `adler32` modulo (every 5552 bytes) and reusable decompression buffers reduce `.mdx` load time and memory footprint.
  - `rag.rs` & `scheduler.rs`: precomputed query norm in two-stage vector search; out-of-transaction Jieba tokenization and JSON serialization with single-transaction `prepare_cached` batch writes in `persist_parsed_document`.
- **Frontend bundle & runtime**:
  - `OriginalPdfPane.tsx` dynamically imports `pdfjs-dist` worker only on the non-native fallback path so macOS native PDF reading avoids loading `pdfjs-dist`.
  - `vite.config.ts` splits `react-vendor`, `pdfjs-vendor`, `katex-vendor`, and `markdown-vendor` via Vite 8 Rolldown `codeSplitting` groups; `App.tsx` batches initial IPC calls and memoizes page block filtering.

## Verified on Apple M5 (16 GB, macOS 27.3.1, MinerU 4.5.6)

- **OCR test dataset (`tests/ocr_cases/`, 56 files, `1,250,818 B` / `1.19 MiB`)**:
  - Committed results under `tests/ocr_cases/results/` (`249,295 B`): `mineru_4_5_3_cpu_onnx.json` (`118,327 B`), `mineru_4_5_6_apple_silicon_onnx.json` (`122,091 B`), and `mineru_4_5_6_apple_silicon_standard_simple.json` (`8,877 B`). Detailed tables in [`docs/OCR_BENCHMARK.md`](OCR_BENCHMARK.md).

- **Model packs verified in `~/Library/Application Support/Folio/models`**:
  - `MinerU-4.5_models_onnx`: 15/15 files, `433,220,824 B` (SHA-256 verified)
  - `MinerU2.5-Pro-2605-1.2B-GGUF`: 2/2 files, `1,240,476,096 B` (exact byte count verified)
- **MinerU 4.5.6 in-process OCR benchmark (`scripts/eval_ocr.py`, temporary `MINERU_HOME`, process-tree RSS)**:
  - `flash` (10/10 cases, 12p): Mean Sim `0.901`, `0` inv, `0` bbox errors, warm `1,426.4 ms/p` (`42.1 p/min`), Peak Tree RSS `1,038.6 MB`.
  - `basic_auto` (10/10 cases, 12p): Mean Sim `0.985`, Table F1 `1.000`, Formula Sim `0.804`, `0` inv, `0` bbox errors, warm `1,073.2 ms/p` (`55.9 p/min`), Peak Tree RSS `1,936.8 MB`.
  - `basic_ocr` (10/10 cases, 12p): Mean Sim `0.982`, Table F1 `1.000`, Formula Sim `0.804`, `0` inv, `0` bbox errors, warm `1,622.4 ms/p` (`37.0 p/min`), Peak Tree RSS `2,158.9 MB`.
  - `04_multipage_reading_order` `--pages 2`: `pages=1`, `indices=[1]`, `p2=True`, `p3=False`, `0` bbox errors, `697.6 ms`.
  - `standard` (`--local-vlm`, simple single-page `05_img_clean_printed`, `08_img_bilingual_para`): 2/2 passed, Mean Sim `0.995`, warm `3,825.7 ms/p` (`15.7 p/min`), Peak Tree RSS `1,913.8 MB` (well within `8,704 MB` safe line).
- **Live `mineru-api` HTTP + Rust `MinerUV1Driver` + SQLite FTS5 (`live_mineru_e2e`)**:
  - `MINERU_LIVE_TIERS=flash,basic` (10/10 + `pages=2` slice, `offline_lock=true`): PASS (`25.66 s`).
  - `MINERU_LIVE_TIERS=standard` (`05_img_clean_printed,08_img_bilingual_para`, `offline_lock=true`): PASS (`6.01 s`).

## Important MinerU 4.5.6 runtime note

Under `model.source: local` (strict offline mode), MinerU 4.5.6 validates `MinerU-4.5_models_onnx` via its built-in release manifest, whereas non-release-manifest repos such as `MinerU2.5-Pro-2605-1.2B-GGUF` require a v1 `.mineru_complete` JSON file (`{"version": 1, "files": {...}}`) inside the repo directory. `scripts/eval_ocr.py` synthesizes `.mineru_complete` inside its temporary `MINERU_HOME` for VLM packs while symlinking ONNX packs at directory level to preserve ONNXRuntime's external-data (`weights.data`) directory check.

## Constraints

- Keep the repository private and do not add a root `LICENSE` until the owner confirms the license choice (`docs/RELEASE.md`).
- Release tags follow `v0.1.0-alpha.N` as GitHub Pre-releases; macOS release bundles must be signed with `codesign --force --deep --sign - --pagesize=4096` and release notes must include `xattr -dr com.apple.quarantine` and `xattr -cr`.
- Keep all 6 version manifests synchronized when cutting a release (`package.json`, `package-lock.json`, `Cargo.toml`, `crates/folio-core/Cargo.toml`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`) plus `Cargo.lock`, `PROJECT.md`, and `docs/HANDOFF.md`.
- `docs/REVIEW_REPORT.md` and `docs/UI_UX_PLAN.md` are historical `alpha.1` records.
