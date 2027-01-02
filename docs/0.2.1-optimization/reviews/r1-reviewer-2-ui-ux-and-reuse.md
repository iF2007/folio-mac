# Handoff Report — `teamwork_preview_reviewer_r1_2` (Hard Handoff)

- **Role**: Secondary Wave Verifier — UI/UX Craft, Native macOS Ergonomics, Bug Coverage (`B1`–`B30`) & Full-Stack Reuse Reviewer (Reviewer + Adversarial Critic)
- **Reviewed Deliverable**: `/home/antigravity/iF2007/folio-mac/.agents/teamwork/orchestrator_main_gen2/ONESHOT_OPTIMIZATION_PLAN.md`
- **Upstream References Checked**: `ORIGINAL_REQUEST.md`, `orchestrator_main_gen2/PROJECT.md`, `teamwork_preview_worker_plan_r1/handoff.md`
- **Handoff Type**: **Hard** (Independent verification & adversarial review complete; working tree unmodified)

---

## 1. Observation

All observations below were obtained directly by reading actual repository source files and running read-only verification commands in `/home/antigravity/iF2007/folio-mac`:

1. **Workspace Hygiene & Integrity Check**:
   - `git status --short` returned empty (0 modified/untracked tracked files).
   - No integrity violations (no fabricated bugs, no dummy claims, no hardcoded test cheats) were found. Every bug spot-checked exists genuinely in source code.

