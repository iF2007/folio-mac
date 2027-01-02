# R1.3 Deep-Dive: UI/UX Craft, Native macOS Ergonomics & Frontend Architecture Blueprint

**Executive Summary:** A complete line-by-line audit of all **60 frontend production files (`13,977 LOC`)**, `index.html`, `public/theme-init.js`, and the Tauri 2 macOS shell (`src-tauri/src/lib.rs`, `src-tauri/src/protocol.rs`, `src-tauri/tauri.conf.json`, `src-tauri/capabilities/default.json`) uncovered **11 additional verified UX, IME, accessibility, and timer-race defects (`B20`–`B30`)** beyond Survey 2's `B1`–`B19`. By unifying Folio around an editorial native macOS design system (**Atelier Paper** Light / **Obsidian Ink** Dark, `'system'` default), moving to an `Overlay` unified sidebar/titlebar with a native `tauri::menu::Menu` and persisted window frame, eliminating 7 redundant/mirror files and consolidating state into `useSettingsStore` + `useWorkspaceController` + `OriginalSourcePane`, frontend production code drops cleanly from **13,977 → 10,690 LOC (-3,287 net / -23.52%)** even after honestly accounting for **+1,236 LOC** of new macOS & reading UX features (and **+170 Rust shell LOC** for native menu/window/cancel support).

---

## 1. Observation

### 1.1 Exact Scope & Baseline Verified via `git ls-files`
- **Frontend production (`src/` excluding `*.test.*` and `src/test/*`)**: **60 files, 13,977 LOC** (matches Survey 2 verbatim).
- **Frontend tests (`src/**/*.test.*`, `src/test/*`)**: **16 files, 11,192 LOC**.
- **Tauri shell & config audited**: `src-tauri/src/lib.rs` (519 LOC), `src-tauri/src/protocol.rs` (274 LOC), `src-tauri/tauri.conf.json` (50 LOC), `src-tauri/capabilities/default.json` (10 LOC), `src-tauri/Cargo.toml` (26 LOC), `index.html` (15 LOC), `public/theme-init.js` (16 LOC), `package.json` (56 LOC).
- **Already-installed UI dependencies (`package.json:15-35`)**: `@base-ui/react@^1.10.0`, `@tanstack/react-virtual@^3.15.4`, `cmdk@^1.1.1`, `dompurify@^3.5.2`, `katex@^0.16.47`, `lucide-react@^1.96.0`, `react-markdown@^10.1.0`, `react-resizable-panels@^4.28.1`, `sonner@^2.0.8`, `class-variance-authority`, `tailwind-merge`. **Zero new npm dependencies are required.**
- **Already-installed Tauri 2 features (`src-tauri/Cargo.toml:18`)**: `tauri = "2.13.1"` includes built-in `tauri::menu::*` (App/File/Edit/View/Go/Window native macOS menus) and `WindowEvent::Moved` / `Resized` without adding any new crate.

### 1.2 Newly Discovered Verified Defects (`B20`–`B30`, Extending Survey 2's `B1`–`B19`)

| # | Exact Location | Direct Observation (Verbatim / Code-Verified) | User / Ergonomic Impact |
|---|---|---|---|
| **B20** | `src/features/reader/ReaderView.tsx:458`, `src/features/excerpts/ExcerptsView.tsx:107-112` | Page-number `<Input>` uses `onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); commitPageInput() } }}` with **no `isComposing` / `keyCode === 229` IME guard**. Meanwhile `ExcerptsView`'s note `<Textarea>` has **no `onKeyDown` handler at all** (`⌘+Enter` doesn't save; `Esc` doesn't cancel; clicking an existing note doesn't open inline edit). | CJK IME confirmation prematurely commits page numbers; note editing forces mouse round-trips to click Save/Cancel. |
| **B21** | `src/features/reader/ReaderView.tsx:298, 567-575` | `Cmd+F` listener checks `(e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f'` without `!e.shiftKey && !e.altKey`, calls `setSearchOpen(true)`, and renders `<Input autoFocus ...>` with **no `ref`**. | When the find bar is already open and focus moved to text/Companion, pressing `⌘F` again does nothing instead of focusing and selecting the search input. |
| **B22** | `src/features/reader/OriginalPdfPane.tsx:163-168` | `onError` schedules `window.setTimeout(() => setTileNonce((n) => n + 1), 120 * tileRetriesRef.current)` without storing the timer ID in a ref or clearing it in cleanup/page-change effects. | Flipping away from a slow/failing tile within the backoff window fires the stale timer on the *new* page, incrementing `tileNonce` and causing a spurious re-fetch/flash. |
| **B23** | `src/App.tsx:1071-1075`, `src/features/reader/OriginalPdfPane.tsx:121-138` | `handleRegionSelect` is a non-memoized inline function recreated on every `App` render, while `OriginalPdfPane` lists `onRegionSelect` in its drag `useEffect` dependencies (`line 138`). | Any background `App` re-render mid-drag (e.g., a `parse-job-updated` event or toast state) tears down and re-registers `mousemove`/`mouseup` listeners while dragging a crop box. |
| **B24** | `src/components/MarkdownContent.tsx:149-155`, `src/features/companion/CompanionPanel.tsx:102-146, 159` | `MarkdownContent` computes `streaming ? splitMarkdownBlocks(content) : [content]`, collapsing `N` `<MemoMarkdownBlock>` nodes into `1` single node the instant streaming finishes. Also: assistant replies have **no Copy button** and fenced `<pre>` blocks have **no copy-code button**; `thinkingMode` (`CompanionPanel.tsx:159`) is ephemeral local state that resets to `'default'` whenever Companion closes/unmounts. | Visible full-message DOM/KaTeX layout jump when streaming completes; users must manually drag-select to copy answers/code; thinking preference is lost every time Companion is toggled. |
| **B25** | `src/App.tsx:967-975`, `src/features/companion/CompanionPanel.tsx:275` | `handleSaveExcerptSelection` saves to SQLite with **zero user feedback** (no toast or visual pulse), whereas clicking the `Trash2` icon in Companion history (`CompanionPanel.tsx:275`) deletes the entire conversation immediately with **zero confirmation or undo**. | Asymmetric feedback: safe actions feel broken (did Excerpt save?), destructive actions cause irreversible accidental data loss. |
| **B26** | `src/components/ui/tooltip.tsx:6`, `src/components/HeaderOptionMenu.tsx:71-106` | `TOOLTIP_DELAY_MS = 100` (5× faster than macOS HIG ~500ms); `HeaderOptionMenu` sets `role="menu"` / `role="menuitemradio"` on `<PopoverContent>` without ArrowUp/ArrowDown/Home/End roving keyboard focus. | Tooltips pop frantically on every mouse pass across toolbars; menu popovers violate WAI-ARIA keyboard navigation. |
| **B27** | `src/features/reader/ReaderView.tsx:184, 637, 647` | `scale` is hardcoded `useState(1.4)` (never persisted), and PiP (`w-64 h-72` / `w-[360px] h-[420px]`) renders `renderOriginal()` at the **same full main `scale` (1.4×)** instead of fit-to-width. | PiP shows only a zoomed top-left corner with dual scrollbars; user's preferred PDF zoom resets every time a book is opened. |
| **B28** | `src/features/settings/CommandPalette.tsx:33, 43-47` | `toggleSplitPip`, `toggleBilingual`, and `toggleCompanion` remain listed when `activeBookFormat === null` (no book open), and `toggleSplitPip` still shows for single-page images (`png/jpg/webp`). | Command Palette offers broken/no-op reader commands when browsing Library or Excerpts, or PiP on a 1-page image. |
| **B29** | `src/features/setup/SetupDialog.tsx:172, 320`, `src/features/settings/useModelBatchDownload.ts:111, 117`, `src/features/reader/ReaderView.tsx:615`, `src/features/reader/ReflowPane.tsx:122`, `src/lib/markdown.ts:59`, `src/lib/ocrEngines.ts:67, 87, 127` | Additional hardcoded Chinese strings & locale hacks beyond B17: `missing_models.join('、')` (`SetupDialog.tsx:320`), `msg.includes('取消')` (`SetupDialog.tsx:172`), `'已取消模型下载。'` / `` `下载失败：${file.filename}` `` (`useModelBatchDownload.ts:111, 117`), inline `locale === 'en' ? ...` (`ReaderView.tsx:615`), brittle regex stripping `replace(/^Copy\s+/i, '')` (`ReflowPane.tsx:122`), `'公式语法无法解析。'` (`markdown.ts:59`), Chinese fallback descriptors (`ocrEngines.ts:67, 87, 127`). | English UI still leaks Chinese punctuation/messages; brittle string-matching cancellation breaks under localization. |
| **B30** | `src/features/reader/DictPopover.tsx:61-68, 108`, `src/features/reader/ReaderView.tsx:690-694` | `DictPopover` renders `role="dialog"` with no initial focus target and no focus restoration on `Escape`; pinned statically to `absolute right-4 top-4 z-30` regardless of where the looked-up word is; uses `<Sparkles>` icon (`line 108`). | Keyboard users cannot tab naturally into the dictionary card; looking up a word at the bottom-left of the screen forces eye travel to top-right. |

