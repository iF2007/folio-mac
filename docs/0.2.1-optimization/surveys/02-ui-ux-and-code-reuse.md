# UI/UX Craft, Functional Bugs & Full-Stack Code Reuse / LOC Reduction Audit

**Executive Summary:** `folio-mac` currently totals **81,169 LOC** (**45,271 true production LOC**: 13,977 TS/CSS + 30,721 Rust + 573 Swift, plus 31,610 test LOC and 3,794 script LOC). Its UI suffers from a recognizable "Tailwind SaaS admin dashboard" feel (generic `#2563eb` blue, 23-variant badge soup, duplicated global/settings controls, floating overlays that clip reading text, and missing native macOS ergonomics like menu bars, window-state persistence, and reader keyboard navigation), while its codebase carries **~6,900–7,400 prod LOC (~15.2–16.3%)** and **~13,900–15,000 total LOC (~17.1–18.5%; >20% on frontend prod)** of verified dead code, cross-layer Rust↔TS duplication, Swift↔Rust pixel-algorithm duplication, and developer-only debug tools leaked into production UI.

---

## 1. Observation

### 1.1 Exact Codebase LOC Baseline (Verified via `git ls-files` + Rust inline `#[cfg(test)]` split)

| Bucket | Files | Total LOC | True Prod LOC | Test / Inline-Test LOC |
|---|---:|---:|---:|---:|
| Frontend (`src/` non-test: `.ts`, `.tsx`, `.css`) | 60 | 13,977 | 13,977 | 0 |
| Frontend tests (`src/**/*.test.*`, `src/test/*`) | 16 | 11,192 | 0 | 11,192 |
| Rust `crates/folio-core/src/` | 27 | 31,512 | 21,372 | 10,140 |
| Rust `src-tauri/src/` | 9 | 14,087 | 9,349 | 4,738 |
| Swift (`src-tauri/swift-bridge/FolioPdfBridge.swift`) | 1 | 573 | 573 | 0 |
| Rust integration tests (`crates/folio-core/tests/`) | 6 | 5,540 | 0 | 5,540 |
| Scripts (`scripts/*.py`, `scripts/*.sh`) | 3 | 3,794 | — | — |
| Build/Config (`build.rs`, `vite.config.ts`, `tauri.conf.json`, `theme-init.js`, etc.) | 9 | 494 | — | — |
| **Total Tracked Code** | **131** | **81,169** | **45,271** | **31,610** |

**Largest monolithic production files:**
- `src-tauri/src/commands/workspace.rs`: 6,011 total (**3,625 prod** + 2,386 inline tests)
- `src-tauri/src/commands/mod.rs`: 3,973 total (**2,427 prod** + 1,546 inline tests)
- `crates/folio-core/src/providers/ocr/postprocess.rs`: 2,314 total (**1,703 prod** + 611 inline tests)
- `crates/folio-core/src/providers/model_hub.rs`: 2,643 total (**1,505 prod** + 1,138 inline tests)
- `crates/folio-core/src/providers/llm.rs`: 2,182 total (**1,465 prod** + 717 inline tests)
- `src-tauri/src/pdf_bridge.rs`: **1,438 prod**
- `src/features/settings/ServiceHub.tsx`: **1,411 prod**
- `src/App.tsx`: **1,377 prod** (42+ `useState`/`useRef` hooks)
- `src-tauri/src/commands/ocr_accel.rs`: **1,330 prod**
- `src/lib/i18n/zh-CN.ts` (1,030) + `en.ts` (999) + `catalog.ts` (305) = **2,334 prod**
- `src/features/reader/ReaderView.tsx`: **732 prod**
- `src/features/settings/ProviderEditor.tsx`: **689 prod**

### 1.2 Visual & Screenshot Observations (`docs/screenshots/*.jpg` + `src/index.css`)

Direct inspection of all 6 screenshots (`overview-en.jpg`, `providers-en.jpg`, `routing-en.jpg`, `quick-routing-en.jpg`, `reader-pdf-en.jpg`, `reader-image-en.jpg`) and `src/index.css` revealed:

1. **Generic Tailwind SaaS palette & AI visual clichés:**
   - `src/index.css:81-98` uses stock Tailwind Slate + Blue (`#ffffff`, `#f6f8fa`, `#e2e8f0`, `#0f172a`, `#334155`, `#64748b`, `#2563eb`), flat bordered boxes on gray canvas, and `rounded-md` everywhere.
   - `src/index.css:35-75` + `public/theme-init.js:3` + `src/lib/theme.ts:24` + `crates/folio-core/src/core/presets.rs:102` hardcode `'dark'` as the default theme instead of macOS `'system'`.
   - `Sparkles` icon used as AI decoration in `src/features/companion/CompanionPanel.tsx:245`, `src/features/reader/DictPopover.tsx:108`, and `src/features/reader/ReflowPane.tsx:89`.
2. **Simultaneous duplicate controls on screen:**
   - **Offline lock toggle appears TWICE simultaneously** in `overview-en.jpg`: global top header (`src/App.tsx:1161-1164`) AND inside Settings → Overview → Presets (`src/features/settings/ServiceHub.tsx:957-960`).
   - **Model Download Source appears TWICE**: Settings → Overview (`ServiceHub.tsx:1086`) AND inside every local provider editor (`ProviderEditor.tsx:560`, visible in `providers-en.jpg`).
   - **Model switching exists in THREE separate UIs**: (a) Settings → Model Routing (`ServiceHub.tsx:1236-1305`), (b) Header `QuickRoutingPopover` (`src/components/QuickRoutingPopover.tsx:1-180`, visible in `quick-routing-en.jpg` floating directly over the identical Model Routing tab), and (c) Companion header model popover (`CompanionPanel.tsx:301-375`).
   - **`pdf_render_dpi` appears TWICE with incompatible input controls**: discrete `<Select>` (`72/144/216 DPI`) in Settings → Reading (`ServiceHub.tsx:1348`) AND freeform `<input type="number" min=72 max=300>` in Settings → Advanced (`ServiceHub.tsx:101, 1383`).
   - **Redundant headings & chrome**: Top header shows `Folio | Services & Models` (`App.tsx:1144-1146`), while main content immediately repeats `Services & Models` (`ServiceHub.tsx:940`), and Tab 3 repeats `Model Routing` right below the `Model Routing` tab (`ServiceHub.tsx:1238`, visible in `routing-en.jpg`). Meanwhile the sidebar item is labeled `Settings` (`en.ts:34`), mismatching `Services & Models`.
3. **Extreme badge proliferation ("badge soup"):**
   - `src/components/ui/badge.tsx:11-94` defines **9 badge tones**, **23 `StatusKind` variants**, and **10 `ProviderDotState` variants**.
   - In `providers-en.jpg` (`ServiceHub.tsx:1164-1175`, `ProviderEditor.tsx:166-179, 353`), every single sidebar provider displays a status dot + up to **3–4 pill badges** (`Not selected`, `Not downloaded`, `External`), wrapping onto 2 lines; the selected item repeats the **exact same 3 badges** in the right-hand editor header.
   - The sidebar legend (`ServiceHub.tsx:175, 1145-1152`) only documents **6 of 10 dot states** — omitting `error` (red dot visible on `MinerU 4.5.6` in `providers-en.jpg`!), `working`, `blocked`, and `partial`, while `running` (`#056343`) and `ready` (`#0f766e`) are virtually indistinguishable at 6px (`size-1.5`).
   - In `routing-en.jpg` and `quick-routing-en.jpg` (`QuickRoutingPopover.tsx:86-88, 118-148`, `RouteTargetSelect.tsx:7-28`), Local/Cloud is redundantly encoded **4 times per row**: (1) decorative pill legend at top of popover that looks clickable, (2) 2px colored left border stripe, (3) colored icon badge, (4) colored dropdown background + text.
   - In `ReflowPane.tsx:307`, Bilingual mode stamps a blue `<Badge tone="blue"><Languages />Translation</Badge>` pill on **every single translated paragraph**.
   - In `CompanionPanel.tsx:143`, every assistant message appends a monospace `<Badge>` pill of the raw model ID.
