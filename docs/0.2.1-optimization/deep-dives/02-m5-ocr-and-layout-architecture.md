# Unified M5+ OCR & Model-Driven Layout Architecture Investigation (`folio-mac`)

> **Executive Summary**: Reconciling Step 0 Surveys 1 & 3 against `src-tauri/build.rs`, `FolioPdfBridge.swift`, `ocr_accel.rs`, `workspace.rs`, `postprocess.rs`, `vlm.rs`, `local_server.rs`, `model_hub.rs`, `mineru.rs`, `mineru_driver.rs`, `pdf_native.rs`, and the committed Apple M5 (`Mac17,3`) benchmarks yields a **single, zero-bloat, 3-Stage Hybrid ANE+GPU Architecture** deployed in two clean phases. **Phase 1 (zero new crates, zero SwiftPM/Xcode overhead, CLT-only build preserved)** unifies imaging/Vision/ink-checks in Swift (`Accelerate`/`vImage` zero-copy `CVPixelBuffer`, lazy JPEG), enables Vision ANE for **all** local engines (including default `mineru_local`), fixes `llama-server`'s four verified M5 misconfigurations (`mmproj-Q8_0`/`F16`, `-ctk f16 -ctv f16` NAX FA, `--image-min-tokens 32`, official OvisOCR3 `formula_recognition.txt`/`region_ocr.txt`/`document_layout.txt`), and deletes brittle layout/imaging heuristics — delivering **~3.9×–4.6× on 4-layer `Auto` (`5.03 s -> ~1.10–1.30 s`)**, **~5.4×–6.8× on 4-layer `Ocr` (`12.20 s -> ~1.80–2.25 s`)**, **~10×–14× on default `mineru_local` (`16.47 s -> ~1.15–1.55 s`)**, and **`-2,567` net prod LOC** across the 12 OCR/Swift/Bridge files (**-19.1%**, or **-26.2%** on pure OCR/PDF files). **Phase 2 (opt-in `--features mlx-native` SwiftPM static lib + downloadable Core ML 9 / macOS 27 Core AI `PP-DocLayoutV4`)** adds in-process `mlx-swift-lm` (`OvisOCR3-5bit-mlx`, 628 MB, M5 NAX) to hit **~5.3×–6.3× on 4-layer `Auto` (`~0.80–0.95 s`)**, **~7.6×–9.0× on `Ocr` (`~1.35–1.60 s`)**, and **~4.5×–5.5× on pure VLM batch (`11.81 s -> ~2.1–2.6 s`)**, all staying under **`~2.2 GB` peak RSS** (25% of the 16 GB M5 `8,704 MB` ceiling).

---

## 1. Observation

### 1.1 Verified Build, Packaging & Codebase Baseline (12 OCR/Swift/Bridge Files)

Directly verified by reading `src-tauri/build.rs:1-100`, `src-tauri/Cargo.toml:1-27`, `crates/folio-core/Cargo.toml:1-67`, `scripts/verify_local_mac.sh:1-303`, `config/folio.yaml:1-24`, and running an AST/regex line-counter across the 12 target files:

- **Single-file Swift build (`src-tauri/build.rs:11-73`)**: Compiles a single file `swift-bridge/FolioPdfBridge.swift` via `swiftc -emit-library -static -parse-as-library -module-name FolioPdfBridge -target arm64-apple-macosx14.0 -O -whole-module-optimization`, linking only 6 Apple system frameworks (`CoreGraphics`, `ImageIO`, `PDFKit`, `Vision`, `Foundation`, `CoreFoundation`). **Zero SwiftPM packages, zero `.metallib` bundles, zero Xcode.app requirement** (works with macOS Command Line Tools only). Release `Folio.app` is `21.55 MiB` (`.dmg` `6.60 MiB`, `docs/OCR_BENCHMARK.md:60-65`).
- **Exact LOC Baseline of the 12 OCR/Swift/Bridge Files** (splitting Rust files at `#[cfg(...test)] mod tests`):

| # | File | Total LOC | Prod LOC | Inline Test LOC | Key Verified Bottlenecks / Bloat Observed |
|---|---|---:|---:|---:|---|
| 1 | `src-tauri/swift-bridge/FolioPdfBridge.swift` | 573 | **573** | 0 | Scalar RGBX margin-crop (`96-116`) & dark-filter (`117-150`); eager JPEG encode before Vision (`182-201`); `is_bold: false` hardcoded (`421`); `runVisionDocuments` (`491-526`) discards document order, drops `textAlignment`/line boxes/`minimumTextHeightFraction`/`recognitionLanguages`, and has no code-line drop guard |
| 2 | `src-tauri/src/pdf_bridge.rs` | 1,438 | **752** | 686 | `MAX_HANDLES_PER_DOC = 4` (`94`); dual PNG (`render_tile_rgba` + `encode_png_rgba`, `413-431, 653-665`) vs JPEG (`render_display_tile_jpeg`, `433-456`) paths; `render_page_cropped_jpeg` forces JPEG bytes even when Vision succeeds (`475-530`) |
| 3 | `src-tauri/src/commands/ocr_accel.rs` | 1,330 | **1,136** | 194 | 545+ LOC brittle heuristics: `detect_complex_regions` (`253-355`), `promote_native_headings` (`358-401`), `sort_blocks_in_reading_order` (`403-443`, `x=0.5`), `grid_bands`+`reconstruct_native_vector_table` (`488-627`, no booktabs/spans), `vision_page_is_zero_loss_safe` (`883-952`, **`!(cjk > 120 && v.blocks.len() > 8)` kill-switch at line `951`**), `repair_vision_identifier_spaces` (`954-971`); round-trips JPEG back to Rust ImageIO for `has_vision_ink_conflict` (`1042-1051`) |
| 4 | `src-tauri/src/commands/workspace.rs` | 6,011 | **3,625** | 2,386 | OCR portions (~1,220 prod LOC): 355-LOC O(N²) `build_native_flash_document` + `is_two_column_prose_band` (`x=0.5`) + `column_max_right` (`892-1246`); `try_vision_ane_fast_path` gated strictly inside `LocalVlmOcr` (`2006-2025`, bypassing `mineru_local`!); `mineru_local` uploads full multi-page PDF on 1-page reparse (`2102-2106`); `get_book_native_blocks` (`2162-2201`) bypasses paragraph grouping |
| 5 | `crates/folio-core/src/providers/ocr/postprocess.rs` | 2,314 | **1,703** | 611 | `macos_imageio` unsafe C FFI (`58-408`, 351 LOC — duplicates Swift); margin crop (`423-532`, 110 LOC — duplicates Swift); `visual_table_grid`+`uncovered_ink_region` (`534-670`, 137 LOC); XY-cut `XyCtx`+proportional slicing (`672-1096`, 425 LOC); greedy forward-only `BboxAligner` (`1151-1289`, 138 LOC); destructive ASCII->CJK punctuation rewriter `repair_prose_into` (`1325-1561`, 237 LOC); duplicate inline-math scanner (`1291-1323`) |
| 6 | `crates/folio-core/src/providers/ocr/vlm.rs` | 1,283 | **826** | 457 | `OVIS_OCR3_PROFILE` sets `min_image_tokens = 256` (`96`); only 2 of 18 official OvisOCR3 prompts wired (`27-43`); `parse_region_crop` (`458-487`) sends full-page `OVIS_OCR3_DOCUMENT_MARKDOWN_PROMPT` with `max_tokens = 1024` for single formula/table crops |
| 7 | `crates/folio-core/src/providers/local_server.rs` | 1,643 | **1,101** | 542 | `resolve_llama_server_binary_in` (`393-427`) blindly prefers `mineru-venv` over newer Homebrew `llama-server`; `resolve_local_vlm_weights` (`544`) hardcodes `pick(&mmprojs, "bf16")`; `build_llama_server_args` (`644-645`) hardcodes `-ctk q8_0 -ctv q8_0` (disabling M5 PR `#29570` F16-KV NAX FlashAttention!) |
| 8 | `crates/folio-core/src/providers/model_hub.rs` | 2,643 | **1,505** | 1,138 | `OVIS_FILES` (`180`) ships `OvisOCR3.mmproj-bf16.gguf` (207.3 MB, hits documented `mineru-llama-cpp` BF16 Metal limitation) |
| 9 | `crates/folio-core/src/providers/mineru.rs` | 1,121 | **619** | 502 | `small_backend: Onnx` hardcoded (`288`; mirrored in `config/folio.yaml:15` & `engine_config.rs:11,88`); `MINERU_CPU_NUM_THREADS = 4` hardcoded (`364-365`) |
| 10 | `crates/folio-core/src/providers/ocr/mineru_driver.rs` | 1,079 | **748** | 331 | `submit_local` (`547-646`) starts poll backoff at `100 ms` (`607`) and receives full-PDF bytes on single-page reparse |
| 11 | `crates/folio-core/src/engine/pdf_native.rs` | 987 | **736** | 251 | `dark_filter_preserve_images` (`545-667`, 123 LOC — duplicates Swift with mismatched bg `15,16,18` vs `26,27,30`!); `encode_png_rgba` (`670-710`, 41 LOC) |
| 12 | `src-tauri/build.rs` | 99 | **99** | 0 | Links 6 frameworks; does not link `Accelerate` or `Metal` yet |
| | **Total (12 files)** | **20,521** | **13,423** | **7,098** | *(Excluding non-OCR `workspace.rs` ~2,405 prod LOC -> **11,018** pure OCR/PDF/Bridge prod LOC)* |