### 1.3 Additional Shell & Architecture Observations
- **`src-tauri/tauri.conf.json:16-26`**: Already configures `"titleBarStyle": "Overlay"`, `"hiddenTitle": true`, `"trafficLightPosition": { "x": 14, "y": 24 }`, `"minWidth": 960`, `"minHeight": 640`, and `CSP` allowing `folio:`. However, `App.tsx:1142` places a full-width `44px` `<header>` across the entire window with `pl-[88px]`, stacking it on top of `ReaderView`'s `40px` toolbar (`84px` of double chrome) instead of using the native macOS unified sidebar-under-traffic-lights pattern!
- **`src-tauri/src/lib.rs:56, 130-131, 289-331`**: `fit_main_window_to_work_area` unconditionally moves the window to `wy` and stretches it to 100% monitor height on every launch, never reading or writing a saved window frame (`window_frame` in SQLite settings or `window-state.json`). There is **zero `tauri::menu::Menu` setup**.
- **`src-tauri/src/protocol.rs:28-30, 129-185`**: `folio://tile/{bookId}/{pageIdx}?scale=...&dark=...` serves JPEG/PNG tiles for PDFs (backed by `TileCache` with `max-age=3600`), while `folio://localhost/{bookId}/source.{ext}` serves original files (including imported PNG/JPG/WebP images with `Range` support). Thus:
  - Library thumbnails for PDFs can use `folio://tile/{id}/0?scale=0.35&dark=0` directly (`loading="lazy" decoding="async"`); images can use `folio://localhost/{id}/source.{ext}`; EPUBs use a refined typographic editorial book cover!
  - `OriginalSourcePane` can render PDFs via `folio://tile/...` AND imported images via `folio://localhost/{id}/source.{ext}` inside the **exact same** zoom/bbox-overlay/region-crop container! For image region crops (B8), `OriginalSourcePane` can crop directly on an offscreen `<canvas>` from the loaded `<img>` (zero backend IPC needed for image crop!), while PDFs continue using `fetchNativeCrop` via `folio://tile/...?x=...&y=...&w=...&h=...&scale=2`.
- **`src/App.tsx:101-198` (42+ state/ref hooks)**: `AppShell` owns settings, providers, OCR descriptors, theme, locale, offlineLock, updates, MinerU/Ovis readiness, books, activeBook, page blocks cache, search preparation, translations, excerpts, dictionary, and Companion streaming — then prop-drills **25+ callbacks** into `ServiceHub` and **30+ props** into `ReaderView` and `CompanionPanel`.
- **`src/index.css:35-115` + `public/theme-init.js:3` + `src/lib/theme.ts:24` + `crates/folio-core/src/core/presets.rs:102`**: All four places hardcode `'dark'` as the default theme and `index.css:81-98` uses stock Tailwind Slate/Blue (`#ffffff`, `#f6f8fa`, `#e2e8f0`, `#0f172a`, `#2563eb`). Also `index.html:6` has `<meta name="color-scheme" content="dark light" />` and `index.html:7` has a hardcoded `#2860c8` blue SVG favicon.

---

## 2. Logic Chain

1. **Why Folio feels like a web SaaS dashboard rather than a native macOS reading instrument (§1.2, §1.3, Survey 2 §1.2):**
   - Stacking a permanent `44px` global header (`App.tsx:1142`) with low-frequency preferences (`Models`, `Offline lock`, `Language`, `Theme`) above `ReaderView`'s `40px` toolbar (`ReaderView.tsx:441`) wastes `84px` of vertical reading space and violates macOS HIG's unified sidebar-toolbar paradigm (Finder, Notes, Apple Books, Preview).
   - Missing macOS `tauri::menu::Menu` (`lib.rs:28-58`), aggressive `100ms` hover tooltips (`tooltip.tsx:6`), unpersisted window geometry (`lib.rs:289-331`), mouse-only page turning (`ReaderView.tsx:296`), and non-native `"Cmd+O"` shortcut strings (`CommandPalette.tsx:38-44`) break muscle memory for macOS desktop users.
   - Generic Tailwind Slate/Blue (`index.css:81-98`), `Sparkles` icons (`CompanionPanel.tsx:245`, `ReflowPane.tsx:89`, `DictPopover.tsx:108`), and 23-variant badge / 10-dot soup (`badge.tsx:11-94`, `ServiceHub.tsx:1164-1175`) create visual noise that competes with academic reading.
2. **Why architectural consolidation simultaneously improves UX AND cuts >23% of frontend production LOC (§1.1, §1.3, Survey 2 §1.4):**
   - **Removing the global top header widgets** deletes `HeaderOptionMenu.tsx` (114L), `LanguageSwitcher.tsx` (87L), `ThemeSwitcher.tsx` (45L), `QuickRoutingPopover.tsx` (179L), and `RouteTargetSelect.tsx` (28L) = **-453 LOC** while directly eliminating 4 of the 6 duplicated controls on screen.
   - **Making Rust IPC the single source of truth for catalogs** eliminates ~376 LOC of duplicated 28-provider / 10-model / 30-file-SHA / 12-OCR-engine mirrors across `defaults.ts` and `ocrEngines.ts`, replaced by a single `65L` `catalog.fixture.ts` for browser preview & unit tests, plus deleting `copy.ts` (**-241 LOC**).
   - **Unifying duplicated primitives** (`useModelBatchDownload` across ServiceHub/ProviderEditor/SetupDialog, `react-resizable-panels` across ReaderView/ServiceHub, `SecretField` across ProviderEditor/ProxySettingsCard, `@base-ui/react` combobox replacing 406L `combobox.tsx`, 4-state `badge.tsx` replacing 23-state soup, deleting `useHoverTooltip`) removes **>1,100 LOC** of bug-prone boilerplate while fixing `B12`, `B14`, `B26`, and `B29`.
   - **Extracting `useSettingsStore` + `useWorkspaceController`** breaks `App.tsx` (1,377L) and `ServiceHub.tsx` (1,411L) into focused, testable units with zero prop-drilling cascades, making `B1` (pageOnly reparse + cancel), `B2` (Companion `CancellationToken` Stop/Retry), `B11` (debounced typography), `B13` (global drag-drop + push-event Library), and `B15` (preserve state across `document.hidden`) straightforward and leak-free.

---

## 3. Caveats

1. **Test suite migration scope (`11,192 LOC` across 16 Vitest files)**: Removing `src/lib/copy.ts` dead exports, `QuickRoutingPopover.tsx`, `HeaderOptionMenu.tsx`, `LanguageSwitcher.tsx`, `ThemeSwitcher.tsx`, dev benchmark UI, and `defaults.ts` 28-provider static arrays will require updating existing Vitest tests (`App.test.tsx`, `ServiceHub.test.tsx`, `SetupDialog.test.tsx`, `challenger.regressions.test.tsx`, `i18n.test.tsx`, `tooltip.test.tsx`) to import i18n messages from `src/lib/i18n` and mock/seed catalogs via a shared `src/test/tauriHarness.ts`. This is a feature, not a bug: it also cuts ~3,392 LOC of brittle duplicate test scaffolding.
2. **Browser preview mode (`npm run dev` without Tauri)**: Because `isTauriRuntime()` is `false` in Vite browser preview and jsdom Vitest runs, `useSettingsStore` MUST load `src/features/settings/catalog.fixture.ts` (a lean 3-provider, 2-model, 2-OCR-descriptor fixture) whenever `!isTauriRuntime()`, while desktop Tauri mode ALWAYS hydrates live from Rust (`list_providers`, `list_ocr_engine_descriptors`, `list_model_catalog`, `get_presets`, `get_settings`). Tests needing extra providers simply override the mock response in `tauriHarness.ts`.
3. **No visual screenshots of Dark mode / Library / Excerpts / Companion / EPUB**: As noted in Survey 2, those views were audited via complete source-code inspection rather than rendered screenshots. Post-implementation visual QA on macOS must capture fresh Light + Dark screenshots of all 7 views (`verify_local_mac.sh` or Playwright/Tauri snapshot).
4. **`react-resizable-panels` v4 API**: `package.json:29` uses `react-resizable-panels@^4.28.1` (`Group`, `Panel`, `Separator` as seen in `ReaderView.tsx:7, 628-632`), NOT v2's `PanelGroup`/`PanelResizeHandle`. All new resize layouts (Companion panel & Settings Provider sidebar) must use the v4 `Group` / `Panel` / `Separator` exports and persist layout via `id` / `onLayoutChanged` + `localStorage`.
5. **Cross-track coordination for Rust shell additions**: Native macOS `tauri::menu::Menu`, window frame persistence, `cancel_companion`, and locale-aware Companion prompts add **~+170 prod LOC** in `src-tauri/src/`. This must be included in the master plan's canonical Rust LOC table (more than offset by removing `bench.rs` + benchmark IPC `-225 prod LOC`).

---

## 4. Conclusion

### 4.1 Concrete Native macOS Design System ("Atelier Paper" & "Obsidian Ink")

#### A. Design Philosophy
Folio is a quiet, archival **macOS scholarly reading studio** — inspired by Apple Books, iA Writer, and Readwise Reader rather than an admin SaaS console:
- **Content first, chrome recedes**: Warm paper surfaces, ultra-fine translucent hairlines, zero heavy bordered card grids competing with prose, and zero `Sparkles` AI clichés.
- **Restrained color semantics**: Graphite/slate-cobalt interactive accent; warm editorial amber reserved **exclusively** for reading highlights, 5-way sync pulses, and excerpts; Local vs Cloud distinguished by subtle typographic metadata (never 4-way neon green/purple row stripes).
- **Native macOS ergonomics**: Default `'system'` theme, `Overlay` unified sidebar under traffic lights, native macOS Menu Bar, persisted window frame, `⌘` glyph hints, `500ms` tooltip delay, full keyboard & trackpad pinch navigation.

#### B. Exact CSS Design Tokens (`src/index.css`, `public/theme-init.js`, `src/lib/theme.ts`, `presets.rs`)
Change default theme to `'system'` in **all 4 places**:
- `crates/folio-core/src/core/presets.rs:102`: `theme: ThemeMode::System`
- `src/lib/theme.ts:24`: `return 'system'`
- `public/theme-init.js:3`: `var scheme = stored === 'light' ? 'light' : stored === 'dark' ? 'dark' : 'light dark';` (and fallback `light` when `matchMedia('(prefers-color-scheme: light)').matches`)
- `index.html:6-7`: `<meta name="color-scheme" content="light dark" />` + warm archival ink favicon (`#1C1917` with `#FAF9F6` F glyph).

Exact token table for `src/index.css`:

| Token (`--folio-*`) | Light — **Atelier Paper** (`[data-theme="light"]`) | Dark — **Obsidian Ink** (`:root` / `[data-theme="dark"]`) | Semantic Usage |
|---|---|---|---|
| `--folio-canvas` | `#FAF9F6` | `#121214` | Primary reading canvas & document stage |
| `--folio-surface` | `#F3F1EC` | `#18191C` | Sidebar, toolbar, secondary panes |
| `--folio-surface-elevated` | `#FFFFFF` | `#212227` | Popovers, dialogs, cards, inputs |
| `--folio-surface-hover` | `rgba(28, 25, 23, 0.045)` | `rgba(255, 255, 255, 0.055)` | Subtle macOS list/button hover |
| `--folio-hairline` | `rgba(28, 25, 23, 0.09)` | `rgba(255, 255, 255, 0.09)` | 1px native vibrancy dividers & control borders |
| `--folio-hairline-strong` | `rgba(28, 25, 23, 0.16)` | `rgba(255, 255, 255, 0.16)` | Focused/hovered border |
| `--folio-ink` | `#1C1917` | `#ECEAE4` | Primary editorial text (warm charcoal / warm ivory) |
| `--folio-ink-secondary` | `#57534E` | `#A8A59E` | Secondary UI labels, bilingual translations |
| `--folio-ink-muted` | `#8A837C` | `#73706B` | Captions, shortcuts, metadata |
| `--folio-accent` | `#2B5B84` | `#7DAEE0` | Active tabs, focus rings, links, primary text accent |
| `--folio-accent-btn` | `#255278` | `#356BA1` | Solid primary CTA fill (WCAG AA ≥ 4.5:1 with `#FFFFFF`) |
| `--folio-accent-soft` | `rgba(43, 91, 132, 0.10)` | `rgba(125, 174, 224, 0.16)` | Selected nav pill, active segment tint |
| `--folio-accent-border` | `rgba(43, 91, 132, 0.32)` | `rgba(125, 174, 224, 0.42)` | Selected border |
| `--folio-amber` | `#C88428` | `#E5A952` | **Strictly** 5-way bbox sync, highlights, excerpts, citations |
| `--folio-amber-text` | `#8C5610` | `#F0BE73` | Citation chips, excerpt page tags |
| `--folio-amber-soft` | `rgba(200, 132, 40, 0.12)` | `rgba(229, 169, 82, 0.15)` | Active paragraph sync highlight & citation bg |
| `--folio-ok` | `#2A7B56` | `#5EC496` | Status `ready` (Running / Installed / Saved) |
| `--folio-warn` | `#B86B1A` | `#E5A952` | Status `attention` (Needs key / model / offline blocked) |
| `--folio-danger` | `#B93838` | `#F28B8B` | Error text & destructive confirmation |
| `--folio-danger-btn` | `#B93838` | `#C03B3B` | Destructive CTA fill |

#### C. Typography, Spacing, Radii & Vibrancy Rules
- **UI Typography**: `--font-sans: -apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Hiragino Sans GB", sans-serif` with strict compact macOS scale: `11px` metadata/captions (`tabular-nums`), `12px` controls/inputs/buttons (`h-7` compact / `h-8` standard), `13px` sidebar nav & body, `15px–17px` page titles (`font-semibold tracking-[-0.015em]`).
- **Reading Reflow Typography**:
  - Sans: `"SF Pro Text", "PingFang SC", -apple-system, sans-serif`
  - Serif (Editorial): `"New York", "Iowan Old Style", "Songti SC", "STSong", Georgia, serif`
  - Mono: `"SF Mono", ui-monospace, Menlo, monospace`
  - Default `measure_ch`: `66–68ch`, `line_height`: `1.75`, generous horizontal breathing room (`px-8 py-8` on canvas).
- **Radii & Elevation**:
  - Inline controls (`Button`, `Input`, `Select`, `SegmentedControl`): `rounded-[6px]` (macOS native control radius).
  - Surfaces & cards (`SectionCard`, `LibraryCard`, `ExcerptCard`): `rounded-[10px]`, hairline border (`1px solid var(--folio-hairline)`), zero heavy drop shadows on flat cards.
  - Floating popovers / dialogs / selection HUD: `rounded-[10px]` + `backdrop-filter: blur(16px) saturate(1.4)` with subtle macOS popover shadow (`0 10px 30px -6px rgba(0,0,0,0.18), 0 0 0 1px var(--folio-hairline)`).
- **Iconography**: Replace all `<Sparkles>` (`CompanionPanel.tsx:245`, `DictPopover.tsx:108`, `ReflowPane.tsx:89`) with `<MessageSquareQuote>` (Companion), `<BookOpenText>` (Dictionary explain), and `<ScanText>` (Formula OCR upgrade).

#### D. Calm 4-State Semantic Status System (Replacing 23 `StatusKind` & 10 `ProviderDotState`)
Collapse `src/components/ui/badge.tsx` (134L → 68L) from 9 tones / 23 `StatusKind` / 10 `ProviderDotState` down to **4 calm semantic states** (plus a `working` spinner modifier):

| Calm State (`SemanticStatus`) | Visual Dot (6px) | Badge Tone | Replaces Legacy States |
|---|---|---|---|
| `ready` | Solid `--folio-ok` (`#2A7B56` / `#5EC496`) | Quiet green tint | `running`, `available`, `configured`, `saved`, `success`, `offline` |
| `active` | Solid `--folio-accent` (`#2B5B84` / `#7DAEE0`) | Quiet slate-cobalt tint | `enabled`, `update` |
| `attention` | Solid `--folio-warn` / `--folio-danger` (for `error` severity) | Quiet amber or soft red tint | `warning`, `blocked`, `partial`, `error` |
| `muted` | Hollow `1.5px` ring `--folio-ink-muted` | Hairline neutral | `disabled`, `stopped`, `missing`, `unconfigured`, `unknown`, `external`, `online`, `follow` |
| `working` (modifier) | Pulsing `--folio-accent` dot / `LoaderCircle` spin | Quiet slate-cobalt tint | `working` |

- **Provider sidebar rule**: Each provider row shows **ONLY** `[6px StatusDot] [Provider Name]` (1 clean line, max-height `30px`, zero wrapping, zero pill badges, zero broken 6-item legend!). Hovering the dot shows a tooltip with the exact reason (e.g., `"Active for OCR · Running"` or `"Needs API key"`). Detailed status badges render **once** in the right-hand editor header.

---

### 4.2 Tauri 2 Native macOS Shell Specification (`tauri.conf.json` & `src-tauri/src/`)

#### A. Window Configuration (`src-tauri/tauri.conf.json`)
Keep `"titleBarStyle": "Overlay"` and `"hiddenTitle": true`, and adjust `trafficLightPosition` so the 3 traffic lights sit optically centered inside the `38px` sidebar titlebar strip:
```json
"windows": [{
  "title": "Folio",
  "width": 1280,
  "height": 820,
  "minWidth": 960,
  "minHeight": 640,
  "titleBarStyle": "Overlay",
  "hiddenTitle": true,
  "trafficLightPosition": { "x": 14, "y": 19 }
}]
```
- When sidebar is **expanded (`180px`)**: Top `38px` of the sidebar is an empty `data-tauri-drag-region` hosting the traffic lights on the left and the subtle sidebar-collapse icon (`PanelLeftClose`) on the right (`pr-2`), while the main pane's `38px` contextual toolbar runs flush at `y=0` with **zero double-header**.
- When sidebar is **collapsed (`0px` focus mode in Reader, or `52px` rail)**: The main pane's contextual toolbar dynamically applies `pl-[78px]` (safe inset clearing macOS traffic lights `14 + 52 + 12 = 78px`) so controls NEVER collide with traffic lights!

#### B. Native macOS Menu Bar (`src-tauri/src/menu.rs`, wired in `src-tauri/src/lib.rs`)
Build via Tauri 2's built-in `tauri::menu::{MenuBuilder, SubmenuBuilder, MenuItemBuilder, PredefinedMenuItem}` in `.setup(...)` and emit `"folio-menu-action"` (`action: string`) to the main webview on `.on_menu_event(...)`:

| Top-Level Menu | Items & Native Accelerators | Action Emitted / Built-in Behavior |
|---|---|---|
| **Folio** (App) | About Folio (`PredefinedMenuItem::about`), Check for Updates…, —, Settings… (`CmdOrCtrl+,`), —, Services, Hide, Hide Others, Show All, Quit (`CmdOrCtrl+Q`) | `check-updates`, `open-settings`, native macOS predefined items |
| **File** | Import Document… (`CmdOrCtrl+O`), —, Export Excerpts… (`CmdOrCtrl+Shift+E`), —, Close Window (`CmdOrCtrl+W`) | `import-document`, `export-excerpts`, native close |
| **Edit** | Undo, Redo, —, Cut, Copy, Paste, Select All, —, Find in Document… (`CmdOrCtrl+F`) | Native predefined edit items (fixes native WebView copy/paste/undo!) + `find-in-doc` |
| **View** | Original (`CmdOrCtrl+1`), Split (`CmdOrCtrl+2`), Reflow (`CmdOrCtrl+3`), Picture-in-Picture (`CmdOrCtrl+4`), —, Bilingual Translation (`CmdOrCtrl+B`), Companion Panel (`CmdOrCtrl+L`), Toggle Sidebar (`CmdOrCtrl+Alt+S`), —, Zoom In (`CmdOrCtrl+=`), Zoom Out (`CmdOrCtrl+-`), Actual Size (`CmdOrCtrl+0`), —, Command Palette… (`CmdOrCtrl+K`), Enter Full Screen | `view-original`, `view-split`, `view-reflow`, `view-pip`, `toggle-bilingual`, `toggle-companion`, `toggle-sidebar`, `zoom-in`, `zoom-out`, `zoom-reset`, `open-palette`, native fullscreen |
| **Go** | Library (`CmdOrCtrl+Shift+L`), Excerpts (`CmdOrCtrl+Shift+X`), —, Previous Page (`CmdOrCtrl+[`), Next Page (`CmdOrCtrl+]`), —, Re-parse Current Page (`CmdOrCtrl+Shift+R`) | `nav-library`, `nav-excerpts`, `prev-page`, `next-page`, `reparse-page` |
| **Window** | Minimize, Zoom, —, Close | Native macOS `PredefinedMenuItem` |

> Note: Frontend `App.tsx` handles `folio-menu-action` via a single `switch`, avoiding duplicate shortcut firing when Tauri's native accelerator already intercepted the keystroke!