4. **Visible layout overlaps, clipping & truncation in screenshots:**
   - **`reader-pdf-en.jpg` (`ReflowPane.tsx:139-142`)**: `BlockCopyToolbar` (`absolute right-2 top-1.5 z-10`) sits **directly on top of the first line of text** (`"Lorem ipsum dolor sit amet,"` is visibly obscured by `[Copy Text | v]`).
   - **`reader-pdf-en.jpg` (`ReaderView.tsx:672-678`)**: Floating selection bar computes coordinates against `readerPaneRef` (spanning both Split panes), so it spills **across the vertical split divider** and overlaps the top edge of the active block.
   - **`routing-en.jpg` & `quick-routing-en.jpg` (`ServiceHub.tsx:1259`, `QuickRoutingPopover.tsx:121`)**: The target column (`138px` / `132px`) truncates `"Follow Companion Q&A"` to `"Follow Compani..."`, AND `QuickRoutingPopover.tsx:146-148` prints a green `[monitor] Follow Companion Q&A` badge right beside the truncated `"Follow Compani..."` select — duplicating the same string on one row.
   - **`reader-pdf-en.jpg` vs `reader-image-en.jpg` (`ReaderView.tsx:361-363, 441-496`)**: Inconsistent tier casing (`standard` lowercase for MinerU vs `Standard` Title Case for OvisOCR); for a 1-page image, the toolbar still displays empty `TOC`, disabled `< 1 / 1 >` pagination, and `PiP` view mode; right-side Reflow renders huge sans-serif text with massive blank vertical void and zero visual link to the image.
