# Handoff Report — `teamwork_preview_reviewer_r1_1` (PRIMARY Wave Verifier)

- **Role**: PRIMARY Wave Verifier — Architecture, M5+ OCR/Text Performance & Plan Completeness Reviewer + Adversarial Critic
- **Deliverable Audited**: `/home/antigravity/iF2007/folio-mac/.agents/teamwork/orchestrator_main_gen2/ONESHOT_OPTIMIZATION_PLAN.md`
- **Worker Handoff Audited**: `/home/antigravity/iF2007/folio-mac/.agents/teamwork/teamwork_preview_worker_plan_r1/handoff.md`
- **Handoff Type**: **Hard** (Independent verification & adversarial audit complete; working tree untouched)

---

## 1. Observation

### 1.1 Independent Repository Hygiene, File-Path & LOC Audit (Executed Directly Against Disk)
1. **`git status --short`** (run twice, before and after probes): empty output — **0 modified/untracked files outside `.agents/teamwork/`** (`PASS`).
2. **Independent Canonical LOC Audit** (independent Rust lexer-aware `#[cfg(test)]`/`#[cfg(all(test, ...))]` item splitter across `git ls-files`):
   - `rust_core`: 33 files, 31,512 total, **20,876** prod, 10,636 test
   - `rust_tauri`: 8 files, 14,087 total, **8,943** prod, 5,144 test
   - `swift_prod`: 1 file, 573 total, **573** prod, 0 test
   - `frontend_prod`: 62 files (`src/` 60f = 13,977 + `public/theme-init.js` 16 + `index.html` 15), **14,008** prod
   - `rust_integration_tests`: 6 files, 5,540 test
   - `frontend_tests`: 16 files, 11,192 test
   - `scripts`: 3 files, 3,794 LOC
   - `build_config_code`: 3 files (`src-tauri/build.rs` 99 + `vite.config.ts` 69 + `vitest.config.ts` 19), 187 LOC
   - **GRAND TOTAL**: **132 files**, **80,893 total LOC** = **44,400 prod** + **32,512 test** + **3,981 scripts/build**; **0 missed code-extension files** (`PASS` — 100% exact match to §2.1).
3. **Independent Table Sum & Zero-Double-Counting Verification**:
   - **§2.2**: Gross del `-9,042`, gross add `+1,980`, net prod `-2,406 - 1,125 - 534 + 120 + 170 - 3,287 = -7,062` (`-15.91%`), net test `-4,970` (`-15.29%`), scripts/build `+262`, total `-11,770` (`80,893 -> 69,123`, `-14.55%`); with conditional pool `-7,612` prod (`-17.14%`), `-12,770` total (`-15.79%`); with Phase 2 (`+315` prod) `-6,747` / `-7,297` (`PASS`).
   - **§3.7**: All 11 prod files match disk prod LOC (`13,304`), Ph1 sums to `-2,406`, Ph2 sums to `+315` (`PASS`). Track B on the OCR slice of those 11 files = `-85` (`workspace.rs` `commit_parsed_pages`) `- 33` (`postprocess.rs`) `- 36` (`local_server.rs`) `- 143` (`model_hub.rs`) `- 55` (`mineru.rs`) `- 35` (`mineru_driver.rs`) = `-387L`; `-2,406 - 387 = -2,793L` (`-25.63%` of `10,899L`).
   - **§6.3A**: All 42 existing backend prod files accounted for (`30,392 -> 26,617`, `-3,775`, columns `[-2406, -1125, -534, +120, +170]`), every file matches disk prod LOC (`PASS`, with Minor naming nit on 4 unchanged Core files missing `core/`/`engine/` prefixes).
   - **§6.3B**: All 62 existing frontend prod files accounted for (7 deleted `-890`, 6 new `+1,071`, 25 shrunk `10,431 -> 6,798` `-3,633`, 8 enhanced `1,326 -> 1,491` `+165`, 22 unchanged `1,361`; total `14,008 -> 10,721`, `-3,287`), every file matches disk LOC (`PASS`).
4. **Cited Repo Paths & `file:line` Audit**:
   - **92 existing cited repo paths** verified on disk + **12 new files** explicitly marked `[NEW]` — **0 missing paths** (`PASS`).
   - **124/124 `file:line` citations** verified within file line bounds (`PASS`).

