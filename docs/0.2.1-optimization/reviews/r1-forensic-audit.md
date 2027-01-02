# Forensic Audit Report & Handoff — `teamwork_preview_auditor_r1_1` (Hard Handoff)

**Work Product**: `/home/antigravity/iF2007/folio-mac/.agents/teamwork/orchestrator_main_gen2/ONESHOT_OPTIMIZATION_PLAN.md` (631 lines, 117,398 bytes) + `/home/antigravity/iF2007/folio-mac/.agents/teamwork/teamwork_preview_worker_plan_r1/handoff.md` + repository working tree (`/home/antigravity/iF2007/folio-mac`)  
**Profile**: General Project (Plan-Only Whole-Project Audit; **Development Mode** inferred directly from `ORIGINAL_REQUEST.md` + explicit user anti-shortcut mandate `"不要做不正确的事情来达到这个数字"`)  
**Resolved Audit Scope (`<audit_paths>`)**: Whole-project read-only audit of `/home/antigravity/iF2007/folio-mac` (all 132 tracked code files across `crates/folio-core/`, `src-tauri/`, `src/`, `public/`, `index.html`, `scripts/`, `vite.config.ts`, `vitest.config.ts`, plus `docs/OCR_BENCHMARK.md`, `docs/screenshots/`, `tests/ocr_cases/`, `config/folio.yaml`, `package.json`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`) and plan deliverables under `.agents/teamwork/orchestrator_main_gen2/` and `.agents/teamwork/teamwork_preview_worker_plan_r1/`.  
**Handoff Type**: Hard  
**Verdict**: **CLEAN** (`AUDIT VERDICT: CLEAN`)

---

## Phase Results Summary

- **Check 1 — Plan-Only Repository Integrity & Pre-Populated Artifact Detection**: **PASS** — `git status --short -uall`, `git diff --stat`, and `git diff --cached --stat` are completely empty. Zero tracked or untracked source/data/result files were added or modified outside `.agents/teamwork/`. `.agents/teamwork/` contains strictly agent metadata markdown files. The sole `*.log` hit from `find -H` is `./tests/ocr_cases/golden/sample_profile_stages.log`, confirmed as a pre-existing committed test fixture via `git ls-files`.
- **Check 2 — Evidence, Citation, Benchmark & Canonical LOC Authenticity**: **PASS** — All **123/123 `file:line` citations** verified directly against source files on disk (0 missing files, 0 out-of-range line numbers; direct inspection confirmed every cited line matches its claimed symbol/bug/behavior). All **12 non-existent explicit paths** are explicitly marked planned `[NEW]` deliverables. Independent brace-aware Rust `#[cfg(test)]`/`#[cfg(all(test, ...))]` LOC parsing confirmed the canonical baseline (**132 files, 80,893 total LOC = 44,400 true prod + 32,512 test + 3,794 scripts + 187 build**) and every single row/column of Sections 2.1, 2.2, 3.7, 6.3A, and 6.3B to the exact integer. All committed M5 benchmark numbers match `docs/OCR_BENCHMARK.md`, `tests/ocr_cases/results/ovisocr3_v0.1.1_alpha4_m5.json`, and `tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json`. All dead-code claims verified empirically (0 production callers).
- **Check 3 — Anti-Cheating / No-Shortcut Audit**: **PASS** — Zero fixture overfitting (plan explicitly exposes `eval_ocr.py`'s `" ".join(ordered_prose)` blind spot and adds 7 harder real-world stress fixtures `11`–`17` + 4 structural graders); zero silent feature drops (controversial dead-path cuts isolated in Decision Gate 1 Conditional Pool `-550L`); zero double-counting or omitted additions (all `+1,980` gross additions debited cleanly; refuses to game `-20%` prod LOC); strict separation of `[M5实测基线]` vs `[模型/带宽推导预估，需 M5 真机验证]` with zero false claims of running builds/benchmarks in `/plan` mode.
- **Check 4 — Completeness Against `ORIGINAL_REQUEST.md`**: **PASS** — All 7 user requirements from `ORIGINAL_REQUEST.md` are substantively addressed in crisp technical Chinese without glossing over gaps or trade-offs.

---

## 1. Observation (Direct Empirical Evidence)

### 1.1 Check 1 — Repository Hygiene & Artifact Scan
Executed in `/home/antigravity/iF2007/folio-mac`:
```text
$ git status --short -uall
(empty — exit code 0)

$ git diff --stat
(empty — exit code 0)

$ git diff --cached --stat
(empty — exit code 0)

$ git log -n 5 --oneline
5884fc9 feat(startup): autoload selected local OCR engine and model (#29)
e586edd feat(ocr,ui): reparse full document by default, default to MinerU, tint follow-chat routes (#28)
39c1011 fix(pdf,services): restore paragraph layout, fix MinerU check UX, add route start checks, move managed ports to 471xx (#27)
c93daf7 feat(ui,docs): resize sidebars, sharpen tagline, and replace README screenshots (#26)
381e10e docs: add bilingual READMEs, English UI screenshots, and MIT LICENSE (#25)

$ git show -s --oneline f26e041 e586edd
f26e041 perf(folio): ANE-first Vision tables/lists, -55.8% app bundle size, -17.8% LOC & streamlined docs (v0.1.1-alpha.5)
e586edd feat(ocr,ui): reparse full document by default, default to MinerU, tint follow-chat routes (#28)

$ find -H '.' \( -name .git -o -name .venv -o -name venv -o -name node_modules -o -name __pycache__ -o -name .pytest_cache -o -name target \) -prune -o \( -type f -o -type l \) \( -name '*.log' -o -name '*result*' -o -name '*output*' \) -print
./tests/ocr_cases/golden/sample_profile_stages.log

$ git ls-files tests/ocr_cases/golden/sample_profile_stages.log
tests/ocr_cases/golden/sample_profile_stages.log
```
- `find -H '.agents' -maxdepth 4 -ls` confirmed `.agents/teamwork/` holds ONLY agent metadata markdown files (`ORIGINAL_REQUEST.md`, `PROJECT.md`, `ONESHOT_OPTIMIZATION_PLAN.md`, `GATE_STATUS.md`, `BRIEFING.md`, `DISPATCH.md`, `progress.md`, `handoff.md`) — zero source/test/data files.
- Temporary probe directories created under `${TMPDIR:-/tmp}/teamwork_probe.*` were deleted immediately after each run (`NO_TEMP_DIRS_REMAINING`).

### 1.2 Check 2 — Independent Canonical LOC & Cross-Table Reconciliation
Independent Python lexical scan of all `git ls-files` tracking files (excluding `#[cfg(test)]` and `#[cfg(all(test, ...))]` while preserving `#[cfg(any(test, all(target_os = "macos", not(debug_assertions))))]` at `src-tauri/src/lib.rs:365`):
- `crates/folio-core/src/**/*.rs`: **33 files**, **31,512 total**, **20,876 prod**, **10,636 test** (confirmed `memory_guard.rs` has `#[cfg(test)] mod tests {` at L864 of 1,072 -> `863` prod / `209` test).
- `src-tauri/src/**/*.rs`: **8 files**, **14,087 total**, **8,943 prod**, **5,144 test** (confirmed `pdf_bridge.rs` has `#[cfg(all(test, target_os = "macos"))]` at L81–82 (2 lines) and L753–1438 (686 lines) -> `688` test / `750` prod).
- `src-tauri/swift-bridge/FolioPdfBridge.swift`: **1 file**, **573 prod**.
- `frontend_prod` (`src/` 60 non-test files `13,977` + `public/theme-init.js` `16` + `index.html` `15`): **62 files**, **14,008 prod**.
- `crates/folio-core/tests/*.rs`: **6 files**, **5,540 test**.
- `frontend_tests` (`src/**/*.test.*` + `src/test/*`): **16 files**, **11,192 test**.
- `scripts/` (`eval_ocr.py`, `generate_ocr_cases.py`, `verify_local_mac.sh`): **3 files**, **3,794 LOC**.
- `build_config_code` (`src-tauri/build.rs` `99`, `vite.config.ts` `69`, `vitest.config.ts` `19`): **3 files**, **187 LOC**.
- **GRAND TOTAL**: **132 files**, **80,893 total LOC** = **44,400 true prod** + **32,512 test** + **3,981 scripts/build** (0 code files missed in "other").

Exact table arithmetic checks (0 row errors, 0 column errors, 0 percentage mismatches across 22 ratios):
- **§6.3A Backend 38 table rows (42 existing -> 46 target files)**: `base=30,392`, `A=-2,406`, `B=-1,125`, `C=-534`, `D=+120`, `E=+170`, `target=26,617`, `net=-3,775 (-12.42%)` — **EXACT**.
- **§6.3B Frontend 62 existing -> 61 target files**: `Delete 7f = 890 -> 0 (-890)`, `New 6f = 0 -> 1,071 (+1,071)`, `Shrunk 25f = 10,431 -> 6,798 (-3,633)`, `Grown 8f = 1,326 -> 1,491 (+165)`, `Unchanged 22f = 1,361 -> 1,361 (0)` -> `14,008 -> 10,721 (-3,287 / -23.47%; src/ 60f: 13,977 -> 10,690, -23.52%)` — **EXACT**.
- **§2.2 Master Disjoint Budget**: `-2,406 - 1,125 - 534 + 120 + 170 - 3,287 = -7,062 (-15.91%)`; Gross Del `-9,042` + Gross Add `+1,980` = `-7,062`; Total codebase `80,893 - 11,770 = 69,123 (-14.55%)`; w/ Conditional Pool (`-550` prod / `-450` test): `44,400 -> 36,788 (-7,612 / -17.14%)`, total `68,123 (-15.79%)`; Pure OCR/PDF Core (`13,304 - 2,405 non-OCR workspace = 10,899`): Track A `-2,406` + OCR Track B (`-33 - 36 - 143 - 55 - 35 - 85 = -387`) = `-2,793 (-25.63%)` — **EXACT**.

### 1.3 Check 2 — Citation, Benchmark & Dead-Code Spot/Full Verification
- **File:Line Citations**: Programmatic extraction found **123 `file:line` citations** across `ONESHOT_OPTIMIZATION_PLAN.md`. **123/123 resolved on disk and within line bounds**. Key direct source verifications:
  - `FolioPdfBridge.swift:182-201` (`encodeJpegRegion` encodes JPEG at L195 before calling `runVisionOcr` at L198) and `L421` (`is_bold: false` hardcoded).
  - `src-tauri/src/commands/ocr_accel.rs:951` (`!(cjk > 120 && v.blocks.len() > 8)`) and `L1042-1051` (`has_vision_ink_conflict(&img_bytes, ...)`).
  - `crates/folio-core/src/providers/local_server.rs:544` (`pick(&mmprojs, "bf16")`) and `L644-645` (`-ctk q8_0`, `-ctv q8_0`).
  - `crates/folio-core/src/providers/ocr/vlm.rs:96` (`min_image_tokens = 256`) and `L458-487` (`parse_region_crop` sends `OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT` with `1024` tokens).
  - `src-tauri/src/commands/workspace.rs:2006-2025` (`if profile.protocol == ProviderProtocol::LocalVlmOcr` gates `try_vision_ane_fast_path`), `L2102-2106` (`read_book_src` full PDF upload for local MinerU), `L2125` (`"矿工 OCR 响应未包含目标页。"`), `L2621-2656` (`try_embed_query`), `L2771` (hardcoded Chinese companion system prompt), `L2830` (`CancellationToken::new()` uncancelable stream).
  - `crates/folio-core/src/providers/ocr/postprocess.rs:58` (`mod macos_imageio`), `L1373-1421` (`repair_prose_into` ASCII->fullwidth rewrite with `O(N²)` `out.chars().rev()`).
  - `crates/folio-core/src/core/db.rs:10` (`CURRENT_SCHEMA_VERSION = 4`), `L647` (`put_embeddings`), `L1106-1107` (standalone `blocks_fts` & `blocks_trigram`).
  - `scripts/eval_ocr.py:225-284` (`hyp_prose_norm = normalize_text(" ".join(ordered_prose))`).
  - Frontend/config citations: `package.json` (`@base-ui/react ^1.10.0`, `react-resizable-panels ^4.28.1`, `react 19.3.1`), `src-tauri/Cargo.toml:18` (`tauri = "2.13.1"`), `src-tauri/tauri.conf.json:19-26` (`minWidth: 960`, `titleBarStyle: "Overlay"`, `trafficLightPosition: {x: 14, y: 24}`), `src-tauri/src/lib.rs` (zero `tauri::menu::Menu`, zero `window-frame.json`), `config/folio.yaml:9,15` (`8,704 MB`, `small_backend: onnx`), `ReflowPane.tsx:89,222,310`, `ServiceHub.tsx:494,957,1086`, `CommandPalette.tsx:108` (`books.slice(0, 8)`), `CustomCloudGatewayFields.tsx:9` (`'postprocess'`), `SystemToolsSection.tsx:252-312` (benchmark log paste `<details>`), `tooltip.tsx:6` (`TOOLTIP_DELAY_MS = 100`), `Sparkles` at exact 3 sites (`CompanionPanel.tsx:245`, `DictPopover.tsx:108`, `ReflowPane.tsx:89`), all 6 screenshots in `docs/screenshots/`, all 10 cases in `tests/ocr_cases/inputs/`.
- **M5 Benchmark Artifacts**:
  - `docs/OCR_BENCHMARK.md`: 4-Layer `Auto` `5.03 s` (`419.4 ms/p`, `MeanSim 0.9968`, `KeyTerms 70/70`, `TableF1 1.000`, `EqSim 0.972`), `Ocr` `12.20 s` (`1,016.8 ms/p`), per-case `01` `1,515.8 ms`, `02` `34.8 ms`, `03` `582.4 ms`, `04` `4.0 ms`, `06` `2,032.3 ms`, `10` `83.4 ms`, ANE mean `241.1 ms/p`, `Folio.app` `21.55 MiB`, `.dmg` `6.60 MiB`, `perf_bench` baselines (`hybrid_retrieve` `0.45 ms`, `search_vectors_two_stage` `0.33 ms`, `epub_extract_chapter_at` `0.17 ms/ch`, `mdx_lookup` `656,437/s` & `3.85 ms open`) — **EXACT**.
  - `tests/ocr_cases/results/ovisocr3_v0.1.1_alpha4_m5.json`: `concurrent_batch.total_wall_ms = 11807.99` (`984.0 ms/p`), `mean_decode_tok_s = 89.1`, Case `01`/`02` `prompt_ms = 937.3 / 1140.7`, Case `04` lines 416–441 `prompt_ms = 2956.9 / 2956.6 / 2956.3` — **EXACT**.
  - `tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json`: `basic_auto.total_wall_ms = 16473.35`, `basic_ocr.total_wall_ms = 19468.69`, `basic_auto.stage_totals_ms["pdf.layout"] = 4984.1` (`415.3 ms/p`) — **EXACT**.
- **Dead-Code Empirical Verification**:
  - `put_embeddings`: 0 production callers (only `db.rs:647` def + `rag.rs:1082` test).
  - `MemoryGuard` state machine (`mark_used`, `mark_unloaded`, `evict_idle`, `handle_pressure`, `plan_activation`, `loaded_models`, `current_used_mb`, `set_pinned`): 0 production callers outside `memory_guard.rs` (`commands/mod.rs:1504-1510` only calls `set_vlm_idle_unload_secs`, `set_pressure_level`, `calculate_budget_report`).
  - `MinerUManager::wait_ready`: 0 production callers (only `mineru.rs:565` def + `L1064` test).
  - `CapabilityId::Postprocess`: 0 hits in `src-tauri/src/`, `crates/folio-core/src/engine/`, or `crates/folio-core/src/providers/`.
  - `db.rs` / `scheduler.rs` test-only `pub fn`s: confirmed 9 in `db.rs` and 4 in `scheduler.rs` with 0 production callers.

---

## 2. Logic Chain

1. **Plan-Only Integrity (Obs §1.1)**: Because `git status --short -uall`, `git diff --stat`, and `git diff --cached --stat` are empty, `HEAD` is untouched at `5884fc9`, `.agents/teamwork/` contains only metadata markdown files, and the only `*.log` in the workspace is a pre-existing committed golden test fixture, Check 1 passes unconditionally.
2. **Evidence & Quantitative Authenticity (Obs §1.2 & §1.3)**: Because 123/123 cited `file:line` references match real code on disk, 12/12 non-existent paths are explicitly labeled `[NEW]`, the independent Rust/TS/Swift LOC scan reproduces all 132 files / 80,893 total / 44,400 prod LOC and every single cross-track sum to the exact integer, and all committed M5 benchmarks and dead-code counts match disk verbatim, there are zero fabricated paths, invented line numbers, doctored metrics, or false verification claims. Check 2 passes.
3. **Anti-Cheating & Phase 2 Mode-Specific Flagging (Obs §1.2 & §1.3)**: Reading `ORIGINAL_REQUEST.md` directly confirms Development Mode + explicit anti-shortcut constraint (`"不要做不正确的事情来达到这个数字"`). The plan:
   - Never hardcodes or overfits test outputs; instead it closes `eval_ocr.py`'s paragraph blind spot with 7 new stress cases (`11`–`17`) and 4 structural metrics.
   - Never silently drops user features; consolidates redundant UI controls into cleaner replacements and isolates disputed/dead-path removals (`-550L`) behind Decision Gate 1.
   - Never double-counts deletions or omits additions (`+1,980` gross add fully debited) and honestly refuses to artificially force `-20%` prod LOC post-`f26e041`.
   - Clearly labels all non-measured figures as `[模型/带宽推导预估，需 M5 真机验证]` / `[算法/并发推导预估]` and never claims compilation/M5 execution occurred on this Linux host.
   Check 3 passes with 0 flagged violations.
4. **Completeness Against `ORIGINAL_REQUEST.md`**: Every user requirement (5× OCR & text-processing best effort, -20% LOC best effort, M5+ HW/SW & model exploitation across test cases, web-researched model-driven layout/paragraphs avoiding hardcoded rules, strict anti-AI-slop UI/UX redesign + bug-free details, full-stack reuse, complete Chinese oneshot review plan) is thoroughly covered across Sections 1–7. Check 4 passes.

---

## 3. Caveats (Minor Non-Material Polish Items — Not Integrity Violations)

1. **§3.5 Table A Approximate Baseline Entries (`~`) & Phase 2 Sum Rounding**: Because `docs/OCR_BENCHMARK.md:53` reports exact times for Cases `01, 02, 03, 04, 06, 10` (`4,252.7 ms` combined) and only the range/mean (`83.4 to 582.4 ms`, `241.1 ms/p` mean) for the 6 ANE cases, the plan appropriately marks unpublished intermediate Cases `05, 07, 08, 09` with `~` (`~170`, `~200`, `~180`, `~160` ms = `710 ms`, vs implied remainder `780.3 ms` — a `70.3 ms` difference that is slightly *less* favorable to projected speedup, not inflated). Similarly, the sum of rounded Phase 2 case rows is `1,200 ms`, while the total row states a slightly more conservative `~1,210 ms`. Optionally noting "(四项 `~` 为依据 `OCR_BENCHMARK.md` 区间估算)" would make this even crisper.
2. **Minor Prose Rounding**: §3.1 line 110 states `(1,515.8 + 2,032.3) / 5,033` as `70.6%` (exact `70.50%`, 0.1 pp rounding). §1.1 line 18 prose mentions `"+1,610 行原生 macOS UX/性能优化/Swift 能力"` (new capability subset `~1,603–1,623L`), whereas §2.2 transparently debits the full `+1,980` Gross Add (including Track A/B refactor modules) against `-9,042` Gross Del.
3. **Unverifiable External/Runtime Elements on Linux x86_64 Host**: External URLs (Apple/HuggingFace/arXiv/GitHub citations in §3.2) and M5 runtime latency projections cannot be executed on this Linux x86_64 host; the plan honestly flags all projections for M5 live hardware verification in Wave 0 / Wave 5 (§7.2).

---

## 4. Conclusion

The audited deliverable `/home/antigravity/iF2007/folio-mac/.agents/teamwork/orchestrator_main_gen2/ONESHOT_OPTIMIZATION_PLAN.md` and workspace state passed every independent forensic integrity check with **ZERO integrity violations**. Every file path, line number, symbol, committed M5 benchmark figure, dead-code claim, and cross-track LOC table reconciled cleanly against the repository on disk, with full adherence to `ORIGINAL_REQUEST.md`'s anti-shortcut mandate and `/plan`-only discipline.

**`AUDIT VERDICT: CLEAN`**

---

## 5. Verification Method

To independently reproduce this audit from `/home/antigravity/iF2007/folio-mac`:
1. **Repo & Artifact Hygiene**:
   ```bash
   git status --short -uall && git diff --stat && git diff --cached --stat
   find -H '.' \( -name .git -o -name .venv -o -name venv -o -name node_modules -o -name __pycache__ -o -name .pytest_cache -o -name target \) -prune -o \( -type f -o -type l \) \( -name '*.log' -o -name '*result*' -o -name '*output*' \) -print
   ```
   Expected: empty git status/diff; only committed fixture `./tests/ocr_cases/golden/sample_profile_stages.log`.
2. **LOC & Citation Verification**: Parse `git ls-files` with a brace-aware Rust `#[cfg(test)]`/`#[cfg(all(test, ...))]` splitter to confirm `132 files / 80,893 total / 44,400 prod / 32,512 test / 3,981 scripts+build`, reconcile every row/column in §2.1, §2.2, §3.7, §6.3A, and §6.3B, and verify all 123 `file:line` citations against disk.
3. **Benchmark & Dead-Code Cross-Check**: Compare §1.1, §3.1, §3.5, and §4 baselines directly against `docs/OCR_BENCHMARK.md`, `tests/ocr_cases/results/ovisocr3_v0.1.1_alpha4_m5.json`, and `tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json`; grep for `put_embeddings`, `MemoryGuard` state methods, `wait_ready`, and `CapabilityId::Postprocess` in `crates/folio-core/src` and `src-tauri/src` to confirm 0 production callers.
4. **Invalidation Conditions**: Any subsequent edit to tracked repository files or to `ONESHOT_OPTIMIZATION_PLAN.md` invalidates this verdict and requires re-running Checks 1–4.