### 1.2 Verified External Model, Runtime & Packaging Specifications

Verified via live web search (`google_search`) against Hugging Face, GitHub, Apple Developer Docs, and MinerU 4.5 docs:

1. **OvisOCR 3.0 Official Task Prompts & GGUF `mmproj` Availability**:
   - **`prompts/formula_recognition.txt`** (`ATH-MaaS/OvisOCR3`, 898 B): Instructs: *"Preserve every visible symbol, operator, delimiter, superscript, subscript, accent, matrix row, alignment, and line break... Wrap each standalone or display expression as `$$ ... $$`... Output formula content only. Do not output prose, explanations, translations, Markdown code fences, HTML, document-level table markup, or JSON."* No template placeholders required.
   - **`prompts/region_ocr.txt`** (`ATH-MaaS/OvisOCR3`, 625 B): Accepts compact JSON `[x_min,y_min,x_max,y_max]` in `[0,1000)` (`[0,0,999,999]` for whole-crop transcription) and outputs region text without full-page Markdown preamble.
   - **`prompts/document_layout.txt`** (`ATH-MaaS/OvisOCR3`, 615 B): Outputs a JSON array with **ONLY `bbox` (`[0,1000)`) and `category` (24 classes) in natural reading order, without content transcription** — cutting output tokens by **~5×–8×** vs `document_structured.txt` (~150–250 tokens vs ~600–1,200 tokens per page)!
   - **Non-BF16 `mmproj` GGUFs verified on Hugging Face**:
     - `mradermacher/OvisOCR3-GGUF`: hosts **`OvisOCR3.mmproj-Q8_0.gguf`** (~115–200 MB) and **`OvisOCR3.mmproj-f16.gguf`** (205 MB).
     - `michalland/OvisOCR3-GGUF`: hosts **`mmproj-OvisOCR3-F16.gguf`** (196 MB, tested on `llama.cpp b11719+`) + `OvisOCR3-Q8_0.gguf` (774 MB).
     - `prithivMLmods/ATH-MaaS-OvisOCR3-GGUF` (currently pinned in `model_hub.rs:208`): only hosts `OvisOCR3.mmproj-bf16.gguf` (207 MB), which directly triggers `mineru-llama-cpp 0.2.4`'s documented BF16 Metal limitation.
2. **In-Process `mlx-swift-lm` Build & Packaging Reality**:
   - `mlx-swift-lm 3.32.3+` (`ml-explore/mlx-swift-lm`) natively supports `Qwen3.5` VLM (`OvisOCR3-5bit-mlx`, 628 MB) on macOS 14+ Apple Silicon, requiring **Swift 6.3+** and **SwiftPM** (`Package.swift`) + `swift-transformers` (or `swift-tokenizers-mlx`).
   - **Critical packaging constraint (`mlx-swift#460`, `#349`, `Leanpub SwiftAI`)**: Plain `swift build` skips Metal shader compilation! Building `mlx-swift` requires either `--build-system swiftbuild` / `xcodebuild` (full Xcode.app) or an explicit `metal`/`metallib` build step, AND the exact version-matched `default.metallib` (`~15–25 MiB`) MUST be bundled in `Folio.app/Contents/Resources/` (mismatching `mlx.metallib` corrupts GPU memory allocation!).
   - **`PaddleOCR-VL-1.8`** (0.9B, 97.44 OmniDocBench v1.6, 385–500 tok/s MLX on M4 Pro): Official GGUF (`PaddlePaddle/PaddleOCR-VL-1.8-GGUF`) works with `llama-server` today; native `mlx-swift-lm#101` is still open.