### 1.2 Direct Source-Code Verification of Technical Claims
Verified directly against repository files:
- **M5 Benchmark Artifacts (`docs/OCR_BENCHMARK.md`, `tests/ocr_cases/results/{ovisocr3_v0.1.1_alpha4_m5,mineru_4_5_6_apple_silicon_onnx}.json`)**:
  - Verified verbatim: 4-Layer Auto `5.03 s` (`419.4 ms/p`), Ocr `12.20 s` (`1,016.8 ms/p`), Ovis 6-slot `11,807.99 ms` (`984.0 ms/p`), mean decode `89.1 tok/s`, Case `04` 3-page `prompt_ms: 2956.9 / 2956.6 / 2956.3` (`ovisocr3_v0.1.1_alpha4_m5.json:416-441`), `mineru-llama-cpp: 0.2.4`, `mmproj_file: OvisOCR3.mmproj-bf16.gguf`; MinerU `basic_auto` `16,473.35 ms`, `basic_ocr` `19,468.69 ms`.
- **OCR / M5 Root Causes Verified Directly in Source**:
  - `crates/folio-core/src/providers/local_server.rs:544` (`pick(&mmprojs, "bf16")`) & `644-645` (`-ctk q8_0 -ctv q8_0`); `model_hub.rs:180,208` (`OvisOCR3.mmproj-bf16.gguf`).
  - `crates/folio-core/src/providers/ocr/vlm.rs:96` (`min_image_tokens = 256`) & `458-487` (`parse_region_crop` sends full-page `OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT`, `max_tokens = 1024`).
  - `src-tauri/src/commands/workspace.rs:2006-2025` (`try_vision_ane_fast_path` locked inside `LocalVlmOcr`), `2102-2103` (`mineru_local` reads full PDF via `read_book_src`), `1030-1246` (O(N²) `column_max_right` + `x=0.5` heuristics).
  - `src-tauri/src/commands/ocr_accel.rs:951` (`!(cjk > 120 && v.blocks.len() > 8)`), `1042-1051` (Rust `has_vision_ink_conflict` decoding JPEG after Vision).
  - `src-tauri/swift-bridge/FolioPdfBridge.swift:182-201` (JPEG encoded at L195 before Vision at L198), `421` (`is_bold: false`).
  - `crates/folio-core/src/providers/ocr/postprocess.rs:600-604`, `1373-1421` (`repair_prose_into` mutating ASCII punctuation + O(N²) `closes()`).
  - `crates/folio-core/src/engine/pdf_native.rs:545-710` (`DARK_LUT` RGB `15,16,18` vs Swift `26,27,30` drift + `encode_png_rgba`).
  - `crates/folio-core/src/providers/mineru.rs:288` (`small_backend: Onnx`), `565-580` (`wait_ready` test-only), `mineru_driver.rs:607` (`100ms` initial poll), `config/folio.yaml:15`, `engine_config.rs:11,88`.
- **Dead-Code & Non-OCR Source Verification**:
  - `DbHandle::put_embeddings` (`db.rs:647`): confirmed 0 production callers (`rg` hits only `db.rs:647` def and `rag.rs:1082` test); `workspace.rs:2621-2656` (`try_embed_query`) queries empty `embeddings` table.
  - `MemoryGuard` (`memory_guard.rs:230-350`): `src-tauri/src/commands/mod.rs:913,1504-1507` only calls `set_vlm_idle_unload_secs`, `set_pressure_level`, and `calculate_budget_report`; eviction state machine (`mark_used`/`evict_idle`/`handle_pressure`) has 0 production callers.
  - **CRITICAL OBSERVATIONS THAT REVEALED DEFECTS**:
    1. `crates/folio-core/src/core/db.rs:504-505` (`delete_book`) and `db.rs:757-774` (`replace_book_blocks_tx`) execute **`DELETE FROM blocks_fts WHERE rowid IN (...)`** and **`DELETE FROM blocks_trigram WHERE rowid IN (...)`**, while `db.rs:1106-1107` declares columns `(block_id UNINDEXED, book_id UNINDEXED, page_idx UNINDEXED, content)`, `db.rs:877-880` selects `block_id, book_id, page_idx`, and `crates/folio-core/src/engine/rag.rs:662` executes **`SELECT snippet(blocks_fts, 3, char(30), char(31), '', 16)`**.
    2. `crates/folio-core/src/engine/dict.rs:203-224` computes `KeyLocation.record_end` by collecting ALL key offsets across ALL key blocks, sorting them (explicitly handling non-monotonic offsets at L204-205), and binary-searching the next offset; `dict.rs:291-301` rejects `end - start > MAX_DICT_BLOCK_BYTES` (16 MiB).
    3. `crates/folio-core/Cargo.toml:9-53` does **NOT** list `memchr` as a direct dependency (`memchr` exists only as a transitive dep in `Cargo.lock:2240`).
    4. `vite.config.ts:31` & `package.json:49` already enable **`babel({ presets: [reactCompilerPreset()] })`** (`babel-plugin-react-compiler: 1.0.0`).
    5. `ONESHOT_OPTIMIZATION_PLAN.md` §1.1 row 4 states `+1,610` new lines vs §2.2 Gross Add `+1,980`; §3.5A Phase 2 rows (`165+15+220+25+120+190+150+115+120+80`) sum to `1,200 ms`, whereas the total row/§3.5B/§1.1 write `~1,210 ms` / `~1.21 s`.

