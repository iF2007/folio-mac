<div align="center">

# Folio

Local-first PDF, EPUB, and scan reader for Apple Silicon Macs.

<p>
  <a href="https://github.com/iF2007/folio-mac/releases">
    <img alt="Version" src="https://img.shields.io/badge/release-v0.2.0-2563EB?style=for-the-badge&logo=github&logoColor=white" />
  </a>
  <img alt="macOS Apple Silicon" src="https://img.shields.io/badge/macOS_14%2B-Apple_Silicon_%28arm64%29-111827?style=for-the-badge&logo=apple&logoColor=white" />
  <img alt="UI Languages" src="https://img.shields.io/badge/i18n-%E7%AE%80%E4%BD%93%E4%B8%AD%E6%96%87_%7C_English-0F766E?style=for-the-badge&logo=googletranslate&logoColor=white" />
  <img alt="License" src="https://img.shields.io/badge/license-MIT-4B5563?style=for-the-badge" />
</p>

<p>
  <img alt="Tauri 2.13" src="https://img.shields.io/badge/Tauri-2.13-24C8DB?style=flat-square&logo=tauri&logoColor=white" />
  <img alt="Rust 1.94+" src="https://img.shields.io/badge/Rust-1.94%2B-CE422B?style=flat-square&logo=rust&logoColor=white" />
  <img alt="React 19" src="https://img.shields.io/badge/React-19.3-61DAFB?style=flat-square&logo=react&logoColor=0B1220" />
  <img alt="TypeScript" src="https://img.shields.io/badge/TypeScript-6.0-3178C6?style=flat-square&logo=typescript&logoColor=white" />
  <img alt="Tailwind CSS v4" src="https://img.shields.io/badge/Tailwind_CSS-v4-06B6D4?style=flat-square&logo=tailwindcss&logoColor=white" />
  <img alt="SQLite FTS5" src="https://img.shields.io/badge/SQLite-WAL_%2B_FTS5-003B57?style=flat-square&logo=sqlite&logoColor=white" />
</p>

<p>
  <img alt="Local First" src="https://img.shields.io/badge/privacy-Offline_Lock-059669?style=flat-square&logo=lock&logoColor=white" />
  <img alt="OvisOCR 3.0" src="https://img.shields.io/badge/OCR-OvisOCR_3.0_%28Metal%29-1D4EB8?style=flat-square" />
  <img alt="MinerU 4.5.6" src="https://img.shields.io/badge/OCR-MinerU_4.5.6_%28ONNX%29-4338CA?style=flat-square" />
  <img alt="Apple Vision" src="https://img.shields.io/badge/ANE-Apple_Vision_%28macOS_26%2B%29-1F2937?style=flat-square&logo=apple&logoColor=white" />
  <img alt="MCP Read-Only" src="https://img.shields.io/badge/MCP-Read--Only-7C3AED?style=flat-square" />
  <img alt="28 Providers" src="https://img.shields.io/badge/Providers-28_Built--in_%2B_Custom-0D9488?style=flat-square" />
</p>