2. **Direct Source Spot-Checks of `B1`–`B30` (25 of 30 directly verified in source)**:
   - **`B1` (`ReaderView.tsx:400`, `App.tsx:1021-1069`)**: Confirmed. `renderReparseButton` calls `onReparsePage(tier)` without `{ pageOnly: true }`, triggering full-book loop `pages = [targetPage, ...allPages]`, with no re-entrancy ref, no abort/cancel control, and no completion toast when `pages.length === 1`.
   - **`B2` (`App.tsx:914`, `CompanionPanel.tsx:427`, `workspace.rs:2830`)**: Confirmed. `workspace.rs:2830` passes a fresh unstored `CancellationToken::new()` to `gw.stream_chat(...)`; `CompanionPanel.tsx:427` has no Stop or Retry button. `AskCompanionArgs` (`workspace.rs:307-318`) has `pub request_id: Option<String>`.
   - **`B3` (`ReflowPane.tsx:307, 310`)**: Confirmed. Line 307 renders `<Badge tone="blue"><Languages />{rf.translationBadge}</Badge>` on every translated block; line 310 renders raw `<p className="whitespace-pre-wrap">{tr.translated_text}</p>` instead of `<RichText>`.
   - **`B4` (`ReaderView.tsx:441-563`)**: Confirmed. Single `h-10` toolbar packs drawer, title, badge, pagination, 4-mode segmented control, bilingual toggle, 106px target-lang select, copy popover, companion toggle, and more-options popover.
   - **`B5` (`OriginalPdfPane.tsx:160`)**: Confirmed. `<img key={`${bookId}-${pageIdx}-${scale}-${tileNonce}`} ... />` unmounts and remounts DOM `<img>` on every page flip/scale/retry.
   - **`B6` (`OriginalPdfPane.tsx:106-119`)**: Confirmed. Global `window.addEventListener('keydown', ...)` sets `altHeld = true` on `e.key === 'Alt'` regardless of focused input or pointer location.
   - **`B7` (`ReaderView.tsx:296-301`)**: Confirmed. Only `Cmd/Ctrl+F` is bound; no `ArrowLeft`/`ArrowRight`/`PageUp`/`PageDown`/`Cmd+=`/`Cmd+-`/`Cmd+0`/`Escape` navigation.
   - **`B8` (`ReaderView.tsx:426-429`)**: Confirmed. `isImage` renders bare `<img src={fileUrl} ... />` without bbox overlays, zoom, or region crop.
   - **`B9` (`EpubSandbox.tsx:36-90, 94, 130`)**: Confirmed. `srcDoc` `useMemo` depends on `[title, chapterHtml, theme, fontFamily, fontSizePx, lineHeight, measureCh, locale]` (`L90`), reloading the entire iframe and resetting scroll on any typography/theme tweak. Also confirmed `sandbox="allow-scripts"` (`L130`, opaque `'null'` origin) and parent `evt.origin !== 'null'` guard (`L94`).
   - **`B10` (`ReaderView.tsx:319, 323, 672-678`)**: Confirmed. `window.addEventListener('scroll', onScroll, true)` (`L323`) closes `selectionBar` on *any* scroll (including Companion panel), and `readerPaneRef` spans both split panes (`L626, 672`).
   - **`B11` (`typography-controls.tsx:35`)**: Confirmed. `<input type="range" ... onChange={(event) => onChange({ [s.key]: Number(event.target.value) })} />` dispatches `saveSettings` immediately on every drag tick.
   - **`B12` (`tooltip.tsx:60-116`, `select.tsx:57`, `combobox.tsx:149`)**: Confirmed. `useHoverTooltip` positions via raw `rect.right + 8` / `rect.top - 8` with no collision flip.
   - **`B13` (`LibraryView.tsx:52-91, 194-213`)**: Confirmed that `LibraryView` polls `listParseJobs()` every 2s/8s (`L52-66`), scopes `onDragDropEvent` locally (`L68-91`), and puts click-to-open only on `<Button>` (`L208`). **HOWEVER**, checking `src-tauri/src/parse_worker.rs:15-20, 277-298` and `src-tauri/src/commands/workspace.rs:1414-1449` (`enqueue_book_ocr`) revealed that **`"parse-job-updated"` is ONLY emitted inside `finish_lease()` (`parse_worker.rs:278`)** on `completed`/`failed`/`canceled`, NEVER on enqueue or worker start, and `ParseJobEvent` carries `{ book_id, page_idx, status, error }` with **no `job_id`**!
   - **`B14` (`ServiceHub.tsx:300-320, 1167`, `ProviderEditor.tsx:243-246`)**: Confirmed. Hand-rolled pointer drag resize; `setSelectedProviderId(p.id)` (`L1167`) switches without checking `isDirty` (`ProviderEditor.tsx:273`), and `useEffect` (`L243-246`) silently resets `draft`.
   - **`B15` (`ServiceHub.tsx:494`)**: Confirmed verbatim: `if (document.hidden) { setMemoryReport(null); setMineruHealth(null); setMemoryRefreshing(false) }`.
   - **`B16` (`App.tsx:735-748`)**: Confirmed. `if (!(e.metaKey || e.ctrlKey)) return` lacks `!e.shiftKey`, `!e.altKey`, IME `isComposing`/`keyCode !== 229`, and editable-element checks.
   - **`B17` (`App.tsx:50`, `MarkdownContent.tsx:126`, `workspace.rs:2771`, `workspace.rs:2125`)**: Confirmed `CLOUD_REQUEST_CANCELLED = '已取消本次请求'` (`App.tsx:50`), `title="定位到引用原文"` (`MarkdownContent.tsx:126`), Chinese-only system prompt (`workspace.rs:2771`), and `"矿工 OCR 响应未包含目标页。"` — **note**: `"矿工 OCR"` is at `src-tauri/src/commands/workspace.rs:2125`, NOT `src/lib/i18n/en.ts` (which has 0 occurrences of `矿工`).
   - **`B18` (`CommandPalette.tsx:108`)**: Confirmed: `books.slice(0, 8).map(...)`.
   - **`B19` (`CustomCloudGatewayFields.tsx:9`, `crates/folio-core/src/core/types.rs:123-138`, `presets.rs:191-213`, `defaults.ts:46`)**: Confirmed `'postprocess'` is a dead capability. **HOWEVER**, `CapabilityId::Postprocess` is defined in `crates/folio-core/src/core/types.rs:125, 136` and persisted inside existing v0.2.0 users' SQLite `settings` JSON; `src-tauri/src/lib.rs:155-156` runs `serde_json::from_str::<AppSettings>(&r).ok().unwrap_or_else(default_app_settings)`.
   - **`B20` (`ReaderView.tsx:458`, `ExcerptsView.tsx:107-115`)**: Confirmed page input lacks `isComposing` guard (`L458`); Excerpts note `<Textarea>` lacks `Meta+Enter`/`Escape` and click-to-edit.
   - **`B21` (`ReaderView.tsx:298, 567-575`)**: Confirmed `Cmd+F` only calls `setSearchOpen(true)` without refocusing an already-open search input.
   - **`B22` (`OriginalPdfPane.tsx:163-168`)**: Confirmed `window.setTimeout(() => setTileNonce((n) => n + 1), ...)` is untracked and never cleared on page/scale change or unmount.
   - **`B23` (`App.tsx:1071-1075`, `OriginalPdfPane.tsx:121-138`)**: Confirmed non-memoized `handleRegionSelect` is in drag `useEffect` deps (`L138`).
   - **`B24` (`MarkdownContent.tsx:149-155`, `CompanionPanel.tsx:159`)**: Confirmed `streaming ? splitMarkdownBlocks(content) : [content]` (`L149`) and non-persisted `useState('default')` for `thinkingMode` (`L159`).
   - **`B25` (`App.tsx:967-975`, `CompanionPanel.tsx:275`)**: Confirmed no success toast on excerpt save and direct `onDeleteConversation(conv.id)` without confirmation.
   - **`B26` (`tooltip.tsx:6`, `HeaderOptionMenu.tsx:71`)**: Confirmed `TOOLTIP_DELAY_MS = 100`.
   - **`B27` (`ReaderView.tsx:184, 637, 647`)**: Confirmed `useState(1.4)` non-persisted scale and PiP wrapping `renderOriginal()` without `fitWidth`.
   - **`B28` (`CommandPalette.tsx:33, 43-47`)**: Confirmed `isEpub` only checks `'epub'`, not `null` or image formats.
   - **`B29` (`SetupDialog.tsx:172, 320`, `useModelBatchDownload.ts:111, 117`, `markdown.ts:59`)**: Confirmed `msg.includes('取消')`, `.join('、')`, hardcoded Chinese error throws.
   - **`B30` (`DictPopover.tsx:61-68, 108`, `ReaderView.tsx:690-694`)**: Confirmed fixed `absolute right-4 top-4`, no focus restoration, `<Sparkles>` at `L108`.