---

## 2. Logic Chain

### 2.1 Review Summary

**Verdict**: **REQUEST_CHANGES** *(targeted, surgical fixes required before approving — overall architecture, LOC accounting, M5 OCR diagnosis, UI/UX redesign, and completeness vs `ORIGINAL_REQUEST.md` are exceptionally high quality, with zero integrity violations)*.

### 2.2 Detailed Findings

#### [Major] Finding 1 — SQLite v5 External-Content FTS5 Migration (`content='blocks', content_rowid='rowid'`) Omits Mandatory FTS5 Delete Protocol, Triggers, and Column/Snippet Alignment
- **What**: §4 row 2 (`ONESHOT_OPTIMIZATION_PLAN.md` §4 item 2) and §7.3 propose converting `blocks_fts` and `blocks_trigram` to external-content FTS5 tables (`content='blocks', content_rowid='rowid'`) and rebuilding them in migration v5, but omit the mandatory SQLite FTS5 mutation protocol and query/column updates.
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §4 row 2, §7.1 Wave 3, §7.3; impacted repo locations: `crates/folio-core/src/core/db.rs:504-505` (`delete_book`), `db.rs:757-774` (`replace_book_blocks_tx`), `db.rs:877-880` (`query_fts_conn`), `db.rs:1106-1107` (DDL), and `crates/folio-core/src/engine/rag.rs:662` (`snippet(blocks_fts, 3, ...)`).
- **Why**:
  1. On a SQLite external-content FTS5 table (`content='blocks'`), standard `DELETE FROM blocks_fts WHERE rowid IN (...)` is **illegal** and errors or corrupts the FTS5 index! Every delete must use the special FTS5 `'delete'` command (`INSERT INTO blocks_fts(blocks_fts, rowid, ...) VALUES('delete', old.rowid, ...)`) *before* deleting the backing row in `blocks`, or be maintained atomically via `AFTER INSERT` / `AFTER DELETE` / `AFTER UPDATE` SQLite triggers on `blocks` (which also guarantees `ON DELETE CASCADE` from `books` never leaves dangling FTS5 postings).
  2. External-content FTS5 column names must match columns in `blocks` (`tokenized_text` for `blocks_fts`, `text` for `blocks_trigram`, plus `id`/`book_id`/`page_idx` UNINDEXED — or only the indexed text column with `JOIN blocks` in `query_fts_conn`). Changing columns from `(block_id, book_id, page_idx, content)` directly impacts `db.rs:877-880` AND the 0-based column index `3` in `rag.rs:662` (`snippet(blocks_fts, 3, ...)`).
- **Suggestion**: Explicitly specify in §4 row 2 (and §7.1 Wave 3 / §7.3) the exact external-content schema (`id UNINDEXED, book_id UNINDEXED, page_idx UNINDEXED, tokenized_text` / `text`, preserving column index `3` for `rag.rs:662` or updating `rag.rs:662` accordingly), replacing `DELETE FROM blocks_fts/blocks_trigram` in `delete_book` and `replace_book_blocks_tx` with `AFTER INSERT`/`AFTER DELETE`/`AFTER UPDATE` triggers on `blocks` (or explicit FTS5 `'delete'` commands before deleting from `blocks`), updating `query_fts_conn` (`block_id -> id`), and adding a `delete_book` + `replace_page_blocks` + `PRAGMA integrity-check` / FTS5 `'integrity-check'` regression test.

