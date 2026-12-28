# Apple Silicon model choices

This guide picks Folio defaults for representative Apple Silicon Macs. The baseline is a 16 GB M1 Pro. The newest announced chip in this range is the base M6. M6 Pro, Max, and Ultra are not announced, so this page does not invent those specs.

Memory bandwidth numbers below are Apple published unified-memory bandwidth. Folio memory figures are the in-app budgets used by the memory guard, not measured tokens per second.

## What Folio keeps in memory

| Piece | Default | Disk | Active memory budget |
| :--- | :--- | :--- | :--- |
| **OvisOCR 3.0 (local Metal VLM)** | `OvisOCR3-GGUF` (`Q4_K_M` + `mmproj-bf16`, optional `Q8_0`) | 702.5 MiB (2 files; optional `Q8_0` 774.2 MiB) | `1,390 MB` (lightweight; below `2,800 MB` heavy threshold, auto-unloads after `90 s` idle) |
| MinerU small models | `MinerU-4.5_models_onnx` | 433.2 MB (15 files) | Part of the 3,900 MB MinerU budget |
| MinerU VLM | `MinerU2.5-Pro-2605-1.2B-GGUF` Q8_0 plus mmproj | 1.24 GB (2 files) | Included in the same 3,900 MB budget |
| Local translation | `Hy-MT3-1.8B-Q8_0` or `Hy-MT3-1.8B-8bit` | 1.91 GB GGUF | 1,900 MB |
| Local dictionary | `.mdx` | Varies | 24 MB |

Application safe memory limit is computed by `folio_core::recommended_app_safe_limit_mb(total_mb)`:

- On Macs with `<= 16 GB` (`<= 16,384 MB`), the limit scales proportionally from `8,704 MB` (`8.5 GiB` on 16 GB, with a `2,048 MB` floor).
- On Macs with `> 16 GB`, the limit is `60%` of total unified memory.

On machines with 16 GB or less, Folio keeps active models under `8,704 MB`, unloads a heavy model (`>= 2,800 MB`) before loading another heavy model, and enforces mutual exclusion between idle `mineru-api` and managed `llama-server` (`ovis_ocr3`) so both local OCR daemons never occupy unified RAM simultaneously. The default 1.8B translator (`1,900 MB`) and `OvisOCR 3.0` (`1,390 MB`) stay well below the `2,800 MB` heavy line.

Parse tiers and local OCR engines:

| Folio tier | MinerU 4.5.6 (`mineru_local`) | OvisOCR 3.0 (`ovis_ocr3`, local Metal) |
| :--- | :--- | :--- |
| `flash` | Background born-digital PDFs use PDFKit native fast-path (`<15 ms/page`); scans/images/manual use MinerU `flash` | Background born-digital PDFs use PDFKit native fast-path; manual/images use `document_markdown` + `BboxAligner` (or `document_structured` without text layer) |
| `basic` | ONNX or Torch small models (`MinerU-4.5_models_onnx` / `_torch`) | `document_markdown` + `BboxAligner` on text-layer PDFs (`2.9×` fewer decode tokens); `document_structured` on scans/images |
| `standard` (default) | Small models plus 1.2B VLM (`MinerU2.5-Pro-2605-1.2B-GGUF`) | `document_structured` (`[0, 1000)` per-block bboxes, 24 layout categories, LaTeX equations, HTML tables) across 2 concurrent Metal slots |
| `advanced` | Full VLM path | Full `document_structured` VLM path |

## Representative chips

| Chip | Role in lineup | Bandwidth | Common memory | Folio recommendation |
| :--- | :--- | :--- | :--- | :--- |
| M1 Pro | Folio baseline; first widely used Pro chip | 200 GB/s | 16 GB or 32 GB | On 16 GB, **OvisOCR 3.0 (`Q4_K_M`, 1.39 GB RSS)** or MinerU `basic`/`standard` pairs comfortably with Hy-MT3 1.8B; keep one heavy local chat model at a time. On 32 GB, OCR and 1.8B translation stay resident together. |
| M4 | Base chip with newer memory controller than M1 | 120 GB/s | 16 GB to 32 GB | Same model set as M1 Pro. **OvisOCR 3.0 (`Q4_K_M`)** cuts VLM memory footprint and cold-start time significantly on 16 GB. Keep chat on a cloud key or a small local model. |
| M4 Pro | Pro bandwidth step above 200 GB/s | 273 GB/s | 24 GB to 64 GB | Defaults run comfortably; 2-slot `--parallel 2` Metal batching on OvisOCR 3.0 benefits directly from 273 GB/s bandwidth. 48 GB or 64 GB keeps OCR, Hy-MT3 1.8B, and a mid-size local chat model resident without the 16 GB swap policy. |
| M5 | Base chip before M6 | 153 GB/s | 16 GB to 32 GB | Verified reference host for both MinerU 4.5.6 and OvisOCR 3.0 (`Q4_K_M`). Bandwidth is higher than M4, while memory capacity remains the main limit (`8,704 MB` safe line on 16 GB). |
| M5 Pro | Current Pro chip | 307 GB/s | Up to 64 GB | Use `standard` by default (OvisOCR 3.0 `Q4_K_M` or optional `Q8_0`). `advanced` is viable on 48 GB or 64 GB when a page requires full VLM. |
| M1 Max | First Max chip, 400 GB/s class | 400 GB/s | Up to 64 GB | Same models as Pro. Extra memory raises concurrent residency and speeds Metal token generation. |
| M4 Max | Later Max tier, up to 546 GB/s | 410 or 546 GB/s | Up to 128 GB | Defaults plus optional `OvisOCR3-Q8_0` or larger local chat models. Start with Hy-MT3 1.8B unless another size is measured to help. |
| M5 Max | Highest Max bandwidth in this list | 460 or 614 GB/s | Up to 128 GB | Use `standard` for daily reading and `advanced` for dense scans. 64 GB or more keeps multiple local models resident. |
| M6 | Newest announced base chip (2 nm, dual 16-core Neural Engine, GPU Neural Accelerators) | 153.6 GB/s at 16 GB; 170 GB/s at 24 GB or 32 GB | 16 GB to 32 GB | Treat as a fast base chip. Keep OvisOCR 3.0 (`OvisOCR3-GGUF`) or MinerU 4.5.6 ONNX plus Hy-MT3 1.8B. Do not expect Max-class residency. |