5. **Global chrome competing with reading & missing native macOS desktop integration:**
   - `App.tsx:1142-1168`: A permanent `44px` global header bar puts infrequent preferences (`Offline lock`, `Language`, `Theme`) on screen at all times — including during full-focus PDF/EPUB reading — stacking two horizontal toolbars (`44px` + `40px` = `84px`) plus a permanent `108px` left sidebar.
   - `src-tauri/src/lib.rs:28-58`: **No custom macOS native menu bar (`tauri::menu::Menu`)** — missing File (Open/Import `⌘O`), View (Split/Reflow/Zoom/Sidebar/Companion), Go (Prev/Next Page), and Settings (`⌘,`) menus.
   - `src-tauri/src/lib.rs:289-331` (`fit_main_window_to_work_area`): Forces the main window to top-align and stretch to 100% vertical screen height on every cold launch, never saving/restoring the user's preferred window frame.
   - `CommandPalette.tsx:38, 41-44`: Displays non-native `"Cmd+O"`, `"Cmd+,"`, `"Cmd+\\"` strings instead of macOS `⌘O`, `⌘,`, `⌘\`.

### 1.3 Verified Functional UX Bugs (19 Confirmed Issues)

| # | Exact Location | Observed Defect | User Impact |
|---|---|---|---|
| B1 | `ReaderView.tsx:400`, `CommandPalette.tsx:47`, `App.tsx:1021-1069, 1359` | `renderReparseButton` & Command Palette call `onReparsePage(tier)` **without `{ pageOnly: true }`**, and `handleReparsePage` has **no `if (reparsing) return` guard** and **no cancel control**. Meanwhile `en.ts:753` calls it `"Re-parse page"`. | Clicking Re-parse runs a **non-cancelable sequential loop over ALL pages of the entire PDF**; double-clicking launches concurrent colliding loops; single-page reparse emits no success toast (`progressToastId === undefined`). |
| B2 | `App.tsx:914`, `CompanionPanel.tsx:427`, `workspace.rs:2830` | `ask_companion` passes an unstored `CancellationToken::new()`; `CompanionPanel` has **no Stop button** and **no Retry button** on error (`lastCompanionRequestRef` is unused for retry); `handleSendCompanion` has no `if (companionLoading) return` guard. | Users cannot abort slow/runaway LLM streams; switching chats orphans backend streams that keep consuming GPU/tokens and still write orphaned rows into SQLite (`workspace.rs:2857-2894`). |
| B3 | `ReflowPane.tsx:310` | Translated block renders `<p>{tr.translated_text}</p>` directly instead of `<RichText text={tr.translated_text} />`. | Inline LaTeX (`$E=mc^2$`) preserved by the backend LaTeX shield renders as **raw `$...$` syntax** in Bilingual mode instead of KaTeX math. |
| B4 | `ReaderView.tsx:441-563`, `tauri.conf.json:19` | Reader toolbar places 10+ controls (`h-10`, no overflow handling) totaling ~953px when Bilingual target-lang selector is open vs 852px available at `minWidth: 960px` (`960 - 108`). | Rightmost Reader toolbar controls (`Companion`, `...`) clip off-screen at minimum window width. |
| B5 | `OriginalPdfPane.tsx:160` | `<img key={`${bookId}-${pageIdx}-${scale}-${tileNonce}`} ... />` changes React `key` on every page flip and zoom step. | Unmounts/remounts `<img>` on every page turn/zoom, causing blank white flash, height collapse to `0px`, and scroll jump; no loading placeholder. |
| B6 | `OriginalPdfPane.tsx:106-119, 142-144` | Global `window` `keydown` listener for `Alt` (`Option`) ignores focused inputs/textareas. | Holding `Option` while typing in Companion or Search flashes the fixed-center `"Drag to select a region"` HUD badge over the app. |
| B7 | `ReaderView.tsx:296-301, 531-540` | Reader only binds `Cmd+F`. No `←`/`→`/`PageUp`/`PageDown` page turn, no `⌘+`/`⌘-`/`⌘0` zoom, no `Esc` for drawer; zoom is buried 3 clicks deep in `...` popover and absent for images. | Core desktop reading navigation is mouse-only and slow. |
| B8 | `ReaderView.tsx:426-429` | Imported images (`png/jpg/webp`) render a raw `<img>` without `OriginalPdfPane`'s bbox overlays, click-to-sync, zoom, or region crop. | Clicking OCR blocks on images highlights nothing on the source image; visual region Q&A is unavailable on images. |
| B9 | `EpubSandbox.tsx:36-90, 127-135` | Changing font size/line height/theme rebuilds `srcDoc`, **reloading the entire `<iframe>` and resetting scroll to top**; iframe traps keyboard shortcuts (`⌘K`, `⌘F`, `⌘L`, arrows); clicking to deselect never notifies parent to dismiss `selectionBar`. | Adjusting typography loses reading position; shortcuts stop working when EPUB has focus; selection bar gets stuck. |
| B10 | `ReaderView.tsx:319` | `window.addEventListener('scroll', () => setSelectionBar(null), true)` captures ALL scroll events globally. | Scrolling Companion or TOC drawer dismisses the reader text selection bar. |
| B11 | `typography-controls.tsx:35`, `App.tsx:691-694` | `<input type="range" onChange={...}>` fires `saveSettings` IPC on **every mouse-drag tick** with no debounce. | Dragging font-size or line-height floods SQLite `save_settings` + `apply_runtime_settings` dozens of times per second. |
| B12 | `tooltip.tsx:60-116`, `select.tsx:57`, `combobox.tsx:149` | `useHoverTooltip` fires after 100ms on **every** Select/Combobox even when untruncated, and `side: 'right'` (`Math.min(innerWidth - 16, rect.right + 8)`) / `side: 'top'` (`Math.max(8, rect.top - 8)` with `-translate-y-full`) lack viewport flip logic. | Redundant hover noise everywhere + tooltips clip off right/top viewport edges. |
| B13 | `LibraryView.tsx:52-91, 194-213` | Drag-and-drop listener only mounts inside `LibraryView` (dead on Reader/Excerpts/Settings); `lib.dragDropInvalid` is a stale closure on locale switch; 2s/8s polling of `listParseJobs()` duplicates push `parse-job-updated` events; clicking a book card body does not open the book. | Broken drag-and-drop outside Library, stale-language toast, wasted polling, poor click target on library cards. |
| B14 | `ServiceHub.tsx:1167`, `ProviderEditor.tsx:243-246, 670-678` | Switching providers in sidebar unmounts `<ProviderEditor key={selectedProvider.id} />` immediately without prompting when `isDirty === true`. Also `ServiceHub.tsx:300-320` sidebar resize lacks `button === 0` check, lacks `userSelect = 'none'`, and writes `localStorage` on every `pointermove`. | Silent loss of unsaved custom gateway/URL edits; text selection glitches during sidebar drag. |
| B15 | `ServiceHub.tsx:494` | `onVisibility` sets `setMemoryReport(null); setMineruHealth(null)` on `document.hidden`. | Switching macOS spaces/windows blanks out memory chart and resets MinerU status to `"Unchecked"` on return. |
| B16 | `App.tsx:735-748` | Global `keydown` handler does not check `!e.shiftKey && !e.altKey`, `e.isComposing`, or input focus (`Cmd+L` fires while typing). | Hijacks shifted/alt shortcuts and triggers Companion toggle while editing text. |
| B17 | `App.tsx:50`, `MarkdownContent.tsx:126`, `combobox.tsx:63,252,352`, `ProviderEditor.tsx:146-159, 584-619`, `workspace.rs:2125, 2771-2793`, `downloadPool.ts:74`, `ipc.ts:217` | Hardcoded Chinese strings & sentinels (`CLOUD_REQUEST_CANCELLED = '已取消本次请求'`, `title="定位到引用原文"`, `"矿工 OCR"` mistranslation, Chinese Companion system prompt even when `locale === 'en'`, inline `locale === 'en' ? ...` bypassing i18n). | Broken English localization, fragile string-matched cancellation, and forced Chinese LLM replies in English UI. |
| B18 | `CommandPalette.tsx:108` | `books.slice(0, 8)` hard-caps searchable library books before `cmdk` filtering. | Books beyond the 8 most recent cannot be found via `⌘K`. |
| B19 | `CustomCloudGatewayFields.tsx:9` | `CUSTOM_CLOUD_CAPABILITY_OPTIONS` still exposes `'postprocess'`, which has no runtime handler (`PROJECT.md:22`). | Users can configure a dead capability that does nothing. |

### 1.4 Verified Code Duplication, Dead Code & Bloat Inventory

#### A. Frontend Dead Code & Duplication (`src/`)
1. **`src/lib/copy.ts` (242 lines — ~220 lines dead/test-only):** `grep -rn 'lib/copy' src/` proves production code only imports 5 tiny metadata symbols (`NavSection`, `ServiceHubTab`, `MODEL_SOURCE_META`, `PYPI_MIRROR_META`, `TRANSLATION_TARGET_LANGS`). All 22 other exports (`SERVICE_HUB_COPY`, `SETUP_COPY`, `STATUS_COPY`, `TIER_META`, etc.) duplicate `src/lib/i18n/zh-CN.ts` verbatim and are only referenced by legacy tests.
2. **Cross-layer static catalog mirrors (`src/features/settings/defaults.ts` 440L + `src/lib/ocrEngines.ts` 178L):**
   - `defaults.ts:101-131` duplicates all **28 providers** verbatim from `crates/folio-core/src/core/presets.rs:182-227`.
   - `defaults.ts:133-180` duplicates all **10 models, 30 filenames (`TORCH_FILES`, `ONNX_FILES`), exact byte sizes, and SHA-256 hashes** from `crates/folio-core/src/providers/model_hub.rs:145-214`.
   - `defaults.ts:38-84` duplicates all **3 scene presets** from `presets.rs:52-75`.
   - `defaults.ts:414-439` (`computeDynamicMemoryMb`) duplicates `memory_guard.rs:504-604`.
   - `ocrEngines.ts:11-58` duplicates all **12 `OcrEngineDescriptor` records** + `normalizeTierForEngine` + `normalizeDpiForEngine` from `crates/folio-core/src/core/ocr_engine.rs:52-284`.
   - `ipc.ts:37-38` (`LEGACY_MINERU_MODEL_IDS`) duplicates `presets.rs:395-412`.
   - `ProxySettingsCard.tsx:31-54` mirrors `crates/folio-core/src/core/http.rs:102-186`; `ProviderEditor.tsx:73-112` mirrors `crates/folio-core/src/providers/llm.rs:58-103`.
3. **Hand-rolled UI primitives duplicating existing deps or sibling components:**
   - `src/components/ui/combobox.tsx` (407L) hand-rolls keyboard nav, filtering, listbox, blur-race workaround, and popover positioning.
   - **Duplicate resizable sidebar logic (~145L)**: `ReaderView.tsx:100-124, 213-285, 699-711` AND `ServiceHub.tsx:123-136, 274-327, 1185-1206` both hand-roll pointer/keyboard/localStorage resize handles even though `react-resizable-panels` is already installed and used in `ReaderView.tsx:7`.
   - **3 separate batch-download state machines (~130L duplicate)**: `useModelBatchDownload.ts` (171L), `ProviderEditor.tsx:301-342` (`runStandaloneBatch`), and `SetupDialog.tsx:74-108, 181-229, 362-377`.
   - **Duplicate routing UI & route-readiness wiring (~298L)**: `QuickRoutingPopover.tsx` (180L) duplicates `ServiceHub.tsx:1236-1305`; `CompanionPanel.tsx:173-216, 301-375` adds a 3rd model picker; `App.tsx:800-822` & `ServiceHub.tsx:625-644` duplicate `routeCheckTokensRef` + `checkRouteReadiness`; `App.tsx:333-346`, `ServiceHub.tsx:537-541`, and `SetupDialog.tsx:127-129` duplicate the serialized `saveSettings` promise queue.
   - **Dead exports**: `CustomCloudGatewayFields.tsx:10-13` (`CUSTOM_CLOUD_PROTOCOLS`), `defaults.ts:204` (`MODEL_DOWNLOADING`), `ipc.ts:45-46` (`isOvisOcrModelId`), `ServiceHub.tsx:52` (`pickDefaultModelForCapability`), plus `postprocess` capability plumbing across TS & Rust.
   - **Dev benchmark UI in production Settings (`SystemToolsSection.tsx:60-64, 105-130, 252-313`)**: Raw `MINERU_PROFILE_STAGES=1` log paste box and raw `BackendBenchmarkReport[]` JSON comparator inside end-user Settings.

#### B. Rust & Swift Backend Dead Code, Duplication & Over-Engineering (`crates/folio-core`, `src-tauri`)
1. **100% Dead `MemoryGuard` State Machine (`crates/folio-core/src/engine/memory_guard.rs:31-118, 282-502` — ~309 prod LOC + ~80 inline test LOC = ~389 LOC):**
   - Verified via repo-wide grep: `MemoryGuard.loaded`, `mark_used`, `set_pinned`, `mark_unloaded`, `loaded_models`, `evict_idle`, `handle_pressure`, `plan_activation`, `ModelRole`, `LoadedModel`, `EvictionAction`, and `ActivationPlan` have **ZERO production callers**. Production only calls `set_vlm_idle_unload_secs`, `set_pressure_level`, and `calculate_budget_report`; actual eviction is handled by `LocalVlmRuntimeManager::stop_if_idle` (`parse_worker.rs:98`) and `stop_idle_*_for_16gb` (`commands/mod.rs:2388-2410`).
2. **Swift ↔ Rust Duplicate Pixel Algorithms & Unused Rust PNG Path (~226+ prod LOC):**
   - `crates/folio-core/src/engine/pdf_native.rs:550-668` (`dark_filter_preserve_images`, ~120L) duplicates `FolioPdfBridge.swift:117-150` (`darkFilterRgbxPreserveImages`, 34L) — and has drifted in dark background RGB (`15,16,18` in Rust vs `26,27,30` in Swift). Production display tiles use `render_display_tile_jpeg` (Swift); Rust `render_tile` is only called with `dark_mode = false` in `ocr_accel.rs:847` and `workspace.rs:1357` to crop figures, which can use Swift `render_region_jpeg` directly — eliminating `dark_filter_preserve_images`, `encode_png_rgba` (`pdf_native.rs:670-710`), `render_tile_rgba` (`pdf_bridge.rs:413-431`), and `folio_pdf_render_tile` (`FolioPdfBridge.swift:234-241`).
3. **Swift ↔ Rust Duplicate CoreGraphics/ImageIO & Margin Crop (~388 net prod LOC):**
   - `crates/folio-core/src/providers/ocr/postprocess.rs:56-408` declares **353 lines of raw `unsafe extern "C"` CoreFoundation/CoreGraphics/ImageIO FFI in Rust**, AND `postprocess.rs:423-515` (`build_foreground_mask` + `detect_whitespace_margin_crop`, 93L) duplicates `FolioPdfBridge.swift:96-116` (`detectMarginCropRgbx`, 21L) pixel-for-pixel (same border histogram median, same `bg >= 230 ? 18 : 15` threshold, same `w/500`, same `>= 64x64`, same `>= 15%`). Moving image margin-crop/grayscale decode into `FolioPdfBridge.swift` removes ~350L of raw `unsafe` Rust FFI + ~90L duplicate margin-crop code.
   - `postprocess.rs:535-540` (`has_visual_table_grid`) is literally annotated `#[allow(dead_code)]` (test-only).