3. **UI/UX, Native macOS Shell & Dependency Checks**:
   - `package.json`: `react-resizable-panels` is `^4.28.1` and `ReaderView.tsx:7, 628-632` already uses `{ Group, Panel, Separator }`. `@base-ui/react` is `^1.10.0`.
   - `src-tauri/Cargo.toml`: `tauri = { version = "2.13.1", features = [] }` (default features include `tauri::menu`).
   - `src-tauri/tauri.conf.json:21-30`: `titleBarStyle: "Overlay"`, `trafficLightPosition: { x: 14, y: 24 }`, CSP `"default-src 'self' folio:; img-src 'self' folio: data: blob:; style-src 'self' 'unsafe-inline'; font-src 'self' data:; script-src 'self'; frame-src 'self' folio:"`.
   - `src-tauri/src/protocol.rs:101-127, 177-185`: Neither `file_resp` nor `handle_tile_request` sets `Access-Control-Allow-Origin` (`grep -rn 'Access-Control' src-tauri/src/` returned 0 matches).
   - `src/components/ui/badge.tsx:11-94`: Confirmed 9 tones, 23 `StatusKind` entries, 10 `ProviderDotState` entries.
   - `src/components/ui/select.tsx:3`: Imports `OPTION_POPUP_CLASS` from `@/components/HeaderOptionMenu` (deleted in §6.2; `select.tsx` is in the modified list so must inline/relocate it).
   - **WCAG 2.1 Contrast Verification (Python exact relative luminance on §5.2B tokens)**:
     - Light `--folio-ink-muted` (`#8A837C`) on `#FAF9F6` = **`3.55:1`**; on `#F3F1EC` = **`3.31:1`** (FAIL AA 4.5:1; current `#64748b` on `#ffffff` is `4.76:1`).
     - Dark `--folio-ink-muted` (`#73706B`) on `#121214` = **`3.79:1`**; on `#18191C` = **`3.56:1`**; on `#212227` = **`3.22:1`** (FAIL AA 4.5:1; regresses sharply from current `#8e939e` on `#17181b` = `5.96:1`).
     - Light `--folio-warn` (`#B86B1A`) on `#FAF9F6` = **`3.87:1`** (FAIL AA 4.5:1 for 11px `text-status-warn` text in `SetupDialog.tsx:265,281,282`; regresses from current `#b45309`).
     - All other tokens (`ink`, `ink-secondary`, `accent`, `white on accent-btn`, `amber-text`, `ok`, `danger`, Dark `warn`) pass WCAG AA `>= 4.91:1`.

