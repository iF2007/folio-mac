# Apple Silicon model choices

This guide picks Folio defaults for representative Apple Silicon Macs. The floor is a 16 GB M1 Pro. The newest announced chip in this range is the base M6. M6 Pro, Max, and Ultra are not announced, so this page does not invent those specs.

Memory bandwidth numbers below are Apple published unified-memory bandwidth. Folio memory figures are the in-app footprints used by the memory guard, not measured tokens per second.

## What Folio keeps in memory

| Piece | Default | Disk | Active memory used by Folio |
| :--- | :--- | :--- | :--- |
| MinerU small models | `MinerU-4.5_models_onnx` | 433 MB | Part of the 3,900 MB MinerU budget |
| MinerU VLM | `MinerU2.5-Pro-2605-1.2B-GGUF` Q8_0 plus mmproj | 1.24 GB | Included in the same 3,900 MB budget |
| Local translation | `Hy-MT3-1.8B-Q8_0` or `Hy-MT3-1.8B-8bit` | 1.91 GB GGUF | 1,900 MB |
| Local dictionary | `.mdx` | Varies | 24 MB |

On machines with 16 GB or less, Folio keeps the app under an 8,704 MB safe line and unloads a heavy model before loading another heavy model. A model counts as heavy at 2,800 MB. The default 1.8B translator is under that line, so it can stay resident with MinerU. A 7B translator is over that line and will swap with MinerU.

Parse tiers:

| Folio tier | MinerU `--tier` | Models needed |
| :--- | :--- | :--- |
| `flash` | `flash` | None beyond the PDF text layer and light OCR |
| `medium` | `basic` | ONNX or Torch small models |
| `high` (default) | `standard` | Small models plus the 1.2B VLM |
| `xhigh` | `advanced` | Full VLM path |

## Representative chips

| Chip | Why it is listed | Bandwidth | Common memory | Folio recommendation |
| :--- | :--- | :--- | :--- | :--- |
| M1 Pro | Folio baseline. First widely used Pro chip in this range | 200 GB/s | 16 GB or 32 GB | Keep the defaults. On 16 GB use `high`, Hy-MT3 1.8B, and one local heavy model at a time if you add a large chat model. On 32 GB you can leave MinerU and the 1.8B translator loaded together. |
| M4 | Base chip with a later memory controller than M1 | 120 GB/s | 16 GB to 32 GB | Same model set as M1 Pro. Prefer `high` over `xhigh`. Keep chat on a cloud key or a small local model. |
| M4 Pro | Clear Pro jump from M1/M2 Pro 200 GB/s | 273 GB/s | 24 GB to 64 GB | Defaults are comfortable. 48 GB or 64 GB can keep MinerU, Hy-MT3 1.8B, and a mid-size local chat model without the 16 GB swap policy. |
| M5 | Current base chip before M6 | 153 GB/s | 16 GB to 32 GB | Same advice as M4. Bandwidth is higher than M4, memory is still the limit. |
| M5 Pro | Current Pro chip | 307 GB/s | up to 64 GB | Use `high` by default. `xhigh` is reasonable on 48 GB or 64 GB when a page needs the full VLM path. |
| M1 Max | First Max chip, 400 GB/s class | 400 GB/s | up to 64 GB | Same models as Pro. Extra memory is the gain, not a different MinerU pack. |
| M4 Max | Later Max jump, up to 546 GB/s | 410 or 546 GB/s | up to 128 GB | Defaults plus optional larger local chat models. Folio still starts with Hy-MT3 1.8B unless you download another size. |
| M5 Max | Largest current Max bandwidth in this list | 460 or 614 GB/s | up to 128 GB | Use `high` for daily reading. Use `xhigh` for dense scans. 64 GB or more can keep more local models resident. |
| M6 | Newest announced chip. 2 nm, dual 16-core Neural Engine, GPU Neural Accelerators | 153.6 GB/s at 16 GB, 170 GB/s at 24 GB or 32 GB | 16 GB to 32 GB | Treat it like a fast base chip. Keep MinerU 4.5 ONNX plus the 1.2B GGUF VLM, and Hy-MT3 1.8B. Do not expect Max-class residency. |

## Base, Pro, and Max

Base chips from M4 through M6 have 16 GB to 32 GB and 120 GB/s to 170 GB/s. Folio's default pack fits. The limit is concurrent local models, not the MinerU download size.

Pro chips are the daily Folio machines. M1 Pro is the minimum. M4 Pro is the first large Pro bandwidth step after 200 GB/s. M5 Pro raises that again to 307 GB/s and up to 64 GB.

Max chips matter when you keep several local models loaded, run `xhigh` often, or hold a larger chat model next to MinerU. M5 Max is the current top of that line. Extra bandwidth helps token generation. Extra memory decides whether Folio has to unload.

## What to download first

1. Install MinerU 4.5.6 into `~/mineru-venv`. The first-run sheet copies the command.
2. Download the recommended pack unless the Mac has little free disk. The small-model pack is enough for `flash` and `medium`.
3. Leave translation on Hy-MT3 1.8B unless you have measured a need for 7B.
4. If Hugging Face is slow, switch the download source to HF-Mirror before the first model download.

Other GGUF or safetensors files from the same series can be downloaded from Hugging Face or HF-Mirror in **设置 -> 引擎与供应商**. Confirm the series if Folio does not match the name.

## What this page does not claim

Folio has a committed MinerU 4.5.3 CPU ONNX baseline in [`OCR_BENCHMARK.md`](OCR_BENCHMARK.md). It does not yet have published `high` or `xhigh` timings for each chip in the table. Use the table to choose models and tiers. Measure a real book on your Mac before you change the defaults.
