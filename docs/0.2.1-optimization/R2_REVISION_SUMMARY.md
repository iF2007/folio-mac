# Handoff Report — `teamwork_preview_worker_plan_r2` (Hard Handoff)

- **Role**: Iteration 2 Plan Revision Worker (`implementer` / `qa` / `specialist`, Plan-Only)
- **Deliverable Patched In Place**: `/home/antigravity/iF2007/folio-mac/.agents/teamwork/orchestrator_main_gen2/ONESHOT_OPTIMIZATION_PLAN.md` (646 lines)
- **Upstream Reports Resolved (100%)**:
  - `teamwork_preview_reviewer_r1_1/handoff.md` (3 Major, 4 Minor)
  - `teamwork_preview_reviewer_r1_2/handoff.md` (2 Critical, 4 Major, 3 Minor)
  - `teamwork_preview_challenger_r1_1/handoff.md` (1 Critical, 6 High, 4 Medium, 1 Low)
  - `teamwork_preview_challenger_r1_2/handoff.md` (1 Critical, 3 High, 1 Medium)
  - `teamwork_preview_auditor_r1_1/handoff.md` (CLEAN + 2 minor polish caveats)
- **Handoff Type**: **Hard** (All 10 consolidated mandatory patch groups applied and programmatically verified; working tree outside `.agents/teamwork/` completely untouched)

---

## 1. Observation