#### [Major] Finding 2 — MDX 2-Level Lazy Key-Block Index Omits Lazy `record_end` Resolution Across Block Boundaries & Non-Monotonic Offsets
- **What**: §4 row 5 and §7.3 specify a 2-level lazy key-block index with `±1` neighbor block search for key lookup, but do not address how `KeyLocation.record_end` is computed without decompressing all key blocks.
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §4 row 5, §7.3; impacted repo locations: `crates/folio-core/src/engine/dict.rs:203-224, 291-301, 356-364`.
- **Why**: In MDict format, key entries only store `(record_offset, word)`. Today `dict.rs:203-214` derives `record_end` by collecting & sorting ALL key offsets across ALL blocks. Under lazy single-block decompression:
  - The **last entry** of key block `k` has no successor inside block `k`; falling back to `total_decomp` causes `read_record_text` (`dict.rs:299`) to hit the 16 MiB `MAX_DICT_BLOCK_BYTES` error or read megabytes of trailing dictionary entries.
  - Duplicate `record_offset`s or non-monotonic `record_offset`s (explicitly handled today at `dict.rs:204-207`) also break naive `next_entry.offset` slicing.
- **Suggestion**: Explicitly specify lazy `record_end` resolution in §4 row 5 & §7.3: resolve `record_end` by taking the next strictly greater offset within block `k` (or peeking the first key of block `k+1` for the last entry of block `k`) **AND** terminating reads at the MDict record NUL sentinel (`0x00` for UTF-8, `0x00 0x00` aligned for UTF-16LE) inside `read_record_text`, with automatic fallback to full key-block load if non-monotonic `record_offset`s are detected inside a decoded block.

#### [Major] Finding 3 — `memchr` in §4 Row 6 Contradicts "Zero New Rust Crates in Phase 1"
- **What**: §1.1 row 5 and §1.2 Decision Gate 2 commit to zero new Rust crates in Phase 1 (`零新增 Rust crate` / `Phase 1 零新依赖`), yet §4 row 6 instructs `用 memchr 加速 '<'/'&' 扫描`.
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §1.1 row 5, §1.2 item 2, §4 row 6; verified against `crates/folio-core/Cargo.toml:9-53` and `Cargo.lock:2240`.
- **Why**: `memchr` is NOT declared in `crates/folio-core/Cargo.toml` (only transitive in `Cargo.lock:2240`), so referencing `memchr` without modifying `Cargo.toml` will fail to compile.
- **Suggestion**: Either (a) replace `memchr` in §4 row 6 with standard library `as_bytes()` byte scanning (`iter().position(|&b| b == b'<' || b == b'&')` / `str::find(&['<', '&'])`) to preserve strict 0-Cargo.toml-diff, OR (b) explicitly note in §4 row 6 and §1.1 that `memchr` is promoted from an already-present transitive crate in `Cargo.lock` (0 new transitive crates / 0 binary bloat).

#### [Minor] Finding 4 — Internal Numeric & Path Consistency Nits (4 Quick Fixes)
1. **§1.1 row 4 `+1,610` vs §2.2 `+1,980`**: §1.1 row 4 says `本方案诚实新增 +1,610 行原生 macOS UX/性能优化/Swift 能力`, while §2.2's reconciled Gross Add is **`+1,980`** (and the UX+Perf+Swift subset `1,236 + 170 + 140 + 77` is `+1,623`). Align §1.1 row 4 to `+1,980` (matching §2.2) or `+1,623` with explicit breakdown.
2. **§3.5A / §3.5B / §1.1 Phase 2 serial sum `~1,210 ms` vs `1,200 ms`**: The 10 individual Phase 2 rows in §3.5A (`165 + 15 + 220 + 25 + 120 + 190 + 150 + 115 + 120 + 80`) sum to **`1,200 ms`** (`1.20 s`, `4.2×`), not `1,210 ms` (`1.21 s`). Align summary row, §3.5B, and §1.1 to `~1,200 ms` / `~1.20 s`.
3. **§6.3A unchanged 8 Core files row**: Add directory prefixes to `core/types.rs`, `core/secrets.rs`, `engine/mcp.rs`, `core/protocol_util.rs` for consistency with `core/mod.rs`, `engine/mod.rs`, `providers/mod.rs`.
4. **§4 row 4 React Compiler nuance**: `vite.config.ts:31` already enables `babel-plugin-react-compiler` (`1.0.0`). Clarify that the real ReflowPane wins are (a) skipping `DOMPurify` on `trust: false` KaTeX, (b) lazy-computing `BlockCopyToolbar` options on hover/open (eliminating 2/3 of mount-time `tokenizeInlineMath` calls, which React Compiler does NOT skip), and (c) eliminating `MarkdownContent` streaming remount (`B24`), while auditing any React Compiler bailouts instead of claiming components lack memoization solely due to absent `React.memo`.

