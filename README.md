<div align="center">

# Folio

**PDF, image, and EPUB reader for Apple Silicon Macs with offline and online document OCR, plus offline and online LLM Q&A on your highlights.**

Extract text, tables, and formulas from documents offline with OvisOCR 3.0, MinerU 4.5.6, and Apple Vision, or connect cloud OCR APIs. Highlight any passage or crop a PDF region to ask questions with local LLMs (oMLX, llama.cpp, mlx-lm, Ollama) or cloud LLMs (GPT, Claude, Gemini, DeepSeek, and custom gateways).

**[English](README.md) | [简体中文](README.zh-CN.md)**

<p>
  <a href="https://github.com/windowsxd7/folio-mac/releases">
    <img alt="Release" src="https://img.shields.io/badge/release-v0.2.0-2563EB?style=for-the-badge&logo=github&logoColor=white" />
  </a>
  <img alt="Offline and Online OCR" src="https://img.shields.io/badge/OCR-Offline_%26_Online-059669?style=for-the-badge" />
  <img alt="Offline and Online LLM" src="https://img.shields.io/badge/LLM-Offline_%26_Online-4338CA?style=for-the-badge" />
  <img alt="macOS Apple Silicon" src="https://img.shields.io/badge/macOS_14%2B-Apple_Silicon_%28arm64%29-111827?style=for-the-badge&logo=apple&logoColor=white" />
  <img alt="License MIT" src="https://img.shields.io/badge/license-MIT-4B5563?style=for-the-badge" />
</p>

<p>
  <img alt="Tauri 2.13" src="https://img.shields.io/badge/Tauri-2.13-24C8DB?style=flat-square&logo=tauri&logoColor=white" />
  <img alt="Rust 1.94+" src="https://img.shields.io/badge/Rust-1.94%2B-CE422B?style=flat-square&logo=rust&logoColor=white" />
  <img alt="React 19" src="https://img.shields.io/badge/React-19.3-61DAFB?style=flat-square&logo=react&logoColor=0B1220" />
  <img alt="TypeScript 6" src="https://img.shields.io/badge/TypeScript-6.0-3178C6?style=flat-square&logo=typescript&logoColor=white" />
  <img alt="SQLite FTS5" src="https://img.shields.io/badge/SQLite-WAL_%2B_FTS5-003B57?style=flat-square&logo=sqlite&logoColor=white" />
  <img alt="MCP Read-Only" src="https://img.shields.io/badge/MCP-Read--Only-7C3AED?style=flat-square" />
</p>

