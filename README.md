# folio-mac

Desktop reader for Apple Silicon macOS. Folio opens PDF, EPUB, and image files, reflows OCR text, and answers questions with citations. Linux x86_64 builds use `pdfjs-dist` and do not include CoreGraphics, PDFKit, MPS, or Metal.

Default UI language is Simplified Chinese.

## What Folio does

Folio covers reading, layout reflow, translation, dictionary lookup, excerpts, and cited Q&A.

Eight capabilities route independently in **设置 -> 服务与模型**:

| Capability | Local runtime | Default |
| :--- | :--- | :--- |
| OCR and layout | MinerU 4.5.6 | Local MinerU, `high` |
| Chat | oMLX, llama.cpp, mlx-lm, Ollama, custom local gateway | Unset until a key or local runtime is ready |
| Region vision Q&A | Same local runtimes as chat | Follows chat |
| Translation | Hy-MT3 1.8B, or the chat model | Follows chat. Other sizes and quants can be downloaded from Hugging Face or HF-Mirror |
| Embeddings | EmbeddingGemma 2, Qwen3-Embedding-0.6B | On demand, FTS5 fallback |
| Reranker | Qwen3-Reranker-0.6B | Off, RRF fusion |
| Dictionary | Read-only `.mdx` | Local `.mdx` only |
| Postprocess | Reuses the chat model | Off |

Presets: `local_offline`, `hybrid_fast`, `cloud_lite`, `custom`.

## First launch

On startup Folio checks Python, `mineru-api`, and the models required by the saved pack.

1. If Python 3.11 to 3.14, MinerU, and the selected packs are present, Folio starts `mineru-api` and opens the library.
2. If something is missing, Folio opens **准备本地解析**. The sheet shows three steps: check Python, install MinerU 4.5.6 into `~/mineru-venv`, then choose a pack and download it.
3. Copy the install command from the sheet. After the command finishes, click **重新检查**.
4. Choose the download source before the first model download. Hugging Face is the default. Use HF-Mirror when Hugging Face is slow. Folio downloads the files of the selected pack together, up to four at a time.
5. **稍后配置** closes the sheet and leaves **完成本地解析设置** on the library strip. Folio does not reopen the sheet on every launch.
6. Later launches reuse the saved pack and start MinerU when that pack is ready.

Recommended pack: `MinerU-4.5_models_onnx` and `MinerU2.5-Pro-2605-1.2B-GGUF`.
Small-model pack: `MinerU-4.5_models_onnx` only. Folio then defaults to `medium`.

Chip-specific model advice is in [`docs/HARDWARE_MODEL_GUIDE.md`](docs/HARDWARE_MODEL_GUIDE.md).

Engine defaults live in `folio.yaml` in the app data directory. The template is [`config/folio.yaml`](config/folio.yaml). Default ceiling is `--tier standard`, small backend is `onnx`, VLM engine is `llama-cpp`.

## Parse tiers

| App effort | MinerU `--tier` | Pipeline |
| :--- | :--- | :--- |
| `flash` | `flash` | Native text plus light image OCR |
| `medium` | `basic` | Local small models |
| `high` (default) | `standard` | Small models plus 1.2B VLM |
| `xhigh` | `advanced` | Full VLM |

Import indexes every page at `flash`, then refines. If the running MinerU server does not advertise the requested tier, Folio retries at the next lower available tier.

## Install

Release builds are ad-hoc signed with `--pagesize=4096` and are not notarized. After moving `Folio.app` to `/Applications`:

```bash
xattr -dr com.apple.quarantine /Applications/Folio.app
# If macOS still reports a damaged or unidentified developer:
xattr -cr /Applications/Folio.app
```

Linux:

```bash
chmod +x Folio_*_amd64.AppImage && ./Folio_*_amd64.AppImage
sha256sum -c SHA256SUMS.txt
```

## Build

Prerequisites: Node 22, Rust 1.94+, Xcode CLT on macOS. Linux also needs the Tauri 2 packages listed in [`docs/PACKAGING_MACOS.md`](docs/PACKAGING_MACOS.md).

```bash
npm ci
./scripts/verify_local_mac.sh
./scripts/verify_local_mac.sh --build-app
```

CI runs on `ubuntu-24.04` and `macos-15`. Tag `v*` builds the release assets.

## Docs

| Document | Contents |
| :--- | :--- |
| [`PROJECT.md`](PROJECT.md) | Current architecture and dependency pins |
| [`docs/HARDWARE_MODEL_GUIDE.md`](docs/HARDWARE_MODEL_GUIDE.md) | Model choices for representative M-series chips |
| [`config/folio.yaml`](config/folio.yaml) | Default MinerU engine config |
| [`docs/OCR_BENCHMARK.md`](docs/OCR_BENCHMARK.md) | MinerU 4.5.3 CPU ONNX baseline |
| [`docs/PACKAGING_MACOS.md`](docs/PACKAGING_MACOS.md) | Signing, quarantine, Linux bundles |
| [`docs/RELEASE.md`](docs/RELEASE.md) | Tag and pre-release checklist |
| [`docs/UI_UX_PLAN.md`](docs/UI_UX_PLAN.md) | Quiet Atelier design record |
| [`docs/REVIEW_REPORT.md`](docs/REVIEW_REPORT.md) | alpha.1 review record |
| [`docs/HANDOFF.md`](docs/HANDOFF.md) | Current handoff after `v0.1.0-alpha.4` |
| [`tests/ocr_cases/README.md`](tests/ocr_cases/README.md) | CC0 OCR fixtures |
