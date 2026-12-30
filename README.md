# Folio · PDF and EPUB reader for macOS

Folio is a local-first reader for research papers, ebooks, and scans on Apple Silicon Macs. Read PDFs in their original layout or as reflowed text, run OCR on-device, translate passages, and jump from answers to cited sources.

[Download Folio](https://github.com/iF2007/folio-mac/releases) · [OCR benchmarks](docs/OCR_BENCHMARK.md) · [Build from source](#build-from-source)

Folio 是面向 Apple 芯片 Mac 的本地优先阅读器。支持 PDF 文献、EPUB 电子书和扫描件，提供离线 OCR、双语对照、摘录导出，以及带原文引用的 AI 伴读。界面为简体中文。

> [!NOTE]
> Folio requires an Apple Silicon Mac with macOS 14 or later. 16 GB of unified memory is recommended for local models.

## What you can do

| Task | In Folio |
| :--- | :--- |
| Read PDFs and ebooks | View native PDF pages beside reflowed text. Navigate EPUB chapters and view embedded images. Import PNG, JPEG, and WebP scans. |
| Extract text, tables, and formulas | Use PDFKit for text already in the PDF and Apple Vision for eligible scans. OvisOCR 3.0 is the default local OCR model. MinerU is an alternative. |
| Search and ask about a document | Search within a document, ask about a selected passage or a PDF screenshot, and jump from citations back to the source. |
| Read in two languages | Show translations alongside parsed PDF paragraphs. Use a local `.mdx` dictionary for quick lookup. |
| Save and export notes | Save excerpts with notes and export them as Markdown. Copy tables as Markdown, TSV, or HTML, and formulas as LaTeX. |
| Use the library with other tools | Export a local ZIP backup. Turn on the read-only MCP service to list books, search indexed text, and list excerpts from a compatible local client. |

## Install Folio

1. Download the Apple Silicon DMG or app archive and `SHA256SUMS.txt` into the same folder. [GitHub Releases](https://github.com/iF2007/folio-mac/releases)
2. Set `asset` to the exact downloaded filename and verify it.

   ```bash
   asset='Folio_<tag>_aarch64.dmg'
   awk -v asset="$asset" '$2 == asset' SHA256SUMS.txt | shasum -a 256 -c
   ```

3. After verification, copy `Folio.app` into `/Applications`. The prerelease build uses an ad-hoc signature. Clear quarantine on the verified app before opening it.

   ```bash
   xattr -dr com.apple.quarantine /Applications/Folio.app
   # If Gatekeeper still blocks the app:
   xattr -cr /Applications/Folio.app
   ```

> [!TIP]
> Open **资源库** and drag in a PDF or EPUB to start reading. If you also need OCR, the library links to model setup when it detects missing OvisOCR weights.

## Set up models and offline reading

| Use case | Setup |
| :--- | :--- |
| Local OCR with OvisOCR 3.0 | Install `llama-server` through llama.cpp or use the one in an existing MinerU environment. In **引擎与供应商**, download the Q4 model and its vision projector (about 703 MiB together). |
| Local OCR with MinerU | Choose the MinerU engine. **配置 MinerU** guides you through installing it and downloading its models. The installer supports Python 3.11 to 3.14, with 3.12 recommended. |
| Local Q&A or translation | Choose and connect a model through oMLX, llama.cpp, Ollama, or a compatible local gateway. Translation can follow the main Q&A route or use its own model. |
| Cloud Q&A, translation, or OCR | Choose the service for that capability in **能力路由**. For a fallback that requires consent, Folio shows the provider and the content the current request can send. |

Select **本地离线** in **预设与概览** to switch to local routes and turn on the offline lock. The lock restricts Folio's network requests to loopback addresses. Set the model download source to **仅本地文件** to use weights you already have. Folio also supports Hugging Face, hf-mirror, and ModelScope for model downloads. Use **在访达中查看** to open the model directory.

The library, excerpts, and settings live in local storage. The backup export removes API keys saved in the credentials fields and other credentials Folio recognizes. **高级与工具** contains backups, application updates, dictionaries, and the MCP connection address.

## Reading shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Cmd+O` | Import a PDF, EPUB, or image |
| `Cmd+F` | Search the current document |
| `Cmd+\` | Switch between split view and picture-in-picture for PDFs |
| `Cmd+L` | Toggle the companion panel |
| `Option` + drag | Select a region on the original PDF page for a visual question |
| `Cmd+K` | Open the command palette |
| `Cmd+,` | Open settings |
| `Esc` | Close the active popover, selection bar, or search bar |

## OCR benchmarks

On a 16 GB Apple M5, the `v0.1.1-alpha.5` manual Standard reflow run in Auto mode took **5.03 seconds for 12 synthetic pages** after import and Vision warmup. The same benchmark took 12.35 seconds in `v0.1.1-alpha.4`. The benchmark includes the test inputs, quality scores, installer sizes, and commands to reproduce the measurements. [OCR benchmark](docs/OCR_BENCHMARK.md)

In Auto mode, Folio tries native PDF text and vector tables before OCR. On macOS 26 or later, Apple Vision can return structured tables and lists. Pages or regions that need further processing can use OvisOCR, MinerU, or the selected cloud OCR engine. [OCR routing and storage](PROJECT.md#runtime-contracts)

## Build from source

Build on Apple Silicon with Xcode Command Line Tools, Rust 1.94 or later, and Node.js 22.22.2 or later in the 22.x series. Folio uses Tauri 2, Rust, React, and TypeScript.

```bash
npm ci
npm run tauri dev
```

To run local checks and build the app bundle, use `./scripts/verify_local_mac.sh --build-app`. CI and Release build with Xcode 26.3 to include the structured Vision API while targeting macOS 14 or later. [Release runbook](docs/RELEASE.md)

## Documentation

| Document | Contents |
| :--- | :--- |
| [Project notes](PROJECT.md) | Repository layout, OCR routing, model settings, and runtime contracts |
| [OCR benchmark](docs/OCR_BENCHMARK.md) | Engine timings, output quality, installer sizes, and reproduction commands |
| [Release runbook](docs/RELEASE.md) | macOS packaging, signing, version checks, and release steps |
| [OCR fixtures](tests/ocr_cases/README.md) | CC0-1.0 test corpus and recorded results |
