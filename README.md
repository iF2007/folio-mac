<div align="center">

# Folio

**Local-first PDF, EPUB & scan reader for Apple Silicon Macs**

*Offline OCR · Cited Q&A · Bilingual Reading · Local `.mdx` Dictionary · Read-Only MCP*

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
  <img alt="Local First" src="https://img.shields.io/badge/privacy-Local--First_%2B_Offline_Lock-059669?style=flat-square&logo=lock&logoColor=white" />
  <img alt="OvisOCR 3.0" src="https://img.shields.io/badge/OCR-OvisOCR_3.0_%28Metal%29-1D4EB8?style=flat-square" />
  <img alt="MinerU 4.5.6" src="https://img.shields.io/badge/OCR-MinerU_4.5.6_%28ONNX%29-4338CA?style=flat-square" />
  <img alt="Apple Vision" src="https://img.shields.io/badge/ANE-Apple_Vision_%28macOS_26%2B%29-1F2937?style=flat-square&logo=apple&logoColor=white" />
  <img alt="MCP Read-Only" src="https://img.shields.io/badge/MCP-Read--Only_Server-7C3AED?style=flat-square" />
  <img alt="28 Providers" src="https://img.shields.io/badge/Providers-28_Built--in_%2B_Custom-0D9488?style=flat-square" />
</p>

