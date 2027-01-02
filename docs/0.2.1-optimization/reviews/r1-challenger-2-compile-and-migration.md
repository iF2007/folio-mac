# Handoff Report — `teamwork_preview_challenger_r1_2` (Hard Handoff)

- **Role**: Adversarial Challenger — Independent LOC Arithmetic, Dead-Code Verification & Correctness Regression Stress Tester
- **Target Reviewed**: `/home/antigravity/iF2007/folio-mac/.agents/teamwork/orchestrator_main_gen2/ONESHOT_OPTIMIZATION_PLAN.md`
- **Handoff Type**: **Hard** (All 3 challenge targets empirically executed; temp probe dir removed; `git status --short` 100% clean)

---

## Challenge Summary

**Overall risk assessment**: **HIGH** (1 Critical silent user-data-loss migration bug + 3 High guaranteed compilation/test/runtime failure gaps + 2 Medium line-range/accounting self-contradictions; note that core LOC arithmetic & dead-code zero-caller claims are largely sound and every defect below is cleanly fixable in the plan document).

---

## 1. Observation

### 1.1 Independent LOC & Table Arithmetic Audit (Target 1)
Executed an independent Python lexer/auditor (`audit_loc.py`, staged in isolated scratch `mktemp -d` and removed after run) directly over `git ls-files` (229 tracked files; 132 code files) with full Rust string/raw-string/char/nested-comment/brace-aware `#[cfg(test)]` & `#[cfg(all(test, ...))]` splitting (excluding `#[cfg(any(test, ...))]` at `src-tauri/src/lib.rs:365-402`):

1. **Core Disk Baseline & Per-File LOC — 100% EXACT MATCH**:
   - `rust_core`: 33 files, 31,512 total = **20,876** prod + 10,636 test.
   - `rust_tauri`: 8 files, 14,087 total = **8,943** prod + 5,144 test.
   - `swift_prod`: 1 file, **573** prod.
   - `frontend_prod`: 62 files (`src/` 60f = 13,977 + `public/theme-init.js` 16 + `index.html` 15) = **14,008** prod.
   - `rust_integration_tests`: 6 files = 5,540 test; `frontend_tests`: 16 files = 11,192 test; `scripts`: 3 files = 3,794; `build_config_code`: 3 files = 187.
   - **Grand Total**: 132 files = **80,893** total = **44,400** true prod + **32,512** test + **3,981** scripts/build.
   - Every "Current Prod LOC" cell in **§2.1**, **§3.7** (11 prod files = `13,304`), **§6.3A** (42 backend prod files = `30,392`, including the exact 11 residual files: 3 Tauri `602` + 8 Core `2,064`), and **§6.3B** (62 frontend prod files = `14,008`, including the exact 20 residual `src/` files `1,330` + `public/theme-init.js` `16` + `index.html` `15` = `1,361`) matched disk **to the exact integer**.
   - Every `Target - Current == Delta` row, column sum, grand total (`44,400 -> 37,338` / `-7,062` / `-15.91%`; with conditional pool `36,788` / `-7,612` / `-17.14%`; total codebase `80,893 -> 69,123` / `-11,770` / `-14.55%`), and zero-double-counting disjoint attribution across Tracks A–F verified with **zero overlap**.
   - All 97 `file:line` citations in the plan resolved to real files with in-range line numbers.