#### C. Window-Frame Persistence (`src-tauri/src/lib.rs`)
- Add `WindowFrame { x: i32, y: i32, width: u32, height: u32, maximized: bool }` persisted to `data_dir.join("window-frame.json")` (tiny JSON, zero SQLite lock contention on resize).
- On `RunEvent::Ready` / `setup`:
  1. Read `window-frame.json`. Validate that the saved rectangle intersects at least one currently connected `available_monitors()` work area by `>= 100×100` physical px (handles unplugged external monitors safely!).
  2. If valid: restore `set_position` + `set_size` (and `maximize()` if saved maximized).
  3. Only if missing or off-screen: fall back to `fit_main_window_to_work_area` (centered comfortable default `min(1360, work_w * 0.88)` × `min(900, work_h * 0.90)` instead of forcing 100% height!).
- Subscribe to `win.on_window_event(|e| ...)` for `WindowEvent::Moved` and `WindowEvent::Resized`, debouncing writes by `400ms` via a background `tokio::sync::watch` or timestamp atomic so dragging a window never spams disk I/O.

---

### 4.3 Screen-by-Screen Concrete UX & Micro-Interaction Blueprint

#### 1. App Shell & Unified Sidebar (`src/App.tsx`)
- **Single-bar chrome**: Delete the permanent `44px` global `<header>` completely! Each view renders its own `38px` contextual top bar (`data-tauri-drag-region`) flush at the top of `<main>`.
- **macOS Source-List Sidebar**:
  - Width: `180px` expanded (`bg-surface border-r border-hairline`), `0px` (hidden, focus mode) or `52px` compact icon rail toggled via `⌘⌥S` or the top-right sidebar button.
  - Top `38px`: clean drag region clearing traffic lights + collapse button.
  - Nav items (`Library`, `Reader`, `Excerpts`, `Settings`): calm `32px` rows with `rounded-[6px]`, subtle `bg-accent-soft text-accent font-medium` active state (remove left blue bar hack), and quiet update dot on `Settings` when `updateInfo?.has_update`.
  - **Sidebar Footer**: Single quiet Offline Lock status chip (**shown only when Offline Lock is ON**, clicking jumps to Settings → General; zero permanent toggle switch in chrome!) + subtle `⌘K` Command Palette trigger button.
- **Global Drag-and-Drop (Fixes B13)**: Move `getCurrentWebviewWindow().onDragDropEvent` from `LibraryView` up to `App.tsx` (using `tRef.current.library.dragDropInvalid` so locale changes never go stale!) with a clean full-window translucent drop-overlay (`"Drop PDF, EPUB, or image to open in Folio"`).

#### 2. LibraryView (`src/features/library/LibraryView.tsx`)
- **38px Contextual Top Bar**: Left: `Library` title + subtle muted count (`12`). Right: compact search input (`w-52 h-7`), sort dropdown (`Recent` / `Title`), primary `+ Import` button (`⌘O`).
- **Format Filter Bar**: Quiet segmented pills (`All · PDF · EPUB · Images · Quick-parsed`) + single slim readiness banner ONLY when active local OCR engine is uninstalled/unreachable.
- **Editorial Book Cards**:
  - **Entire card is clickable** (`role="button"` / `<button>` card body or stretched link) to open immediately (Fixes B13); Delete `Trash2` button sits quietly top-right on hover/focus (`e.stopPropagation()`).
  - **Cover / Thumbnail**:
    - PDF: `folio://tile/{id}/0?scale=0.35&dark=0` (`aspect-[3/4] object-cover object-top`, `loading="lazy" decoding="async"`, subtle paper shadow + fallback skeleton while loading).
    - Image: `folio://localhost/{id}/source.{ext}` (`object-cover`).
    - EPUB: Refined typographic linen/paper spine cover with serif title monogram (zero ugly blank boxes).
  - **Push-Event Live Progress (Fixes B13)**: Delete the 2s/8s `listParseJobs()` polling loop (`LibraryView.tsx:52-66`) completely! Fetch `listParseJobs()` **once** on mount, then maintain `activeJobsByBook` reactively from `listenParseJobUpdated` events in `useWorkspaceController`. Render a thin `2px` progress bar directly on each actively-parsing book card with an inline Cancel `×` button.

#### 3. ReaderView — PDF, Image & EPUB (`ReaderView.tsx`, `OriginalSourcePane.tsx`, `ReflowPane.tsx`, `EpubSandbox.tsx`, `DictPopover.tsx`)
- **Clean 38px Single Contextual Toolbar (Fixes B4 & B8)**:
  - **Left cluster**: `[Sidebar toggle when collapsed]` `[TOC/Excerpts Drawer]` `[Truncated Book Title]` `[Calm normalized Tier label: Flash / Basic / Standard / Advanced via i18n, never raw lowercase]`. (Hide `TOC` button for single-page images with no TOC.)
  - **Center cluster**: Pagination `< [1] / 24 >` with IME-safe `Enter` commit (`B20`). **Completely hidden for 1-page images (`isImage && totalPages === 1`)**.
  - **Right cluster**:
    - View mode `SegmentedControl`: For PDF → `Original | Split | Reflow | PiP`; For Image → `Original | Split | Reflow` (no PiP!); For EPUB → hidden.
    - `Bilingual` toggle (PDF & Image only) — when active, target-language compact dropdown appears smoothly inline (or moves into `Aa` popover below `1040px` so total width stays `< 780px` at `960px` minWidth, **eliminating B4 overflow completely**!).
    - `Copy` icon-only dropdown (`Plain / Markdown / Bilingual / LaTeX`) — never overflows.
    - `Companion` toggle (`⌘L`).
    - `Aa / Options` (`MoreHorizontal`) popover: Typography (`Sans/Serif`, debounced sliders for Font Size / Line Height / Measure), Dark-invert PDF toggle, and explicit **Re-parse** section with **two clear actions**: `"Re-parse this page"` (`pageOnly: true`, default!) and `"Re-parse whole document"` (`pageOnly: false`), plus a live **Cancel** button while reparsing (**Fixes B1**)! Remove dev-only `Parse details` raw JSON snapshot viewer from production menu.
- **Unified `OriginalSourcePane` for PDF + Image (Fixes B5, B6, B8, B22, B23, B27)**:
  - Serves BOTH `kind: 'pdf'` (`folio://tile/{bookId}/{pageIdx}?scale=...&dark=...`) and `kind: 'image'` (`folio://localhost/{bookId}/source.{ext}`) inside ONE viewport with identical bbox overlays, click-to-sync amber highlight, zoom, and Region Crop Q&A!
  - **Zero-flicker double-buffered tile loading (B5)**: Never put `pageIdx`/`scale`/`tileNonce` in React `key`. Preload the target URL into an offscreen `new Image()` (tracking a monotonic request ID and clearing any retry timer on cleanup — **Fixes B22**); keep the previous decoded `<img>` visible (with subtle `opacity-85` + thin top progress line) until `onload` resolves, then swap atomically.
  - **Floating bottom-center subtle zoom & crop HUD** (appears on pane hover / active crop, `backdrop-blur-md bg-surface-elevated/90`): `[−] [140%] [+] [Fit]` + `[Crop region (⌥+drag)]` — 1-click accessible instead of buried 3 clicks deep!
  - **Trackpad pinch-zoom & persisted scale (B7, B27)**: Listen to `wheel` with `e.ctrlKey` (macOS Safari/WKWebView trackpad pinch gesture) on the source pane container (`{ passive: false }`), smoothly clamping `scale` to `0.6–3.0` and persisting via `useLocalStorageState('folio:pdf-scale', 1.4)`.
  - **Scoped `Option/Alt` HUD guard (B6)**: Ignore `keydown` for `Alt` when `document.activeElement` is `INPUT`, `TEXTAREA`, `SELECT`, or `isContentEditable`, OR when cursor is outside the source pane.
  - **Image region crop (B8)**: For `kind === 'image'`, crop the selected `NormalizedRect` directly from the loaded `<img>` onto an offscreen `<canvas>` (`toDataURL('image/jpeg', 0.9)`) and attach to Companion identically to PDF crops!
  - **PiP fix (B27)**: Pass `fitWidth={true}` to `OriginalSourcePane` inside PiP so the mini preview fits cleanly to the PiP frame width without horizontal scrollbars.
- **`ReflowPane` Editorial Polish (Fixes B3, B10, `reader-pdf-en.jpg` overlaps)**:
  - **Non-overlapping `BlockCopyToolbar`**: Move out of line-1 text area (`top-1.5 right-2`) to a subtle top-right pill floating **above** the block border (`-top-3 right-2`, `h-5 px-1.5`, icon-only Copy + ChevronDown, zero `"Text"` text clutter) visible only on hover/focus-within (NOT permanently stamped on `isActive` unless hovered!).
  - **Prose cursor**: Change `<article>` from `cursor-pointer` to `cursor-text` (`ReflowPane.tsx:284`).
  - **Bilingual KaTeX & Quiet Styling (B3)**: Render `tr.translated_text` via `<RichText text={tr.translated_text} />`! Delete the repeated blue `<Badge>Translation</Badge>` on every paragraph (`ReflowPane.tsx:307`); style translation cleanly with a quiet `border-l-2 border-hairline-strong pl-3.5 mt-2 text-[0.93em] text-ink-secondary` (only showing a subtle warning chip if `tr.shield_fallback` is true).
  - **Actionable Empty State**: Show a primary `"Parse this page"` button (or live spinning progress indicator if a parse job is running for `bookId`) right inside `reflow-empty-page`.
- **Pane-Scoped `selectionBar` & Anchored `DictPopover` (Fixes B10, B30)**:
  - Measure `selectionBar` coordinates against the **active reading pane's ref** (`reflowPaneRef` or `epubContainerRef`), NEVER the combined Split `readerPaneRef`, so it never crosses the vertical divider!
  - Attach scroll dismissal ONLY to `reflowScrollRef` (and iframe `scroll` postMessage), never global `window` capture scroll (`ReaderView.tsx:319`).
  - Show a crisp toast (`"Saved to Excerpts"`) when clicking Excerpt (**Fixes B25**).
  - Anchor `DictPopover` using `computeSelectionPopoverStyle(dictState.anchor, activePaneRect, 320, 260)` right next to the looked-up word (**Fixes B30**), auto-focus its close button on open, and restore focus to the previously active element on `Esc`.