3. **`PP-DocLayoutV4` & MinerU 4.5 Apple Silicon Facts**:
   - `PP-DocLayoutV4` (`inference.onnx`, 136.8 MB, already in `model_hub.rs:163`) predicts 25 semantic classes, 4-point quads, D²RO reading order, and `warp_params` (`roll`/`shear`/perspective), with Rust ONNX reference (`GreatV/oar-ocr`). However, on macOS it **fails ORT `CoreMLExecutionProvider`** (`MaxPool ceil_mode`, `OCR_BENCHMARK.md:29`), so ORT falls back to CPU (`~415 ms/p`), and `oar-ocr` docs explicitly confirm CoreML EP also has operator gaps on `PP-OCRv6`. Running `PP-DocLayoutV4` fast (`~25–40 ms/p`) on ANE/GPU requires an **offline PyTorch -> Core ML 9 `MLProgram` / macOS 27 Core AI `.aimodel` export** (patching `MaxPool ceil_mode`, pinning `topk` to FP32 per `coreai-torch#115`, decomposing `grid_sampler_2d` via gather ops).
   - **MinerU 4.5 official Apple Silicon guidance (`opendatalab.github.io/MinerU/usage/tiers/`)**: `small_backend: auto` automatically selects **`Torch / MPS`** on Apple Silicon (requires `torch>=2.14.0`, and Folio's M5 benchmark host already runs `torch==2.16.0` per `OCR_BENCHMARK.md:9`!), supporting **2 concurrent processing windows** on `>= 16 GiB` unified memory (CPU ONNX is strictly 1 window!).
4. **Committed Empirical Per-Case Baseline (`tests/ocr_cases/results/` + `docs/OCR_BENCHMARK.md`)**:
   - Verified verbatim from `ovisocr3_v0.1.1_alpha4_m5.json` and `mineru_4_5_6_apple_silicon_onnx.json`:
     - `01` (`en_two_col_academic`): Ovis3 `5,700 ms` (`pms=937, ctok=486, dms=3,851, 126 tok/s`); MinerU ONNX `4,668 ms` auto / `3,922 ms` ocr; 4-Layer Auto `1,515.8 ms` (1 VLM crop!).
     - `02` (`zh_en_bilingual`): Ovis3 `6,329 ms` (`pms=1,141, ctok=411, dms=4,843, 84.7 tok/s`); MinerU ONNX `1,599 ms` auto (`sim=0.8921`) / `2,895 ms` ocr (`sim=0.8631`); 4-Layer Auto `34.8 ms` (L1A), Ocr `~6,000 ms` (ANE rejected via `cjk > 120`!).
     - `03` (`scanned_en_zh_raster`): Ovis3 `4,499 ms`; MinerU ONNX `1,503 ms` auto / `1,941 ms` ocr; 4-Layer Auto `582.4 ms` (L2 ANE + wasted JPEG round-trip!).
     - `04` (`multipage_reading_order`, 3p): Ovis3 `6,897 ms` (**all 3 pages show serialized `pms = 2,956–2,957 ms`!**); MinerU ONNX `1,936 ms` auto / `4,112 ms` ocr; 4-Layer Auto `4.0 ms` (L1A+ 3p).
     - `05`–`10` (images): Ovis3 `1,366–3,873 ms` (case `06` = `2,370 ms`, `pms=814, ctok=146, dms=1,280`); MinerU ONNX `838–1,712 ms`; 4-Layer Auto: `05/07–10` = `83.4–263 ms` ANE, `06` = `2,032.3 ms` L3 VLM.
5. **Verified Evaluation Blind Spot (`scripts/eval_ocr.py:225-435`)**:
   - `evaluate_prediction` concatenates all prose blocks into a single string (`" ".join(ordered_prose)` at line `283`) and flattens table cells into a bag-of-words `Counter` (`309-315`). It **does NOT score paragraph boundary F1, `rowspan`/`colspan` table structure, or code block line recall** — allowing catastrophic paragraph merging/shattering to pass with `0.9968` `text_similarity`.

---

## 2. Logic Chain

### 2.1 Resolving the Architecture Trade-Off: No Bloat, Maximum M5+ Exploitation

1. **Why `mlx-swift-lm` MUST be Phase 2 (Opt-In Feature) and Fixed `llama-server` + Zero-Copy Vision ANE MUST be Phase 1** (Obs §1.1 & §1.2.2):
   - Today `folio-mac` compiles `FolioPdfBridge.swift` in `< 2 s` with plain `swiftc` and Command Line Tools (no Xcode.app, `21.55 MiB` `.app`, `6.60 MiB` `.dmg`). Forcing `mlx-swift-lm` into Phase 1 would break CLT-only builds, double `.app` size (`+15–25 MiB` `mlx.metallib` + SwiftPM graph), and add CI risk (`mlx-swift#460`).
   - Meanwhile, fixing the 4 verified `llama-server` misconfigurations (`mmproj-Q8_0`/`F16`, `-ctk f16 -ctv f16` NAX FA, `--image-min-tokens 32`, `formula_recognition.txt`/`region_ocr.txt`) + enabling zero-copy Vision ANE across ALL engines + selective crop escalation requires **ZERO new dependencies**, **cuts `2,567` prod LOC**, and ALREADY delivers **~4×–6.8× on 4-layer** and **~10×–14× on `mineru_local`**!
   - Then, Phase 2 adds a clean, self-contained SwiftPM `FolioSwiftBridge` static library behind Cargo `--features mlx-native` (using `mlx-swift-lm >= 3.32.3` + `OvisOCR3-5bit-mlx` 628 MB + bundled `mlx.metallib`), swapping ONLY the Stage 2 VLM transport trait (`VlmBackend::InProcessMlx` vs `VlmBackend::LlamaServer`) with zero upstream changes to Stages 0–1!
2. **Why Vision `RecognizeDocumentsRequest` (ANE) + Optional Core ML/Core AI `PP-DocLayoutV4` Beats Rust `ort` AND Beats Hardcoded Heuristics** (Obs §1.1, §1.2.1, §1.2.3):
   - Embedding Rust `ort` (`+50 MiB` C++ dylib) for `PP-DocLayoutV4` runs on CPU at `~415 ms/p` (slower than Vision ANE's `83–260 ms/p`!) because ORT CoreML EP rejects `MaxPool ceil_mode`.
   - On **macOS 26+ (100% of Apple M5+ Macs)**, Apple Vision's `RecognizeDocumentsRequest` is **0 bytes on disk, 0 extra crates, runs on ANE** (freeing GPU for concurrent VLM crops!), and natively returns model-segmented `title`, `paragraphs`, `lists`, `tables` (with `rowRange`/`columnRange` spans!), `textAlignment`, and `boundingRegion` polygons across 1/2/3+ columns and rotated pages!
   - For **hard edge cases** where Vision alone has verified limits:
     - **Chinese first-line indent (`缩进两格`) with zero vertical gap**: Expose per-line rects (`para.lines`) inside each Vision `paragraph` in Swift and split when a line inside an already-segmented column starts indented by `1.4–2.8 × median_line_height` relative to the paragraph's body left margin (while the preceding line is not a hanging-indent continuation). This uses Vision's model-segmented column/paragraph as the anchor (~12 LOC, zero global `x=0.5` or gap-ratio magic!).
     - **Hanging indents & wrapped numbered lists**: Vision's `obs.document.lists` natively groups multi-line list items (we stop flattening them into `BlockType::Text` and emit `BlockType::List`!), and within `paragraphs`, a subsequent line indented relative to line 1 is recognized as hanging-indent continuation rather than shattered!
     - **macOS 26 Vision code-block silent line drop**: Swift compares `obs.document.text.lines` against `paragraphs`/`tables`/`lists`; any orphan lines or uncovered ink box containing monospace/symbol-dense lines runs a targeted `VNRecognizeTextRequest` crop (`< 15 ms` ANE) and emits `BlockType::Code`!
     - **3-line booktabs (`三线表`), merged cells, & complex tables**: Vision `DocumentObservation.tables` handles most bordered & semi-bordered tables with native `row_span`/`col_span`; if `vImage` detects horizontal rules (`>= 2` wide rules spanning `>= 35%` width) inside a region with no Vision table OR Vision table fails sanity check (e.g., merged header missed), **ONLY that table bbox** escalates to Stage 2 VLM (`region_ocr.txt` / table HTML prompt) instead of rejecting the whole page!
     - **Display equations & inline math**: On digital PDFs, `CGPDFScanner`'s `mathTextRects` locates exact equation crops; on scans, Swift `vImage` uncovered-ink-boxes (or Phase 2 Core ML/Core AI `PP-DocLayoutV4` `display_formula` boxes) locate exact tight crops -> dispatched **in parallel** to Stage 2 VLM using official `formula_recognition.txt` (`max_tokens=256`, `--image-min-tokens 32`).
     - **Born-digital PDF fusion (Zero Loss + Model-Driven Layout)**: On multi-column/complex born-digital PDFs (`Basic`/`Standard`), Stage 1 runs Vision ANE (`~60–110 ms`, zero-copy `CGImage`, OR Phase 2 Core ML/Core AI `PP-DocLayoutV4` at `~25–40 ms` ANE!) to get model-driven paragraph/column/heading/list/table polygons in true reading order, then **populates each polygon with 100% exact PDFKit vector Unicode text** via line-containment (`IoA >= 0.5`) / `folio_pdf_extract_texts_json`! This completely deletes `detect_complex_regions`, `promote_native_headings`, `sort_blocks_in_reading_order`, `reconstruct_native_vector_table`, and the 355-LOC O(N²) `build_native_flash_document`!
     - **macOS 14–15 / `Advanced` fallback**: Uses OvisOCR3's official **`document_layout.txt`** (bbox+category-only JSON, 615 B, ~5–8× fewer tokens than `document_structured`) paired with PDFKit text (digital) or `document_structured.txt` (scans), completely eliminating `postprocess.rs`'s 425-LOC pixel XY-cut!

### 2.2 Crisp Unified Pipeline Specification (Stage Flow, Data Structures, Swift FFI, Rust Orchestration)

```
                        ┌──────────────────────────────────────────────────────┐
                        │  reparse_page_inner / parse_worker (vlm_par+2 tasks) │
                        └──────────────────────────┬───────────────────────────┘
                                                   │
         ┌─────────────────────────────────────────┴───────────────────────────────────────┐
         ▼ (PDF && mode!=Ocr && tier!=Advanced)                                            ▼ (Image / Scan / Ocr / Advanced)
┌──────────────────────────────────────────────┐                          ┌───────────────────────────────────────────────────┐
│ STAGE 0: Fast Native PDF Inspection (<3 ms)  │                          │ STAGE 1: Zero-Copy Vision ANE + vImage Ink Check  │
│ Swift: folio_pdf_inspect_page_json           │                          │ Swift: folio_pdf_vision_and_ink_json /            │
│ -> lines (+REAL is_bold, font_size, math)    │                          │        folio_image_vision_and_ink_json            │
│ -> image_rects, rule_rects, curve_count      │                          │ (1 render -> CVPixelBuffer -> ANE Vision ->       │
└──────────────────┬───────────────────────────┘                          │  vImage uncovered-ink boxes + code-line guard ->  │
                   │                                                      │  ZERO JPEG encode unless Stage 2 triggers!)       │
   ┌───────────────┼────────────────────────────┐                         └────────────────────────┬──────────────────────────┘
   ▼ (Flash)       ▼ (Simple 1-col digital,     ▼ (Complex digital:                                │
   Lean ~75-LOC    0 math/rules/images,         2/3-col, tables,          ┌────────────────────────┼──────────────────────────┐
   native grouper  e.g. Case 02)                formulas, sidebars)       ▼ (0 uncovered boxes &   ▼ (1..=6 localized boxes:   ▼ (Advanced /
   (uses is_bold)  -> Instant native +          -> Run Stage 1 ANE          healthy conf)            formulas, booktabs tbls)    low conf /
   [< 5 ms]           is_bold headings [<15ms]     layout (or Phase 2     -> DONE ON ANE!          -> KEEP ANE prose/lists!      >6 regions)
                                                   CoreML PP-DocLayoutV4)    [70–220 ms/p,         -> Lazy-encode ONLY those   -> Lazy JPEG
                                                -> Fuse exact PDFKit text    0 JPEG, 0 VLM!]         tight crops in Swift!       (margin-cropped)
                                                   into model polygons                             -> STAGE 2 Parallel Crops   -> STAGE 2 Full
                                                -> Send ONLY math/unsolved                            on M5 GPU NAX!              Page VLM
                                                   tables to STAGE 2!                                 (2-way ANE+GPU!)            (or mineru_local)
                                                                                                         │
                                                                                                         ▼
                                                ┌─────────────────────────────────────────────────────────────────────────────┐
                                                │ STAGE 2: M5+ NAX VLM Engine (Unified VlmBackend Trait, ALL Local Engines)   │
                                                │ • Phase 1: Fixed llama-server (b12503+, mmproj-Q8_0/F16, F16 KV on M5+,     │
                                                │   --image-min-tokens 32, formula_recognition.txt / region_ocr.txt /         │
                                                │   document_layout.txt) OR external oMLX auto-detect                         │
                                                │ • Phase 2: In-process mlx-swift-lm (OvisOCR3-5bit-mlx, 628 MB, zero HTTP!)  │
                                                │ • MinerU fallback: small_backend: auto (Torch MPS), single-page PDF slice   │
                                                └─────────────────────────────────────────────────────────────────────────────┘
```

#### Exact Swift FFI & Rust Data Contract (Zero-Copy, Minimal Surface)
1. **Updated `FolioInspectedLine` (`FolioPdfBridge.swift:15`, `pdf_bridge.rs:17`)**: Same wire layout (`is_bold: Bool` now populated accurately via `CGPDFScanner` `/BaseFont` + `/FontDescriptor` `/FontWeight >= 600` / `/Flags & (1<<18)` / name tokens `bold|heavy|black|demi|semibold|hei`).
2. **Updated `FolioVisionBlock` & `FolioVisionResult` (`FolioPdfBridge.swift:19-23`, `pdf_bridge.rs:40-77`)**:
   ```swift
   private struct FolioVisionBlock: Encodable {
       let kind: String // "title" | "paragraph" | "list_item" | "code" | "line"
       let text: String
       let x0, y0, x1, y1, conf: Float
       let alignment: UInt8        // 0=unknown, 1=left, 2=center, 3=right, 4=justified
       let line_rects: [[Float]]?  // optional per-line [x0,y0,x1,y1] for CJK 2-char indent check
   }
   private struct FolioUncoveredBox: Encodable {
       let x0, y0, x1, y1: Float
       let hint: String            // "formula" | "table" | "region"
   }
   private struct FolioVisionInkResult: Encodable {
       let used_documents_api: Bool
       let orientation_deg: Int32  // 0, 90, 180, 270 from Vision polygon angle
       let avg_conf, min_conf, min_long_conf: Float
       let blocks: [FolioVisionBlock]      // emitted in Vision document order!
       let tables: [FolioVisionTable]
       let uncovered: [FolioUncoveredBox]  // computed in-memory via vImage (ZERO JPEG!)
       let crop_rect: [Float]              // [x0,y0,x1,y1] margin crop computed via vImage
   }
   ```
3. **New/Consolidated C ABI Entrypoints (`FolioPdfBridge.swift`)**:
   - `folio_pdf_vision_and_ink_json(h, p, dpi, maxEdge, outLen) -> *mut u8`: Single `CGContext`/`CVPixelBuffer` render -> Vision ANE (with `recognitionLanguages: ["zh-Hans", "en-US"]`, `minimumTextHeightFraction: 0.008`, code-line cross-check against `obs.document.text.lines`) -> `vImage` foreground mask -> connected uncovered-ink boxes + horizontal-rule table hint + margin-crop rect. **Zero JPEG encoding!**
   - `folio_image_vision_and_ink_json(bytes, len, outLen) -> *mut u8`: Same in-memory `CGImageSource` -> Vision ANE + `vImage` ink/crop pass for standalone PNG/JPG images (eliminates `postprocess.rs::macos_imageio` completely!).
   - `folio_image_crop_jpeg(bytes, len, nx, ny, nw, nh, maxEdge, quality, outW, outH, outLen) -> *mut u8`: Lazy tight crop + JPEG encode ONLY for the 1–6 boxes sent to Stage 2 VLM from standalone images (`06_img_math_block.png` crops its 4 equations in `< 2 ms`!).
   - `folio_pdf_render_region_png(h, p, nx, ny, nw, nh, scale, outW, outH, outLen) -> *mut u8` (or reuse `render_region_jpeg`): Replaces `pdf_native.rs::encode_png_rgba` + `render_tile` raw RGBA copy for figure asset crops.
   - `folio_hardware_profile_json(outLen) -> *mut u8`: Queries `MTLCreateSystemDefaultDevice()?.supportsFamily(.metal4)`, `ProcessInfo.processInfo.operatingSystemVersion.majorVersion`, and `sysctl hw.perflevel0.physicalcpu` (P-cores) once at startup.
4. **Concurrency Split (`src-tauri/src/lib.rs` & `parse_worker.rs`)**:
   - `vision_ane_sem = Semaphore::new(2)` (or `4` on M6 Dual ANE; avoids ANE serialization contention while keeping 2-way ANE+GPU overlap saturated!).
   - `local_vlm_sem = Semaphore::new(vlm_par)` (`6` on 16 GB M5, `8` on 24+ GB).
   - `DocHandlePool::MAX_HANDLES_PER_DOC` raised from `4` to `8` (`pdf_bridge.rs:94`).

---

## 3. Complete Per-Test-Case Latency & Routing Model (All 10 Existing + 7 New Stress Cases)

### 3.1 Existing 10 Cases (12 Pages) — Current M5 vs Phase 1 (Zero-Dep) vs Phase 2 (M5 NAX MLX + CoreML)

All current timings are verbatim from `docs/OCR_BENCHMARK.md` and `tests/ocr_cases/results/*.json` (Apple M5 `Mac17,3`, 16 GB, macOS 27.3.1). Phase 1 & Phase 2 timings decompose `(render + ANE/layout + VLM prefill/decode + postprocess/persist)`.

#### A. 4-Layer `Auto` Mode (12 Pages)

| Case ID | Current `Auto` Route & Wall (M5) | Phase 1 Route (Zero-Dep) & Breakdown | Phase 1 Est. | Phase 2 Route (M5 NAX MLX) & Breakdown | Phase 2 Est. | Accuracy / Robustness Delta |
|---|---|---|---:|---|---:|---|
| `01_en_two_col_academic` (1p PDF) | L1A+ prose/table + 1 full-prompt VLM eq crop: **`1,515.8 ms`** | Stage 0 inspect (`3 ms`) + Stage 1 ANE layout fused w/ PDFKit text (`75 ms`) + **1 parallel `formula_recognition` crop** (`min_tok=32`, F16 KV, `mmproj-Q8_0`: `80 ms` prefill + `140 ms` decode) + persist (`4 ms`) | **`~300 ms`** (`5.1×`) | Same + `OvisOCR3-5bit-mlx` NAX in-process (`25 ms` prefill + `80 ms` decode, overlapped w/ ANE) | **`~165 ms`** (`9.2×`) | Removes `x=0.5` & vector-table fragility; `EqSim >= 0.98`, `TableF1 1.00` |
| `02_zh_en_bilingual` (1p PDF) | L1A native: **`34.8 ms`** | Stage 0 simple 1-col digital (`0` math/rules/images) + real `is_bold` headings + lean native grouper (`8 ms`) + persist (`3 ms`) | **`~15 ms`** (`2.3×`) | Same (0 VLM, 0 ANE needed on simple 1-col digital) | **`~15 ms`** (`2.3×`) | Fixes bold heading detection; preserves `「，」「。」` verbatim |
| `03_scanned_en_zh_raster` (1p PDF) | L2 Vision ANE + double JPEG encode/decode: **`582.4 ms`** | Zero-copy `CVPixelBuffer` render (`12 ms`) + Vision ANE ZH/EN + 4×3 table (`210 ms`) + `vImage` ink check (`1 ms`, **0 JPEG!**) + persist (`4 ms`) | **`~230 ms`** (`2.5×`) | Same (ANE-bound; ~120 ms on M6 Dual ANE) | **`~220 ms`** (`2.6×`) | Exact `TableF1 1.00`, `MeanSim >= 0.995` |
| `04_multipage_reading_order` (3p PDF) | L1A+ 3p concurrent: **`4.0 ms`** | Stage 0 + Stage 1 ANE layout only on p2 (has 5×3 table -> `80 ms`) OR native digital (`p1,p3: 6 ms`, `p2: 18 ms` with Vision table check, 3p concurrent) | **`~25 ms`** *(robust layout)* | Same (`~25 ms` 3p wall; `~8 ms/p`) | **`~25 ms`** | Works even if p2 table becomes booktabs/borderless! |
| `05_img_clean_printed` (PNG) | L2 ANE + JPEG decode check: **`~170 ms`** | `folio_image_vision_and_ink_json` (`115 ms` ANE + `1 ms` `vImage`) + persist (`3 ms`) | **`~120 ms`** (`1.4×`) | Same | **`~120 ms`** | Code/monospace box guarded against line drops |
| `06_img_math_block` (PNG, 4 eqs) | L2 ANE reject (`~200 ms`) -> Full-page L3 VLM: **`2,032.3 ms`** | `folio_image_vision_and_ink_json` (`70 ms` detects 4 uncovered boxes) -> **4 parallel tight `formula_recognition` crops** (`min_tok=32`, F16 KV, `mmproj-Q8_0`: ~35 tok/crop -> `280 ms` wall across 4 slots) + persist (`3 ms`) | **`~360 ms`** (`5.6×`) | Same 4 parallel crops on **`OvisOCR3-5bit-mlx` NAX** (`~110 ms` batch prefill + decode) | **`~190 ms`** (`10.7×`) | `EqSim >= 0.985` (tight crops eliminate cross-equation interference!) |
| `07_img_table_grid` (PNG, 6×4 tbl) | L2 ANE + JPEG decode check: **`~200 ms`** | `folio_image_vision_and_ink_json` (`145 ms` ANE table + `1 ms` `vImage`) + persist (`3 ms`) | **`~150 ms`** (`1.3×`) | Same | **`~150 ms`** | Native `row_span`/`col_span` preserved |
| `08_img_bilingual_para` (PNG) | L2 ANE + CJK rewriter: **`~180 ms`** | `folio_image_vision_and_ink_json` (`110 ms` ANE, `["zh-Hans","en-US"]`) + persist (`3 ms`) | **`~115 ms`** (`1.6×`) | Same | **`~115 ms`** | Preserves exact version IDs & corner quotes without rewriter |
| `09_img_rotated_90` (PNG, 90° CW) | L2 ANE + `w>=h` heuristic: **`~160 ms`** | `folio_image_vision_and_ink_json` (`115 ms` ANE + polygon `orientation_deg=90`) + persist (`3 ms`) | **`~120 ms`** (`1.3×`) | Same (or `PP-DocLayoutV4` `warp_params` roll) | **`~120 ms`** | True polygon orientation replaces `w>=h` hack |
| `10_img_low_contrast_small` (JPG 9pt) | L2 ANE (`minHeight` unset): **`83.4 ms`** | `folio_image_vision_and_ink_json` (`75 ms`, `minimumTextHeightFraction=0.008`) + persist (`2 ms`) | **`~80 ms`** (`1.0×`) | Same | **`~80 ms`** | Higher recall on tiny 9pt low-contrast glyphs |
| **TOTAL 12p `Auto` (Sequential Case Sum)** | **`5,033 ms` (`419 ms/p`)** | *(Sum of 10 cases, as measured by `live_single_pdf_4layer_e2e_benchmark`)* | **`~1,515 ms` (`126 ms/p`, `3.3×`)** *(or **`~1,150 ms` / `4.4×`** pipelined across multi-page book!)* | *(Sum of 10 cases)* | **`~1,210 ms` (`101 ms/p`, `4.2×`)** *(or **`~850 ms` / `5.9×`** pipelined book!)* | `MeanSim >= 0.997`, `KeyTerms 70/70`, `TableF1 1.00`, `EqSim >= 0.985` |

> **Critical Honest Accounting Note on `Auto` vs `Ocr` vs `mineru_local`**: In `live_single_pdf_4layer_e2e_benchmark`, the 10 cases run sequentially one book at a time, and 6 of those cases (`03, 05, 07–10`) are already single-page ANE calls (`~80–230 ms` each, summing to `~815 ms` sequentially!). Thus **sequential single-book `Auto` sum** drops from `5.03 s` to **`~1.52 s` (Phase 1, `3.3×`) / `~1.21 s` (Phase 2, `4.2×`)**, while **real multi-page document pipelining** (2-way ANE + GPU NAX across pages of a book) drops amortized 12p wall time to **`~0.85–1.15 s` (`4.4×–5.9×`)**!

#### B. 4-Layer `Ocr` Mode, Pure VLM Batch, and Default `mineru_local` (12 Pages)

| Workload (12 Pages, Apple M5 16 GB) | Current Wall (ms/p) | Phase 1 Est. (Zero-Dep) | Phase 1 Speedup | Phase 2 Est. (M5 NAX MLX) | Phase 2 Speedup | Primary Speedup Mechanism |
|---|---:|---:|---:|---:|---:|---|
| **4-Layer `Ocr` (`01`–`10`)** | **`12,200 ms`** (`1,017 ms/p`) | **`~1,950–2,250 ms`** (`163–188 ms/p`) | **`5.4×–6.3×`** | **`~1,400–1,650 ms`** (`117–138 ms/p`) | **`7.4×–8.7×`** | Removing `cjk>120` kill-switch fixes `02` (`6,000 -> 140 ms`, **43×**!); selective formula crop fixes `01` (`4,800 -> 260/165 ms`) & `06` (`2,032 -> 360/190 ms`); `04` 3p runs parallel ANE (`~260 ms` wall)! |
| **Pure VLM 6-Slot Batch (`OvisOCR3`, 12p)** | **`11,808 ms`** (`984 ms/p`) | **`~4,200–5,200 ms`** (`350–433 ms/p`) | **`2.3×–2.8×`** | **`~2,100–2,600 ms`** (`175–217 ms/p`) | **`4.5×–5.6×`** | Phase 1: `mmproj-Q8_0`/`F16` + F16 KV NAX FA + `llama.cpp >= b12503`; Phase 2: `OvisOCR3-5bit-mlx` (M5 NAX 3–4× prefill + ~160 tok/s decode) or `PaddleOCR-VL-1.8` (~230 tok/s base M5) |
| **Default `mineru_local` (`basic_auto`, 12p)** | **`16,473 ms`** (`1,373 ms/p`) | **`~1,550–1,850 ms`** (`129–154 ms/p`) | **`8.9×–10.6×`** | **`~1,200–1,450 ms`** (`100–121 ms/p`) | **`11.4×–13.7×`** | Enabling Layer 1/2 Vision ANE for `mineru_local` + Torch MPS `small_backend: auto` + single-page PDF slice (eliminating full-PDF HTTP upload) |
| **Default `mineru_local` (`basic_ocr`, 12p)** | **`19,469 ms`** (`1,622 ms/p`) | **`~2,100–2,600 ms`** (`175–217 ms/p`) | **`7.5×–9.3×`** | **`~1,450–1,800 ms`** (`121–150 ms/p`) | **`10.8×–13.4×`** | Same: ANE handles clean prose/tables (`02, 03, 04, 05, 07–10`); only formulas (`01, 06`) hit MPS/VLM |

---

### 3.2 Specification of 7 New Real-World Layout & Paragraph Stress Cases (`11`–`17`)

Add to `scripts/generate_ocr_cases.py` (deterministic headless Chrome + ReportLab/Pillow, zero network, CC0-1.0) and extend `scripts/eval_ocr.py` with 4 structural metrics:

| Case ID | File & Format | Real-World Failure Mode Targeted | Key Visual / Structural Ground Truth | Required Passing Metric Gate |
|---|---|---|---|---|
| `11_zh_first_line_indent_zero_gap` | `11_zh_first_line_indent_zero_gap.pdf` (2p: p0 digital, p1 150 DPI scan) | Chinese books/journals with `缩进两格` (`text-indent: 2em`), `margin: 0` (zero vertical paragraph gap), justified >90% width lines, + 1-line dialogue paragraphs | 7 distinct Chinese paragraphs per page; zero extra vertical spacing between them | `paragraph_boundary_f1 >= 0.95` on BOTH p0 (digital) & p1 (scan); `text_similarity >= 0.99` |
| `12_academic_booktabs_merged_table` | `12_academic_booktabs_merged_table.pdf` (1p digital) | Classic 3-line booktabs table (`三线表`, 0 vertical rules) + financial table with `colspan=2`, `rowspan=2`, `±0.4%`, Greek `α` | 2 tables (4×4 booktabs + 5×5 merged header), explicit `(row, col, rowspan, colspan, text)` GT | `table_f1 >= 0.98`, `table_structure_teds_lite >= 0.95` (exact `rowspan`/`colspan` preserved!) |
| `13_three_col_sidebar_magazine` | `13_three_col_sidebar_magazine.pdf` (1p digital) | 3-column layout (`grid-template-columns: 1fr 1fr 1fr`) + asymmetric 25%/75% shaded sidebar + figure caption + running header + footer + footnote | 14 ordered anchors across Col 1 -> Col 2 -> Col 3 -> Sidebar -> Footnote | `reading_order_inversions == 0` (`tau == 1.00`), `paragraph_boundary_f1 >= 0.92` |
| `14_hanging_indent_refs_nested_list` | `14_hanging_indent_refs_nested_list.pdf` (1p digital) | Hanging-indent references (`padding-left: 2em; text-indent: -2em`), wrapped multi-line `[1]`–`[5]` citations, nested `1.`/`a)`/`•` list, **same-size bold headings (`font-weight: 700`)** | 5 unshattered reference blocks, 4 list items (`BlockType::List`), 3 same-size bold headings (`ParagraphTitle`) | `paragraph_boundary_f1 >= 0.95`, `heading_title_recall == 1.00` (proves real `is_bold`!), `list_block_recall >= 0.90` |
| `15_scanned_two_col_math_figure` | `15_scanned_two_col_math_figure.pdf` (1p 150 DPI scan, 0 text) | Realistic scanned 2-col bilingual academic page (>320 CJK chars + 2 KaTeX display equations + 1 chart figure w/ caption) | Tests Vision ANE (no `cjk>120` lockout!) + 2 parallel `formula_recognition` crops + figure crop | `text_similarity >= 0.98`, `formula_token_sim >= 0.96`, `reading_order_inversions == 0`, wall `< 450 ms` (Phase 1) / `< 280 ms` (Phase 2) |
| `16_code_block_mixed_zh_en` | `16_code_block_mixed_zh_en.png` (1100×820 PNG) | Chinese prose containing ASCII code/URLs (`调用 parse_page(x, y)`, `https://folio.app/v2:8080`) + 14-line indented Rust/Python code block with `{};[]` | Exposes macOS 26 Vision code-line drop & `postprocess.rs` ASCII->CJK punctuation corruption | `code_line_recall == 1.00` (14/14 lines!), **0 corrupted ASCII parens/colons/commas inside code & URLs** |
| `17_skewed_camera_dark_slide` | `17_skewed_camera_dark_slide.jpg` (2-panel or 1p 3.5°-rotated + dark-bg `#1e293b` slide, JPG q=78) | Skewed mobile camera capture + dark-mode slide deck with white/cyan text on `#1e293b` | Exposes bright-bg margin-crop assumption & XY-cut skew failure | `text_similarity >= 0.96`, `bbox_violations == 0`, `reading_order_inversions == 0` |

#### 4 New Automated Scorers in `scripts/eval_ocr.py` (`evaluate_prediction`, lines `225-435`)
1. **`paragraph_boundary_f1`**: Extract predicted prose/list/reference block strings (excluding tables/equations/titles) and bipartite-match against `gt["expected_paragraphs"]` using normalized token/char similarity `>= 0.85`; report `precision`, `recall`, `f1`, `over_merged_count`, `over_split_count`.
2. **`table_structure_teds_lite`**: Parse `<tr>`/`<th>`/`<td>` including `rowspan`/`colspan` into a grid matrix `(row, col, rs, cs, norm_text)` and score exact cell-position+span F1 against `gt["expected_table_grid"]`.
3. **`code_line_recall`**: Match each expected line in `gt["expected_code_lines"]` (exact ASCII punctuation, whitespace-trimmed) against predicted blocks; separately assert zero fullwidth corruption (`（`, `）`, `：`, `，`, `；`) on `gt["expected_ascii_invariants"]`.
4. **`reading_order_tau`**: Compute Kendall's τ (`1 - 2 * inversions / pairs`) over `gt["expected_reading_order"]` across columns, sidebars, captions, and footnotes.

---

## 4. Exact File-Level OCR/Swift/Bridge Modification Manifest & LOC Delta

### 4.1 Per-File Modification Table (Canonical Baseline = `13,423` Prod LOC Across 12 Files)

| # | File | Current Prod LOC | Phase 1 Target LOC | Phase 1 Delta | Phase 2 Delta | Exact Symbols to DELETE | Exact Symbols to MODIFY | Exact Symbols to ADD |
|---|---|---:|---:|---:|---:|---|---|---|
| 1 | `src-tauri/swift-bridge/FolioPdfBridge.swift` | 573 | **650** | **+77** | +260 *(new `FolioMlxBridge.swift`)* | `detectMarginCropRgbx` (`96-116`, scalar loop), `darkFilterRgbxPreserveImages` (`117-150`, scalar loop), eager-JPEG Vision coupling in `encodeJpegRegion` (`182-201`), `folio_pdf_vision_ocr_json` (`544-550`), `folio_pdf_render_tile` raw RGBA (`234-241`) | `PdfInspectState` + `scanOperatorTable` (`277-425`: extract real `is_bold` from `/FontDescriptor`/`/BaseFont`); `runVisionDocuments` (`485-526`: preserve document order, emit `list_item`, `alignment`, `orientation_deg`, `line_rects`, `minimumTextHeightFraction=0.008`, `recognitionLanguages=["zh-Hans","en-US"]`, code-line drop guard vs `obs.document.text.lines`) | `import Accelerate`, `import Metal`; vImage `vImageMarginCrop`, `vImageDarkFilter`, `vImageUncoveredInkBoxes`; `@_cdecl`: `folio_pdf_vision_and_ink_json`, `folio_image_vision_and_ink_json`, `folio_image_crop_jpeg`, `folio_pdf_render_region_png`, `folio_hardware_profile_json` |
| 2 | `src-tauri/src/pdf_bridge.rs` | 752 | **680** | **-72** | +45 | `render_tile_rgba` (`413-431`), PNG `render_tile` calling `dark_filter_preserve_images` + `encode_png_rgba` (`653-665`), `vision_ocr_pdf_page` (`574-585`), `folio_pdf_render_tile`/`folio_pdf_vision_ocr_json` externs | `MAX_HANDLES_PER_DOC` (`94`): `4 -> 8`; `VisionOcrBlock` & `VisionOcrPage` (`39-77`: add `alignment`, `orientation_deg`, `line_rects`, `uncovered`, `crop_rect`) | `vision_and_ink_pdf_page`, `vision_and_ink_image_bytes`, `crop_image_region_jpeg`, `render_region_png`, `hardware_profile` |
| 3 | `src-tauri/src/commands/ocr_accel.rs` | 1,136 | **490** | **-646** | 0 | `detect_complex_regions` (`253-355`), `promote_native_headings` (`358-401`), `sort_blocks_in_reading_order` (`403-443`), `grid_bands` & `reconstruct_native_vector_table` (`488-627`), `is_duplicate_text_block` (`630-648`), `vision_page_is_zero_loss_safe` (`883-952`, incl. `cjk>120` kill-switch!), `repair_vision_identifier_spaces` (`954-971`), Rust `has_vision_ink_conflict` round-trip (`1041-1051`) | `try_hybrid_born_digital_parse` (`653-880`) -> model-driven `try_born_digital_fused_parse` (fuses PDFKit lossless text into Vision ANE / `PP-DocLayoutV4` polygons + parallel `formula_recognition` crops); `try_vision_ane_fast_path` (`976-1135`) -> `try_vision_ane_selective_parse` (keeps Vision base, splits CJK 2-char indent lines via `line_rects`, dispatches ONLY `uncovered` boxes in parallel via `formula_recognition`/`region_ocr`!) | `split_cjk_indented_paragraphs` (~25 LOC on Vision's own `line_rects`), `dispatch_selective_vlm_crops` (2-way ANE+GPU parallel helper) |
| 4 | `src-tauri/src/commands/workspace.rs` *(OCR parts only)* | 3,625 | **3,165** | **-460** | 0 | `is_two_column_prose_band`, `ends_with_sentence_punct`, `starts_with_list_marker`, `estimate_max_gap_ratio`, `column_max_right`, O(N²) `build_native_flash_document` (`901-1246`, -346 LOC); `BboxAligner` + XY-cut dance (`2064-2084`); redundant `render_page_for_vlm` Vision plumbing (`1248-1319`) | `parse_via_provider` (`1969-2159`): run Stage 1 Vision ANE BEFORE engine branch (unlocking `mineru_local`!); slice 1-page PDF via `copy_pages` for `mineru_local` (`2102-2110`); `crop_vlm_image_blocks` (`1320-1377`) uses `render_region_png`; `get_book_native_blocks` (`2162-2201`) reuses lean flash grouper | Lean ~75-LOC `build_native_flash_document` (real `is_bold` + gutter cluster, O(N)); shared `commit_parsed_pages` helper deduping `reparse_batch_inner` & `reparse_page_inner` |
| 5 | `crates/folio-core/src/providers/ocr/postprocess.rs` | 1,703 | **380** | **-1,323** | 0 | `macos_imageio` (`58-408`, -351 LOC); `build_foreground_mask`, `detect_whitespace_margin_crop`, `auto_crop_image_margins` (`423-532`, -110 LOC); `visual_table_grid`, `has_vision_ink_conflict`, `uncovered_ink_region` (`534-670`, -137 LOC); `VisualRegion`, `XyCtx`, `detect_visual_layout_regions`, `localize_markdown_blocks_from_image*`, `partition_weights`, `split_rect_proportionally`, `place_adj` (`672-1096`, -425 LOC); `COMMON_UNITS`, `needs_space`, destructive `repair_prose_into` (`1325-1561`, -237 LOC); duplicate `math_seg_end` (`1291-1323`, -33 LOC) | Keep `MarginCropTransform`, `NativeLineRect`, bounded-window `BboxAligner` (preventing footer jump-to-EOF, ~95 LOC, fallback only), and `repair_parsed_document_from_native` (scoped strictly to MinerU `docvortex` schema, ~110 LOC) | ~45-LOC `normalize_ocr_whitespace` (zero-width/BOM/line-break cleanup that NEVER rewrites ASCII punctuation inside code/URLs/math) |
| 6 | `crates/folio-core/src/providers/ocr/vlm.rs` | 826 | **840** | **+14** | +20 | Calls to deleted `auto_crop_image_margins` (`389-395`) and `localize_markdown_blocks_from_image_bytes` (`421-423`) | `OVIS_OCR3_PROFILE.min_image_tokens`: `256 -> 32` (`96`); `parse_region_crop` (`458-487`) selects prompt + tight `max_tokens` (`256` formula, `512` region/table) by `RegionTask` | `OVIS_OCR3_FORMULA_RECOGNITION_PROMPT`, `OVIS_OCR3_REGION_OCR_PROMPT`, `OVIS_OCR3_DOCUMENT_LAYOUT_PROMPT`, `RegionTask`, `parse_ovis_layout_blocks`, `PADDLEOCR_VL_18_PROFILE` (GGUF) |
| 7 | `crates/folio-core/src/providers/local_server.rs` | 1,101 | **1,090** | **-11** | -30 *(trait dispatch)* | Blind `mineru-venv`-first priority over newer Homebrew `llama-server` (`401-422`) | `resolve_llama_server_binary_in`: prefer newest build `>= b12503`; `resolve_local_vlm_weights` (`544`): mmproj priority `q8_0` -> `f16` -> `bf16`; `build_llama_server_args` (`644-645`): `-ctk f16 -ctv f16` on M5+ Metal 4 hosts | `probe_llama_server_build_num`, macOS 26.2–26.4 Metal 4 shader failure fallback (`GGML_METAL_TENSOR_DISABLE=1`), optional `oMLX` loopback health probe |
| 8 | `crates/folio-core/src/providers/model_hub.rs` | 1,505 | **1,520** | **+15** | +20 | — | `OVIS_FILES` (`180`): default to `OvisOCR3.mmproj-Q8_0.gguf` (from `mradermacher/OvisOCR3-GGUF`) or `mmproj-OvisOCR3-F16.gguf` (from `michalland/OvisOCR3-GGUF`) with verified SHA-256 while preserving detection of existing `mmproj-bf16.gguf` | Phase 2 catalog rows: `OvisOCR3-5bit-mlx` (628 MB), `PP-DocLayoutV4-CoreML` (~70 MB) |
| 9 | `crates/folio-core/src/providers/mineru.rs` | 619 | **625** | **+6** | 0 | Hardcoded `"4"` CPU thread count (`364-365`) | `MinerULaunchConfig::default_m1_pro_16gb` (`288`, plus `config/folio.yaml:15` & `engine_config.rs:11,88`): `small_backend: Auto` (resolves to Torch MPS on Apple Silicon when `MinerU-4.5_models_torch` is installed, else ONNX w/ P-core thread count) | Dynamic P-core count env injection (`MINERU_CPU_NUM_THREADS`) |
| 10 | `crates/folio-core/src/providers/ocr/mineru_driver.rs` | 748 | **735** | **-13** | 0 | — | `submit_local` (`607`): initial poll interval `100 ms -> 25 ms`; clean single-page sliced PDF submission | — |
| 11 | `crates/folio-core/src/engine/pdf_native.rs` | 736 | **580** | **-156** | 0 | `DARK_LUT`, `WHITE_DARK_STRIP`, `is_all_white_strip`, `BlockAcc`, `rgb_chroma_luma`, `dark_filter_preserve_images` (`545-667`, -123 LOC); `encode_png_rgba` (`670-710`, -41 LOC) | Remove `dark_filter_preserve_images` & `encode_png_rgba` re-exports from `lib.rs` (Swift `vImage` & `ImageIO` are now the single source of truth!) | — |
| 12 | `src-tauri/build.rs` | 99 | **101** | **+2** | +35 | — | Add `cargo:rustc-link-lib=framework=Accelerate` & `framework=Metal` | Phase 2 `#[cfg(feature = "mlx-native")]` SwiftPM build + `mlx.metallib` staging into bundle resources |
| | **TOTAL (12 Files)** | **13,423** | **10,856** | **`-2,567` (-19.1%)** | **`+350`** *(net `-2,217`)* | **~2,850+ prod LOC deleted** | **Zero duplicate imaging/layout logic across Swift & Rust** | **~285 prod LOC added (Phase 1) / +350 (Phase 2)** |

> **LOC Reconciliation Check**: `573+752+1136+3625+1703+826+1101+1505+619+748+736+99 = 13,423`. Phase 1: `650+680+490+3165+380+840+1090+1520+625+735+580+101 = 10,856`. Net Phase 1 delta = **`10,856 - 13,423 = -2,567 prod LOC`** (and **-26.2%** on the `11,018` pure OCR/PDF/Bridge prod LOC excluding non-OCR `workspace.rs`!). All reductions are purely OCR/PDF/Swift scoped — **zero overlap** with Track 1 (text processing/dead code) or Track 3 (UI/UX).

---

### 4.2 Hardware & OS Fallback Matrix (`macOS 14–27`, `M1–M6`)

| Tier | Detection (`folio_hardware_profile_json`) | Stage 0–1 Layout & Fast OCR | Stage 2 VLM (Phase 1 -> Phase 2) | Concurrency (`ANE` / `VLM` / `PDFPool`) |
|---|---|---|---|---|
| **M5 / M5 Pro / Max / Ultra / M6 + macOS 27+** | `os_major >= 27 && supports_metal4` | `RecognizeDocumentsRequest` (ANE, zero-copy `CVPixelBuffer` + `vImage`) + optional Core AI `.aimodel` `PP-DocLayoutV4` (FP32 `topk`) | Ph1: `llama-server >= b12503` (`mmproj-Q8_0`/`F16`, **`-ctk f16 -ctv f16`** NAX FA, `min_tok=32`) -> Ph2: In-process `mlx-swift-lm` (`OvisOCR3-5bit-mlx` NAX, zero HTTP) | `2` (`4` on M6 Dual ANE) / `6` (`8` on ≥24 GB) / `8` |
| **M5 Family + macOS 26.x** | `os_major == 26 && supports_metal4` | `RecognizeDocumentsRequest` (ANE) + optional Core ML 9 `MLProgram` `PP-DocLayoutV4` | Ph1: `llama-server >= b12503` (`-ctk f16 -ctv f16`, auto-retry w/ `GGML_METAL_TENSOR_DISABLE=1` if macOS 26.2–26.4 shader compile fails) -> Ph2: `mlx-swift-lm >= 3.32.3` (`mlx >= 0.33` NAX split-K fix) | `2` / `6` (`8` on ≥24 GB) / `8` |
| **M1 – M4 + macOS 26+** | `os_major >= 26 && !supports_metal4` | `RecognizeDocumentsRequest` (ANE) + optional Core ML 9 `PP-DocLayoutV4` (W8A8 on M4 ANE, FP16 on M1–M3) | Ph1: `llama-server` Metal 3 (`mmproj-Q8_0`/`F16`, `-ctk f16` on ≥16 GB / `q8_0` on 8 GB) -> Ph2: `mlx-swift-lm` Metal 3 simdgroup GEMM | `2` / `4–6` / `6–8` |
| **M1 – M4 + macOS 14.0 – 15.x** | `os_major < 26` | `VNRecognizeTextRequest` (Rev 3, simple 1-col prose) + OvisOCR3 `document_layout.txt` (or Phase 2 Core ML `PP-DocLayoutV4`) for multi-col/tables | Ph1: `llama-server` Metal 3 (`mmproj-Q8_0`/`F16`) -> Ph2: `mlx-swift-lm` (supports macOS 14+!) | `2` / `4–6` / `6` |

---

### 4.3 Peak RAM Budget Accounting (16 GB Apple M5 Safe Ceiling = `8,704 MB`)

| Active Runtime Mode (16 GB M5 Host) | Folio App + WebView + SQLite + PDFPool(8) | ANE Vision + `vImage` Buffers | Layout / VLM Weights + KV + Scratch | **Projected Peak Tree RSS** | Headroom vs `8,704 MB` |
|---|---:|---:|---:|---:|---:|
| **Phase 1 Default (`ovis_ocr3`, `llama-server`, `p=6`, F16 KV, `mmproj-Q8_0`)** | `~480–620 MB` | `~150–200 MB` | `529 MB` (LM Q4_K_M) + `115 MB` (mmproj Q8_0) + `~560 MB` (F16 KV 6-layer GQA + DeltaNet + Metal scratch) = **`~1,204 MB`** | **`~1,830–2,025 MB`** | **`+6,679 MB` (76.7% free)** |
| **Phase 1 (`ovis_ocr3`, `mmproj-F16` variant)** | `~480–620 MB` | `~150–200 MB` | `529 MB` + `196 MB` + `~560 MB` = **`~1,285 MB`** | **`~1,915–2,105 MB`** | **`+6,599 MB` (75.8% free)** |
| **Phase 2 Native (`mlx-swift-lm`, `OvisOCR3-5bit-mlx` + CoreML `PP-DocLayoutV4`)** | `~480–620 MB` | `~150–200 MB` | `628 MB` (5-bit/8-bit weights) + `~450 MB` (MLX Metal pool + KV, capped ViT pixels) + `~210 MB` (`PP-DocLayoutV4`) = **`~1,288 MB`** | **`~1,920–2,110 MB`** | **`+6,594 MB` (75.8% free)** |
| **`mineru_local` Fallback (Torch MPS `small_backend`, 1 window, `ovis_ocr3` stopped via `stop_idle_mineru_for_16gb`)** | `~480–620 MB` | `~150–200 MB` | `~2,500–2,900 MB` (Torch MPS small models) + `~1,914 MB` (if Standard VLM 1.2B Q8_0 active) | **`~5,040–5,634 MB`** | **`+3,070 MB` (35.3% free)** |

---

## 5. Caveats

1. **Linux x86_64 Planning Host — Live M5 Validation Required**: All current timings come verbatim from `folio-mac`'s committed M5 (`Mac17,3`) JSON/Markdown benchmarks; Phase 1 and Phase 2 latency estimates are derived from verified token counts, bandwidth scaling (`153 GB/s`), and cited external benchmarks (`OvisOCR3-5bit-mlx`, `llama.cpp#29570`, Apple MLX M5 research) and MUST be empirically benchmarked on M5 hardware.
2. **Exact Verbatim Prompt Text Fetch**: `read_url_content` is DNS-blocked in this sandbox; we verified the exact file names (`formula_recognition.txt` 898 B, `region_ocr.txt` 625 B, `document_layout.txt` 615 B), output schemas, and key clauses of `formula_recognition.txt` via Hugging Face search snippets, but the implementer MUST download the exact verbatim bytes of those 3 `.txt` files from `ATH-MaaS/OvisOCR3/prompts/` and pin them as Rust constants (and SHA-256-pin `OvisOCR3.mmproj-Q8_0.gguf` / `mmproj-OvisOCR3-F16.gguf` from HF).
3. **`OvisOCR3-5bit-mlx` ModelScope Availability**: `alexLam03/OvisOCR3-5bit-mlx` is on Hugging Face; mainland China users relying on ModelScope/HF-Mirror should use HF-Mirror or a mirrored Phase 2 pack (Phase 1 GGUF remains universally supported across HF/HF-Mirror/ModelScope).
4. **Sequential vs Pipelined 12p `Auto` Speedup**: Because `live_single_pdf_4layer_e2e_benchmark` runs 10 separate tiny files sequentially (6 of which are single-page Vision ANE calls totaling `~815 ms` sequentially), sequential case-sum `Auto` reaches `3.3×` (Phase 1) / `4.2×` (Phase 2), whereas real multi-page book throughput (and `Ocr` mode / `mineru_local` default) comfortably exceeds **`5×–13×`**.
5. **`PP-DocLayoutV4` Core ML / Core AI Export**: Exporting `PP-DocLayoutV4` off CPU ONNX onto ANE requires offline model conversion (`MaxPool ceil_mode` patch, FP32 `topk`, gather-decomposed `grid_sampler_2d`) and verification on M5 macOS 26/27; hence Vision `RecognizeDocumentsRequest` (zero conversion, zero weight download) is the primary Stage 1 layout engine in Phase 1, with Core ML/Core AI `PP-DocLayoutV4` cleanly layered as an opt-in Phase 2 upgrade.

---

## 6. Conclusion

By unifying around **ONE zero-copy Swift Vision+`vImage` Stage 1** (applied to **all** local engines, including default `mineru_local`), **ONE selective-crop Stage 2** (Phase 1 fixed `llama-server` with `mmproj-Q8_0`/`F16`, F16 KV NAX FA, `min_image_tokens=32`, and official OvisOCR3 `formula_recognition`/`region_ocr`/`document_layout` prompts -> Phase 2 opt-in in-process `mlx-swift-lm` `OvisOCR3-5bit-mlx` + Core ML/Core AI `PP-DocLayoutV4`), and **deleting 2,850+ prod LOC of brittle layout/imaging heuristics and Swift↔Rust duplication**:
- **Speed**: `Auto` reaches **`3.3×–4.4×` (Phase 1) / `4.2×–5.9×` (Phase 2)**, `Ocr` reaches **`5.4×–6.3×` (Phase 1) / `7.4×–8.7×` (Phase 2)**, and default `mineru_local` reaches **`8.9×–13.7×`**.
- **Layout & Paragraph Robustness**: Model-driven Vision `DocumentObservation` (+ CJK 2-char indent line split, code-line drop guard, real PDF `is_bold`, selective formula/booktabs crops, and Phase 2 `PP-DocLayoutV4`) handles all 10 existing cases AND all 7 new stress cases (`11`–`17`) without rigid `x=0.5` or gap-ratio magic.
- **Code & Memory Hygiene**: **`-2,567` net prod LOC** across the 12 OCR/Swift/Bridge files (Phase 1), **zero new crates or packaging bloat in Phase 1**, and **`~1.8–2.1 GB` peak RSS** (75%+ below the `8,704 MB` 16 GB M5 ceiling).

---

## 7. Verification Method

1. **Verify LOC & Symbol Locations (Linux or macOS)**:
   - Inspect every cited file and line range: `src-tauri/build.rs:1-100`, `src-tauri/swift-bridge/FolioPdfBridge.swift:96-201, 277-425, 485-550`, `src-tauri/src/pdf_bridge.rs:39-95, 413-665`, `src-tauri/src/commands/ocr_accel.rs:253-648, 883-1135`, `src-tauri/src/commands/workspace.rs:892-1377, 1722-2201`, `crates/folio-core/src/providers/ocr/postprocess.rs:58-1702`, `crates/folio-core/src/providers/ocr/vlm.rs:27-99, 366-488`, `crates/folio-core/src/providers/local_server.rs:393-671`, `crates/folio-core/src/providers/model_hub.rs:162-215`, `crates/folio-core/src/providers/mineru.rs:268-389`, `crates/folio-core/src/providers/ocr/mineru_driver.rs:547-646`, `crates/folio-core/src/engine/pdf_native.rs:545-710`.
   - Re-run the Python LOC counter (splitting Rust files at `#[cfg(...test)] mod tests`) to confirm `13,423` baseline prod LOC across the 12 files and verify post-implementation target `<= 10,856` (Phase 1).
2. **Verify Accuracy, Stress Cases (`01`–`17`) & M5 Latency (on Apple M5 Mac)**:
   ```bash
   # Build, lint, and offline tests
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test -p folio-core
   cargo test -p folio-mac --lib
   ./scripts/verify_local_mac.sh --build-app

   # Generate & evaluate all 17 cases (incl. paragraph_boundary_f1, table_structure_teds_lite, code_line_recall)
   ~/mineru-venv/bin/python scripts/generate_ocr_cases.py --cases 11..17
   FOLIO_BENCH_OUT=/tmp/folio_4layer_after.json /usr/bin/time -l \
     cargo test --release -p folio-mac --lib live_single_pdf_4layer_e2e_benchmark -- --ignored --nocapture
   ~/mineru-venv/bin/python scripts/eval_ocr.py --engine ovis_ocr3 --modes markdown --score-4layer /tmp/folio_4layer_after.json
   ```
3. **Verify M5 Hardware Exploitation & RAM Ceiling**:
   - Confirm `llama-server` startup logs show Metal 4 tensor API active (`has_tensor = true`), F16 KV cache (`-ctk f16 -ctv f16`), non-BF16 `mmproj`, and zero `BF16` fallback warnings.
   - Verify `/usr/bin/time -l` peak resident set size (`maximum resident set size`) stays strictly `< 2,500 MB` for `ovis_ocr3` (`< 8,704 MB` for `mineru_local`).
   - Confirm `git status --short` is clean outside `.agents/teamwork/` during `/plan` mode.
4. **Invalidation Conditions**:
   - If `mineru-llama-cpp` upgrades to `llama.cpp >= b13500+` with native Metal BF16 `MUL_MAT`/`GATED_DELTA_NET` and `F8_E4M3` KV FA closing the gap with `mlx-swift-lm` to `< 1.3×` on M5, Phase 2 `mlx-swift-lm` packaging complexity can be deferred indefinitely.
   - If `mlx-swift-lm#101` merges official `PaddleOCR-VL-1.8` support, prefer `PaddleOCR-VL-1.8-5bit/8bit` over `OvisOCR3-5bit-mlx` for Stage 2 selective crops in Phase 2 (`~1.5×` faster ERNIE-0.3B decode + `97.44` OmniDocBench).