4. **Dev-Only Benchmark Module in Production Binary (`crates/folio-core/src/engine/bench.rs` 278L + IPC wrappers `workspace.rs:3202-3211` + `lib.rs:120-121`):**
   - Only exists to power the raw log/JSON paste boxes in Settings → Advanced. Belongs in `scripts/` or a dev-only binary, not the shipping macOS `.app`.
5. **Hardcoded OCR Layout / Paragraph-Splitting & Text-Repair Heuristics (~1,700–2,200 prod LOC — Coordinated with OCR Track):**
   - `src-tauri/src/commands/workspace.rs:892-1246` (`build_native_flash_document` + 10 helper fns, **355 prod LOC**): hardcoded English abbreviations (`"e.g."`, `"fig."`), hardcoded gap ratios (`0.57`, `1.35`, `0.24..=0.68`), hardcoded `0.48`/`0.52` two-column split thresholds.
   - `src-tauri/src/commands/ocr_accel.rs:97-1143` (**1,050+ prod LOC**): complex Apple Vision + native vector-table + math-font + `detect_complex_regions` + `promote_native_headings` + `vision_page_is_zero_loss_safe` heuristic stack.
   - `crates/folio-core/src/providers/ocr/postprocess.rs:534-1703` (**1,169 prod LOC**): visual table grid, uncovered ink grid, recursive XY-cut layout region splitting (425L), `BboxAligner` + vertical interpolation (190L), and 412L of character-level OCR punctuation/spacing/entity/native-math heuristic repair.
6. **Scattered Rust Utility & Workflow Duplication (~850+ prod LOC):**
   - **3 separate binary/PATH discovery functions**: `setup.rs:329-395` (`candidate_dirs`), `mineru.rs:163-184` (`mineru_candidate_dirs`), `local_server.rs:358-391` (`resolve_llama_server_binary`).
   - **Duplicate helpers across crates**: `canonical_provider_id` (`ocr_engine.rs:52`) vs `canonical_ocr_provider_id` (`workspace.rs:614`); `make_block` (`ocr/mod.rs:314`) vs `ocr_accel.rs:193`; `is_cjk`/`is_han` across `postprocess.rs:1104`, `rag.rs:29`, `workspace.rs:941`, `translate.rs:73`; XML/HTML attribute & tag stripping in `ocr/mod.rs:273`, `epub.rs:450,540`, `dict.rs:540`.
   - **`ocr_engine.rs` (284 prod LOC) duplicates provider metadata from `presets.rs`**: Merging OCR descriptors with `presets.rs` eliminates duplicate provider names/IDs/summaries.
   - **`reparse_batch_inner` vs `reparse_page_inner` (`workspace.rs:1722-2159`)**: Shared OCR dispatch, provider resolution, and commit logic split across two long overlapping flows.
   - **Dead/unused `folio-core` methods & dead `block_embeddings` writer**: `db.rs::put_embeddings` (`db.rs:647`) has **zero production callers** (only tests ever write vector embeddings; `workspace.rs:2633` tries to embed queries against an always-empty table unless externally seeded!). Also unused test-only methods across `db.rs` (`pragma_status`, `applied_migrations`, `put_parse_snapshot`, `update_book_parse_meta`, `replace_page_blocks`, `get_blocks_by_ids`, `search_blocks_fts`, `search_blocks_trigram`), `scheduler.rs` (`set_max_concurrent`, `running_count`, `get_job`, `clear_finished`), `mineru.rs::wait_ready`, and `postprocess.rs` (`image_exif_orientation`, `crop_to_jpeg`).
   - **Non-macOS dead fallbacks in a macOS-only app**: `memory_guard.rs:170-215` (`parse_vm_stat` text parser) + `memory_guard.rs:815-862` (Linux `/bin/ps` RSS walker) + `FallbackPdfBackend` stubs (`pdf_native.rs:714-735`). (Keep minimal `#[cfg(not(target_os = "macos"))]` stubs ONLY if Linux CI `cargo test` requires them — see Caveats!)

---

## 2. Logic Chain

1. **Why Folio feels "AI-generated" instead of a native macOS reading craft tool (from §1.2):**
   - Visual identity defaults to stock Tailwind Slate/Blue (`src/index.css:81-98`), `Sparkles` icons (`CompanionPanel.tsx:245`, `ReflowPane.tsx:89`, `DictPopover.tsx:108`), and 23-variant pill-badge clutter (`badge.tsx:43-67`), rather than quiet warm paper/ink tones, hairline macOS surfaces, and semantic restraint.
   - Information architecture grew by accretion: each feature added another global header widget (`Models`, `Offline lock`, `Language`, `Theme`), another settings toggle (`ServiceHub.tsx:957`), another model picker (`CompanionPanel.tsx:301`, `QuickRoutingPopover.tsx`), and raw developer diagnostics (`SystemToolsSection.tsx:252-312`, `ReaderView.tsx:519-530`).
   - Core reading ergonomics were neglected in favor of config controls: no page-turn or zoom hotkeys (`ReaderView.tsx:296`), zoom buried in `...`, floating action bars obscuring text (`ReflowPane.tsx:140`, `ReaderView.tsx:673`), PDF images unmounting on every turn (`OriginalPdfPane.tsx:160`), and no native macOS menu bar (`src-tauri/src/lib.rs:28`).