- **`EpubSandbox` Zero-Reload Styling & Shortcut Bridge (Fixes B9)**:
  - Build `srcDoc` ONLY from `[title, chapterHtml, locale]` (initial palette/typography passed via CSS custom properties on `:root`).
  - Send theme, fontFamily, fontSizePx, lineHeight, and measureCh changes via `iframeRef.current?.contentWindow?.postMessage({ source: 'folio-epub-host', type: 'style', ... }, '*')`, updating CSS variables in place — **zero iframe reload, 100% scroll position preservation**!
  - Inside iframe script:
    1. Listen to `selectionchange` (debounced 120ms) + `mouseup`: when selection clears, emit `{ source: 'folio-epub-sandbox', type: 'selection-clear' }` so parent dismisses `selectionBar`.
    2. Listen to `scroll`: emit `{ source: 'folio-epub-sandbox', type: 'scroll' }` to dismiss `selectionBar`.
    3. Listen to `keydown`: intercept `⌘K`, `⌘F`, `⌘L`, `⌘+`, `⌘-`, `⌘0`, `ArrowLeft`, `ArrowRight`, `Escape` (when no text selected / not typing) and forward `{ source: 'folio-epub-sandbox', type: 'shortcut', key, metaKey, ctrlKey, shiftKey, altKey }` to parent!
- **Full Reader Keyboard Navigation (Fixes B7, B21)**:
  - When focus is NOT inside an input/textarea/select/contentEditable and no modal is open:
    - `ArrowLeft` / `PageUp`: Previous page/chapter
    - `ArrowRight` / `PageDown`: Next page/chapter
    - `⌘+` / `⌘=` : Zoom in (`+0.2`), `⌘-` : Zoom out (`-0.2`), `⌘0` : Reset to `1.4` (or Fit)
    - `Escape` : Close Search → Region Select → DictPopover → Drawer (in priority order)
    - `⌘F` (`!shift && !alt`): Open search bar AND `searchInputRef.current?.focus(); searchInputRef.current?.select()`.

#### 4. CompanionPanel (`src/features/companion/CompanionPanel.tsx`, `src/components/MarkdownContent.tsx`, `workspace.rs`)
- **Single 38px Header**: `[MessageSquareQuote] Companion` (no `Sparkles`, no truncated `bookTitle` badge since you are already reading that book!) + right actions: `[New Chat]` `[History Popover]` `[Close]`.
- **Delete the redundant 2nd sub-header bar (`CompanionPanel.tsx:301-375`)**: Move both the compact **Model switcher trigger** (quiet text pill, opens existing model/provider popover) and the **Thinking toggle** (`useLocalStorageState('folio:thinking-mode', 'default')`, **Fixes B24**) cleanly into the **composer footer bar** (like Claude/Cursor desktop)!
- **Real Stream Cancellation (`Stop`) & `Retry` (Fixes B2)**:
  - Backend (`src-tauri/src/lib.rs` + `workspace.rs:2830`): Add `companion_cancels: Arc<Mutex<HashMap<String, CancellationToken>>>` to `AppState` and expose `#[tauri::command] cancel_companion(request_id: String)`. Insert token before `gw.stream_chat(..., token.clone())`, remove in cleanup, and **skip SQLite writes (`upsert_conversation`/`insert_message`) if `token.is_cancelled()`**!
  - Frontend: Add `companionInFlightRef` double-send guard. While `loading === true`, replace Send with a crisp **Stop** (`Square`) button calling `ipc.cancelCompanion(activeStreamMsgId)`. Also cancel any active stream inside `resetCompanionConversation`, `handleSelectConversation`, and `resetBookContext` so switching chats/books never leaks GPU or writes orphan DB rows.
  - On `error`: Render an inline **Retry** button beside the error alert that replays `lastCompanionRequestRef.current`.
- **Editorial Messages & Stable Markdown (Fixes B24, B25)**:
  - Remove raw monospace `<Badge>{msg.model}</Badge>` from every reply (`CompanionPanel.tsx:143`); show a subtle hover action row at the bottom of assistant messages: `[Copy Markdown]` + muted model name.
  - In `MarkdownContent.tsx`: Always use `splitMarkdownBlocks(content)` (whether `streaming` is true or false!) so finishing a stream never remounts the entire DOM/KaTeX tree (**Fixes B24**); localize citation tooltip via `useI18n()` (**Fixes B17**); add a quiet hover `Copy` button on fenced `<pre>` code blocks.
  - In Companion History popover: Replace instant 1-click delete (`CompanionPanel.tsx:275`) with an inline 2-click confirm (`Delete?` / `Confirm`) or `ConfirmDialog` (**Fixes B25**).
  - Auto-growing composer `<Textarea>` (`min-h-[38px] max-h-[140px]`, auto-height on `input` change).
- **Locale-Aware Backend System Prompt (Fixes B17)**: Read `s.locale` in `workspace.rs:2770-2793`: when `s.locale.starts_with("en")`, use English system prompt (`"You are an academic reading companion. Answer concisely and accurately using only the cited source excerpts below, citing sources inline as [n]..."`) and `"Selected passage:\n{x}\n\nQuestion: {q}"`.

#### 5. ExcerptsView (`src/features/excerpts/ExcerptsView.tsx`)
- **38px Contextual Header**: `Excerpts` + count + Search input + Book filter + Group-by-Book toggle (`Chronological | By Book`) + `Export Markdown`.
- **Editorial Quote Cards**:
  - Warm archival surface (`bg-surface-elevated border-hairline`), `2px` warm amber left rail on the quote block rendered in the user's preferred reading font (`font-serif` when serif selected).
  - Clickable book/page reference (`p. 14 · Attention Is All You Need`) jumps straight to source.
  - Hover actions: `Jump`, `Copy Quote`, `Copy Markdown` (copies `> quote\n\nnote — *Book*, p. X`), `Edit Note`, `Delete`.
  - **Inline Note Ergonomics (Fixes B20)**: Clicking an existing note enters edit mode; inside `<Textarea>`, **`⌘+Enter`** saves (with `!isImeEnter`), **`Escape`** cancels without saving.

#### 6. Settings (`ServiceHub.tsx`, `ProviderEditor.tsx`, `SystemToolsSection.tsx`) & `SetupDialog.tsx`
- **Consistent Naming**: Sidebar = `Settings`, view heading = `Settings` (zero duplicate top-bar `Services & Models`).
- **Streamlined 4-Tab Architecture** (down from 5 noisy tabs):
  1. **General**: Appearance (`System / Light / Dark` — moved here from global header!), Language (`简体中文 / English` — moved here from global header!), Scene Presets (`Local Offline / Hybrid Fast / Cloud Lite / Custom`), **Single** Offline Lock toggle, **Single** Model Download Source & PyPI Mirror, Network Proxy (`ProxySettingsCard`), and collapsible Resource/Memory Status bar (preserving state across `document.hidden` — **Fixes B15**!).
  2. **Models & Providers**: Unified split view (`react-resizable-panels` replacing hand-rolled resize — **Fixes B14**) with **1-line clean provider list** (`[6px calm StatusDot] [Name]`, zero multi-badge soup, zero broken legend!) + `ProviderEditor` on the right.
     - **Dirty-state protection (Fixes B14)**: Track `editorDirtyRef` from `ProviderEditor`; switching providers or tabs while dirty opens a clean `ConfirmDialog` (`"Discard unsaved changes?"`).
     - **Delete duplicate `ModelSourceSelector`** from `ProviderEditor.tsx:560` (replace with a quiet link `"Download source: Hugging Face · Change in General →"`).
     - **Delete `runStandaloneBatch`** (`ProviderEditor.tsx:301-342`) — always consume shared `useModelBatchDownload`.
     - **Delete dead `'postprocess'`** from `CustomCloudGatewayFields.tsx:9` (**Fixes B19**).
  3. **Routing**: Clean capability routing table with widened target column (`minmax(168px, auto)` so `"Follow Companion Q&A"` never truncates!), removing quadruple Local/Cloud stripe/badge/fill encoding (use a plain `<Select>` + subtle `Local` / `Cloud` muted tag). Single source of truth for capability routing!
  4. **Reading & Tools**: Reading defaults (Font, Default View, **debounced** `TypographySliders`, Dark-invert PDF), Active OCR engine knobs (**single** `pdf_render_dpi` control — remove duplicate raw number input from Advanced!), Translation & Guardrails (Target language, Fallback policy, Citation validation, LaTeX shield), Advanced Local Runtime Tuning (collapsible, minus duplicate DPI), App Updates, Local `.mdx` Dictionaries, Local MCP Server, and Backup/Restore. **Completely delete dev-only MinerU Benchmark Log Parser & JSON Comparator UI (`SystemToolsSection.tsx:252-312`)**.
- **`SetupDialog.tsx`**:
  - Refactor `handleDownload` (`SetupDialog.tsx:74-108, 181-229`) to reuse `useModelBatchDownload` (eliminating the 3rd batch download state machine!).
  - Fix hardcoded `'、'` (`line 320`) and `msg.includes('取消')` (`line 172`) (**Fixes B29**).

