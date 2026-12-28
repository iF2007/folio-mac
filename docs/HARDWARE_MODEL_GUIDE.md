# Apple Silicon model choices

This guide picks Folio defaults for representative Apple Silicon Macs. The baseline is a 16 GB M1 Pro. The newest announced chip in this range is the base M6. M6 Pro, Max, and Ultra are not announced, so this page does not invent those specs.

Memory bandwidth numbers below are Apple published unified-memory bandwidth. Folio memory figures are the in-app budgets used by the memory guard, not measured tokens per second.

## What Folio keeps in memory

| Piece | Default | Disk | Active memory budget |
| :--- | :--- | :--- | :--- |
| MinerU small models | `MinerU-4.5_models_onnx` | 433.2 MB (15 files) | Part of the 3,900 MB MinerU budget |
| MinerU VLM | `MinerU2.5-Pro-2605-1.2B-GGUF` Q8_0 plus mmproj | 1.24 GB (2 files) | Included in the same 3,900 MB budget |
| Local translation | `Hy-MT3-1.8B-Q8_0` or `Hy-MT3-1.8B-8bit` | 1.91 GB GGUF | 1,900 MB |
| Local dictionary | `.mdx` | Varies | 24 MB |

Application safe memory limit is computed by `folio_core::recommended_app_safe_limit_mb(total_mb)`:

- On Macs with `<= 16 GB` (`<= 16,384 MB`), the limit scales proportionally from `8,704 MB` (`8.5 GiB` on 16 GB, with a `2,048 MB` floor).
- On Macs with `> 16 GB`, the limit is `60%` of total unified memory.

On machines with 16 GB or less, Folio keeps active models under `8,704 MB` and unloads a heavy model before loading another heavy model. A model counts as heavy at `2,800 MB`. The default 1.8B translator is under that line and stays resident alongside MinerU. A 7B translator crosses that line and swaps with MinerU.

Parse tiers:

| Folio tier | MinerU `--tier` | Models needed |
| :--- | :--- | :--- |
| `flash` | `flash` | PDF text layer plus light image OCR |
| `basic` | `basic` | ONNX or Torch small models (`MinerU-4.5_models_onnx` / `_torch`) |
| `standard` (default) | `standard` | Small models plus 1.2B VLM (`MinerU2.5-Pro-2605-1.2B-GGUF`) |
| `advanced` | `advanced` | Full VLM path |

## Representative chips

| Chip | Role in lineup | Bandwidth | Common memory | Folio recommendation |
| :--- | :--- | :--- | :--- | :--- |
| M1 Pro | Folio baseline; first widely used Pro chip | 200 GB/s | 16 GB or 32 GB | Keep defaults. On 16 GB use `standard`, Hy-MT3 1.8B, and one heavy local model at a time if adding a larger chat model. On 32 GB MinerU and the 1.8B translator stay resident together. |
| M4 | Base chip with newer memory controller than M1 | 120 GB/s | 16 GB to 32 GB | Same model set as M1 Pro. Prefer `standard` over `advanced`. Keep chat on a cloud key or a small local model. |
| M4 Pro | Pro bandwidth step above 200 GB/s | 273 GB/s | 24 GB to 64 GB | Defaults run comfortably. 48 GB or 64 GB keeps MinerU, Hy-MT3 1.8B, and a mid-size local chat model resident without the 16 GB swap policy. |
| M5 | Base chip before M6 | 153 GB/s | 16 GB to 32 GB | Same advice as M4. Bandwidth is higher than M4, while memory capacity remains the main limit (`8,704 MB` safe line on 16 GB). |
| M5 Pro | Current Pro chip | 307 GB/s | Up to 64 GB | Use `standard` by default. `advanced` is viable on 48 GB or 64 GB when a page requires full VLM. |
| M1 Max | First Max chip, 400 GB/s class | 400 GB/s | Up to 64 GB | Same models as Pro. Extra memory raises concurrent residency rather than changing the MinerU pack. |
| M4 Max | Later Max tier, up to 546 GB/s | 410 or 546 GB/s | Up to 128 GB | Defaults plus optional larger local chat models. Start with Hy-MT3 1.8B unless another size is measured to help. |
| M5 Max | Highest Max bandwidth in this list | 460 or 614 GB/s | Up to 128 GB | Use `standard` for daily reading and `advanced` for dense scans. 64 GB or more keeps multiple local models resident. |
| M6 | Newest announced base chip (2 nm, dual 16-core Neural Engine, GPU Neural Accelerators) | 153.6 GB/s at 16 GB; 170 GB/s at 24 GB or 32 GB | 16 GB to 32 GB | Treat as a fast base chip. Keep MinerU 4.5.6 ONNX, the 1.2B GGUF VLM, and Hy-MT3 1.8B. Do not expect Max-class residency. |

## Base, Pro, and Max

Base chips from M4 through M6 ship with 16 GB to 32 GB and 120 GB/s to 170 GB/s. Folio's default pack fits within that envelope; the constraint is concurrent local models rather than MinerU disk size.

Pro chips are the standard daily Folio machines. M1 Pro is the floor, M4 Pro raises bandwidth to 273 GB/s, and M5 Pro reaches 307 GB/s with up to 64 GB unified memory.

Max chips pay off when keeping several local models loaded together, running `advanced` frequently, or pairing a larger local chat model with MinerU. Higher bandwidth speeds token generation; larger memory decides whether Folio must unload models.

## What to download first

1. Install `mineru==4.5.6` into `~/mineru-venv` using the in-app installer in **准备本地解析** (defaults to the Aliyun PyPI mirror; Tsinghua TUNA and PyPI Official are selectable) or copy the equivalent shell command.
2. Download the recommended pack (`MinerU-4.5_models_onnx` and `MinerU2.5-Pro-2605-1.2B-GGUF`, ~1.67 GB) into `~/Library/Application Support/com.folio-mac.app/models`. Pick the small-model pack (~433 MB) only if disk space is tight; it covers `flash` and `basic`, and you can add the VLM pack later.
3. Model downloads default to **Hugging Face** (`huggingface.co`), with UI source order **Hugging Face** → **hf-mirror** (`hf-mirror.com`) → **ModelScope** (`modelscope.cn`). Pick the fastest source for your network (or configure **应用全局代理** under **设置 -> 服务与模型 -> 预设与概览**) before starting downloads; downloads strictly use the selected source without automatic fallback on failure.
4. Keep local translation on Hy-MT3 1.8B unless you have measured a need for 7B — or route translation to the built-in free **Google 翻译（免 API Key）** provider when zero local translation memory is preferred.

In **设置 -> 服务与模型 -> 引擎与供应商**, the default model path (`~/Library/Application Support/com.folio-mac.app/models`) is displayed read-only, models are managed at pack level without showing individual filenames, and installed models provide a **在访达中查看** button to reveal their directory in Finder.

## Scope of measured data

[`OCR_BENCHMARK.md`](OCR_BENCHMARK.md) reports MinerU 4.5.6 measurements on Apple M5 (16 GB) covering the full 10-case `flash` and `basic` suites plus simple single-page `standard` (`llama-cpp` Metal VLM) cases. Per-chip `advanced` timings across every Mac in the table above are not published; benchmark a representative document on your own machine before raising defaults.