[Releases](https://github.com/windowsxd7/folio-mac/releases) · [OCR benchmark](docs/OCR_BENCHMARK.md) · [Architecture](PROJECT.md) · [Release runbook](docs/RELEASE.md) · [Build from source](#build-from-source)

</div>

Folio combines offline and online OCR engines with offline and online LLMs on Apple Silicon Macs (macOS 14 or later; 16 GB unified memory recommended). Pick a different local or cloud engine for each task, or turn on the offline lock to keep every request on your Mac. The UI defaults to Simplified Chinese and switches to English from the globe menu in the top-right header bar.

## Why Folio

- **Offline and online OCR in one workflow.** Extract text, tables, and formulas with PDFKit, Apple Vision (ANE structured tables and lists on macOS 26 or later), **OvisOCR 3.0 (Local Metal)**, or **MinerU 4.5.6 (Local ONNX)**. Switch to Mistral OCR, PaddleOCR-VL 1.8, MinerU Cloud, Azure Document Intelligence, LlamaParse, Reducto, or TextIn when you want cloud OCR.
- **Offline and online LLMs per task.** Run **Companion Q&A**, **Visual Region Q&A**, **Bilingual Translation**, **Embeddings**, and **Reranker** on oMLX, llama.cpp, mlx-lm, mlx-vlm, or Ollama, or connect GPT, Claude, Gemini, DeepSeek, Kimi, Qwen, Hunyuan, Doubao, GLM, OpenRouter, Google Translate, or custom OpenAI-compatible and Anthropic Messages gateways.
- **Strict offline lock and encrypted credentials.** Selecting **Local Offline** switches routes to local models and blocks all non-loopback network requests. API keys stay encrypted in macOS Keychain-backed storage.
- **Complete reading workspace.** Read PDFs in **Split** or **PiP** view, open EPUBs in a sandboxed iframe, search with SQLite FTS5, jump from Q&A citations to source blocks, protect LaTeX formulas during translation, look up words in local `.mdx` dictionaries, export Markdown excerpts, and expose a read-only local MCP server.

## Screenshots

Screenshots show the English UI running Folio v0.2.0.

### Reader: PDF split view and highlight actions

Read PDFs side by side with reflowed text, headings, and preserved paragraph breaks. Selecting a block highlights the matching region on the original page, and highlighting text opens quick actions (**Ask**, **Excerpt**, **Define**, **Copy**, **Copy Markdown**).

![Reader PDF Split View and Highlight Actions](docs/screenshots/reader-pdf-en.jpg)

### Reader: Bilingual image OCR

Open images directly in **Reader** to extract English and Chinese text side by side in **Split** view with offline or online OCR engines.

![Reader Bilingual Image OCR](docs/screenshots/reader-image-en.jpg)

### Services & Models: Overview

Choose one of four presets (**Local Offline**, **Local First**, **Cloud First**, **Custom**), inspect live native memory usage against the **Safe ceiling**, adjust refresh controls (`1s` to `30s`, pause or play, manual refresh), and configure download mirrors and proxy mode.

![Services & Models Overview](docs/screenshots/overview-en.jpg)

### Services & Models: Engines & Providers

Track 28 built-in providers and custom cloud gateways with six ordered status dots (**Running**, **Enabled**, **Ready (idle)**, **Incomplete**, **Not downloaded**, **Inactive**). Entries inside each group sort by descending activity, the provider sidebar defaults to `316px` and is drag-resizable (`240px` to `480px`), unsupported local weights absent from disk stay hidden, and supported local models show concise purpose notes.

![Services & Models Engines & Providers](docs/screenshots/providers-en.jpg)

### Services & Models: Model Routing

Assign a local or cloud engine to each of the 7 implemented tasks (**OCR / Parsing**, **Companion Q&A**, **Visual Region Q&A**, **Bilingual Translation**, **Embeddings**, **Reranker**, **Quick Dictionary**). **Follow Companion Q&A** reuses the provider and model picked for **Companion Q&A**, and hovering any dropdown or option reveals the full text after `100 ms`.

![Services & Models Model Routing](docs/screenshots/routing-en.jpg)

### Quick routing popover

Click **Models** in the top header bar from any screen to switch routes without leaving your current view. When you are inside **Reader**, rerun buttons appear beside active rows so you can re-parse, retranslate, or re-run Q&A immediately.

![Quick Model Routing Popover](docs/screenshots/quick-routing-en.jpg)

## Supported engines and providers

| Category | Offline (local) | Online (cloud) |
| :--- | :--- | :--- |
| OCR and document parsing | Apple Vision (ANE), PDFKit, OvisOCR 3.0 (Metal, ~703 MiB Q4 + BF16), MinerU 4.5.6 (ONNX CPU, `processing_window_size = 8` default), mlx-vlm | Mistral OCR, PaddleOCR-VL 1.8, MinerU Cloud, Azure Document Intelligence v4, LlamaParse v2, Reducto Parse, TextIn xParse, DashScope, Zhipu GLM |
| LLM, vision, and translation | oMLX, llama.cpp (Metal), mlx-lm, mlx-vlm, Ollama, custom local gateway | DeepSeek, OpenAI, Anthropic Claude, Google Gemini, Moonshot Kimi, Alibaba DashScope, Tencent Hunyuan, Volcengine Ark, Zhipu GLM, Mistral AI, OpenRouter, xAI Grok, Google Translate (no API key), custom cloud gateways |
| Embeddings and reranking | oMLX (MLX embeddings), llama.cpp (GGUF embeddings and reranker), Ollama (embeddings) | OpenAI, Alibaba DashScope, Tencent Hunyuan |
| Dictionary | Local `.mdx` dictionaries (MDict v1.2 and v2.0) | None |

In **Engines & Providers**, each entry uses a status dot and matching pill badges:

| Dot | Label | Meaning |
| :---: | :--- | :--- |
| ![Running](https://img.shields.io/badge/%E2%97%8F_Running-059669?style=flat-square) | Running | Active local process or loaded `.mdx` dictionary. |
| ![Enabled](https://img.shields.io/badge/%E2%97%8F_Enabled-1D4EB8?style=flat-square) | Enabled | Selected in **Model Routing** and ready. |
| ![Ready (idle)](https://img.shields.io/badge/%E2%97%8F_Ready_%28idle%29-0F766E?style=flat-square) | Ready (idle) | Weights downloaded or credentials saved, currently on standby. |
| ![Incomplete](https://img.shields.io/badge/%E2%97%8F_Incomplete-B45309?style=flat-square) | Incomplete | Enabled route missing part of its files or key, or blocked by the offline lock. |
| ![Not downloaded](https://img.shields.io/badge/%E2%97%8B_Not_downloaded-64748B?style=flat-square) | Not downloaded | Local model weights are not on disk yet (dashed circle). |
| ![Inactive](https://img.shields.io/badge/%E2%97%8B_Inactive-64748B?style=flat-square) | Inactive | Not selected, stopped, or externally managed (hollow circle). |

## Install

1. Download `Folio_v0.2.0_aarch64.dmg` (or `Folio_v0.2.0_aarch64.app.tar.gz`) and `SHA256SUMS.txt` from [GitHub Releases](https://github.com/windowsxd7/folio-mac/releases) into the same folder.
2. Verify the SHA-256 checksum.

	```bash
	asset='Folio_v0.2.0_aarch64.dmg'
	awk -v asset="$asset" '$2 == asset' SHA256SUMS.txt | shasum -a 256 -c
	```

3. Drag `Folio.app` into `/Applications` and clear the Gatekeeper quarantine attribute. The release build uses an ad-hoc signature (`--pagesize=4096`).

	```bash
	xattr -dr com.apple.quarantine /Applications/Folio.app
	# Run only if Gatekeeper still blocks launch:
	xattr -cr /Applications/Folio.app
	```

## Controls and shortcuts

The left sidebar (**Library**, **Reader**, **Excerpts**, **Settings**) defaults to expanded (`108px`) and collapses to icons (`48px`) with state saved across restarts. The language menu (globe icon with flags and native names `简体中文` / `English`) and the theme menu share one dropdown style in the top-right header bar.

| Shortcut | Action |
| :--- | :--- |
| <kbd>⌘</kbd>+<kbd>O</kbd> | Import a PDF, EPUB, or image |
| <kbd>⌘</kbd>+<kbd>F</kbd> | Search the current document |
| <kbd>⌘</kbd>+<kbd>\\</kbd> | Switch between **Split** and **PiP** view for PDFs |
| <kbd>⌘</kbd>+<kbd>L</kbd> | Toggle the **Companion** panel |
| <kbd>⌥</kbd> + drag | Crop a PDF region for **Visual Region Q&A** |
| <kbd>⌘</kbd>+<kbd>K</kbd> | Open the command palette (language, theme, presets, and quick navigation) |
| <kbd>⌘</kbd>+<kbd>,</kbd> | Open **Settings** |
| <kbd>Esc</kbd> | Close the active popover, selection bar, or search bar |

## Build from source

Requires Apple Silicon macOS 14+, Xcode Command Line Tools, Rust 1.94+, and Node.js 22.22.2+ (22.x series).

```bash
npm ci
npm run tauri dev
```

To run formatting, Clippy, Rust and frontend tests, release build, and ad-hoc signing (`--pagesize=4096`):

```bash
./scripts/verify_local_mac.sh --build-app
```

## Documentation

| Document | Contents |
| :--- | :--- |
| [PROJECT.md](PROJECT.md) | Workspace layout, runtime contracts, release profile, and defaults |
| [docs/OCR_BENCHMARK.md](docs/OCR_BENCHMARK.md) | Apple Silicon M5 engine timings, artifact sizes, and reproduction commands |
| [docs/RELEASE.md](docs/RELEASE.md) | Packaging, signing, version alignment, and release runbook |
| [tests/ocr_cases/README.md](tests/ocr_cases/README.md) | `CC0-1.0` synthetic OCR test suite and committed results |
| [LICENSE](LICENSE) | MIT license |