2. **Why the codebase grew to 81,169 LOC and how to safely hit ≥20% reduction without breaking quality (from §1.1 & §1.4):**
   - **Cross-layer mirroring** added ~500+ lines of manually synchronized TS duplicates (`copy.ts`, `defaults.ts`, `ocrEngines.ts`, `ProxySettingsCard.tsx`, `ProviderEditor.tsx`, `ipc.ts`) plus ~2,000+ lines of frontend tests asserting those mirrors (`ServiceHub.test.tsx:39-100`, `App.test.tsx:9-18`, `challenger.regressions.test.tsx:17`). Making Rust IPC the single source of truth (with a minimal ~30-line browser-preview stub or build-time JSON snapshot) eliminates the sync burden and thousands of brittle lines.
   - **Dead backend subsystems & Swift↔Rust duplication** account for ~1,300+ pure-dead/duplicate Rust prod lines (`MemoryGuard` state machine 309L, Rust `dark_filter` + PNG encoder 226L, Rust unsafe ImageIO FFI + duplicate margin crop 388L, dev-only `bench.rs` 278L, unused `postprocess`/DB/scheduler helpers ~180L). Removing these carries near-zero functional risk because they have zero production callers or already have faster Swift equivalents.
   - **OCR hardcoded heuristics** (`workspace.rs` 355L + `ocr_accel.rs` ~1,050L + `postprocess.rs` ~1,169L = ~2,574 prod LOC) represent the single largest backend bloat pool AND directly map to the user's request to *"avoid hardcoded rules and leverage the chosen OCR model/framework's layout capability"*. Coordinating cleanup here with the OCR Explorer Track unlocks another ~1,450–2,000 prod LOC reduction.
   - **Component & command consolidation** (`App.tsx` 1,377L, `ServiceHub.tsx` 1,411L, `workspace.rs` 3,625L, `commands/mod.rs` 2,427L) eliminates 3× download managers, 2× resize handlers, 3× model switchers, 2× route-readiness checkers, and 3× settings queues while simultaneously fixing UX bugs B1–B19.

---

## 3. Caveats

1. **Linux CI compatibility (`#[cfg(not(target_os = "macos"))]`)**: This workspace runs `cargo test` on Linux in CI/devboxes (`FallbackPdfBackend`, `tokenize_fallback`, `sample_process_tree_rss_mb`, `parse_vm_stat`). Do **not** blindly delete non-macOS `#[cfg]` shims if CI runs `cargo test` on Linux — keep ultra-thin 1–5 line stubs instead of full duplicate Linux implementations (e.g., `sample_process_tree_rss_mb` on non-macOS can return `0` like Windows instead of 43 lines of `/bin/ps` parsing).
2. **OCR heuristic deletion depends on OCR Track validation**: Item `R5` (~1,455 prod LOC across `workspace.rs`, `ocr_accel.rs`, `postprocess.rs`) MUST be coordinated with the OCR Explorer Track and gated by `scripts/eval_ocr.py` accuracy/paragraph benchmarks before removing any path still required by OvisOCR 3.0 or MinerU 4.5.6.
3. **Browser preview mode (`npm run dev` without Tauri)**: Several Vitest suites (`App.test.tsx`, `ServiceHub.test.tsx`) render components without `__TAURI_INTERNALS__`. Shrinking `defaults.ts` / `ocrEngines.ts` requires either (a) generating a single shared `catalog.generated.json` from Rust (or a tiny script checked in CI) or (b) updating unit tests to pass fixtures rather than asserting all 28 hardcoded providers live inside TS source.
4. **Vector embeddings (`put_embeddings`)**: `db.rs::put_embeddings` currently has 0 production callers (`workspace.rs:2633` only embeds queries). Before deleting it as dead code, the Architect should confirm whether background chunk embedding generation is intentionally deferred (keep `put_embeddings` or wire it up) vs out of scope (remove `embedding` UI + dead DB write path).
5. **Visual inspection scope**: Screenshots in `docs/screenshots/` show Light mode for Overview, Providers, Routing, Quick Routing, PDF Reader, and Image Reader. Dark mode, LibraryView, ExcerptsView, CompanionPanel open state, EPUB Reader, and SetupDialog were audited via full source-code inspection rather than live rendered screenshots.

---

## 4. Conclusion

### 4.1 Concrete UI/UX Redesign Blueprint (Before → After)

#### A. Visual Identity & Design System (`src/index.css`, `public/theme-init.js`, `src/lib/theme.ts`, `presets.rs`)
- **Theme default**: Change default `theme` from `'dark'` to `'system'` across `presets.rs:102`, `theme.ts:24`, `theme-init.js:3` so Folio natively respects macOS Appearance on first launch.
- **Warm Editorial Paper & Quiet Ink Palette (replacing stock Tailwind Slate/Blue):**
  - **Light ("Atelier Paper")**: Canvas `#FAF9F6` (warm archival off-white, not harsh `#FFFFFF`), Sidebar/Surface `#F3F1EC` (soft warm stone), Elevated `#FFFFFF`, Hairline `rgba(28, 25, 23, 0.09)` (subtle macOS vibrancy hairline instead of harsh `#E2E8F0`), Ink `#1C1917`, Secondary `#57534E`, Muted `#8A837C`.
  - **Dark ("Obsidian Ink")**: Canvas `#121214`, Surface `#191A1D`, Elevated `#222328`, Hairline `rgba(255, 255, 255, 0.08)`, Ink `#ECEAE4`, Secondary `#A8A59E`, Muted `#73706B`.
  - **Accent restraint**: Replace generic `#2563eb` SaaS blue with a refined macOS graphite/slate-indigo or muted cobalt (`#2B5B84` light / `#7DAEE0` dark) for active controls, reserving warm amber (`#C88428` / `#E5A952`) **strictly** for 5-way reading highlights/excerpts and using subtle text/dot cues (no full-fill green/purple row stripes) for Local vs Cloud.