*(Optional polish nit: in §3.3, clarify that Stage 1 PDF rendering uses `CGContext` → `CGImage` + in-place `vImage_Buffer` over `ctx.data` with zero JPEG encode/decode, and `CVPixelBuffer` is only needed when interoperating with Phase 2 Core ML / Core AI.)*

### 2.3 Verified Claims Matrix
| Claim | Verification Method | Result |
|---|---|---|
| Clean working tree outside `.agents/teamwork/` | `git status --short` | **PASS** |
| §2.1 Canonical LOC baseline (132 files, 80,893 total, 44,400 prod, 32,512 test, 3,981 scripts/build) | Independent Rust lexer-aware Python audit across `git ls-files` | **PASS** |
| §§2.2, 3.7, 6.3A, 6.3B zero-double-counting arithmetic & disk reconciliation | Direct markdown table parser + disk LOC comparison | **PASS** (100% exact to integer) |
| All cited existing repo paths exist on disk | Regex path extraction + `Path.exists()` check | **PASS** (92 existing + 12 `[NEW]`, 0 missing) |
| All 124 `file:line` references within file bounds & key root causes accurate | Automated bounds check + direct `view_file` on 18+ files | **PASS** |
| M5 benchmark baselines (`[M5实测基线]`) match committed JSON/docs | Direct inspection of `docs/OCR_BENCHMARK.md` & `tests/ocr_cases/results/*.json` | **PASS** |
| Completeness vs all 6 `ORIGINAL_REQUEST.md` requirements & 3 Decision Gates | Cross-check against verbatim `ORIGINAL_REQUEST.md` | **PASS** |
| SQLite v5 external-content FTS5 migration safety | Direct inspection of `db.rs:504-505,757-774,877-880,1106-1107` & `rag.rs:662` | **FAIL (Major #1)** |
| MDX 2-level lazy index boundary safety | Direct inspection of `dict.rs:203-224,291-301` | **FAIL (Major #2)** |
| Phase 1 zero-new-Rust-crate invariant vs `memchr` | Direct inspection of `crates/folio-core/Cargo.toml` & `Cargo.lock` | **FAIL (Major #3)** |

### 2.4 Adversarial Stress-Test Summary
- **Overall Risk Assessment**: **MEDIUM** (no architectural flaws or integrity violations; 2 concrete runtime/data-integrity traps in Wave 3 DB/MDX specs + 1 Cargo.toml mismatch, all straightforward to fix in the plan before implementation).
- **Strengths Acknowledged**:
  - Exceptionally honest best-effort engineering: refuses to fake `-20%` prod LOC, clearly tags `[M5实测基线]` vs `[推导预估]`, and reconciles every single file across all 104 production files to the exact line.
  - M5+ OCR architecture (fixing the 4 `llama-server` misconfigurations, unlocking Vision ANE for default `mineru_local`, removing the `cjk > 120` kill-switch, eliminating double JPEG round-trips, selective parallel `formula_recognition` crops, clean Phase 1 CLT-only vs Phase 2 opt-in `mlx-swift-lm` boundary, and 16 GB RAM budget) is technically sharp, well-cited, and non-bloating.
  - Non-OCR optimizations (`translate.rs` batch DB + bounded concurrency, `rag.rs` thread-local `CFStringTokenizer` + ASCII short-circuit, `scheduler.rs` O(P) dedup, `markdown.ts` skipping `DOMPurify` on `trust: false` KaTeX with `as const` test guard) are sound and high-leverage.

---

## 3. Caveats

1. **Linux x86_64 Review Host**: Live macOS Apple Silicon M5 latency projections (`Phase 1` / `Phase 2`) and macOS 26/27 Vision / Metal 4 APIs cannot be executed on this host; all committed `[M5实测基线]` figures were verified verbatim from `docs/OCR_BENCHMARK.md` and `tests/ocr_cases/results/*.json`, and external APIs/benchmarks are treated as properly gated by the M5 live commands in §7.2.
2. **Scope Boundary**: Frontend UI/UX visual review (`B1`–`B30` detailed frontend component inspection and screenshot audit) is expected to be covered in depth by the companion UI/UX verifier; this verifier focused primarily on architecture, LOC/file-path accounting, M5+ OCR/layout soundness, and non-OCR 5× text-processing soundness, while spot-checking `ReflowPane.tsx`, `MarkdownContent.tsx`, `markdown.ts`, `blockCopy.ts`, and `vite.config.ts`.

---

## 4. Conclusion

`ONESHOT_OPTIMIZATION_PLAN.md` is an unusually thorough, honest, well-structured, and mathematically reconciled plan that covers all 6 user requirements from `ORIGINAL_REQUEST.md` with 100% verified disk LOC accounting (132 files, 80,893 total / 44,400 prod) and zero repository modifications. However, independent adversarial verification directly against `db.rs`, `rag.rs`, `dict.rs`, `Cargo.toml`, and `vite.config.ts` surfaced **3 Major actionable defects** (SQLite v5 external-content FTS5 delete/trigger & column/snippet alignment, MDX lazy `record_end` resolution across block boundaries, and `memchr` vs zero-new-crate invariant) plus **4 Minor internal consistency nits** (`+1,610` vs `+1,980`, `~1,210 ms` vs `1,200 ms`, 4 Core file prefixes in §6.3A, and `babel-plugin-react-compiler` accuracy in §4 row 4).

Fixing these 3 Major + 4 Minor items requires only targeted text updates to `ONESHOT_OPTIMIZATION_PLAN.md` (no architecture redesign and no LOC budget churn), after which the plan will be ready for immediate approval.

**`VERDICT: REQUEST_CHANGES`**

---

## 5. Verification Method

To independently re-verify after the Worker patches `ONESHOT_OPTIMIZATION_PLAN.md`:
1. Run `git status --short` in `/home/antigravity/iF2007/folio-mac` and confirm empty output (zero tracked files modified outside `.agents/teamwork/`).
2. Inspect `ONESHOT_OPTIMIZATION_PLAN.md` to confirm:
   - **Major #1 fixed**: §4 row 2, §7.1 Wave 3, and §7.3 explicitly specify external-content FTS5 column alignment (`id`/`book_id`/`page_idx`/`tokenized_text`|`text`), updating `query_fts_conn` (`db.rs:877-880`) and verifying/updating `snippet(blocks_fts, 3, ...)` (`rag.rs:662`), AND replacing `DELETE FROM blocks_fts/blocks_trigram` in `delete_book` (`db.rs:504-505`) and `replace_book_blocks_tx` (`db.rs:758-762`) with SQLite triggers (`AFTER INSERT`/`AFTER DELETE`/`AFTER UPDATE` on `blocks`) or explicit FTS5 `'delete'` commands prior to deleting from `blocks`.
   - **Major #2 fixed**: §4 row 5 and §7.3 explicitly specify lazy `record_end` resolution across key-block boundaries (next strictly greater offset / peeking block `k+1` + NUL-terminator scan in `read_record_text` + non-monotonic offset fallback).
   - **Major #3 fixed**: §4 row 6 either drops `memchr` in favor of `std` byte scanning OR explicitly reconciles promoting `memchr` from `Cargo.lock` with §1.1/§1.2.
   - **Minor #4 fixed**: §1.1 row 4 `+1,610` reconciled with §2.2 (`+1,980` or `+1,623`), Phase 2 serial sum aligned to `~1,200 ms` / `~1.20 s`, §6.3A Core prefixes added (`core/types.rs`, `core/secrets.rs`, `engine/mcp.rs`, `core/protocol_util.rs`), and §4 row 4 acknowledges `babel-plugin-react-compiler` in `vite.config.ts:31`.
3. Re-run the independent Python LOC/path/table verifier to confirm §§2.1, 2.2, 3.7, 6.3A, 6.3B still sum to the exact integer with 0 missing paths.
4. **Invalidation Conditions**: Any edits to tracked repository source files or unverified alterations to LOC tables invalidate this review.