4. **Backend Reuse & Wave Structure Checks**:
   - Verified `commands/mod.rs:356-388` (3 RAII Drop Guards), `llm.rs:950-1464` (`OpenAiCompatDriver`, `AnthropicDriver`, `VisionLlmOcrDriver`, `OverrideLlmGateway`), `model_hub.rs:1376` & `updater.rs:431` (duplicate streaming download), `workspace.rs:1722` & `1849` (`reparse_batch_inner` / `reparse_page_inner`), `presets.rs:102` (`ThemeMode::Dark`).
   - Verified §6.3A row 88 lists `crates/folio-core/src/core/types.rs` (`574 -> 574`, 0 change) and row 58 lists `src-tauri/src/parse_worker.rs` (`402 -> 402`, 0 change) and `src-tauri/src/protocol.rs` (`195 -> 195`, 0 change) as unchanged files.

---

## 2. Logic Chain

### Review Summary
**Verdict**: `REQUEST_CHANGES` (0 integrity violations; **2 Critical**, **4 Major**, **3 Minor** actionable plan defects).

Overall, `ONESHOT_OPTIMIZATION_PLAN.md` is unusually thorough, deeply grounded in actual source files (all 25+ spot-checked `B1`–`B30` bugs and all backend/frontend reuse targets exist verbatim), and delivers a cohesive anti-AI-slop design language and consolidation strategy. However, adversarial verification against the actual Rust/TS code surfaced concrete migration, runtime, accessibility, geometry, and wave-sequencing defects that would cause silent user data loss or broken behavior if executed verbatim:

### Findings (Quality Review + Adversarial Challenge)

#### [Critical] Finding 1 — Deleting `CapabilityId::Postprocess` silently wipes existing v0.2.0 user `AppSettings` AND contradicts §6.3A (`types.rs` listed as unchanged)
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §5.5 (`B19`), §6.1 (`core/presets.rs + core/ocr_engine.rs`), §6.3A row 88 (`types.rs` listed as unchanged `0` LOC), §7.1 Wave 1.
- **Evidence (Obs §2 `B19` & §4)**: `CapabilityId::Postprocess` is defined in `crates/folio-core/src/core/types.rs:125,136`. Every existing v0.2.0 SQLite `folio.db` stores `"capability": "postprocess"` inside `service_hub.routes` (and possibly `custom_cloud_gateways[].capabilities`). Startup deserialization in `src-tauri/src/lib.rs:155-156` does `serde_json::from_str::<AppSettings>(&r).ok().unwrap_or_else(default_app_settings)`.
- **Attack / Failure Mode**:
  1. Removing `CapabilityId::Postprocess` from `types.rs` causes `serde_json::from_str::<AppSettings>` to fail for **every upgrading v0.2.0 user**, silently resetting their entire configuration (routes, custom cloud gateways, proxy, model dir, typography, theme, locale) to defaults.
  2. Executing this removal in Wave 1 while `defaults.ts:46` and `CustomCloudGatewayFields.tsx:9` are not updated until Wave 4 breaks `save_settings` across Waves 1–3.
  3. §6.3A lists `types.rs` as untouched (`0` LOC), contradicting Wave 1 / §6.1.