[Download Folio](https://github.com/iF2007/folio-mac/releases) · [OCR Benchmarks](docs/OCR_BENCHMARK.md) · [Architecture](PROJECT.md) · [Release Runbook](docs/RELEASE.md) · [Build from Source](#build-from-source)

</div>

---

Folio is a local-first reader for research papers, ebooks, and scans on Apple Silicon Macs. Extract text, tables, and formulas offline with **OvisOCR 3.0** or **MinerU**, or connect **Mistral OCR** or **PaddleOCR-VL**. For questions with source citations, use a local LLM through oMLX, llama.cpp, or Ollama, or connect a frontier cloud model such as GPT, Claude, Gemini, or DeepSeek.

Folio 是 Apple 芯片 Mac 上的 PDF、EPUB 和扫描件阅读器，支持**简体中文（默认）**与 **English** 双语界面（顶部栏地球图标随时切换）。可用 OvisOCR 或 MinerU 离线识别，用本机大语言模型问答和翻译；也可单独为 OCR 接入 Mistral OCR 或 PaddleOCR-VL，为伴读选用 GPT、Claude、Gemini 或 DeepSeek。

> [!NOTE]
> Folio requires an Apple Silicon Mac with **macOS 14+** (16 GB unified memory recommended for local models). On **macOS 26+**, Apple Vision extracts structured tables and lists directly on the ANE.

## What you can do

| Task | Status | In Folio |
| :--- | :---: | :--- |
| **Read PDFs & ebooks** | ![Split / PiP](https://img.shields.io/badge/view-Split_%7C_PiP-334155?style=flat-square) | View native PDF pages beside reflowed text. Navigate EPUB chapters in a sandboxed viewer. Import PNG, JPEG, and WebP scans. |
| **Extract text, tables & formulas** | ![ANE + Metal](https://img.shields.io/badge/4--layer-ANE_%2B_Metal-059669?style=flat-square) | Use PDFKit for embedded text and Apple Vision for eligible scans. **OvisOCR 3.0** is the default local OCR model; **MinerU 4.5.6** is an alternative. |
| **Search & cited Q&A** | ![FTS5 + RAG](https://img.shields.io/badge/search-FTS5_%2B_RAG-1D4EB8?style=flat-square) | Search within a document, ask about a selected passage or PDF screenshot (`Option` + drag), and jump from citations back to the source. |
| **Bilingual reading** | ![ZH↔EN](https://img.shields.io/badge/mode-Bilingual_%2B_.mdx-0F766E?style=flat-square) | Show interleaved translations with LaTeX formula protection. Look up words offline with local `.mdx` dictionaries. |
| **Notes & structured copy** | ![Markdown](https://img.shields.io/badge/export-MD_%7C_TSV_%7C_LaTeX-B45309?style=flat-square) | Save excerpts with notes and export Markdown. Copy tables as Markdown, TSV, or HTML, and formulas as LaTeX. |
| **Backup & MCP integration** | ![Read-Only](https://img.shields.io/badge/MCP-Local_Read--Only-7C3AED?style=flat-square) | Export a credential-scrubbed ZIP backup. Enable the read-only local MCP server to list books, search indexed text, and read excerpts. |

## Install Folio

1. Download the Apple Silicon DMG or app archive and `SHA256SUMS.txt` into the same folder from [GitHub Releases](https://github.com/iF2007/folio-mac/releases).
2. Set `asset` to the exact downloaded filename and verify its SHA-256 digest.

   ```bash
   asset='Folio_v0.2.0_aarch64.dmg'
   awk -v asset="$asset" '$2 == asset' SHA256SUMS.txt | shasum -a 256 -c
   ```

3. After verification, copy `Folio.app` into `/Applications`. The prerelease build uses an ad-hoc signature (`--pagesize=4096`). Clear quarantine on the verified app before opening it.

   ```bash
   xattr -dr com.apple.quarantine /Applications/Folio.app
   # If Gatekeeper still blocks the app:
   xattr -cr /Applications/Folio.app
   ```

> [!TIP]
> Open **资源库 / Library** and drag in a PDF, EPUB, or scan to start reading. Click the globe icon (**🌐 简体中文 / English**) in the top-right header anytime to switch the interface language.

## Engines, providers & status indicators

| Use case | Mode | Setup |
| :--- | :---: | :--- |
| **OvisOCR 3.0** | ![Default Local](https://img.shields.io/badge/default-Local_Metal-059669?style=flat-square) | Install `llama-server` via llama.cpp or reuse one from MinerU. In **引擎与供应商 / Engines & Providers**, download the Q4 model + vision projector (~703 MiB total). |
| **MinerU 4.5.6** | ![Local ONNX](https://img.shields.io/badge/local-ONNX_%2B_VLM-0F766E?style=flat-square) | Choose MinerU as the OCR engine. **配置 MinerU / Set up MinerU** guides Python 3.11–3.14 (3.12 recommended) setup and model downloads. |
| **Local LLM & translation** | ![Offline](https://img.shields.io/badge/offline-oMLX_%7C_Ollama-059669?style=flat-square) | Load a chat model in oMLX, llama.cpp, or Ollama and pick its served model ID. Translation can follow Q&A or use a dedicated GGUF model such as `Hy-MT3-1.8B`. |
| **Cloud OCR** | ![Cloud](https://img.shields.io/badge/cloud-OCR_API-4338CA?style=flat-square) | Choose Mistral OCR, PaddleOCR-VL, MinerU Cloud, Azure Document Intelligence, LlamaParse, Reducto, or TextIn. |
| **Cloud LLM & custom gateways** | ![Cloud](https://img.shields.io/badge/cloud-LLM_API-4338CA?style=flat-square) | Choose GPT, Claude, Gemini, DeepSeek, Qwen, Kimi, Hunyuan, GLM, Doubao, or OpenRouter. Custom gateways support OpenAI-compatible APIs or Anthropic Messages. |
| **Google Translate** | ![Keyless](https://img.shields.io/badge/free-No_API_Key-0D9488?style=flat-square) | Optional keyless translation route with automatic language detection; still obeys the global proxy and offline lock. |

### Sidebar status dots & tags

In **引擎与供应商 / Engines & Providers**, each entry displays a priority status dot next to its name and unified status badges underneath so you can tell routed, downloaded, running, and incomplete providers apart at a glance:

| Dot / Tag | Meaning |
| :---: | :--- |
| ![Running](https://img.shields.io/badge/%E2%97%8F_Running-059669?style=flat-square) | Live local service or loaded `.mdx` dictionary process detected. |
| ![Enabled](https://img.shields.io/badge/%E2%97%8F_Enabled-1D4EB8?style=flat-square) | Selected by one or more active capability routes and ready to use. |
| ![Ready](https://img.shields.io/badge/%E2%97%8F_Ready-0F766E?style=flat-square) | Weights downloaded locally (`本地已有` / `Downloaded`) or credentials saved (`已配置` / `Configured`), currently on standby. |
| ![Attention](https://img.shields.io/badge/%E2%97%8F_Incomplete-B45309?style=flat-square) | Route is enabled with missing weights/keys, partial download, or blocked by the offline lock (`有缺项` / `Incomplete`). |
| ![Inactive](https://img.shields.io/badge/%E2%97%8B_Inactive-64748B?style=flat-square) | Not selected, not downloaded/configured, stopped, or managed externally (hollow dot + dashed badge for incomplete states). |

> [!IMPORTANT]
> Select **本地离线 / Local Offline** in **预设与概览 / Overview** to switch to local routes and turn on the **offline lock**. The lock restricts network traffic to loopback addresses only. Set the download source to **仅本地文件 / Local files only** to use pre-downloaded weights; Hugging Face, `hf-mirror`, and ModelScope are also supported.

## Interface language & shortcuts

Switch between **简体中文** (default) and **English** from the globe button in the top-right header bar (always visible on every screen, with flag indicators matching the unified theme dropdown) or via <kbd>⌘</kbd>+<kbd>K</kbd>. The left navigation sidebar defaults to expanded and remembers its collapsed state across restarts. Both endonyms (`简体中文` / `English`) are always shown so anyone can switch regardless of the active language.

| Shortcut | Action |
| :--- | :--- |
| <kbd>⌘</kbd>+<kbd>O</kbd> | Import a PDF, EPUB, or image |
| <kbd>⌘</kbd>+<kbd>F</kbd> | Search the current document |
| <kbd>⌘</kbd>+<kbd>\\</kbd> | Switch between split view and picture-in-picture for PDFs |
| <kbd>⌘</kbd>+<kbd>L</kbd> | Toggle the companion panel |
| <kbd>⌥</kbd> + drag | Select a region on the original PDF page for a visual question |
| <kbd>⌘</kbd>+<kbd>K</kbd> | Open the command palette (includes quick language & theme switching) |
| <kbd>⌘</kbd>+<kbd>,</kbd> | Open settings |
| <kbd>Esc</kbd> | Close the active popover, selection bar, or search bar |

## OCR benchmarks

![Benchmark](https://img.shields.io/badge/M5_16GB-5.03s_%2F_12_pages_%282.46%C3%97_faster%29-059669?style=flat-square)

On a 16 GB Apple M5, the `v0.1.1-alpha.5` manual Standard reflow run in Auto mode took **5.03 seconds for 12 synthetic pages** after import and Vision warmup (down from 12.35 s in `v0.1.1-alpha.4`). See [OCR benchmark](docs/OCR_BENCHMARK.md) for inputs, quality scores, installer sizes, and reproduction commands.

## Build from source

Build on Apple Silicon with Xcode Command Line Tools, Rust 1.94+, and Node.js 22.22.2+ (22.x series).

```bash
npm ci
npm run tauri dev
```

To run checks, build, and ad-hoc sign with `--pagesize=4096`:

```bash
./scripts/verify_local_mac.sh --build-app
```

<details>
<summary><b>Documentation index</b></summary>

| Document | Contents |
| :--- | :--- |
| [PROJECT.md](PROJECT.md) | Repository layout, OCR routing, model settings, and runtime contracts |
| [docs/OCR_BENCHMARK.md](docs/OCR_BENCHMARK.md) | Engine timings, output quality, installer sizes, and reproduction commands |
| [docs/RELEASE.md](docs/RELEASE.md) | macOS packaging, signing, version alignment, and release steps |
| [tests/ocr_cases/README.md](tests/ocr_cases/README.md) | CC0-1.0 test corpus and recorded results |

</details>