- **Iconography & micro-polish**: Replace all `<Sparkles>` icons (`CompanionPanel.tsx:245`, `ReflowPane.tsx:89`, `DictPopover.tsx:108`) with editorial/reading glyphs (`MessageSquareQuote` / `BookMarked` / `Wand2` or `ScanText`). Use native macOS shortcut glyph formatting (`⌘K`, `⌘O`, `⌘,`, `⌘F`, `⌘\`, `⌘L`) in `CommandPalette` and tooltips.

#### B. App Shell & Native macOS Chrome (`App.tsx`, `src-tauri/src/lib.rs`)
- **Collapse the 2-bar header into a single native macOS unified titlebar (`38–40px`)**:
  - **Remove** `LanguageSwitcher`, `ThemeSwitcher`, and `Offline Lock` from the permanent global top bar (move Language & Theme into Settings → General/Appearance and Command Palette `⌘K`; keep Offline Lock as a **single** compact lock icon indicator in the sidebar footer or top-right only when ON, plus its toggle in Settings).
  - **Remove** the duplicate `Models` (`QuickRoutingPopover`) button from the global header on non-Reader views (or merge quick route switching cleanly into a compact status/route trigger in Reader + Settings → Routing as the single source of truth).
  - **Sidebar (`160px` macOS source-list width when expanded, `52px` collapsed, auto-collapsible in Reader via `⌘⌥S` or focus mode)**: Put traffic lights cleanly in the sidebar top header (`titleBarStyle: "Overlay"` — classic macOS Finder/Notes/Apple Books unified sidebar layout!) so the main content area gets its own clean contextual toolbar with zero redundant double-titlebar!
  - **Add native macOS Menu Bar (`tauri::menu::Menu`) in `src-tauri/src/lib.rs`**: App menu (Settings `⌘,`, Check for Updates), File (Import `⌘O`, Export Excerpts), Edit (Find `⌘F`), View (Original/Split/Reflow `⌘1–3`, Bilingual `⌘B`, Companion `⌘L`, Sidebar `⌘⌥S`, Zoom In/Out/Reset `⌘+`/`⌘-`/`⌘0`), Go (Previous/Next Page `←`/`→`), Window.
  - **Persist & restore window frame** (debounced save of position/size on move/resize; only run `fit_main_window_to_work_area` on first launch when no saved frame exists).
  - **Lift file drag-and-drop** (`onDragDropEvent`) from `LibraryView.tsx:68-91` up to `App.tsx` so dropping a PDF/EPUB/image works from any view.

#### C. Reader Experience (`ReaderView.tsx`, `OriginalPdfPane.tsx`, `ReflowPane.tsx`, `EpubSandbox.tsx`, `DictPopover.tsx`)
1. **Context-aware single toolbar**:
   - Hide `TOC`, page navigator (`< 1 / 1 >`), and `PiP` when `isImage` (`totalPages === 1` and no TOC).
   - Hide `Original | Split | PiP | Reflow` and `Bilingual` for EPUB (already hidden, keep clean).
   - Make zoom (`− 140% +`), Region Crop (`Crop`), and Page/Document Re-parse **1-click accessible** (e.g., floating subtle bottom-center PDF HUD pill on hover for zoom + crop, or compact icon buttons) instead of burying zoom & crop inside `...`.
   - Fix responsive overflow at `960px` by moving secondary labels to icon+tooltip below `lg` and putting `Copy page` inside a compact icon dropdown.
   - Normalize tier badge casing (`Flash` / `Basic` / `Standard` / `Advanced` consistently via i18n, never raw lowercase `standard` vs `Standard`).
   - Hide raw `Parse details` JSON snapshot inspector behind a dev flag or remove from end-user `...` menu.
2. **Eliminate ALL text-overlap & flicker bugs**:
   - **Move `BlockCopyToolbar`** (`ReflowPane.tsx:136-184`) out of the text box (`top-1.5 right-2` overlaps line 1) into a subtle left/top-gutter action strip above the block margin or top-right header pill positioned outside the text padding (`-top-3 right-2` on hover/active only, or compact 20px icon-only copy button with no overlapping `"Text"` label).
   - **Constrain `selectionBar`** (`ReaderView.tsx:672-678`) to the **active pane's bounding rect** (not the combined Split container) so it never straddles the vertical split divider. Only close `selectionBar` on scroll of `reflowScrollRef` / `epubFrame`, not global `window` scroll.
   - **Keep previous PDF `<img>` visible while loading next tile** (`OriginalPdfPane.tsx:160`): Remove `pageIdx`/`scale` from `key`, keep previous decoded tile or cross-fade with a subtle aspect-ratio placeholder and progress shimmer, and support macOS trackpad pinch-zoom (`wheel` with `e.ctrlKey`).
   - **Unify Image & PDF viewing**: Render imported images inside the same overlay-capable viewport (`OriginalPdfPane` generalized to `OriginalSourcePane`) so images also support **bbox highlight sync, zoom, and Region Crop Q&A**.
   - **Fix `ReflowPane` reading craft**:
     - Use `cursor-text` (default selectable text cursor) instead of `cursor-pointer` on prose paragraphs (`ReflowPane.tsx:284`).
     - Render translated text through `<RichText text={tr.translated_text} />` so KaTeX math works in Bilingual mode (`ReflowPane.tsx:310`).
     - Remove the repeated blue `Translation` pill badge on every paragraph (`ReflowPane.tsx:307`); distinguish translations cleanly via a subtle left hairline rule + slightly softer ink color (like a real bilingual book edition).
     - Add an inline **"Parse this page"** primary button + live parse-job spinner directly inside the `ReflowPane` empty state (`ReflowPane.tsx:237-246`).
   - **Fix `EpubSandbox` scroll preservation & shortcuts**: Inject typography/theme updates via `iframe.contentWindow.postMessage({ type: 'style', ... })` instead of rebuilding `srcDoc` (zero scroll-reset!); forward `⌘K`/`⌘F`/`⌘L`/`←`/`→` and empty-selection clear events from iframe to parent.
   - **Position `DictPopover` near the selected word's anchor** instead of hardcoded top-right (`ReaderView.tsx:691`), and add `"Re-parse this page"` (`pageOnly: true`) vs `"Re-parse whole document"` explicitly with a Cancel button.
   - **Add full keyboard navigation** in `ReaderView`: `←`/`→` (when not in input/selection) for prev/next page, `⌘+`/`⌘-`/`⌘0` for zoom, `Esc` for drawer/search/crop.

#### D. Companion Panel (`CompanionPanel.tsx`, `App.tsx`, `workspace.rs`)
- **Add real Stream Cancellation**: Store per-request `CancellationToken` in `AppState` (`companion_cancels: Mutex<HashMap<String, CancellationToken>>`) + `cancel_companion(request_id)` Tauri command; replace disabled Send button with a **Stop** button while `loading === true`; abort in-flight stream on New Chat / Book Switch / Close so orphaned messages are never written to SQLite.
- **Add inline Retry button** on error messages using `lastCompanionRequestRef`.
- **Auto-growing composer textarea** (1 line up to ~5 lines) + clean footer bar containing the **Thinking toggle** and **compact model pill** (removing the redundant second sub-header bar `CompanionPanel.tsx:301-375` and redundant `bookTitle` badge `CompanionPanel.tsx:247`).
- **Locale-aware backend prompts**: Pass/read `settings.locale` in `workspace.rs:2771-2793` so English UI gets English system prompt & quote framing.
- **Remove raw model-ID `<Badge>`** stamped on every reply (`CompanionPanel.tsx:143`); show model name quietly as subtle muted footer metadata on hover.
- **Add confirmation or undo toast** for deleting conversations (`CompanionPanel.tsx:275`).

#### E. Library & Excerpts (`LibraryView.tsx`, `ExcerptsView.tsx`)
- **LibraryView**: Make the entire book card clickable to open; show first-page thumbnail preview (`folio://tile/{id}/0?scale=0.35`) or refined typographic book-cover spine; show subtle format + parse tier + live per-book parse progress bar driven by `parse-job-updated` push events (delete 2s/8s polling at `LibraryView.tsx:52-66`!).
- **ExcerptsView**: Keep clean editorial quote cards; add inline keyboard save (`⌘+Enter` in note textarea, `Esc` to cancel) and subtle book-grouped or chronological view with copy-as-Markdown option.

#### F. Settings / Services & Models (`ServiceHub.tsx`, `ProviderEditor.tsx`, `SystemToolsSection.tsx`, `SetupDialog.tsx`)
- **Rename consistently**: Sidebar says `Settings` → page header says `Settings` (no duplicate top-bar title); streamline tabs to 4 crisp sections or clean macOS Settings sidebar: **General & Presets**, **Engines & Models** (Providers + Routing unified or cleanly linked), **Reading & Parsing**, **Tools & Updates**.
- **Cure Badge Soup**: Collapse 23 `StatusKind` + 10 `ProviderDotState` down to **4 calm semantic states** (dot only in provider list: Green = Running/Ready, Blue = Active route, Amber = Needs setup/key/model, Gray = Inactive; remove all 3-pill rows from the sidebar list and remove the broken 6-item legend!). Show detailed status once in the detail pane header.
- **Eliminate all 6 duplicated controls**:
  1. Single Offline Lock switch (in Settings → General; header only shows a quiet lock indicator pill when active).
  2. Single Model Download Source selector (in Settings → General / Downloads, referenced via link from local providers).
  3. Single `pdf_render_dpi` control (engine-aware dropdown/input in Reading & Parsing; remove duplicate raw number box in Advanced).
  4. Single Capability Routing view (widen target column from `138px` to `minmax(156px, auto)` so `"Follow Companion Q&A"` never truncates; remove redundant left stripe + icon + green/purple box quadruple encoding; replace `QuickRoutingPopover` with a lean summary popover or direct jump to Routing/Companion).
  5. Remove dev-only **Performance Benchmark & Throughput Comparison** UI (`SystemToolsSection.tsx:252-312`).
  6. Remove dead `'postprocess'` capability checkbox from `CustomCloudGatewayFields.tsx:9`.
- **Consistent persistence + dirty-state safety**: Prompt or auto-save before switching away from a dirty `ProviderEditor` (`ServiceHub.tsx:1167`), and preserve memory/health data across `document.hidden` visibility changes (`ServiceHub.tsx:494`).

---

### 4.2 Full-Stack Code Reuse & LOC Reduction Matrix (Target: Best-Effort ≥20%)

> Baseline: **45,271 true production LOC** (13,977 Frontend + 30,721 Rust + 573 Swift) | **81,169 total tracked LOC** (including 31,610 test LOC + 3,794 script LOC).

#### Tier 1 — High-Confidence Pure Deduplication, Dead Code & UI Consolidation (Zero Regression Risk)

| ID | Area / Target Files & Lines | What to Deduplicate / Remove / Reuse | Est. Prod LOC Saved | Est. Test/Script LOC Saved |
|---|---|---|---:|---:|
| **F1** | `src/lib/copy.ts:1-242` | Delete 22 dead/test-only Chinese copy exports (duplicating `i18n/zh-CN.ts`); keep only ~20L metadata constants/types (`MODEL_SOURCE_META`, `PYPI_MIRROR_META`, `TRANSLATION_TARGET_LANGS`, `NavSection`, `ServiceHubTab`). | **-219** | **-450** |
| **F2** | `src/features/settings/defaults.ts:38-185, 414-440`, `src/lib/ocrEngines.ts:11-59`, `src/lib/ipc.ts:37-38` | Eliminate manual Rust↔TS mirroring of 28 providers, 10 models, 30 file specs/hashes, 3 presets, 12 OCR descriptors, `computeDynamicMemoryMb`, and `LEGACY_MINERU_MODEL_IDS`. Fetch from Rust IPC on desktop (with tiny 2-entry preview fixture or build-generated JSON). | **-240** | **-550** |
| **F3** | `src/components/ui/combobox.tsx:1-407` | Replace 407L hand-rolled combobox + blur-race + hover-tooltip hack with lightweight native/Base UI combobox (~160L). | **-246** | **-80** |
| **F4** | `src/features/reader/ReaderView.tsx:100-124, 213-285`, `src/features/settings/ServiceHub.tsx:123-136, 295-327` | Replace both hand-rolled pointer/keyboard/localStorage sidebar resize implementations with already-installed `react-resizable-panels` (or one 35L shared `useResizablePane` hook). | **-145** | **-120** |
| **F5** | `src/features/settings/ProviderEditor.tsx:301-343`, `src/features/setup/SetupDialog.tsx:74-109, 181-230` | Unify all 3 batch model download implementations into the existing `useModelBatchDownload.ts` hook. | **-129** | **-100** |
| **F6** | `src/components/QuickRoutingPopover.tsx:1-180`, `src/features/companion/CompanionPanel.tsx:173-216, 301-375`, `App.tsx:800-822`, `ServiceHub.tsx:625-644` | Consolidate 3 duplicate model-routing/model-picker UIs, 2 `checkRouteReadiness` wrappers, and 3 serialized `saveSettings` queues into one shared `useSettingsStore` / routing module. | **-298** | **-350** |
| **F7** | `src/features/settings/SystemToolsSection.tsx:60-64, 105-130, 252-313`, `src/lib/ipc.ts:207-209, 321-323`, `en.ts`/`zh-CN.ts` | Remove dev-only MinerU benchmark log parser & JSON comparator UI from production Settings. | **-133** | **-120** |
| **F8** | `src/components/ui/badge.tsx:41-135`, `defaults.ts:196-323`, `ServiceHub.tsx:175-208, 1145-1152`, `i18n/{en,zh-CN,catalog}.ts` | Collapse 23-variant badge soup & 10-state dot matrix to 4 calm semantic states; prune redundant i18n keys, dead `postprocess` strings, and verbose tooltips. | **-460** | **-280** |
| **F9** | `src/lib/*`, `src/components/*` (`ProxySettingsCard`, `ProviderEditor`, `CustomCloudGatewayFields`, `tooltip.tsx`) | Extract shared `SecretField`, `useLocalStorageState`, `isImeEnter`; delete dead exports (`CUSTOM_CLOUD_PROTOCOLS`, `MODEL_DOWNLOADING`, `isOvisOcrModelId`, `pickDefaultModelForCapability`); delete `useHoverTooltip` noise. | **-180** | **-150** |
| **F10** | `src/App.tsx` (1,377L), `src/features/settings/ServiceHub.tsx` (1,411L), `ProviderEditor.tsx` (689L) | Decompose God components via shared React context/hooks (eliminating 25+ prop-drilling callbacks & duplicated local mirrors of settings/typography/providers). | **-420** | **-300** |
| **R1** | `crates/folio-core/src/engine/memory_guard.rs:31-118, 282-502` | Delete 100%-dead `MemoryGuard` state machine (`mark_used`, `evict_idle`, `handle_pressure`, `plan_activation`, `LoadedModel`, `ModelRole`, `ActivationPlan`, `EvictionAction`). | **-309** | **-120** |
| **R2** | `crates/folio-core/src/engine/pdf_native.rs:545-711`, `src-tauri/src/pdf_bridge.rs:413-432, 653-666`, `FolioPdfBridge.swift:234-241` | Delete duplicate Rust `dark_filter_preserve_images` + `encode_png_rgba` + `render_tile_rgba` + `folio_pdf_render_tile`; use existing Swift `folio_pdf_render_tile_jpeg` & `folio_pdf_render_region_jpeg`. | **-226** | **-220** |
| **R3** | `crates/folio-core/src/providers/ocr/postprocess.rs:56-409, 423-516` | Replace 353L raw `unsafe extern "C"` CoreGraphics/ImageIO Rust FFI + 93L duplicate `detect_whitespace_margin_crop` with thin Swift bridge entry reusing existing `FolioPdfBridge.swift:96-116` (`detectMarginCropRgbx` + `encodeJpeg`). | **-388** | **-180** |
| **R4** | `crates/folio-core/src/engine/bench.rs:1-278`, `workspace.rs:3202-3211`, `src-tauri/src/lib.rs:120-121` | Move dev-only benchmark log/report parser out of production `folio-core` & Tauri IPC into `scripts/` or a dev binary. | **-225** | **-68** |
| **R6** | `setup.rs:329-395`, `mineru.rs:163-184`, `local_server.rs:358-391`, `ocr_engine.rs:1-284`, `ocr/mod.rs`, `epub.rs`, `dict.rs`, `rag.rs`, `workspace.rs:614` | Unify 3 binary-discovery functions, unify `canonical_ocr_provider_id` / `make_block` / `is_cjk` / XML attr extraction, merge `ocr_engine.rs` descriptors onto `presets.rs`. | **-380** | **-260** |
| **R7** | `src-tauri/src/commands/workspace.rs:1722-2159`, `src-tauri/src/commands/mod.rs` | Unify `reparse_batch_inner` & `reparse_page_inner` shared OCR execution/commit pipeline; decompose `workspace.rs` (3,625 prod L) & `mod.rs` (2,427 prod L) by domain removing repeated lock/error/settings boilerplate. | **-450** | **-400** |
| **R8** | `memory_guard.rs:815-862`, `db.rs` / `scheduler.rs` / `mineru.rs` unused test-only pub methods, dead `postprocess` enum/plumbing | Simplify non-macOS `/bin/ps` walker to stub (keep Linux `cargo test` green); prune unused test-only methods and dead `postprocess` capability. | **-240** | **-350** |
| **T1–T3** | `src/*.test.tsx` (11,192L), `src-tauri` + `folio-core` tests (20,418L), `scripts/*.py` (3,492L) | Extract shared frontend test Tauri mock/IPC harness (`src/test/tauriHarness.ts`), deduplicate repeated test builders across `App.test.tsx` / `ServiceHub.test.tsx` / `challenger.regressions.test.tsx`, and streamline `scripts/eval_ocr.py` (2,290L) & `generate_ocr_cases.py` (1,202L). | — | **-2,900** |
| **Tier 1 Subtotal** | | | **-4,688 prod (-10.4%)** | **-6,998 tests/scripts** |

#### Tier 2 — OCR-Track-Coordinated Heuristic Replacement (Requires OCR Explorer Alignment + `eval_ocr.py` Gate)

| ID | Area / Target Files & Lines | What Changes | Est. Prod LOC Saved | Est. Test LOC Saved |
|---|---|---|---:|---:|
| **R5a** | `src-tauri/src/commands/workspace.rs:892-1246` (`build_native_flash_document`) | Replace 355L of hardcoded English-abbrev/gap-ratio/0.48-column paragraph heuristics with clean model-native layout or streamlined geometric grouping. | **-300** | **-150** |
| **R5b** | `src-tauri/src/commands/ocr_accel.rs:97-1143` | Simplify hybrid born-digital / Apple Vision ANE / vector-table / math-font heuristic stack once OCR models handle paragraph & layout segmentation robustly. | **-650** | **-200** |
| **R5c** | `crates/folio-core/src/providers/ocr/postprocess.rs:534-1703` | Prune recursive XY-cut layout heuristics (425L) and hardcoded char-level OCR text/punctuation/math repair (412L) superseded by model-native structured output. | **-750** | **-450** |
| **R5d** | `crates/folio-core/src/providers/model_hub.rs:145-214` | Prune non-downloadable `Unsupported` placeholder model entries (5 of 10 catalog entries never run or download in Folio) & legacy PyTorch `TORCH_FILES` if ONNX is sole managed pack. | **-180** | **-200** |
| **Tier 2 Subtotal** | | | **-1,880 prod (-4.2%)** | **-1,000 tests** |

#### Total Achievable Reduction Summary (Honest Accounting)

| Scope | Current LOC | Tier 1 Net | Tier 1 + Tier 2 Net | % Reduction |
|---|---:|---:|---:|---:|
| **Frontend Production (`src/` non-test)** | 13,977 | **-2,470** | **-2,470** (net ~**-1,950 to -2,200** after adding macOS UX polish like image bbox, zoom HUD, Stop/Retry, keybindings) | **~14–18%** (gross **17.7%**) |
| **Rust + Swift Production** | 31,294 | **-2,218** | **-4,098** | **~13.1%** |
| **All True Production Code** | **45,271** | **-4,688 (-10.4%)** | **-6,568** (**-14.5%**) | **~14.5% prod** |
| **Tests & Scripts** | 35,404 | **-6,998 (-19.8%)** | **-7,998 (-22.6%)** | **~22.6%** |
| **Grand Total Tracked Code** | **81,169** | **-11,686 (-14.4%)** | **-14,566 (-17.9%)** | **~18% total** (up to **~20%** if `db.rs::put_embeddings` + unused `rag` vector index + legacy retired-provider migrations in `presets.rs` are also retired) |

### 4.3 Recommended Decomposition & Phased Execution Order
1. **Phase 1 — Quick-Win Bug Fixes & Dead-Code Purge (Zero Risk)**: Delete dead `MemoryGuard` state machine (`R1`), dead `src/lib/copy.ts` exports (`F1`), dev benchmark UI + `bench.rs` (`F7`/`R4`), dead `postprocess` UI (`B19`), Rust duplicate `dark_filter`/`encode_png_rgba` (`R2`), and fix high-severity functional bugs (`B1` pageOnly reparse + cancel, `B2` Companion Stop/Retry + backend `CancellationToken`, `B3` bilingual KaTeX `<RichText>`, `B11` debounced typography sliders, `B16` shortcut guards, `B17` i18n leaks).
2. **Phase 2 — Visual & Native macOS Craft Overhaul**: Apply warm Atelier Paper / Obsidian Ink theme + `'system'` default (`src/index.css`), unified macOS sidebar/titlebar chrome (`App.tsx`), native macOS menu bar & window frame persistence (`src-tauri/src/lib.rs`), cure badge soup (`F8`), eliminate all 6 duplicate controls (`F6`), fix Reader text-overlap (`BlockCopyToolbar`, `selectionBar`), PDF tile flicker (`OriginalPdfPane`), image bbox sync (`B8`), EPUB scroll/shortcut fixes (`B9`), keyboard navigation (`B7`), and clickable Library cards with push-event progress (`B13`).
3. **Phase 3 — Architectural Deduplication & Decomposition**: Eliminate Rust↔TS catalog mirrors (`F2`), replace `combobox.tsx` (`F3`), unify resizable panes (`F4`) and download hook (`F5`), move `postprocess.rs` raw ImageIO FFI into Swift (`R3`), unify Rust binary discovery & OCR descriptors (`R6`), split `App.tsx` / `ServiceHub.tsx` / `workspace.rs` / `commands/mod.rs` (`F10`/`R7`), and consolidate test harnesses (`T1–T3`).
4. **Phase 4 — OCR-Track-Coordinated Heuristic Replacement (`R5`)**: Execute strictly in lockstep with the OCR Explorer Track's architecture and gated by `scripts/eval_ocr.py`.

---

## 5. Verification Method

1. **Re-verify exact LOC baseline & inline test split**:
   ```bash
   git ls-files | xargs wc -l
   # Verify Rust prod vs inline #[cfg(test)] mod tests split (45,599 total = 30,721 prod + 14,878 inline tests)
   ```
2. **Re-verify zero production callers for dead code claims**:
   ```bash
   grep -rn 'lib/copy' src/
   grep -rn 'plan_activation\|handle_pressure\|evict_idle\|mark_used\|put_embeddings' src-tauri/ crates/folio-core/src/
   grep -rn 'encode_png_rgba\|dark_filter_preserve_images\|has_visual_table_grid' crates/ src-tauri/
   ```
3. **Inspect visual overlaps & duplications directly**:
   - View `docs/screenshots/overview-en.jpg` (duplicate Offline Lock toggle), `providers-en.jpg` (3-badge rows + missing red-dot legend), `routing-en.jpg` & `quick-routing-en.jpg` (`"Follow Compani..."` truncation + duplicate popover), `reader-pdf-en.jpg` (`BlockCopyToolbar` overlapping line 1 + selection bar crossing split divider), `reader-image-en.jpg` (empty TOC + `1 / 1` + `Standard` vs `standard`).
4. **Inspect critical bug lines directly**:
   - `src/features/reader/ReaderView.tsx:296-301, 400, 426-429, 441-563, 672-678`
   - `src/features/reader/ReflowPane.tsx:139-142, 284, 307-310`
   - `src/features/reader/OriginalPdfPane.tsx:106-119, 160`
   - `src/features/reader/EpubSandbox.tsx:36-90, 127-135`
   - `src/App.tsx:50, 735-748, 886-942, 1021-1069, 1142-1168`
   - `src-tauri/src/commands/workspace.rs:2125, 2771-2793, 2830`
   - `src-tauri/src/lib.rs:28-58, 289-331`
5. **Post-implementation test commands (for downstream implementers)**:
   - Frontend: `npm test` and `npm run build`
   - Rust core & desktop: `cargo test --workspace` (and `cargo clippy --workspace --all-targets`)
   - Invalidation conditions: Any finding in §1.4 is invalidated if a new caller is wired into production (e.g., if `put_embeddings` or `MemoryGuard::plan_activation` is intentionally wired into runtime execution before cleanup).