#### 7. CommandPalette (`src/features/settings/CommandPalette.tsx`)
- **Unbounded Book Search (Fixes B18)**: Remove `books.slice(0, 8)` (`line 108`); pass all `books` to `cmdk` so every book in the library is searchable by title/format.
- **Native macOS Shortcut Glyphs**: Replace `"Cmd+O"`, `"Cmd+,"`, `"Cmd+\\"`, `"Cmd+F"`, `"Cmd+L"` with crisp `<kbd>` chips: `⌘O`, `⌘,`, `⌘\`, `⌘F`, `⌘L`, `⌘B`, `⌘⌥S`.
- **Context-Aware Guards (Fixes B28)**: Only show Reader actions (`Split/PiP`, `Bilingual`, `Re-parse page`, `Zoom In/Out/Reset`, `Find in document`) when `activeBook !== null` (and hide `Split/PiP` on EPUB and `PiP` on single-page images).
- **Quick Preferences**: Keep direct `Theme: System / Light / Dark`, `Language: 简体中文 / English`, `Toggle Sidebar (⌘⌥S)`, `Toggle Offline Lock`, and `Apply Preset` so removing those toggles from the global header costs power users zero speed!

---

### 4.4 Frontend Component Reuse & State Consolidation Architecture

Without adding any external state library (pure React 19 Context + custom hooks + existing `@base-ui/react` & `react-resizable-panels`):

```
src/
├── store/
│   └── useSettingsStore.tsx       # Single source of truth: appSettings, providers, ocrDescriptors,
│                                  # presets, theme, locale, offlineLock, serialized saveSettings queue,
│                                  # debounced typography patch, checkRouteReadiness, Rust IPC hydration
│                                  # (with catalog.fixture.ts fallback for browser preview / unit tests)
├── hooks/
│   └── useWorkspaceController.ts  # Books, activeBook, pageBlocks LRU/cache, push-event parseJobs map,
│                                  # translations, excerpts, dictionary (with anchor), Companion stream +
│                                  # cancelCompanion + Retry, reparse (pageOnly/doc + AbortController),
│                                  # global Tauri drag-and-drop, native macOS menu event dispatcher
├── lib/
│   ├── hooks.ts                   # useLocalStorageState<T>, useDebouncedCallback, isImeEnter(e)
│   ├── ipc.ts                     # Typed Tauri commands (+ cancelCompanion, window frame) + 5 tiny meta constants
│   ├── ocrEngines.ts              # Thin runtime descriptor lookup / tier / DPI normalization (no static 12-engine copy)
│   └── ...                        # bbox.ts, blockCopy.ts, downloadPool.ts, format.ts, markdown.ts, theme.ts, i18n/
├── components/ui/
│   ├── badge.tsx                  # Calm 4-state SemanticStatus (ready | active | attention | muted + working)
│   ├── combobox.tsx               # Lean Base UI combobox (replaces 406L hand-rolled blur-race widget)
│   ├── secret-field.tsx           # Shared SecretField (ProviderEditor + ProxySettingsCard)
│   ├── tooltip.tsx                # Base UI Tooltip only (500ms macOS delay; useHoverTooltip deleted)
│   └── typography-controls.tsx    # Optimistic local slider + 250ms debounced commit (Fixes B11)
└── features/
    ├── reader/
    │   ├── OriginalSourcePane.tsx # Unified PDF + Image viewport (bbox sync, pinch-zoom, zero-flicker, crop)
    │   ├── ReaderView.tsx         # Uses react-resizable-panels for BOTH Split AND Companion sidebar
    │   ├── ReflowPane.tsx         # Gutter BlockCopyToolbar, bilingual <RichText>, empty-page CTA
    │   ├── EpubSandbox.tsx        # postMessage live style updates + shortcut/selection-clear bridge
    │   └── DictPopover.tsx        # Anchored dialog with focus management
    ├── companion/CompanionPanel.tsx
    ├── library/LibraryView.tsx
    ├── excerpts/ExcerptsView.tsx
    ├── settings/
    │   ├── catalog.fixture.ts     # Tiny 3-provider / 2-model preview & test fixture (65 LOC)
    │   ├── ServiceHub.tsx         # 4 crisp tabs, react-resizable-panels, dirty-editor guard
    │   ├── ProviderEditor.tsx     # Consumes useModelBatchDownload + SecretField
    │   ├── useModelBatchDownload.ts # Single batch download hook shared by ServiceHub, ProviderEditor, SetupDialog
    │   └── SystemToolsSection.tsx # Updates, .mdx dicts, MCP, Backup/Restore (benchmark UI removed)
    └── setup/SetupDialog.tsx      # Reuses useModelBatchDownload