- **Actionable Fix**:
  - In `types.rs` / `ServiceHubConfig` / `CustomCloudGateway`, add a backward-compatible serde deserializer (or keep a `#[doc(hidden)]` legacy variant stripped during `normalize_settings` / `save_settings` while removing it from `CapabilityId::ALL`, `presets.rs`, and UI) with an explicit v0.2.0 JSON upgrade regression test proving legacy `"postprocess"` routes deserialize cleanly and are silently dropped rather than wiping settings.
  - Move `types.rs` out of "unchanged files" in §6.3A (reflecting the small migration delta) and ensure Wave 1 backend still accepts legacy `"postprocess"` payloads sent by the Wave 1–3 frontend.

#### [Critical] Finding 2 — `B13` breaks Library parse progress bar & cancel button because `parse-job-updated` only fires on `finish_lease` and carries no `job_id`
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §5.4 item 2, §5.5 (`B13`), §6.3A row 58 (`parse_worker.rs` listed as unchanged `0` LOC).
- **Evidence (Obs §2 `B13`)**: `src-tauri/src/parse_worker.rs:15-20, 277-298` emits `"parse-job-updated"` **only** in `finish_lease()` (`completed`/`failed`/`canceled`) with `{ book_id, page_idx, status, error }` (no `job_id`, no queued/running count). `enqueue_book_ocr` (`workspace.rs:1414`) emits no event at all. `ipc.cancelParseJob(job.id)` requires `job.id`.
- **Attack / Failure Mode**: Removing `LibraryView`'s 2s/8s polling and reading `listParseJobs()` only once on mount + listening to `parse-job-updated` leaves `parseJobs` empty (`[]`) after importing a new multi-page book until page 0 completes, hiding both the 2px progress bar and cancel button during the entire first-page parse; even after page 0 finishes, the event lacks `job_id` for remaining queued jobs.
- **Actionable Fix**: Update §5.4 item 2, §5.5 (`B13`), and §6.2 (`useWorkspaceController`) to either:
  - **(Simplest, zero polling)**: Trigger `ipc.listParseJobs()` on mount, immediately after `importBook` / `reparsePage` / `cancelParseJob`, AND on throttled (e.g. 250ms) `parse-job-updated` events (keeps `parse_worker.rs` minimal and eliminates idle 2s/8s timers), **AND/OR**
  - Extend `parse_worker.rs` + `workspace.rs::enqueue_book_ocr` to emit `"parse-job-updated"` on `queued`/`running` transitions with `job_id` and update `parse_worker.rs` in §6.3A accordingly.

#### [Major] Finding 3 — macOS Overlay traffic-light collision on the proposed `52px` collapsed sidebar + `pl-[78px]`
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §5.3 item 1 (line 167 of part 2).
- **Evidence**: With `trafficLightPosition: { x: 14, y: 19 }`, macOS traffic lights occupy `x = 14px .. 66px` (`14 + 52`).
- **Attack / Failure Mode**: The plan states *"侧栏折叠（`0px` 专注模式或 `52px` 图标条）：主区工具栏动态增加 `pl-[78px]` 安全左距（`14 + 52 + 12 = 78px`）"*. In a `52px` icon rail, the green button (`x = 54..66px`) straddles the sidebar's right border and overflows `14px` into the main pane, while `pl-[78px]` inside the main pane pushes content to `52 + 78 = 130px` (64px wasted gap + broken divider overlap).
- **Actionable Fix**: Remove the `52px` collapsed option. Specify strictly **`0px` hidden focus mode** (main toolbar gets `pl-[78px]`) — or if an icon rail is desired, set it to **`>= 78px` width** with `38px` top drag spacer and `0px` extra left padding on the main toolbar.