[Releases](https://github.com/iF2007/folio-mac/releases) · [OCR benchmark](docs/OCR_BENCHMARK.md) · [Architecture](PROJECT.md) · [Release runbook](docs/RELEASE.md) · [Build from source](#build-from-source)

</div>

Folio runs on Apple Silicon Macs with macOS 14 or later (16 GB unified memory recommended). The UI defaults to Simplified Chinese (`zh-CN`) and switches to English (`en`) from the globe menu in the top-right header bar. On macOS 26 or later, Apple Vision extracts structured tables and lists on the ANE.

Folio 是 Apple 芯片 Mac 上的本地优先 PDF、EPUB 和扫描件阅读器，支持简体中文（默认）和 English 界面。可用 OvisOCR 3.0 或 MinerU 4.5.6 离线识别，也支持按任务在 **模型分配** 中接入云端 OCR 与大模型。

## Capabilities

| Task | Mode | Behavior |
| :--- | :---: | :--- |
| Read PDFs, EPUBs, and scans | ![Split and PiP](https://img.shields.io/badge/view-Split_%7C_PiP-334155?style=flat-square) | Displays PDFs beside reflowed text, renders EPUB chapters in a sandboxed iframe, and opens PNG, JPEG, and WebP files. |
| Parse text, tables, and formulas | ![ANE and Metal](https://img.shields.io/badge/4--layer-ANE_%2B_Metal-059669?style=flat-square) | Uses PDFKit for embedded text and Apple Vision for scans. OvisOCR 3.0 is the default local OCR engine; MinerU 4.5.6 is optional. |
| Search and cited Q&A | ![FTS5 and RAG](https://img.shields.io/badge/search-FTS5_%2B_RAG-1D4EB8?style=flat-square) | Searches full text, answers questions from selections or PDF crops (`Option` + drag), and jumps from citations to source blocks. |
| Bilingual reading and dictionary | ![ZH and EN](https://img.shields.io/badge/mode-Bilingual_%2B_.mdx-0F766E?style=flat-square) | Renders interleaved translations with LaTeX formula shields and reads local `.mdx` dictionaries offline. |
| Excerpts and structured copy | ![Markdown](https://img.shields.io/badge/export-MD_%7C_TSV_%7C_LaTeX-B45309?style=flat-square) | Exports excerpts as Markdown, tables as Markdown, TSV, or HTML, and formulas as LaTeX. |
| Backup and read-only MCP | ![Read-Only](https://img.shields.io/badge/MCP-Local_Read--Only-7C3AED?style=flat-square) | Exports credential-scrubbed ZIP backups and serves read-only library access to local MCP clients. |

## Install

1. Download `Folio_v0.2.0_aarch64.dmg` (or `Folio_v0.2.0_aarch64.app.tar.gz`) and `SHA256SUMS.txt` from [GitHub Releases](https://github.com/iF2007/folio-mac/releases) into the same folder.
2. Verify the checksum.

	```bash
	asset='Folio_v0.2.0_aarch64.dmg'
	awk -v asset="$asset" '$2 == asset' SHA256SUMS.txt | shasum -a 256 -c
	```

3. Drag `Folio.app` into `/Applications` and remove the quarantine attribute. The release build uses an ad-hoc signature (`--pagesize=4096`).

	```bash
	xattr -dr com.apple.quarantine /Applications/Folio.app
	# Run only if Gatekeeper still blocks launch:
	xattr -cr /Applications/Folio.app
	```

## Engines, providers, and status dots

In **服务与模型 / Services & Models**, pick a preset under **预设与概览 / Overview** (`纯本地 · 断网锁定`, `默认本地 · 允许联网`, `云端主力 · 省内存`, or `按项自选`). Assign engines to the 7 implemented tasks under **模型分配 / Model Routing** (`postprocess` is hidden because it has no runtime handler). The **引擎与供应商 / Engines & Providers** sidebar sorts entries within each group by descending status order (`运行中` through `未启用`). Every dropdown uses the unified `100 ms` hover tooltip to reveal truncated names in full. The **内存与运行状态 / Memory & Runtime** panel shows live native memory footprint (`host_statistics64` and `libproc`) against total RAM and a 2px safety ceiling marker. It defaults to a 2s auto-refresh with manual refresh, pause/play toggle, and `1s` to `30s` interval controls.

| Group | Providers | Notes |
| :--- | :--- | :--- |
| Local OCR | OvisOCR 3.0 (default), MinerU 4.5.6 | OvisOCR 3.0 uses ~703 MiB Q4 + BF16 weights over Metal. MinerU uses ONNX CPU with `processing_window_size = 8` by default. |
| Local LLM and translation | oMLX, llama.cpp, mlx-lm, mlx-vlm, Ollama, custom local gateway | Unsupported local weights absent from disk are hidden from the download list. Supported entries show short purpose notes. |
| Cloud OCR | Mistral OCR, PaddleOCR-VL, MinerU Cloud, Azure Document Intelligence, LlamaParse, Reducto, TextIn | All obey the offline lock and global proxy settings. |
| Cloud LLM and translate | DeepSeek, Qwen, Kimi, Hunyuan, Doubao, GLM, Claude, Gemini, OpenAI, OpenRouter, Grok, Google Translate, custom cloud gateways | Custom gateways support OpenAI-compatible APIs or Anthropic Messages. |

Each row in **引擎与供应商 / Engines & Providers** shows a status dot and compact pills:

| Dot | Label (`zh-CN` / `en`) | Meaning |
| :---: | :--- | :--- |
| ![Running](https://img.shields.io/badge/%E2%97%8F_Running-059669?style=flat-square) | 运行中 / Running | Active local process or loaded `.mdx` dictionary. |
| ![Enabled](https://img.shields.io/badge/%E2%97%8F_Enabled-1D4EB8?style=flat-square) | 已启用 / Enabled | Selected in **Model Routing** and ready. |
| ![Ready](https://img.shields.io/badge/%E2%97%8F_Ready_%28idle%29-0F766E?style=flat-square) | 已就绪未启用 / Ready (idle) | Downloaded weights or saved credentials on standby. |
| ![Incomplete](https://img.shields.io/badge/%E2%97%8F_Incomplete-B45309?style=flat-square) | 有缺项 / Incomplete | Enabled route missing part of its files or key, or blocked by the offline lock. |
| ![Not downloaded](https://img.shields.io/badge/%E2%97%8B_Not_downloaded-64748B?style=flat-square) | 未下载 / Not downloaded | Local model weights are not on disk yet (dashed circle). |
| ![Inactive](https://img.shields.io/badge/%E2%97%8B_Inactive-64748B?style=flat-square) | 未启用 / Inactive | Not selected, stopped, or externally managed (hollow circle). |

Selecting **本地离线 / Local Offline** enables the offline lock and blocks non-loopback network requests. Download sources support Hugging Face, `hf-mirror`, ModelScope, and local files only.

## Interface controls and shortcuts

The left sidebar defaults to expanded (`132px`) and collapses to icons (`48px`), saving its state across restarts. Both the language menu (with inline SVG flags and native names `简体中文` / `English`) and the theme menu share one dropdown style in the top-right header bar.

| Shortcut | Action |
| :--- | :--- |
| <kbd>⌘</kbd>+<kbd>O</kbd> | Import a PDF, EPUB, or image |
| <kbd>⌘</kbd>+<kbd>F</kbd> | Search the current document |
| <kbd>⌘</kbd>+<kbd>\\</kbd> | Switch between split view and picture-in-picture for PDFs |
| <kbd>⌘</kbd>+<kbd>L</kbd> | Toggle the companion panel |
| <kbd>⌥</kbd> + drag | Crop a PDF region for a visual question |
| <kbd>⌘</kbd>+<kbd>K</kbd> | Open the command palette (includes language, theme, and preset switches) |
| <kbd>⌘</kbd>+<kbd>,</kbd> | Open settings |
| <kbd>Esc</kbd> | Close the active popover, selection bar, or search bar |

## Build from source

Requires Apple Silicon macOS 14+, Xcode Command Line Tools, Rust 1.94+, and Node.js 22.22.2+ (22.x series).

```bash
npm ci
npm run tauri dev
```

To run formatting, Clippy, tests, production build, and ad-hoc signing (`--pagesize=4096`):

```bash
./scripts/verify_local_mac.sh --build-app
```

## Documentation

| File | Contents |
| :--- | :--- |
| [PROJECT.md](PROJECT.md) | Workspace layout, runtime contracts, build profile, and defaults |
| [docs/OCR_BENCHMARK.md](docs/OCR_BENCHMARK.md) | Apple Silicon M5 engine timings, installer sizes, and reproduction commands |
| [docs/RELEASE.md](docs/RELEASE.md) | Packaging, signing, version alignment, and release procedure |
| [tests/ocr_cases/README.md](tests/ocr_cases/README.md) | `CC0-1.0` synthetic test suite and committed results |
