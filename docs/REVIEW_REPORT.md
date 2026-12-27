# Full Repository Review & Verification Report

This file records the `v0.1.0-alpha.1` review. Current version, defaults, and test counts live in [`README.md`](../README.md) and [`PROJECT.md`](../PROJECT.md).

![Version](https://img.shields.io/badge/version-v0.1.0--alpha.1-orange)
![Rust Core](https://img.shields.io/badge/folio--core-124%2F124%20pass-brightgreen)
![Vitest](https://img.shields.io/badge/vitest-28%2F28%20pass-brightgreen)
![WCAG AA](https://img.shields.io/badge/WCAG%20AA-0%20failures-brightgreen)
![Repo](https://img.shields.io/badge/visibility-private-red)

- **Date:** `2026-12-26`
- **Target Version:** `0.1.0-alpha.1` (aligned across `package.json`, `package-lock.json`, `Cargo.toml`, `crates/folio-core/Cargo.toml`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, and `Cargo.lock`)
- **Primary Platform:** Apple Silicon macOS (`arm64`, 16 GB M1 Pro baseline)
- **Secondary Release Artifact:** Linux `x86_64` (`.deb` and `.AppImage` using `pdfjs-dist` fallback)

---

## 1. Environment & Toolchain

| Component | Version / Spec |
| :--- | :--- |
| Development Host | `Ubuntu 24.04.5 LTS`, Linux `6.18.65` `x86_64`, 4 vCPU, `15.64 GiB` RAM |
| Rust | `1.100.0` (`cargo fmt`, `clippy -D warnings`, `cargo test -p folio-core`) |
| Node.js | `22` (TypeScript `~6.0.3`, Vite `8.4.6`, Vitest `5.1.2`, React `19.3.1`) |
| Python (OCR Eval) | `3.12.16`, `mineru==4.5.3`, `docvortex==0.9.5`, `onnxruntime==1.32.0` |
| Headless Visual QA | Chrome 158 via Playwright (`1280×800` and `960×700`) |
| CI Runners | `ubuntu-24.04` (full Tauri check + bundles) & `macos-15` `arm64` (Swift bridge + `.app`/`.dmg` + `codesign --pagesize=4096`) |

---

## 2. Verified vs. Not Verified Matrix

| Area | Status | Evidence / Reason |
| :--- | :--- | :--- |
| Rust formatting | Verified | `cargo fmt --all -- --check` exited `0` |
| Rust static lint | Verified | `cargo clippy -p folio-core --all-targets -- -D warnings` exited `0` (`0` warnings) |
| Rust unit + OCR integration tests | Verified | `cargo test -p folio-core`: **124/124 passed** (`120` unit + `4` golden OCR integration tests) |
| Frontend typecheck, unit tests, build | Verified | `tsc --noEmit` (`0` errors), Vitest **28/28 passed** (5 files), Vite 8 build clean (zero Rollup mixed-import warnings) |
| DOMPurify XSS + KaTeX SVG integrity | Verified | Node + DOMPurify `3.5.2` probe blocked `javascript:`, `data:text/html`, `vbscript:`, leading-whitespace bypass; preserved `<svg><path d="...">`, `https://`, and `folio://` |
| WCAG AA contrast audit | Verified | Parsed directly from `src/index.css`: **0/28 failures** across dark and light themes (all `>= 5.01:1`) |
| Headless visual QA & overflow | Verified | Chrome 158 Playwright: **0 console errors**, **0 page errors**, **0 horizontal/toolbar overflow** at `1280×800` and `960×700` (18 PNG screenshots reviewed outside repo) |
| OCR benchmark (CPU ONNX) | Verified | 10 CC0-1.0 PDF/image cases (`1.2M` committed), 30/30 MinerU 4.5.3 runs (`flash`, `basic_auto`, `basic_ocr`) + `--pages 2` range check (`docs/OCR_BENCHMARK.md`) |
| Repository hygiene & secrets | Verified | `SECRETS_CLEAN`, `SCOPE_CLEAN`, `BANNED_HITS=0`, `DEAD_LINKS=0`, zero `__pycache__`/`*.pyc`/`.DS_Store`/`*.part` |
| Version alignment & GitHub metadata | Verified | All 6 manifests at `0.1.0-alpha.1`; description + 12 topics set; `isPrivate: true` preserved |
| Linux & macOS CI builds + Release artifacts | CI-Verified | Verified via `.github/workflows/ci.yml` and `.github/workflows/release.yml` (tag `v0.1.0-alpha.1`) |
| Apple Silicon MPS / Metal / `llama.cpp` `Q8_0` / `mlx-vlm` 8-bit | **Not verified locally** | No Apple Silicon GPU in Linux VM; run `scripts/verify_local_mac.sh` on 16 GB M1 Pro |
| macOS Keychain prompts & Swift `PDFKit` runtime | **Not verified locally** | Requires physical macOS host; CI compiles and codesigns `FolioPdfBridge.swift` only |
| Live cloud OCR / LLM APIs | **Not verified locally** | No user API keys configured; all adapters verified against local mock HTTP servers and golden JSON fixtures |
| Commercial `.mdx` dictionaries & native drag-drop | **Not verified locally** | Synthetic `.mdx` v2.0 (plain + `0x02` RIPEMD-128 + `@@@LINK=` cycle) verified; test real `.mdx` files on macOS |
| `LICENSE` file | **Not added** | Requires owner choice (e.g., MIT / Apache-2.0) before switching repo from `private` to `public` |

---

## 3. Key Findings Fixed During Review

| Category | Defect / Improvement | Fix Applied |
| :--- | :--- | :--- |
| Security / Rendering | DOMPurify `ALLOWED_URI_REGEXP` stripped `d`/`viewBox` from KaTeX `<svg><path>` (missing `√` radical in `ReflowPane`) | Tightened `SAFE_URL_RE` to allow non-scheme SVG attrs while blocking `javascript:`, `data:text/html`, and `vbscript:` (`src/lib/markdown.ts`) |
| Security / Backup | Pre-restore cached PDF tiles could persist for deleted books | Added `TileCache::clear(&self)` + unit test; called in `restore_backup` (`pdf_native.rs`, `workspace.rs`) |
| Security / Protocol | `folio://` lacked non-Range size cap & used `public` cache header | Capped non-Range `Full` reads at 64 MiB and switched tile headers to `private, max-age=3600` (`protocol.rs`) |
| Security / Sandbox | `EpubSandbox` `postMessage` listener checked `evt.source` only | Added `evt.origin !== 'null'` check (`EpubSandbox.tsx`) |
| Streaming Correctness | SSE parsers decoded chunks independently (risking split CJK UTF-8) and broke inner loop only on `[DONE]`/`message_stop` | Buffered raw `Vec<u8>` lines and broke `'outer` loop (`llm.rs`) |
| Translation Accuracy | Single-dollar inline math shield could swallow currency (`$5 and $10`) | Rejected single-dollar spans adjacent to ASCII whitespace (`translate.rs`) |
| OCR / Benchmark | `bench.rs` timing parser missed real `MinerU stage: name=..., elapsed_s=...` logs; `tests/ocr_cases/golden/*.log` was ignored | Updated `bench.rs`, added `.gitignore` exception, saved real `sample_profile_stages.log` and 30 golden JSONs |
| Rust Quality | Compiler/clippy warnings and minor bugs across 27 Rust/Swift/Tauri/CI files | Fixed all P0/P1 findings; `cargo clippy -p folio-core --all-targets -- -D warnings` clean (`0` warnings) |
| UI/UX & Accessibility | 4 WCAG AA contrast failures, invisible light-mode `Switch`, routing matrix wrong `model_id`, 404 favicon, narrow-window toolbar overflow, missing `katex.min.css` | Redesigned under Quiet Atelier (`docs/UI_UX_PLAN.md`), upgraded Base UI primitives, added `⋯` overflow popover for `960×700`, imported KaTeX CSS, added `sonner` toasts, removed unused `foliate-js` |
| Bundle & Build Hygiene | Rollup mixed static/dynamic import warning for `@tauri-apps/plugin-dialog` | Switched `SystemToolsSection.tsx` to static imports matching `App.tsx` |
| Scope & Copy | Risk of AI-fluff prose or excluded terms leaking into UI/docs | Zero banned words and zero excluded module code (`SCOPE_CLEAN`, `BANNED_HITS=0`) |

---

## 4. OCR Benchmark Summary (MinerU 4.5.3 CPU ONNX)

Full report and SHA-256 inventory: [`OCR_BENCHMARK.md`](OCR_BENCHMARK.md). Dataset: `tests/ocr_cases/` (`1.2M`, `CC0-1.0`, 10 cases / 12 pages).

| Mode | Pass | Mean Sim | Mean CER | Key Terms | Table HTML F1 | Formula Sim | Order Inversions | Warm Latency | Peak RSS (cumul.) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `flash` | `10/10` | `0.9009` | `0.0991` | `59/70` (`84.3%`) | `0.500` | `0.000` (crop) | `0` | `1853 ms/p` | `1268 MB` |
| `basic_auto` | `10/10` | `0.9852` | `0.0148` | `68/70` (`97.1%`) | `1.000` | `0.8044` | `0` | `2703 ms/p` | `3943 MB` |
| `basic_ocr` | `10/10` | `0.9820` | `0.0180` | `66/70` (`94.3%`) | `1.000` | `0.8044` | `0` | `3866 ms/p` | `3943 MB` |

Empirical caveats observed:
- `pp_formulanet_plus_m_lite` handled KaTeX math cleanly (`5/5` semantically right) but struggled on ReportLab non-TeX fonts.
- On `02_zh_en_bilingual.pdf`, `basic_auto` and `basic_ocr` misclassified `「。」` as an inline equation.
- On raster/image tables (`03`, `07`), `flash` returned monospace plain text instead of HTML (`F1=0.000`) plus an image crop.
- Both `09_img_rotated_90.png` (`0.996`) and `10_img_low_contrast_small.jpg` (`1.000`) passed cleanly across all 3 modes.

---

## 5. Further Optimization Roadmap

Ranked by expected impact relative to implementation cost:

1. **Bundle size & startup latency (High impact, Low effort)**
   - Split heavy vendor chunks (`pdfjs-dist`, `react-markdown`/KaTeX CSS, Settings) via Vite `build.rolldownOptions.output.codeSplitting` so the initial shell stays well under `500 kB`.
   - Load `pdfjs-dist` strictly on non-macOS or when native `folio://tile/` is unavailable (already dynamic-imported; verify tree-shaking excludes it from macOS release hot path).
2. **OCR accuracy on real 16 GB M1 Pro (High impact, Medium effort)**
   - Run `scripts/eval_ocr.py --vlm-server-url ...` on physical M1 Pro to compare `llama.cpp Metal Q8_0` vs `mlx-vlm 8-bit` on the exact same 10-case dataset and append results to `docs/OCR_BENCHMARK.md`.
   - Add a lightweight post-parse heuristic in `ocr.rs` to reject degenerate CJK punctuation inline-equation false positives (e.g., `「。」` -> `\Gamma_{\mathrm{olv}}`) and preserve `image_path` crop fallback.
   - Normalize `<tbody>` wrapping consistently across `LynxTSR`, `basic_ocr`, and `flash` table outputs.
3. **True streaming UX & background indexing (High impact, Medium effort)**
   - Wire `ask_companion` token streaming over Tauri events end-to-end (with abort token) so long cloud/local answers render incrementally via `rAF`.
   - Trigger automatic `flash` pre-index immediately after `import_book` via `PriorityScheduler` instead of waiting for manual `重解析`.
4. **Native macOS polish (Medium impact, Medium effort)**
   - Add native CoreGraphics crop endpoint (`folio://tile/...&x=&y=&w=&h=`) into `handleRegionSelect` so Apple Silicon visual Q&A sends crisp cropped PNGs without `pdfjs-dist`.
   - Compensate `page.transform(for: .mediaBox)` inside `FolioPdfBridge.swift` for rotated PDF pages (`90`/`180`/`270`).
   - Add a `LICENSE` file and configure Developer ID signing + notarization (`docs/PACKAGING_MACOS.md`) before switching repository visibility to `public`.
5. **Test & CI velocity (Low effort)**
   - Switch Vitest to `pool: 'vmThreads'` (reduces 5× jsdom startup overhead reported in Vitest logs).
   - Add a headless Tauri/Playwright smoke step on `macos-15` CI to catch WKWebView regressions early.

---

## 6. Conclusion

`folio-mac` `v0.1.0-alpha.1` passes every automated correctness, formatting, lint, security, contrast, and visual check available on Linux `x86_64`, includes reproducible CC0-1.0 OCR test cases and benchmarks, documents alpha release and un-notarized macOS quarantine instructions, and keeps the GitHub repository **private**. It is ready to publish as the **`v0.1.0-alpha.1` pre-release**, pending physical 16 GB M1 Pro validation via `scripts/verify_local_mac.sh` and a `LICENSE` selection before going public.