## Base, Pro, and Max

Base chips from M4 through M6 ship with 16 GB to 32 GB and 120 GB/s to 170 GB/s. Folio's default OCR packs fit within that envelope; the constraint is concurrent local models rather than disk size. Switching local OCR to **OvisOCR 3.0 (`OvisOCR3-GGUF`)** reduces VLM footprint to `702.5 MiB` on disk and `~1.39 GB` peak RSS while reusing the `llama-server` Metal binary already bundled with `~/mineru-venv` (or Homebrew `llama.cpp`).

Pro chips are the standard daily Folio machines. M1 Pro is the floor, M4 Pro raises bandwidth to 273 GB/s, and M5 Pro reaches 307 GB/s with up to 64 GB unified memory.

Max chips pay off when keeping several local models loaded together, running `advanced` frequently, or pairing a larger local chat model with local OCR. Higher bandwidth speeds token generation; larger memory decides whether Folio must unload models.

## What to download first

1. **For OvisOCR 3.0 (lightweight 0.8B Metal VLM OCR)**: Ensure a `llama-server` binary is available (bundled automatically when `~/mineru-venv` is installed, or via `brew install llama.cpp`), open **设置 -> 服务与模型 -> 引擎与供应商 -> OvisOCR 3.0（本地 Metal）**, click **一键下载** to fetch `OvisOCR3-GGUF` (`702.5 MiB`: `OvisOCR3.Q4_K_M.gguf` + `OvisOCR3.mmproj-bf16.gguf`) into `~/Library/Application Support/com.folio-mac.app/models/OvisOCR3-GGUF/`, and select **OvisOCR 3.0（本地 Metal）** from the top-bar **能力路由** popover. Byte-identical weights are hosted on Hugging Face, HF-Mirror, and ModelScope.
2. **For MinerU 4.5.6**: Install `mineru==4.5.6` into `~/mineru-venv` using the in-app installer in **准备本地解析** (defaults to the Aliyun PyPI mirror; Tsinghua TUNA and PyPI Official are selectable), then download either the recommended pack (`MinerU-4.5_models_onnx` + `MinerU2.5-Pro-2605-1.2B-GGUF`, ~1.67 GB) or the small-model pack (`MinerU-4.5_models_onnx`, ~433 MB) into `~/Library/Application Support/com.folio-mac.app/models`.
3. **Download source policy**: Model downloads default to **Hugging Face** (`huggingface.co`), with UI source order **Hugging Face** → **hf-mirror** (`hf-mirror.com`) → **ModelScope** (`modelscope.cn`). Pick the fastest source for your network (or configure **应用全局代理** under **设置 -> 服务与模型 -> 预设与概览**) before starting downloads; downloads strictly use the selected source without automatic fallback on failure, and Folio never reads or writes `~/.cache/huggingface/hub`.
4. **Translation**: Keep local translation on Hy-MT3 1.8B unless you have measured a need for 7B — or route translation to the built-in free **Google 翻译（免 API Key）** provider when zero local translation memory is preferred.

In **设置 -> 服务与模型 -> 引擎与供应商**, the default model path (`~/Library/Application Support/com.folio-mac.app/models`) is displayed read-only, models are managed at pack level without showing individual filenames, and installed models provide a **在访达中查看** button to reveal their directory in Finder.

## Scope of measured data

[`OCR_BENCHMARK.md`](OCR_BENCHMARK.md) reports Apple M5 (16 GB) measurements covering all 10 cases (12 pages) for **OvisOCR 3.0** (`Q4_K_M`, `Q6_K`, `Q8_0`, `mlx-vlm` BF16/8-bit/6-bit/4-bit) and **MinerU 4.5.6** (`flash`, `basic_auto`, `basic_ocr`, plus simple single-page `standard` VLM). Per-chip `advanced` timings across every Mac in the table above are not published; benchmark a representative document on your own machine before raising defaults.