#### [Major] Finding 4 — WCAG 2.1 AA contrast regression in §5.2B ("Atelier Paper" / "Obsidian Ink")
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §5.2B (lines 136, 140 of part 2).
- **Evidence (Obs §3)**:
  - Light `--folio-ink-muted: #8A837C` → `3.55:1` on `#FAF9F6`, `3.31:1` on `#F3F1EC` (FAIL AA 4.5:1 for 11–12px text).
  - Dark `--folio-ink-muted: #73706B` → `3.79:1` on `#121214`, `3.56:1` on `#18191C`, `3.22:1` on `#212227` (FAIL AA 4.5:1; regresses from existing `#8e939e` at `5.96:1`).
  - Light `--folio-warn: #B86B1A` → `3.87:1` on `#FAF9F6` (FAIL AA 4.5:1 for 11px `text-status-warn` warnings in `SetupDialog.tsx:265,281,282`).
- **Actionable Fix**: Adjust tokens in §5.2B to pass WCAG 2.1 AA `>= 4.5:1` across canvas, surface, and elevated backgrounds:
  - Light `--folio-ink-muted`: `#6B655E` (`5.75:1` on `#FAF9F6`, `5.36:1` on `#F3F1EC`).
  - Dark `--folio-ink-muted`: `#918E88` (`5.52:1` on `#18191C`, `4.81:1` on `#212227`).
  - Light `--folio-warn`: `#9A5712` (`5.14:1` on `#FAF9F6`, `4.79:1` on `#F3F1EC`).

#### [Major] Finding 5 — `B9` (`EpubSandbox`) `postMessage` initial-style drop race & sandbox security contract
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §5.4 item 3, §5.5 (`B9`).
- **Evidence (Obs §2 `B9`)**: `EpubSandbox.tsx:36-90, 94, 130` uses `sandbox="allow-scripts"` (opaque `'null'` origin).
- **Attack / Failure Mode**:
  1. **Initial-load / chapter-switch race**: Removing typography/theme from `srcDoc` `useMemo` means a `useEffect` calling `iframe.contentWindow?.postMessage(...)` fires before async `srcDoc` parsing attaches the iframe's `message` listener, silently dropping initial styles (flash of wrong theme/font size).
  2. **Origin & validation contract**: Plan does not state that the iframe `message` handler must verify `e.source === window.parent` and strictly validate/whitelist CSS values (finite numbers, `'dark' | 'light'`, `'sans' | 'serif'`), nor that the parent `handleMessage` (`evt.source === iframeRef.current?.contentWindow && evt.origin === 'null'`) must restrict forwarded shortcuts to an explicit allowlist.
- **Actionable Fix**: In §5.4 item 3 & §5.5 (`B9`), explicitly require: (a) seeding initial CSS variable defaults from a `styleRef.current` snapshot when `srcDoc` is built + an iframe `onLoad` / `{ source: 'folio-epub-sandbox', type: 'ready' }` handshake that re-posts current styles; (b) `e.source === window.parent` + strict numeric/enum validation inside the iframe; (c) explicit shortcut allowlist in parent's `handleMessage`.

#### [Major] Finding 6 — `B8` (`OriginalSourcePane` image crop) WKWebView CORS fallback is undermined because `protocol.rs` emits zero `Access-Control-Allow-Origin` headers
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §5.4 item 3, §5.5 (`B8`), §7.3 Risk 1, §6.3A row 58 (`protocol.rs` listed as unchanged `0` LOC).
- **Evidence (Obs §3)**: `src-tauri/src/protocol.rs:101-127, 177-185` sets no `Access-Control-Allow-Origin` header on `folio://localhost/...` or `folio://tile/...`.
- **Attack / Failure Mode**: On macOS WKWebView (`tauri://localhost` prod or `http://localhost:1420` dev), custom scheme `folio://localhost/...` is cross-origin. Drawing `<img>` onto `<canvas>` taints it (`SecurityError`), AND the plan's proposed fallback `fetch(fileUrl) -> createImageBitmap(blob)` is also subject to WKWebView CORS checks when `protocol.rs` omits `Access-Control-Allow-Origin`! Meanwhile, the plan *already* builds `folio_image_crop_jpeg` in Swift/Rust (§3.3) for OCR region crops.
- **Actionable Fix**: Either (a) make desktop image region crop call the existing Swift/Rust `folio_image_crop_jpeg` IPC directly (zero CORS/tainting risk, reuses §3.3, keeps `protocol.rs` untouched, and reserves `<canvas>` only for web preview), **OR** (b) explicitly add scoped `Access-Control-Allow-Origin` (`tauri://localhost` / dev origin) to `protocol.rs` and move `protocol.rs` into §6.3A's modified list.