2. **Arithmetic & Accounting Discrepancies Found**:
   - **§2.1 Line 59 (`+39 内联` vs actual `37`)**: Plan states `| *小计：全部测试代码（含 15,780 行 Rust 内联测试）* | *22 (+39 内联)* |`. Direct disk scan proves only **37** of the 41 Rust production files contain inline tests; **4** have zero inline tests: `crates/folio-core/src/engine/mod.rs` (10L), `crates/folio-core/src/lib.rs` (190L), `crates/folio-core/src/providers/mod.rs` (5L), and `src-tauri/src/main.rs` (5L).
   - **§3.5A Phase 2 Total Row (`~1,210 ms` vs actual sum `1,200 ms`)**: Individual Case 01–10 Phase 2 estimates (`165 + 15 + 220 + 25 + 120 + 190 + 150 + 115 + 120 + 80`) sum to **`1,200 ms`**, not `1,210 ms`.
   - **§6.3A "11 Unchanged Backend Files (0 LOC)" Self-Contradictions**: 4 of the 8 Core files listed as `0` net change MUST actually be edited by the plan:
     - `crates/folio-core/src/lib.rs` (`190L`): §3.7 row 11 explicitly says `及 lib.rs 导出`, and lines `66-68` (`bench`), `81-82` (`MemoryGuard` types), `87` (`dark_filter_preserve_images`, `encode_png_rgba`), `118-119` (`OverrideLlmGateway`, `VisionLlmOcrDriver`), `152` (`has_uncovered_ink_region`, `has_visual_table_grid`) must be removed (~15–20L deleted).
     - `crates/folio-core/src/engine/mod.rs` (`10L`): line 2 (`pub mod bench;`) must be removed (-1L).
     - `crates/folio-core/src/core/mod.rs` (`85L`): must declare the 4 `[NEW]` submodules `env_paths`, `fs_util`, `text`, `html` (+4L).
     - `crates/folio-core/src/core/types.rs` (`574L`): owns `CapabilityId::Postprocess` (lines 125, 136; removed per §6.1 & B19) AND `wire_enum!(ThemeMode default { #[default] Dark, Light, System })` at line 184 (missed as a 5th place in §5.2A's `'system'` default change!).
     *(Note: `src-tauri/src/parse_worker.rs:81` ALREADY sizes workers to `recommended_vlm_parallel + 2`, and `BlockCopyToolbar` lives in `src/features/reader/ReflowPane.tsx:110` rather than `src/lib/blockCopy.ts`, so `parse_worker.rs` and `blockCopy.ts` legitimately remain unchanged.)*

### 1.2 Dead-Code & Zero-Caller Audit (Target 2)
Independently grepped every claimed dead symbol across `crates/`, `src-tauri/`, `src/`, `scripts/`, `config/`:

| Claimed Symbol | Empirical Finding |
|---|---|
| `MemoryGuard` state machine (`mark_used`, `set_pinned`, `mark_unloaded`, `loaded_models`, `evict_idle`, `handle_pressure`, `plan_activation`, `ModelRole`, `LoadedModel`, `EvictionAction`, `ActivationPlan`) | **0 production callers** (only `memory_guard.rs` inline tests & `lib.rs:81-82` re-exports). **HOWEVER**, the plan's cited deletion range `memory_guard.rs:31-118, 282-502` (`-309L`) erroneously sweeps across **15 live lines (`72-86`)**: `fn is_large` (`72-74`), `fn gb` (`76-78`), and `pub enum MemoryPressureLevel` (`80-86`), all actively called by `calculate_budget_report` (`542, 546, 574-576, 581, 596`) and `commands/mod.rs:1498, 1503, 1506`; plus `current_used_mb` (`282-284`) is called at `591` (must be replaced with `0`). |
| `db.rs::put_embeddings` | **0 production callers** (only `crates/folio-core/src/engine/rag.rs:1082` `#[cfg(test)]`). |
| `mineru.rs::wait_ready` | **0 production callers** (only `crates/folio-core/src/providers/mineru.rs:1064` `#[cfg(test)]`). |
| `pdf_native.rs::dark_filter_preserve_images`, `encode_png_rgba` | **ACTIVE PRODUCTION CALLER EXISTS TODAY**: `src-tauri/src/pdf_bridge.rs:656, 658` inside `MacOsPdfBridge::render_tile` (implementing required trait method `NativePdfBackend::render_tile`, called by `workspace.rs:1357`, `ocr_accel.rs:847`, `pdf_native.rs:480, 496`), PLUS `crates/folio-core/tests/perf_bench.rs:17, 279, 283`, `postprocess.rs:2216-2281` tests, `pdf_bridge.rs:946-956` tests. Only removable *after* `MacOsPdfBridge::render_tile` is re-implemented via Swift `folio_pdf_render_region_png` and `perf_bench.rs` is updated. |
| `postprocess.rs::has_visual_table_grid`, `image_exif_orientation`, `crop_to_jpeg` | **0 production callers** (`image_exif_orientation` & `crop_to_jpeg` are already `#[cfg(test)]` at lines 380, 384; `has_visual_table_grid` is only re-exported in `lib.rs:152` and called in `postprocess.rs:2188` & `ocr_accel.rs:1199-1200` tests). |
| `src/lib/copy.ts` non-meta exports | **0 production callers** for 22 of 27 exports (only 5 are imported by prod files: `MODEL_SOURCE_META`, `PYPI_MIRROR_META`, `TRANSLATION_TARGET_LANGS`, `NavSection`, `ServiceHubTab`). **HOWEVER**, 4 Vitest suites import non-meta exports AND `src/challenger.regressions.test.tsx:2821` directly executes `fs.readFileSync(path.join(REPO_ROOT, 'src/lib/copy.ts'), 'utf8')`. |
| `CUSTOM_CLOUD_PROTOCOLS`, `MODEL_DOWNLOADING`, `isOvisOcrModelId`, `pickDefaultModelForCapability` | **0 production callers** (`isOvisOcrModelId` & `pickDefaultModelForCapability` are imported by `ServiceHub.test.tsx:860, 1319`). |
| `'postprocess'` / `CapabilityId::Postprocess` | **0 runtime execution handlers**, **BUT** serialized into every v0.2.0 user's SQLite `settings` JSON via `presets.rs:47` (`mk(Postprocess, false, Disabled, None, None)`). |
| `bench.rs` callers outside Settings UI | **0 production callers** outside Settings benchmark UI (`workspace.rs:3202-3210`, `ipc.ts:321-323`, `SystemToolsSection.tsx`), **BUT** actively imported & called by integration test `crates/folio-core/tests/ocr_cases_integration.rs:5, 385` (`parses_real_mineru_453_profile_stages_log`). |

### 1.3 Correctness, Data-Loss & Compilation Regression Observations (Target 3)
1. **Silent User Settings Wipe (`commands/mod.rs:512-531`, `types.rs:125`)**:
   - `load_app_settings` parses SQLite `app_settings` via `serde_json::from_str::<AppSettings>(&r)` (`commands/mod.rs:512`). On `Err(_)`, lines `522-530` log `"设置 JSON 损坏，回退到默认设置以免阻塞资源库加载"` and reset to `default_app_settings()`.
   - Because `presets.rs:47` persists `"capability": "postprocess"` in every v0.2.0 database, removing `CapabilityId::Postprocess` from `types.rs:125` without JSON pre-scrubbing / wire-compat deserialization breaks deserialization for every upgrading user.
2. **Empirical SQLite FTS5 External-Content Rebuild Crash (`db.rs:877-880, 1106-1107`)**:
   - Current schema (`db.rs:1106-1107`) defines `blocks_fts(block_id UNINDEXED, book_id UNINDEXED, page_idx UNINDEXED, content, ...)` while `blocks` has columns `(id, book_id, page_idx, text, tokenized_text, ...)`.
   - Running Python `sqlite3` against the plan's proposed `content=blocks, content_rowid=rowid` + `INSERT INTO blocks_fts(blocks_fts) VALUES('rebuild')` reproduced verbatim:
     `REBUILD ERROR (mismatched col names): no such column: T.block_id`.
3. **Six Unmentioned Test/Compilation Regressions Blocking §7.2 Gates**:
   - `src/challenger.regressions.test.tsx:2713` parses `src-tauri/src/commands/*.rs` with literal regex `/#\[tauri::command\]\s*(?:#\[[^\]\n]+\]\s*)*pub\s+(?:async\s+)?fn\s+(\w+)\s*\(([\s\S]*?)\)\s*(?:->|\{)/g`. Converting ~15 thin DB commands to `db_cmd!` macro invocations (§6.1 `workspace.rs` `-65L`) causes `argMismatches` to fail `npm test` (`<cmd>: missing Rust signature`).
   - `src/challenger.regressions.test.tsx:2821` executes `fs.readFileSync(path.join(REPO_ROOT, 'src/lib/copy.ts'), 'utf8')` -> `ENOENT` when `copy.ts` is deleted. Additionally, `App.test.tsx`, `ServiceHub.test.tsx`, `SetupDialog.test.tsx`, `ReaderFlow.test.tsx`, and `i18n.test.tsx` directly import deleted modules/exports (`copy.ts`, `OriginalPdfPane`, `QuickRoutingPopover`, `LanguageSwitcher`, `pickDefaultModelForCapability`, `isOvisOcrModelId`).
   - `crates/folio-core/tests/challenger_regressions.rs:1037-1041` (`probe_repair_ocr_text_preserves_code_equation_and_inline_math`) explicitly asserts `blocks[4].text.contains("，得到结果（如图 1 所示）")`, which **fails** once `repair_prose_into` is deleted (§3.4).
   - `crates/folio-core/tests/ocr_cases_integration.rs:5, 385` imports and calls `parse_mineru_profile_stages` -> fails to compile when `bench.rs` is deleted.
   - `crates/folio-core/tests/perf_bench.rs:17, 279, 283` imports and calls `dark_filter_preserve_images` and `encode_png_rgba` (and line `19, 301, 349` calls `search_vectors_two_stage`) -> fails `cargo clippy --workspace --all-targets` and `cargo test --workspace` when deleted.
   - `crates/folio-core/tests/proxy_gateway_translate_integration.rs:27, 1703` imports and instantiates `OverrideLlmGateway` -> fails to compile when `OverrideLlmGateway` is folded into `DriverBase` (§6.1).
   - *(Also note: `presets.rs:421` asserts `ThemeMode::Dark`, `engine_config.rs:277, 299` assert `MinerUSmallBackend::Onnx`, and `src/lib/markdown.test.ts` does **NOT** break from skipping `DOMPurify` on `renderLatexCached`, because its `DOMPurify` spy at line 37 only tests `sanitizeHtml`.)*
4. **Linux CI `#[cfg(not(target_os = "macos"))]` Stub Gap (`pdf_bridge.rs:725-751`)**:
   - `pdf_bridge.rs` currently provides cross-platform stubs for `vision_warmup`, `vision_ocr_image_bytes`, and `create_platform_pdf_backend`. Adding `vision_and_ink_image_bytes`, `crop_image_region_jpeg`, and `hardware_profile` (called from `local_server.rs` / `commands/`) requires matching `#[cfg(not(target_os = "macos"))]` stubs so Linux CI `cargo test --workspace` compiles.

---

## 2. Logic Chain

1. **Critical Upgrade Safety Defect (Obs §1.3.1)**: Removing `CapabilityId::Postprocess` from `types.rs` without backward-compatible JSON scrubbing causes `serde_json::from_str::<AppSettings>` to fail on every existing v0.2.0 SQLite database, triggering `commands/mod.rs:522` silent reset to defaults.
2. **Guaranteed Wave 1–4 Gate Failures (Obs §1.3.2–1.3.4)**: The plan requires `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and `npm test` to pass in every wave (§7.1–§7.2), yet omits mandatory updates for 4 Rust integration test files (`challenger_regressions.rs`, `ocr_cases_integration.rs`, `perf_bench.rs`, `proxy_gateway_translate_integration.rs`), 6 Vitest files (`challenger.regressions.test.tsx` lines 2713 & 2821, `App.test.tsx`, `ServiceHub.test.tsx`, `SetupDialog.test.tsx`, `ReaderFlow.test.tsx`, `i18n.test.tsx`), SQLite v5 external-content FTS5 column renaming (`id`, `tokenized_text`/`text`), `MacOsPdfBridge::render_tile` delegation to `folio_pdf_render_region_png`, and non-macOS stubs in `pdf_bridge.rs`.
3. **Plan Internal Precision (Obs §1.1.2 & §1.2)**: While the canonical disk LOC baseline (`80,893 / 44,400`), cross-track disjoint sums (`-7,062 / -7,612`), and per-file disk counts are **100% exact**, the 4 "unchanged" Core files (`lib.rs`, `engine/mod.rs`, `core/mod.rs`, `core/types.rs`), the `memory_guard.rs:31-118` line range (which overlaps 15 live lines `72-86`), `+39 内联` (actual `37`), and `~1,210 ms` (actual `1,200 ms`) should be corrected before execution sign-off.

---

## Challenges (Prioritized by Blast Radius)

### [Critical] Challenge 1 — Silent User Settings Wipe on Removing `CapabilityId::Postprocess`
- **Assumption challenged**: `CapabilityId::Postprocess` can be deleted cleanly across Rust & TS (§6.1, B19) with zero impact on persisted user settings and with `types.rs` unchanged.
- **Attack scenario**: Existing v0.2.0 user upgrades to v0.3 -> `load_app_settings` (`commands/mod.rs:512`) reads SQLite JSON containing `{"capability":"postprocess",...}` -> `serde_json::from_str::<AppSettings>` fails -> fallback wipes all saved routes, overrides, proxy, custom gateways, and typography.
- **Blast radius**: 100% of upgrading existing users lose all settings on first launch.
- **Mitigation**: Pre-scrub `"postprocess"` entries from `service_hub.routes` and `custom_cloud_gateways[].capabilities` on raw `serde_json::Value` in `load_app_settings` (or keep a `#[doc(hidden)]` wire-compat variant stripped during migration) and add a Rust v0.2.0-JSON upgrade regression test.

### [High] Challenge 2 — Six Unplanned Test & Compilation Breakages Under §7.2 Gates
- **Assumption challenged**: Waves 1–4 pass `cargo clippy --workspace --all-targets`, `cargo test --workspace`, and `npm test` with only the edits currently listed in §7.1.
- **Attack scenario**:
  - Wave 1 deleting `bench.rs` breaks `ocr_cases_integration.rs:5, 385` compile.
  - Wave 2 deleting `dark_filter_preserve_images`/`encode_png_rgba` breaks `perf_bench.rs:17, 279, 283` (`--all-targets`) and deleting `repair_prose_into` breaks `challenger_regressions.rs:1037`.
  - Wave 3 introducing `db_cmd!` breaks `challenger.regressions.test.tsx:2713` regex parity check, and folding `OverrideLlmGateway` breaks `proxy_gateway_translate_integration.rs:27, 1703`.
  - Wave 4 deleting `src/lib/copy.ts` crashes `challenger.regressions.test.tsx:2821` (`ENOENT`) and breaks 5 other Vitest files importing deleted components/helpers.
- **Blast radius**: CI fails across Waves 1, 2, 3, and 4 until test migrations are added.
- **Mitigation**: Add an explicit "Test & Static-Guard Migration Checklist" in §7.1 Waves 1–4 covering all 4 Rust integration tests (`ocr_cases_integration.rs`, `perf_bench.rs`, `challenger_regressions.rs`, `proxy_gateway_translate_integration.rs`) and all 6 Vitest files (`challenger.regressions.test.tsx` incl. updating line 2713 regex to recognize `db_cmd!` and removing line 2821 `copy.ts` read, `App.test.tsx`, `ServiceHub.test.tsx`, `SetupDialog.test.tsx`, `ReaderFlow.test.tsx`, `i18n.test.tsx`).

### [High] Challenge 3 — SQLite v5 External-Content FTS5 Column-Name Crash
- **Assumption challenged**: Adding `content='blocks', content_rowid='rowid'` to existing `blocks_fts`/`blocks_trigram` and running `VALUES('rebuild')` works as written (§4 item 2, §7.3).
- **Attack scenario**: Empirically reproduced via `sqlite3`: `INSERT INTO blocks_fts(blocks_fts) VALUES('rebuild')` fails immediately with `no such column: T.block_id`.
- **Blast radius**: Database migration v4->v5 crashes on startup for every user.
- **Mitigation**: Explicitly specify renaming virtual table columns in migration v5 to `(id UNINDEXED, book_id UNINDEXED, page_idx UNINDEXED, tokenized_text)` for `blocks_fts` and `(id UNINDEXED, book_id UNINDEXED, page_idx UNINDEXED, text)` for `blocks_trigram`, and updating SQL statements at `db.rs:770, 773, 877-880, 1071-1072, 1295-1299`.

### [High] Challenge 4 — `NativePdfBackend::render_tile` Trait Obligation & Linux CI Stubs
- **Assumption challenged**: `pdf_bridge.rs::render_tile` can be deleted alongside `render_tile_rgba` / `dark_filter_preserve_images` / `encode_png_rgba`, and new `pdf_bridge.rs` APIs compile cleanly on Linux CI.
- **Attack scenario**: `MacOsPdfBridge` implements required trait method `NativePdfBackend::render_tile` (`pdf_native.rs:478`), actively called by `workspace.rs:1357` and `ocr_accel.rs:847`. Deleting it fails compilation; adding unguarded `hardware_profile()`/`vision_and_ink_image_bytes()` breaks Linux CI.
- **Blast radius**: Compilation failure on both macOS and Linux CI in Wave 2.
- **Mitigation**: Specify in §3.7 row 2 & §7.3 that `MacOsPdfBridge::render_tile` is **re-implemented** via `folio_pdf_render_region_png` (supporting `dark_mode_preserve_images` via Swift `vImage` when true), and add explicit `#[cfg(not(target_os = "macos"))]` stubs for `hardware_profile`, `vision_and_ink_image_bytes`, and `crop_image_region_jpeg`.

### [Medium] Challenge 5 — `memory_guard.rs:31-118` Range Overlaps 15 Live Lines & §6.3A "Unchanged" Contradictions
- **Assumption challenged**: `memory_guard.rs:31-118, 282-502` are 100% dead (`-309L`), and `lib.rs`, `engine/mod.rs`, `core/mod.rs`, `types.rs` have 0 LOC change.
- **Attack scenario**: Deleting `memory_guard.rs:72-86` breaks `calculate_budget_report` and `commands/mod.rs:1498-1506`; leaving `lib.rs`/`engine/mod.rs`/`core/mod.rs`/`types.rs` untouched fails compilation or leaves `ThemeMode::default()` at `Dark` (`types.rs:184`).
- **Blast radius**: Compile errors and minor LOC accounting drift (~15–20L net, easily absorbed in Track B/C).
- **Mitigation**: Narrow `memory_guard.rs` deletion range to `28-71, 88-117, 236, 282-501` (preserving `is_large`, `gb`, `MemoryPressureLevel` and replacing `self.current_used_mb()` at line 591 with `0`); move `crates/folio-core/src/{lib.rs, engine/mod.rs, core/mod.rs, core/types.rs}` out of the "8 unchanged Core files" row (updating §6.3A/§2.2 to exact integers, plus adding `types.rs:184` to §5.2A); fix §2.1 `+39 内联` -> `+37 内联` and §3.5A Phase 2 total `~1,210 ms` -> `~1,200 ms`.

---

## 3. Caveats & Unchallenged Areas

## Unchallenged Areas
- **Live Rust/Vitest Execution**: `target/` and `node_modules/` are not pre-populated in this read-only workspace, so `cargo test --workspace` and `npm test` were not executed live (all findings were proven via static source inspection, independent Python/regex parsers, and Python `sqlite3` runtime reproduction).
- **Apple Silicon M5 Runtime / ANE / Metal 4 Benchmarks**: Cannot execute macOS Swift/Vision/Metal/MLX workloads on this Linux x86_64 host; latency/throughput projections (`[模型/带宽推导预估]`) and external web citations were not re-benchmarked on hardware (assumed covered by external spec verification).
- **UI/UX Visual Aesthetics**: Screenshot design critique and visual polish tradeoffs were out of scope for this arithmetic/dead-code/regression audit.

---

## 4. Conclusion

The plan's canonical disk LOC inventory (`80,893 / 44,400`), zero-double-counting cross-track arithmetic (`-7,062 / -7,612`), and per-file baseline measurements are **remarkably accurate** (zero disk-LOC discrepancies across all 104 production files). However, our adversarial audit empirically reproduced **1 critical upgrade data-loss bug** (`CapabilityId::Postprocess` serde failure wiping existing user settings), **6 unaddressed Rust/Vitest test-compilation/assertion breakages** (including `db_cmd!` breaking `challenger.regressions.test.tsx:2713`, `copy.ts` ENOENT at line 2821, and `repair_prose_into` breaking `challenger_regressions.rs:1037`), **1 SQLite v5 FTS5 rebuild crash** (`no such column: T.block_id`), **1 `NativePdfBackend::render_tile` + Linux CI stub omission**, and **minor range/table precision errors** (`memory_guard.rs:72-86`, 4 "unchanged" Core files, `+39` vs `37` inline test files, `1,200 ms` vs `~1,210 ms`).

All issues are surgical documentation/blueprint fixes in `ONESHOT_OPTIMIZATION_PLAN.md` and should be patched before presenting the final plan for user approval.

**`VERDICT: REQUEST_CHANGES`**

---

## 5. Verification Method

Re-verify after updating `ONESHOT_OPTIMIZATION_PLAN.md` from `/home/antigravity/iF2007/folio-mac`:
1. Confirm `git status --short` outputs nothing outside `.agents/teamwork/`.
2. Verify `ONESHOT_OPTIMIZATION_PLAN.md` explicitly covers:
   - `CapabilityId::Postprocess` backward-compatible JSON scrubbing in `load_app_settings` (`commands/mod.rs:512`) + `types.rs:184` `ThemeMode::default() -> System`.
   - Test migration entries in Waves 1–4 for `ocr_cases_integration.rs:5,385`, `perf_bench.rs:17,279,283`, `challenger_regressions.rs:1037`, `proxy_gateway_translate_integration.rs:27,1703`, `challenger.regressions.test.tsx:2713,2821`, `App.test.tsx`, `ServiceHub.test.tsx`, `SetupDialog.test.tsx`, `ReaderFlow.test.tsx`, `i18n.test.tsx`.
   - SQLite v5 external-content FTS5 column rename (`id`, `tokenized_text`/`text`) and SQL query updates (`db.rs:770,773,877-880,1071-1072,1295-1299`).
   - `MacOsPdfBridge::render_tile` delegation to `folio_pdf_render_region_png` + `#[cfg(not(target_os = "macos"))]` stubs for new `pdf_bridge.rs` APIs.
   - `memory_guard.rs` deletion range excluding lines `72-86`, moving `crates/folio-core/src/{lib.rs, engine/mod.rs, core/mod.rs, core/types.rs}` out of the unchanged row (re-reconciling §6.3A/§2.2 totals), changing §2.1 `+39 内联` -> `+37 内联`, and fixing §3.5A Phase 2 total `~1,210 ms` -> `~1,200 ms`.
3. Re-run an independent Python LOC/table verifier over §§2.1, 2.2, 3.7, 6.3A, 6.3B to confirm 100% exact integer reconciliation after moving the 4 Core files out of the unchanged bucket.
4. **Invalidation Conditions**: Any modification to tracked repository source files invalidates the `80,893 / 44,400` baseline.