### 1.1 Direct Source Verification Before Patching
Before editing `ONESHOT_OPTIMIZATION_PLAN.md`, all newly cited source locations were directly verified via `view_file`:
- `crates/folio-core/src/core/types.rs:123-138, 184`: confirmed `CapabilityId::Postprocess` at L125/L136 and `wire_enum!(ThemeMode default { #[default] Dark, Light, System })` at L184.
- `crates/folio-core/src/lib.rs:66-164`, `crates/folio-core/src/engine/mod.rs:2`, `crates/folio-core/src/core/mod.rs:1-85`: confirmed re-exports and module declarations requiring explicit edits (4 Core files moved out of §6.3A's unchanged bucket).
- `crates/folio-core/src/engine/memory_guard.rs:28-118, 591`: confirmed live lines `72-86` (`is_large`, `gb`, `MemoryPressureLevel`) and `self.current_used_mb()` at L591; narrowed dead-code deletion to `28-71, 88-117, 236, 282-501` (`-294L`).
- `src-tauri/src/commands/mod.rs:512-531`: confirmed `load_app_settings` deserializes SQLite JSON via `serde_json::from_str::<AppSettings>(&r)` and falls back to `default_app_settings()` on error.
- `src-tauri/src/pdf_bridge.rs:653-665, 725-751`: confirmed `MacOsPdfBridge::render_tile` implements required `NativePdfBackend::render_tile` trait method and existing `#[cfg(not(target_os = "macos"))]` stub pattern.
- `crates/folio-core/src/core/db.rs:504-505, 757-774, 877-880, 1071-1072, 1106-1107, 1295-1299`: confirmed `DELETE FROM blocks_fts/blocks_trigram` and `block_id`/`content` column mismatches against `blocks`.
- `src-tauri/src/commands/ocr_accel.rs:945-951`: confirmed `is_math_char(ch, true)` at L946 triggers before `!(cjk > 120 && v.blocks.len() > 8)` at L951.

### 1.2 Patch Summary Across All 10 Consolidated Groups
1. **`CapabilityId::Postprocess` Upgrade Safety, 5th `ThemeMode` Default & 4 Core Files (`§§1.1, 2.2, 5.1, 5.2A, 5.5 B19, 6.1, 6.3A, 7.1, 7.3`)**:
   - Required raw `serde_json::Value` pre-scrubbing of `"postprocess"` in `service_hub.routes` and `custom_cloud_gateways[].capabilities` inside `load_app_settings` (`commands/mod.rs:512-531`) & `src-tauri/src/lib.rs:155-156` (+15L budgeted in `commands/mod.rs`), Wave 1–3 `save_settings` tolerance, and a v0.2.0-JSON upgrade regression test.
   - Added 5th `ThemeMode::Dark -> System` default (`crates/folio-core/src/core/types.rs:184`) to §5.2A & Wave 4.
   - Moved `core/types.rs` (`-2`), `core/mod.rs` (`+4`), `engine/mod.rs` (`-1`), and `lib.rs` (`-10`: Track B `-4`, Track C `-6`) into explicit rows in §6.3A and added directory prefixes to the remaining 4 unchanged Core files (`core/secrets.rs`, `engine/mcp.rs`, `core/protocol_util.rs`, `providers/mod.rs` = `1,205`).
2. **SQLite v5 External-Content FTS5 Migration Safety (`§4 #2, §7.1 Wave 3, §7.3`)**:
   - Renamed virtual table columns in migration v5 to `blocks_fts(id UNINDEXED, book_id UNINDEXED, page_idx UNINDEXED, tokenized_text, content='blocks', content_rowid='rowid', tokenize='unicode61')` and `blocks_trigram(id UNINDEXED, book_id UNINDEXED, page_idx UNINDEXED, text, content='blocks', content_rowid='rowid', tokenize='trigram')` (preserving 0-based column index `3` for `rag.rs:662`).
   - Required updating `block_id -> id` at `db.rs:770, 773, 877-880, 1071-1072, 1295-1299`, replacing illegal `DELETE FROM blocks_fts/blocks_trigram` (`db.rs:504-505, 758-762`) with atomic `AFTER INSERT`/`AFTER DELETE`/`AFTER UPDATE` SQLite triggers on `blocks` (executing FTS5 `'delete'` command and covering `ON DELETE CASCADE`), and adding `delete_book` + `replace_page_blocks` + `VALUES('integrity-check')` regression tests.
3. **`B13` Library Parse Progress & Cancel Sync (`§5.4 #2, §5.5 B13, §6.2, §7.1 Wave 4`)**:
   - Explicitly acknowledged `parse_worker.rs:15-20, 277-298` emits `"parse-job-updated"` only on `finish_lease()` without `job_id` and `workspace.rs:1414` emits nothing.
   - Replaced 2s/8s idle polling with calling `ipc.listParseJobs()` on mount, immediately after `importBook`/`reparsePage`/`cancelParseJob`, AND on `250ms`-throttled `"parse-job-updated"` events (keeping `parse_worker.rs` untouched and preserving immediate progress bar + cancel `job.id`).
4. **`NativePdfBackend::render_tile`, Linux CI Stubs, Narrowed `memory_guard.rs`, Wave Ordering & Full Test Migration Checklist (`§3.3, §3.7, §6.1, §6.3A, §7.1, §7.3`)**:
   - Re-implemented `MacOsPdfBridge::render_tile` (`pdf_bridge.rs:653`) via `folio_pdf_render_region_png` (preserving trait) + explicit `#[cfg(not(target_os = "macos"))]` stubs for `hardware_profile`, `vision_and_ink_image_bytes`, `crop_image_region_jpeg` (`pdf_bridge.rs` `-72 -> -50L`).
   - Narrowed `memory_guard.rs` deletion to `28-71, 88-117, 236, 282-501` (`-294L`), preserving lines `72-86` and replacing L591 `self.current_used_mb()` with `0`.
   - Pulled `core::env_paths` into Wave 2; paired `bench.rs` IPC deletion with Wave 1 `SystemToolsSection.tsx`/`ipc.ts` benchmark UI deletion; kept Wave 1–3 compatibility shims for `"FOLIO_CANCELLED"` + legacy cancel string and `"postprocess"`.
   - Added an explicit **Waves 1–4 Test & Static-Guard Migration Checklist** table in §7.1 covering `ocr_cases_integration.rs:5, 385`, `perf_bench.rs:17, 279, 283`, `pdf_bridge.rs:946-956`, `postprocess.rs:2216`, `challenger_regressions.rs:997-1041`, `engine_config.rs:277, 299`, `proxy_gateway_translate_integration.rs:27, 1703`, `db.rs:1295-1299`, `presets.rs:421`, `challenger.regressions.test.tsx:2713` (`db_cmd!` regex or thin wrappers), `challenger.regressions.test.tsx:2821` (`copy.ts` read), `App.test.tsx`, `ServiceHub.test.tsx`, `SetupDialog.test.tsx`, `ReaderFlow.test.tsx`, and `i18n.test.tsx`.
5. **Phase 2 Pure VLM Autoregressive Physics Correction (`§1.1, §1.2, §3.5B, §7.1`)**:
   - Revised Phase 2 Pure VLM 6-slot `OvisOCR3-5bit-mlx` to honest **`~4.20–5.50 s` (`2.1×–2.8×`)**, explicitly citing Case `01`'s `486`-token sequential decode floor (`486 / (145–160) = 3.04–3.35 s` + `>= 1.2–2.0 s` ViT/prefill), single-stream `mlx-swift-lm` batching caveat, `PaddleOCR-VL-1.8` 0.3B decoder note (`mlx-swift-lm#101`), and clarifying that 5×+ speedup comes from the **3-Stage ANE + Selective-Crop pipeline**.
6. **Honest Case `03`, `04`, `06`, `mineru_local` & Exact §3.5A/B Sums (`§1.1, §3.1, §3.4, §3.5A, §3.5B, §3.7`)**:
   - Kept a ~45L deterministic Stage 0 fast-path for closed orthogonal vector grids in `ocr_accel.rs` (`-646 -> -601L`), preserving Case `04` at `~6 ms` (routing only borderless/3-line booktabs tables to Vision ANE).
   - Updated Case `03` to `~420 ms` (`380–500 ms`), Case `06` Ph1 to `~620 ms` (`550–700 ms`) / Ph2 to `~280 ms` (`240–320 ms`), and `70.6% -> 70.5%` (`70.49%`).
   - Re-summed §3.5A to exact totals: Baseline **`5,033.5 ms`** (6 exact logged cases `4,252.7 ms` + `05/07/08/09` remainder `780.8 ms` from `OCR_BENCHMARK.md:53`'s `241.1 ms/p` 6-ANE mean), Phase 1 **`1,946 ms`** (band `~1.85–2.20 s` / `2.3×–2.7×` seq, `~1.35–1.65 s` / `3.0×–3.7×` pipelined), Phase 2 **`1,451 ms`** (band `~1.35–1.60 s` / `3.1×–3.7×` seq, `~0.95–1.20 s` / `4.2×–5.2×` pipelined).
   - Cited BOTH cold (`16.47 s`, incl. `3.36 s` init) and warm (`12.88 s`) `mineru_local` baselines; set honest Ph1 `basic_auto` `~2.40–2.90 s` (`4.5×–5.4×` warm / `5.7×–6.9×` cold) and `basic_ocr` `~3.00–3.80 s` (`5.1×–6.5×`); removed unsupported Ph2 speedup on mutually-exclusive `mineru_local`.
7. **Layout Normalizer, 2-Col PDF Fusion, Case `02`/`11`/`17` & 16 GB RAM Consistency (`§1.2, §3.1, §3.2, §3.3, §3.4, §3.5C, §3.6B, §3.7, §7.1, §7.2`)**:
   - Replaced `237L` `repair_prose_into` with ~75L code/URL/identifier-safe CJK punctuation normalizer (`postprocess.rs` `-1,281 -> -1,251L`), keeping `challenger_regressions.rs:997-1041` & Case `08` `70/70` KeyTerms green and fixing Case `16` examples (`调用(x, y)函数`, `配置地址:https://folio.app/v2:8080`).
   - Replaced `selectionsByLine()` + `IoA >= 0.5` with `folio_pdf_extract_texts_json` (`page.selection(for: rect)`, `FolioPdfBridge.swift:260-273`).
   - Cited BOTH `ocr_accel.rs:946` (`is_math_char` on `∈`/`λ`/`θ`) and `ocr_accel.rs:951` (`cjk > 120 && blocks > 8`) for Case `02`.
   - Hardened Case `11` (`split_cjk_indented_paragraphs` anchored to column/page body left margin + short-line ending) and Case `17` (`vImage` local adaptive background subtraction via box-blur difference / morphological contrast).
   - Reconciled 16 GB RAM: locked `mineru_local` Torch MPS `max_concurrent_windows = 1` on 16 GB when `tier >= Standard` with `PYTORCH_MPS_HIGH_WATERMARK_RATIO=0.45`/`LOW=0.35` (overriding `mineru.rs:375`'s `0.7` = `11.2 GB`), documented `--cache-ram 512` long-book `ovis_ocr3` RSS (`~2.30–2.55 GB`), and updated Wave 5 / §7.2 RSS gate to `< 2,750 MB`.
8. **MDX `record_end`, Zero-Crate `std` Scanning, React Compiler & `CGContext` (`§3.3, §4 #4/#5/#6, §7.3`)**:
   - Specified lazy `record_end` resolution (next strictly greater offset in block `k` or peek first key of block `k+1`) + MDict NUL sentinel (`0x00`/`0x00 0x00`) in `read_record_text` + non-monotonic fallback (`dict.rs` Track D `+10 -> +15L`).
   - Replaced `memchr` with `std` byte-slice scanning (`as_bytes().iter().position(|&b| b == b'<' || b == b'&')`).
   - Acknowledged `babel-plugin-react-compiler` (`vite.config.ts:31`) and highlighted the 3 compiler-unsolved wins in §4 #4.
   - Clarified Stage 1 uses `CGContext` → `CGImage` + in-place `vImage_Buffer` over `ctx.data`, reserving `CVPixelBuffer` for Phase 2 Core ML / Core AI interop.
9. **UI/UX & macOS Native Shell Fixes (`§5.2B, §5.3, §5.4, §5.5, §7.3`)**:
   - Eliminated the `52px` collapsed sidebar option; strictly `0px` focus mode (`pl-[78px]`) or `>= 78px` icon rail (`pl-0`).
   - Updated WCAG 2.1 AA tokens: Light `--folio-ink-muted: #6B655E` (`5.47:1`/`5.10:1`), Dark `--folio-ink-muted: #918E88` (`5.38:1`/`4.86:1`), Light `--folio-warn: #9A5712` (`5.32:1`/`4.97:1`).
   - Hardened `B9` (`EpubSandbox`): `styleRef.current` initial CSS defaults in `srcDoc` + `onLoad`/`ready` handshake + `e.source === window.parent` + finite-number/enum allowlist + parent shortcut allowlist.
   - Hardened `B8`: desktop Tauri image region crop routes through Swift/Rust `folio_image_crop_jpeg` IPC (zero WKWebView CORS risk, `protocol.rs` untouched; `<canvas>` web preview only).
   - Hardened `B16` / Menu: `isEditableElement(document.activeElement)` check inside `"folio-menu-action"` for `toggle-companion`, skip menu-owned JS `keydown` under `isTauriRuntime()`, unified `⌘1`–`⌘4` (removed `⌘\` drift).
   - Hardened `B2` (top-of-`ask_companion` `CancellationToken` + RAII `SlotGuard` + pre-`db.upsert_conversation` `workspace.rs:2857` re-check) and fixed `B17` `"矿工 OCR"` citation to `src-tauri/src/commands/workspace.rs:2125`.
10. **Exact Arithmetic & Formatting Hygiene (`§§1.1, 2.1, 2.2, 3.5A, 3.5B, 3.7, 6.1, 6.3A, 6.3B, 7.2`)**:
    - Fixed §2.1 `+39 内联` → `+37 内联` (verified `37/41` Rust prod files on disk).
    - Reconciled §1.1 row 4 Gross Add (`+2,056`) and net figures with §2.2 & §6.3A/B to exact integers:
      - Phase 1 Unconditional Prod: `44,400 -> 37,461` (`-6,939` / `-15.63%`; Gross Del `-8,995`, Gross Add `+2,056`); Total Codebase: `80,893 -> 69,246` (`-11,647` / `-14.40%`).
      - Phase 1 + Conditional Pool (`-550` prod / `-450` test): Prod `44,400 -> 36,911` (`-7,489` / `-16.87%`); Total: `80,893 -> 68,246` (`-12,647` / `-15.63%`).
      - Phase 1 + Phase 2 Opt-In (`+315` prod): Unconditional `-6,624` (`-14.92%`) / Conditional `-7,174` (`-16.16%`).
      - Pure OCR/PDF Core (`10,899L`): `-2,309 - 387 = -2,696L` (`-24.74%`); Frontend Prod (`13,977L`): `-3,287L` (`-23.52%`).

### 1.3 Automated Self-Verification Output (Verbatim)
Executed `git status --short` + comprehensive Python verification suite in `/home/antigravity/iF2007/folio-mac`:
```text
$ git status --short
(empty — exit code 0)

Existing repo paths verified: 88 (plus 12 planned [NEW])
File:line citations verified in-bounds: 190/190
Rust inline test files verified on disk: 37/41
§3.5A exact sums: base=5033.5 ms, ph1=1946 ms, ph2=1451 ms
§3.7 exact sums: base=13304, Ph1_A=-2309, Ph2=+315
§6.3A exact sums: base=30392, tracks=[-2309, -1112, -526, 125, 170], target=26740, net=-3652
§6.3B exact sums: base=14008, target=10721, net=-3287
Full-stack exact sums: 44400 -> 37461 (-6939, -15.63%)
Total plan lines: 646
VERDICT: 100% PASS (0 errors)
```
WCAG 2.1 relative-luminance contrast verification (exact formula):
- Light `--folio-ink-muted` (`#6B655E`): `5.47:1` on `#FAF9F6`, `5.10:1` on `#F3F1EC` (`PASS >= 4.5:1`)
- Dark `--folio-ink-muted` (`#918E88`): `5.73:1` on `#121214`, `5.38:1` on `#18191C`, `4.86:1` on `#212227` (`PASS >= 4.5:1`)
- Light `--folio-warn` (`#9A5712`): `5.32:1` on `#FAF9F6`, `4.97:1` on `#F3F1EC` (`PASS >= 4.5:1`)

---

## 2. Logic Chain

1. Every Critical, Major, High, Medium, Minor, and Polish finding across all 5 Iteration-1 reports was mapped into 10 concrete patch groups and verified directly against the underlying Rust/Swift/TS source files (Obs §1.1).
2. Applying the technical fixes introduced small, honest LOC adjustments (`ocr_accel.rs` `+45L` kept for Case `04` closed vector grid, `postprocess.rs` `+30L` for ~75L safe CJK normalizer, `pdf_bridge.rs` `+22L` for `render_tile` delegation + Linux CI stubs, `commands/mod.rs` `+15L` for v0.2.0 `"postprocess"` JSON scrubber, `memory_guard.rs` `+15L` preserving live lines `72-86`, `dict.rs` `+5L` for cross-block `record_end` + NUL sentinel, plus explicit deltas for the 4 moved Core files `types.rs` `-2`, `core/mod.rs` `+4`, `engine/mod.rs` `-1`, `lib.rs` `-10`). All of these were propagated consistently through §§1.1, 2.2, 3.7, 6.1, 6.3A, 6.3B, and 7.2 so zero double-counting or drift exists (Obs §1.2 & §1.3).
3. Automated Python verification confirmed 190/190 `file:line` spans in-bounds, 88 existing + 12 `[NEW]` paths valid, 37/41 Rust inline test files exact, 100% exact integer sums across §§2.1, 2.2, 3.5A, 3.7, 6.1, 6.3A, 6.3B, 7/7 WCAG 2.1 AA checks >= 4.5:1, all 30 bugs (`B1`–`B30`) and 17 OCR cases (`01`–`17`) present, 0 stale leftovers, and empty `git status --short` (Obs §1.3).

---

## 3. Caveats

- Plan-only mode on a Linux x86_64 host: no tracked repository files were modified, and macOS Apple Silicon M5 runtime latency projections remain transparently tagged `[模型/带宽推导预估，需 M5 真机验证]` for Wave 0 / Wave 5 live hardware verification.

---

## 4. Conclusion

`/home/antigravity/iF2007/folio-mac/.agents/teamwork/orchestrator_main_gen2/ONESHOT_OPTIMIZATION_PLAN.md` (646 lines) has been revised in place to resolve 100% of all Iteration-1 findings across all 5 verification reports with exact integer arithmetic, upgrade/migration safety, M5+ autoregressive physics honesty, WCAG 2.1 AA compliance, complete Rust/Vitest test-migration coverage, and a 100% clean repository working tree. Ready for Iteration 2 verification gate.

---

## 5. Verification Method

From `/home/antigravity/iF2007/folio-mac`:
1. Run `git status --short` — confirm empty output (zero repository files modified outside `.agents/teamwork/`).
2. Inspect `/home/antigravity/iF2007/folio-mac/.agents/teamwork/orchestrator_main_gen2/ONESHOT_OPTIMIZATION_PLAN.md` across §§1–7 to verify all 10 patch groups (#1–#10).
3. Re-run an independent Python table/LOC/path/WCAG verifier over `ONESHOT_OPTIMIZATION_PLAN.md` to confirm:
   - `190/190` `file:line` citations in-bounds, `88` existing + `12` `[NEW]` paths valid, `37/41` inline test files exact.
   - §3.5A sums: `5,033.5 ms` baseline, `1,946 ms` Phase 1, `1,451 ms` Phase 2.
   - §3.7 (`13,304`, `-2,309`, `+315`), §6.3A (`30,392 -> 26,740`, `-3,652`, tracks `[-2309, -1112, -526, +125, +170]`), §6.3B (`14,008 -> 10,721`, `-3,287`), §2.2 (`44,400 -> 37,461`, `-6,939`, `-15.63%`; conditional `36,911`, `-7,489`, `-16.87%`) all reconcile to the exact integer against disk prod LOC.
   - **Invalidation Conditions**: Any modification to tracked repository source files or unverified edits to `ONESHOT_OPTIMIZATION_PLAN.md`.