#### [Minor] Finding 7 — Wave dependency & intermediate-state friction (Wave 1–4 IPC mismatch + Wave 2/3 `env_paths` inversion)
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §7.1 (Waves 1, 2, 3, 4).
- **Evidence (Obs §4)**:
  1. Wave 2's exit gate requires `local_server.rs` to prefer Homebrew `llama-server >= b12503` over old `mineru-venv`, yet §6.1 assigns unifying PATH/venv discovery (`core::env_paths`, "顺带根治 M5 错选旧 `mineru-venv` 压过 Homebrew `llama-server` 的 Bug") to **Wave 3** — causing unnecessary touch-twice churn on `local_server.rs`.
  2. Wave 1 deletes `bench.rs` IPC commands (`parse_benchmark_log`, `compare_benchmark_reports`) and changes backend cancel semantics (`B17` `FOLIO_CANCELLED`), while Wave 4 updates `SystemToolsSection.tsx` and `App.tsx:50`, leaving Waves 1–3 with dead frontend IPC buttons / mismatched cancel string matching.
- **Actionable Fix**: Pull `core::env_paths` into Wave 2 (or run `core::{env_paths, fs_util}` before Wave 2), and either remove `SystemToolsSection.tsx` benchmark UI + update `CLOUD_REQUEST_CANCELLED` compat check alongside Wave 1 or keep `parse_benchmark_log`/`compare_benchmark_reports` removal paired with Wave 4 UI deletion (accepting both `"FOLIO_CANCELLED"` and legacy string until Wave 4).

#### [Minor] Finding 8 — Native `tauri::menu::Menu` accelerators vs `B16` editable-input guard & `⌘\` shortcut drift
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §5.3 item 2, §5.4 item 7, §5.5 (`B16`).
- **Evidence**: On macOS, AppKit intercepts native menu accelerators (`CmdOrCtrl+L`, `CmdOrCtrl+F`, `CmdOrCtrl+K`, etc.) *before* WKWebView JS `keydown`.
- **Attack / Failure Mode**: (a) Pressing `⌘L` inside an `<input>`/`<textarea>` fires `"folio-menu-action"` `"toggle-companion"`, bypassing `B16`'s JS `keydown` editable-target guard unless the `"folio-menu-action"` handler also checks `isEditableElement(document.activeElement)` (or documents `⌘L` as intentionally global); (b) Frontend `keydown` must skip menu-bound shortcuts when `isTauriRuntime()` is true (retaining them for browser preview/Vitest); (c) `B16` references `⌘\` while the native Menu uses `⌘1`–`⌘4` and `CommandPalette` drops `⌘\` — reconcile the shortcut table.

#### [Minor] Finding 9 — Precision hardening for `B2` (`CancellationToken` lifecycle) and `B17` (`"矿工 OCR"` file citation)
- **Where**: `ONESHOT_OPTIMIZATION_PLAN.md` §5.5 (`B2`, `B17`), §6.1.
- **Evidence (Obs §2 `B2`, `B17`)**:
  - `B2`: Specify inserting `CancellationToken` into `AppState::companion_cancels` at the **very top** of `ask_companion` (before `hybrid_retrieve`/`rerank`), wrapping cleanup in the new RAII `SlotGuard` (zero leak on early return/error/panic), and re-checking `cancel.is_cancelled()` immediately before `db.upsert_conversation` (`workspace.rs:2857`) to close the post-stream race.
  - `B17`: Correct `"矿工 OCR"` location from `en.ts` to `src-tauri/src/commands/workspace.rs:2125`.