```

**How Vitest & Browser Preview Work Cleanly Without Duplicating 28 Providers in TS:**
- In desktop Tauri (`isTauriRuntime() === true`): `useSettingsStore` calls `ipc.listProviders()`, `ipc.listOcrEngineDescriptors()`, `ipc.getPresets()`, `ipc.getSettings()`, and `ipc.listModelCatalog()` concurrently in a single startup wave — Rust `folio-core` is the **sole authoritative catalog**.
- In browser preview (`npm run dev` without Tauri) and Vitest unit tests: `useSettingsStore` falls back to `src/features/settings/catalog.fixture.ts` (3 representative providers: `mineru_local`, `ovis_ocr3`, `openai`; 2 models; 2 OCR descriptors; 65 LOC total). Integration tests that assert specific provider behaviors inject them through a shared `createMockTauriBackend()` helper in `src/test/tauriHarness.ts`.

---

### 4.5 Exact Per-File Frontend Production LOC Budget (100% Honest Accounting)

> Verified baseline: **60 frontend prod files = 13,977 LOC**. Target accounts for **every deletion AND every new UX/architecture file & addition**.

#### A. Deleted Files (7 files: `-890 LOC`)

| File | Current LOC | Target LOC | Delta | Rationale |
|---|---:|---:|---:|---|
| `src/lib/copy.ts` | 241 | 0 | **-241** | 22 dead/test-only Chinese copy exports removed; 5 tiny constants/types moved to `ipc.ts` |
| `src/features/reader/OriginalPdfPane.tsx` | 196 | 0 | **-196** | Replaced by unified `OriginalSourcePane.tsx` (PDF + Image) |
| `src/components/QuickRoutingPopover.tsx` | 179 | 0 | **-179** | Eliminates duplicate 3rd model-routing UI (`ServiceHub` Routing + Companion picker remain) |
| `src/components/HeaderOptionMenu.tsx` | 114 | 0 | **-114** | Global header menus removed; `OPTION_POPUP_CLASS` inlined into `select.tsx` |
| `src/components/LanguageSwitcher.tsx` | 87 | 0 | **-87** | Moved to Settings → General + CommandPalette (`⌘K`) |
| `src/components/ThemeSwitcher.tsx` | 45 | 0 | **-45** | Moved to Settings → General + CommandPalette (`⌘K`) + macOS Menu |
| `src/components/RouteTargetSelect.tsx` | 28 | 0 | **-28** | Eliminates 4-way Local/Cloud stripe/fill soup; plain `<Select>` used |

#### B. New / Extracted Reusable Files (6 files: `+1,071 LOC`)

| File | Current LOC | Target LOC | Delta | Rationale |
|---|---:|---:|---:|---|
| `src/hooks/useWorkspaceController.ts` | 0 | 440 | **+440** | Extracted book/page/blocks/push-jobs/translation/reparse-abort/Companion-cancel/drag-drop/menu controller |
| `src/features/reader/OriginalSourcePane.tsx` | 0 | 240 | **+240** | Unified PDF + Image pane (zero-flicker tile swap, pinch-zoom, bbox sync, canvas/native crop, scoped `Alt`, cleaned retry) |
| `src/store/useSettingsStore.tsx` | 0 | 220 | **+220** | Single settings/providers/readiness/save-queue/debounced-typography context |
| `src/features/settings/catalog.fixture.ts` | 0 | 65 | **+65** | Minimal 3-provider/2-model browser-preview & unit-test fixture |
| `src/components/ui/secret-field.tsx` | 0 | 58 | **+58** | Shared IME-safe secret input used by `ProviderEditor` & `ProxySettingsCard` |
| `src/lib/hooks.ts` | 0 | 48 | **+48** | Shared `useLocalStorageState`, `useDebouncedCallback`, `isImeEnter` |

#### C. Modified Existing Files (33 files: `-3,633` reductions / `+165` additions = `-3,468 net`)

| File | Current LOC | Target LOC | Delta | Key Changes |
|---|---:|---:|---:|---|
| `src/App.tsx` | 1,377 | 285 | **-1,092** | Thin macOS unified sidebar shell consuming `useSettingsStore` & `useWorkspaceController`; removes 44px global header & 42 hooks |
| `src/features/settings/ServiceHub.tsx` | 1,411 | 820 | **-591** | 4 crisp tabs, `react-resizable-panels`, 1-line provider list, dirty guard (`B14`), no `document.hidden` wipe (`B15`), removes duplicate controls |
| `src/features/settings/defaults.ts` | 439 | 170 | **-269** | Deletes 28-provider / 10-model / 30-file-SHA / 3-preset / `computeDynamicMemoryMb` mirrors & 10-dot logic |
| `src/components/ui/combobox.tsx` | 406 | 175 | **-231** | Lean Base UI combobox replacing hand-rolled listbox/blur-race/hover-tooltip hack |
| `src/features/settings/ProviderEditor.tsx` | 689 | 465 | **-224** | Deletes duplicate `runStandaloneBatch`, `ModelSourceSelector`, `LOCAL_CAP_MAP`; uses `SecretField` & 4-state status |
| `src/lib/i18n/zh-CN.ts` | 1,030 | 850 | **-180** | Prunes benchmark, 23-badge, legend, QuickRouting, `postprocess`, snapshot strings; adds Stop/Retry/page-vs-doc/menu keys |
| `src/lib/i18n/en.ts` | 999 | 825 | **-174** | Symmetric cleanup + fixes `"矿工 OCR"` & missing English labels (`B17`/`B29`) |
| `src/features/reader/ReaderView.tsx` | 732 | 590 | **-142** | `react-resizable-panels` for Companion, removes JSON snapshot modal, adds keyboard nav (`B7`), page-vs-doc reparse + cancel (`B1`), pane-scoped `selectionBar` (`B10`), anchored `DictPopover` (`B30`), overflow fix (`B4`) |
| `src/features/setup/SetupDialog.tsx` | 395 | 275 | **-120** | Reuses `useModelBatchDownload`; fixes `'、'` & cancel match (`B29`) |
| `src/features/settings/SystemToolsSection.tsx` | 320 | 200 | **-120** | Deletes dev-only MinerU benchmark log parser & JSON report comparator |
| `src/lib/ocrEngines.ts` | 177 | 80 | **-97** | Deletes static 12-engine mirror & Chinese fallbacks (`B29`); keeps thin runtime helpers |
| `src/lib/i18n/catalog.ts` | 305 | 225 | **-80** | Prunes unsupported/retired entries & `LOCAL_CAP_MAP` duplication |
| `src/features/companion/CompanionPanel.tsx` | 434 | 360 | **-74** | Removes 2nd model bar, `bookTitle` badge, per-message model pill, `Sparkles`; adds Stop, Retry, Copy answer, auto-grow composer, confirm delete (`B2`, `B24`, `B25`) |
| `src/components/ui/badge.tsx` | 134 | 68 | **-66** | Collapses 9 tones / 23 `StatusKind` / 10 `ProviderDotState` → 4 calm semantic states + `working` |
| `src/components/ui/tooltip.tsx` | 116 | 54 | **-62** | Deletes `useHoverTooltip` (`B12`); sets macOS `TOOLTIP_DELAY_MS = 500` (`B26`) |
| `src/components/ProxySettingsCard.tsx` | 179 | 140 | **-39** | Uses shared `SecretField`, trims redundant client mirror logic |
| `src/components/ui/select.tsx` | 104 | 82 | **-22** | Removes `useHoverTooltip` noise (`B12`), inlines `OPTION_POPUP_CLASS` |
| `src/lib/ipc.ts` | 364 | 350 | **-14** | Removes benchmark IPC, dead `postprocess`/`isOvisOcrModelId`/`LEGACY_MINERU_MODEL_IDS`, Chinese error; adds `cancelCompanion` & 5 small meta constants |
| `src/features/settings/CustomCloudGatewayFields.tsx` | 96 | 84 | **-12** | Removes dead `CUSTOM_CLOUD_PROTOCOLS` & `'postprocess'` (`B19`) |
| `src/features/settings/useModelBatchDownload.ts` | 170 | 162 | **-8** | Removes hardcoded Chinese error strings (`B29`), supports SetupDialog progress |
| `src/components/NetworkSourceControls.tsx` | 54 | 48 | **-6** | Imports meta from `ipc.ts` instead of `copy.ts` |
| `src/features/library/LibraryView.tsx` | 225 | 220 | **-5** | Deletes 2s/8s polling & local drag-drop; adds full-card open, cover thumbnails, push-event progress bars (`B13`) |
| `src/lib/theme.ts` | 62 | 60 | **-2** | Default `'system'` theme |
| `src/lib/markdown.ts` | 138 | 136 | **-2** | Removes hardcoded Chinese error string (`B29`) |
| `src/lib/downloadPool.ts` | 75 | 74 | **-1** | Removes hardcoded Chinese `valueText` (`B17`) |
| `src/components/ui/typography-controls.tsx` | 39 | 50 | **+11** | Optimistic local slider state + 250ms debounced `onChange` (`B11`) |
| `src/features/reader/DictPopover.tsx` | 116 | 126 | **+10** | Focus management + focus restore on `Esc`, replaces `Sparkles` (`B30`) |
| `src/features/settings/CommandPalette.tsx` | 121 | 134 | **+13** | Unbounded book search (`B18`), native `⌘` glyphs, active-book guards (`B28`), zoom/sidebar actions |
| `src/features/reader/ReflowPane.tsx` | 320 | 340 | **+20** | Gutter `BlockCopyToolbar`, bilingual `<RichText>` (`B3`), quiet translation rail, empty-page parse CTA |
| `src/index.css` | 309 | 330 | **+21** | Atelier Paper / Obsidian Ink tokens, vibrancy popover helpers, editorial reading scale |
| `src/components/MarkdownContent.tsx` | 157 | 178 | **+21** | Stable block-split eliminating stream-end flicker (`B24`), localized citation title (`B17`), `<pre>` copy button |
| `src/features/reader/EpubSandbox.tsx` | 137 | 168 | **+31** | `postMessage` live style updates (`B9`), shortcut forwarding, `selection-clear`/`scroll` bridge, Atelier/Obsidian palette |
| `src/features/excerpts/ExcerptsView.tsx` | 127 | 165 | **+38** | Editorial quote cards, `⌘+Enter`/`Esc` note editing (`B20`), book grouping, Copy as Markdown |

#### D. Unchanged Existing Files (20 files: `1,330 LOC` → `1,330 LOC`, Delta `0`)
`button.tsx` (43), `dialog.tsx` (117), `empty-state.tsx` (43), `info-hint.tsx` (32), `input.tsx` (12), `popover.tsx` (33), `progress-bar.tsx` (21), `section.tsx` (163), `segmented-control.tsx` (67), `switch.tsx` (20), `tabs.tsx` (47), `streamStore.ts` (27), `routeReadiness.ts` (129), `bbox.ts` (33), `blockCopy.ts` (391), `format.ts` (20), `i18n/index.tsx` (112), `utils.ts` (6), `main.tsx` (13), `vite-env.d.ts` (1).

#### E. Rollup Summary (Frontend Prod, Frontend Tests & Tauri Shell Rust Delta)

| Layer | Current LOC | Gross Reductions | Gross Additions | Target LOC | Net Delta | % Change |
|---|---:|---:|---:|---:|---:|---:|
| **Frontend Prod (`src/` non-test)** | **13,977** (60 files) | **-4,523** | **+1,236** | **10,690** (59 files) | **-3,287** | **-23.52%** |
| **Frontend Tests (`src/**/*.test.*`, `src/test/`)** | **11,192** (16 files) | -4,100 | +708 (harness + B1–B30 tests) | **~7,800** | **~-3,392** | **~-30.3%** |
| **Tauri Shell UX Additions (`src-tauri/src/`)** | *(counted in Rust track)* | -225 (`bench.rs` + IPC) | +170 (`menu.rs` + window frame + `cancel_companion` + locale prompt) | *(net -55)* | **-55** | *(honestly netted)* |

---

### 4.6 Complete Bug Verification Matrix (`B1`–`B30`)

| Bug | Target File(s) | Exact Fix | Automated Vitest / Rust / Manual Verification Assertion |
|---|---|---|---|
| **B1** | `ReaderView.tsx`, `useWorkspaceController.ts`, `CommandPalette.tsx` | Split into `"Re-parse this page"` (`pageOnly: true`) vs `"Re-parse whole document"` (`pageOnly: false`); add `reparsingRef` re-entrancy guard + `reparseAbortRef` Cancel button; emit loading/success toast for single-page reparse too. | **Vitest (`ReaderFlow.test.tsx`)**: Clicking primary Re-parse invokes `reparse_page` **once** for current page only; double-click is ignored while in-flight; clicking Cancel stops multi-page loop after current page; single-page emits success toast. |
| **B2** | `src-tauri/src/lib.rs`, `workspace.rs`, `useWorkspaceController.ts`, `CompanionPanel.tsx` | Store `CancellationToken` per `request_id` in `AppState::companion_cancels`; add `cancel_companion` command; skip SQLite insert if canceled; render Stop button during streaming & Retry button on error; abort on chat/book switch. | **Rust test**: canceling token mid-stream returns canceled error and inserts **0** DB rows. **Vitest**: Stop button calls `cancel_companion(requestId)`; Retry replays `lastCompanionRequestRef`; double-submit blocked while loading. |
| **B3** | `ReflowPane.tsx` | Replace `<p>{tr.translated_text}</p>` with `<p><RichText text={tr.translated_text} /></p>` and remove per-block `<Badge>Translation</Badge>`. | **Vitest (`ReaderFlow.test.tsx`)**: Bilingual block with `"$E=mc^2$"` renders `.katex` HTML inside `translation-block-*` and renders zero `"Translation"` pill badges. |
| **B4** | `ReaderView.tsx` | Single 38px toolbar; hide irrelevant image controls; icon-only Copy dropdown; move target-lang select inside popover/compact slot below `1040px`. | **Manual / JSDOM layout check**: At `960px` window width with Bilingual ON, `toolbar.scrollWidth <= toolbar.clientWidth` (zero clipping). |
| **B5** | `OriginalSourcePane.tsx` | Remove `pageIdx`/`scale`/`tileNonce` from `<img key>`; double-buffer via offscreen `new Image()` keeping previous tile visible until `onload`. | **Vitest**: Changing `pageIdx` keeps the `<img>` DOM node mounted (same element reference) and retains previous `src` until new image fires `onload`. |
| **B6** | `OriginalSourcePane.tsx` | Ignore `Alt` keydown when focus is in input/textarea/select/contentEditable or pointer is not inside source pane. | **Vitest**: Focusing Companion `<textarea>` and pressing `Alt` does **not** render the region-hint HUD. |
| **B7** | `ReaderView.tsx`, `src-tauri/src/menu.rs` | Bind `←`/`→`/`PageUp`/`PageDown` (guarded against inputs/selection), `⌘+`/`⌘-`/`⌘0`, and prioritized `Esc` close; add visible hover zoom/crop HUD. | **Vitest**: Pressing `ArrowRight` advances page; pressing `ArrowRight` inside search input does NOT turn page; `⌘+`/`⌘-`/`⌘0` updates scale. |
| **B8** | `OriginalSourcePane.tsx`, `ReaderView.tsx` | Render PNG/JPG/WebP through `OriginalSourcePane` with bbox overlays, click-to-sync, zoom, and offscreen `<canvas>` crop to Companion. | **Vitest**: Image book renders `[data-testid="original-source-surface"]` with clickable bbox overlays; dragging with regionSelectMode invokes `onRegionSelect` with base64 JPEG crop. |
| **B9** | `EpubSandbox.tsx` | Remove style/theme deps from `srcDoc` `useMemo`; send `{ source: 'folio-epub-host', type: 'style', ... }` via `postMessage`; emit `selection-clear`, `scroll`, and `shortcut` messages from iframe script. | **Vitest**: Updating `fontSizePx` or `theme` calls `contentWindow.postMessage` without mutating `iframe.srcDoc`; `selection-clear` dismisses `selectionBar`; forwarded `⌘F` opens find bar. |
| **B10** | `ReaderView.tsx` | Measure `selectionBar` against active pane ref (`reflowPaneRef`/`epubPaneRef`), not combined Split container; dismiss only on active pane scroll, not global `window` scroll. | **Vitest**: Scrolling Companion list does NOT dismiss `ask-on-select-bar`; computed `left` stays within active pane bounds. |
| **B11** | `typography-controls.tsx`, `useSettingsStore.tsx` | Maintain optimistic local slider state and debounce `saveSettings` IPC by `250ms` (flush on pointerup/blur). | **Vitest**: Firing 10 rapid `change` events on font-size slider invokes `save_settings` **once** after 250ms with final value. |
| **B12** | `tooltip.tsx`, `select.tsx`, `combobox.tsx` | Delete `useHoverTooltip` completely; rely solely on Base UI `<Tooltip>` with built-in viewport collision flip (`Positioner`). | **Vitest (`tooltip.test.tsx`)**: Hovering Select/Combobox trigger does NOT spawn redundant manual tooltip portals; `<Tooltip>` uses `500ms` delay. |
| **B13** | `App.tsx`, `useWorkspaceController.ts`, `LibraryView.tsx` | Lift `onDragDropEvent` to `App.tsx` using `tRef`; delete 2s/8s `listParseJobs` polling and update job progress from `parse-job-updated`; make full book card clickable. | **Vitest (`App.test.tsx`)**: Clicking book card body opens Reader; `listParseJobs` called once on mount (0 polling ticks after `vi.advanceTimersByTime(20_000)`); drag-drop works while in Reader/Settings. |
| **B14** | `ServiceHub.tsx`, `ProviderEditor.tsx` | Replace hand-rolled sidebar resize with `react-resizable-panels`; track `isDirty` via ref and open `ConfirmDialog` before switching provider/tab with unsaved edits. | **Vitest (`ServiceHub.test.tsx`)**: Editing `baseUrl` then clicking another provider shows discard-confirm dialog; canceling keeps unsaved draft intact. |
| **B15** | `ServiceHub.tsx` | On `document.hidden`, pause polling timer ONLY — never null out `memoryReport` or `mineruHealth`. | **Vitest (`ServiceHub.test.tsx`)**: Dispatching `visibilitychange` with `document.hidden = true` preserves rendered memory budget and MinerU status. |
| **B16** | `App.tsx` | Guard global shortcuts with `!e.shiftKey && !e.altKey && !e.isComposing && e.keyCode !== 229` and ignore `⌘L`/`⌘\` when typing in inputs (except `⌘K`, `⌘,`). | **Vitest (`App.test.tsx`)**: `Shift+Cmd+L` does not toggle Companion; `Cmd+L` while typing in input is ignored. |
| **B17** | `App.tsx`, `MarkdownContent.tsx`, `ProviderEditor.tsx`, `downloadPool.ts`, `ipc.ts`, `workspace.rs`, `en.ts` | Replace `CLOUD_REQUEST_CANCELLED` Chinese string matching with structured error code (`FOLIO_CANCELLED`); localize all strings & Companion system prompt via `settings.locale`; fix `"矿工 OCR"` → `"MinerU OCR"`. | **Vitest + Rust test**: `grep` confirms 0 hardcoded Chinese strings outside `zh-CN.ts`/`catalog.ts`; English `ask_companion` builds English system prompt. |
| **B18** | `CommandPalette.tsx` | Remove `.slice(0, 8)` cap so all library books are searchable in `cmdk`. | **Vitest**: With 20 books loaded, searching title of book #19 finds and opens it. |
| **B19** | `CustomCloudGatewayFields.tsx`, `ipc.ts`, `defaults.ts` | Remove `'postprocess'` from `CUSTOM_CLOUD_CAPABILITY_OPTIONS` and `CapabilityId` UI/presets. | **Vitest**: `CustomCloudGatewayFields` renders 6 valid capabilities and zero `postprocess` checkbox. |
| **B20** | `ReaderView.tsx`, `ExcerptsView.tsx`, `lib/hooks.ts` | Use `isImeEnter(e)` on page input; add `⌘+Enter` save & `Esc` cancel (with IME guard) + click-note-to-edit in `ExcerptsView`. | **Vitest**: `Enter` with `isComposing: true` does not commit page jump; `Meta+Enter` saves excerpt note and `Escape` discards draft. |
| **B21** | `ReaderView.tsx` | Add `searchInputRef`; on `⌘F` (`!shift && !alt`), set `searchOpen(true)` AND focus+select input even when already open. | **Vitest**: Pressing `⌘F` twice moves `document.activeElement` back to search input. |
| **B22** | `OriginalSourcePane.tsx` | Store tile retry timeout ID in `retryTimerRef` and clear on `bookId`/`pageIdx`/`scale` change and unmount. | **Vitest**: Triggering tile error then flipping page immediately does not mutate `tileNonce` on new page after timer advances. |
| **B23** | `useWorkspaceController.ts`, `OriginalSourcePane.tsx` | Memoize `handleRegionSelect` with `useCallback` (reading `pageSeqRef` at drag-start/drop time) so `OriginalSourcePane` drag effect never tears down mid-drag. | **Vitest**: Re-rendering `App` mid-drag does not drop `mousemove`/`mouseup` region completion. |
| **B24** | `MarkdownContent.tsx`, `CompanionPanel.tsx` | Always render via `splitMarkdownBlocks(content)`; add Copy Answer & `<pre>` Copy Code buttons; persist `thinkingMode` via `useLocalStorageState`. | **Vitest**: Transitioning `streaming: true → false` preserves block container count without remount; `thinkingMode` survives unmount/remount; Copy button writes markdown to clipboard. |
| **B25** | `useWorkspaceController.ts`, `CompanionPanel.tsx` | Emit `toast.success` on `handleSaveExcerptSelection`; require inline confirm / `ConfirmDialog` before `onDeleteConversation`. | **Vitest**: Saving excerpt triggers success toast; clicking conversation delete once opens confirmation before invoking `delete_conversation`. |
| **B26** | `tooltip.tsx`, `HeaderOptionMenu.tsx` | Set `TOOLTIP_DELAY_MS = 500`; delete `HeaderOptionMenu` (no broken ARIA menu). | **Vitest (`tooltip.test.tsx`)**: Tooltip does not open at 150ms, opens after 500ms. |
| **B27** | `OriginalSourcePane.tsx`, `ReaderView.tsx` | Persist PDF `scale` in `localStorage`; pass `fitWidth` inside PiP so PiP fits cleanly without scrollbars. | **Vitest**: PiP renders `OriginalSourcePane` with `fitWidth`; reloading `ReaderView` restores persisted scale. |
| **B28** | `CommandPalette.tsx` | Gate reader commands on `Boolean(activeBookFormat)` and hide `PiP` for images & EPUB. | **Vitest**: With `activeBookFormat={null}`, Split/PiP and Bilingual commands are absent; with `'png'`, PiP is absent. |
| **B29** | `SetupDialog.tsx`, `useModelBatchDownload.ts`, `ReaderView.tsx`, `ReflowPane.tsx`, `markdown.ts`, `ocrEngines.ts` | Use `Intl.ListFormat` / locale-aware list separator, structured cancel error check, i18n short copy labels, and localized fallbacks. | **Vitest (`i18n.test.tsx`)**: Rendering all views in `locale="en"` produces zero CJK characters in UI chrome/errors. |
| **B30** | `DictPopover.tsx`, `ReaderView.tsx` | Anchor `DictPopover` to `dictState.anchor` via `computeSelectionPopoverStyle`; focus close button on mount and restore prior focus on `Esc`; replace `Sparkles`. | **Vitest**: Opening `DictPopover` focuses inside dialog and positions near anchor coordinates; pressing `Escape` closes and restores prior focus. |

---

## 5. Verification Method

1. **Re-verify exact frontend file & LOC baseline (60 prod files = 13,977 LOC; 16 test files = 11,192 LOC)**:
   ```bash
   python3 -c '
   import subprocess
   files = subprocess.check_output(["git", "ls-files", "src/"]).decode().splitlines()
   prod = [f for f in files if ".test." not in f and not f.startswith("src/test/")]
   test = [f for f in files if f not in prod]
   print("prod:", len(prod), sum(sum(1 for _ in open(f, "rb")) for f in prod))
   print("test:", len(test), sum(sum(1 for _ in open(f, "rb")) for f in test))
   '
   ```
2. **Re-verify newly audited defect lines (`B20`–`B30`) directly**:
   - `src/features/reader/ReaderView.tsx:184, 298, 458, 567-575, 615, 637, 690-694`
   - `src/features/excerpts/ExcerptsView.tsx:107-112`
   - `src/features/reader/OriginalPdfPane.tsx:121-138, 163-168`
   - `src/App.tsx:967-975, 1071-1075`
   - `src/components/MarkdownContent.tsx:126, 149-155`
   - `src/features/companion/CompanionPanel.tsx:102-146, 159, 275`
   - `src/components/ui/tooltip.tsx:6` & `src/components/HeaderOptionMenu.tsx:71-106`
   - `src/features/settings/CommandPalette.tsx:33, 43-47, 108`
   - `src/features/setup/SetupDialog.tsx:172, 320` & `src/features/settings/useModelBatchDownload.ts:111, 117`
   - `src-tauri/src/lib.rs:28-58, 289-331` & `src-tauri/tauri.conf.json:16-26`
3. **Post-implementation build & test gates (for downstream execution)**:
   ```bash
   npm run typecheck
   npm test
   npm run build
   cargo test --workspace
   cargo clippy --workspace --all-targets
   ```
4. **Invalidation conditions**:
   - Any LOC target in §4.5 changes if an additional feature (e.g., visual annotation drawing on PDFs) is added to scope.
   - `OriginalSourcePane` canvas-crop for images assumes `folio://localhost/{bookId}/source.{ext}` is same-origin or does not taint `<canvas>` under Tauri WebView CSP (`img-src 'self' folio: data: blob:`); if WKWebView taints canvas for custom scheme images, fallback cleanly to `fetch(fileUrl)` → `createImageBitmap(blob)` → offscreen canvas crop (immune to CORS tainting!).