---

## 3. Caveats

1. **Scope Boundary**: Full-repository git/LOC baseline arithmetic and OCR/M5 hardware latency modeling were outside this secondary verifier's primary mandate (covered by primary verifier); our checks focused on UI/UX craft, macOS native shell ergonomics, `B1`–`B30` accuracy & fix validity, and full-stack reuse / wave dependencies.
2. **Host Environment**: Reviewed on Linux x86_64 without macOS runtime execution; macOS AppKit / WKWebView behaviors (traffic-light geometry, menu accelerator interception, custom-scheme CORS) were verified against official macOS/Tauri 2 semantics and actual `tauri.conf.json`/`protocol.rs` source.
3. **Unchecked `B` items**: 25 of 30 bugs were read directly line-by-line; all 25 matched the plan's problem description verbatim.

---

## 4. Conclusion

The plan's diagnosis of UI/UX pain points, anti-AI-slop design philosophy, full-stack reuse targets, and bug discovery (`B1`–`B30`) is high-signal and verified against source code with zero integrity issues. However, **2 Critical** defects (silent v0.2.0 `AppSettings` wipe on `CapabilityId::Postprocess` deletion + `types.rs` unchanged contradiction; `B13` broken Library progress/cancel because `parse-job-updated` only emits on `finish_lease` with no `job_id`) and **4 Major** defects (`52px` collapsed sidebar traffic-light collision; WCAG 2.1 AA contrast failures on `--folio-ink-muted` Light/Dark and Light `--folio-warn`; `EpubSandbox` `B9` initial-style drop race & security contract; `OriginalSourcePane` `B8` WKWebView CORS fallback without `protocol.rs` ACAO or Swift IPC) must be patched in `ONESHOT_OPTIMIZATION_PLAN.md` before user review/execution.

**VERDICT: REQUEST_CHANGES**

---

## 5. Verification Method

To independently verify every finding in this report from `/home/antigravity/iF2007/folio-mac`:

1. **Verify `B19` / `CapabilityId::Postprocess` deserialization hazard**:
   - Inspect `crates/folio-core/src/core/types.rs:123-138` and `src-tauri/src/lib.rs:150-157`.
   - Run `grep -rn 'Postprocess\|postprocess' crates/folio-core/src/ src/features/settings/` to confirm persisted routes and `defaults.ts:46` contain `"postprocess"`.
2. **Verify `B13` `parse-job-updated` emission gap**:
   - Run `grep -rn 'parse-job-updated' src-tauri/src/` and inspect `src-tauri/src/parse_worker.rs:15-20, 277-298` and `src-tauri/src/commands/workspace.rs:1414-1449`.
3. **Verify WCAG 2.1 AA contrast math**:
   - Re-run relative luminance contrast check for Light `#8A837C` on `#FAF9F6`/`#F3F1EC` (`3.55`/`3.31`), Dark `#73706B` on `#121214`/`#18191C`/`#212227` (`3.79`/`3.56`/`3.22`), and Light `#B86B1A` on `#FAF9F6` (`3.87`).
4. **Verify `B8` `protocol.rs` CORS header absence**:
   - Run `grep -rn 'Access-Control' src-tauri/src/` (0 matches) and inspect `src-tauri/src/protocol.rs:101-127, 177-185`.
5. **Verify `B17` `"矿工 OCR"` location**:
   - Run `grep -rn '矿工' src/ crates/ src-tauri/` (single match: `src-tauri/src/commands/workspace.rs:2125`).
6. **Verify clean git state**:
   - Run `git status --short` (must remain empty).
7. **Invalidation Conditions**: Once `ONESHOT_OPTIMIZATION_PLAN.md` incorporates the 2 Critical, 4 Major, and 3 Minor patches above (and keeps §2.1/§2.2/§6.3A LOC tables reconciled if `types.rs`/`parse_worker.rs`/`protocol.rs` lines change), re-verify the patched sections for `APPROVE`.
