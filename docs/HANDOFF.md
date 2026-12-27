# Handoff for Gemini 4 Helium

Snapshot time: 2026-12-27 14:40 Asia/Shanghai.

This note is the working state after the first-run setup, chat readiness, hardware guide, clean reinstall, and parallel model download work. Read it before changing setup, downloads, chat routing, or release tags.

## Is the requested work finished?

The product changes the user asked for are on `main`. [PR #8](https://github.com/iF2007/folio-mac/pull/8) merged as `295d92e`. Tag `v0.1.0-alpha.4` points at that merge.

The release is not finished. At snapshot time:

- GitHub Release `v0.1.0-alpha.4` did not exist yet (`GET /releases/latest` returned 404).
- [Release workflow run 52070015783](https://github.com/iF2007/folio-mac/actions/runs/52070015783) was still building macOS and Linux assets.
- `main` CI on `295d92e` was still running the Linux job. The macOS smoke job had already passed.
- The last PR commit `7058ce9` had a green macOS check. Its Linux check was still running when the PR was merged, because the user asked to merge without waiting for CI.

Do not cut another tag until that release run is green and the GitHub pre-release shows the five assets plus `SHA256SUMS.txt`. If the run fails, fix the failure and rerun the same tag. Do not bump to `alpha.5` unless `alpha.4` is already published and a new code change needs a new version.

The user later asked for this handoff only: commit it, do not release, do not wait for CI.

## What landed

### First-run setup

- The sheet **准备本地解析** walks through Python, MinerU 4.5.6, then pack download.
- The copied install command creates `~/mineru-venv`, which Folio searches even when the GUI `PATH` is short.
- Python gate: `>= 3.11, < 3.15`. Preferred install uses 3.12.
- MinerU version is read from `.dist-info/METADATA`.
- Pack choices: `recommended` (ONNX + GGUF) and `small_only` (ONNX only, default parse tier becomes `medium`).
- **稍后配置** still requires the recommended packs before the runtime is treated as ready. `effective_pack_choice(Later)` maps to `Recommended`.
- Download source is chosen before the first download: Hugging Face, HF-Mirror, or ModelScope. Offline lock still blocks remote downloads.
- MinerU starts only after the selected pack is ready.

Key files:

- `src/features/setup/SetupDialog.tsx`
- `crates/folio-core/src/core/setup.rs`
- `src-tauri/src/commands/mod.rs` (`get_setup_status`, `download_model`)

### Parallel model download

This was the last code change. First-run download used to await each file in series. The recommended pack is 17 files, about 1.6 GB.

Now:

- `src/lib/downloadPool.ts` runs independent jobs with a cap of 4 (`SETUP_DOWNLOAD_CONCURRENCY`).
- `SetupDialog` downloads only missing files of the pack the user just saved.
- Settings **下载全部** in `ProviderEditor.tsx` uses the same pool.
- Each `download_model` call still reads the current `model_source`, model directory, and offline lock.
- MinerU pack sync is serialized with `AppState.pack_sync` so concurrent downloads do not race on hard links.
- Each file still writes a unique `.part` path, then renames after size and SHA-256 checks.

What was deliberately left serial or manual:

- The user still runs the MinerU install command. Folio does not install Python packages in the background.
- Download starts only after the user clicks **下载所选模型**.
- MinerU starts only after the selected pack is complete.
- Translation and chat models are not part of first-run download.
- A pack or source change mid-download is not supported. The download button stays busy until the pool finishes.

### Chat and translation readiness

Clean install uses preset `hybrid_fast`. Chat and translation route to `omlx`. The oMLX profile default model list is only `embeddinggemma-2`. Before the fix, Folio sent a generation request to `127.0.0.1:8088` and showed a raw HTTP error.

Now:

- `resolve_generation_model_id` skips model ids that contain `embed`.
- If no generation model is configured, companion shows `尚未配置对话模型或密钥`.
- Bilingual translation reports `未配置翻译模型`.
- If a local engine is down, `localize_model_runtime_error` tells the user to start it in **设置 → 服务与模型** or use a cloud provider with a saved key.
- `refreshChatModelConfigured` in `src/App.tsx` probes the chat route on launch and after settings changes.

Key files:

- `src-tauri/src/commands/workspace.rs`
- `src/App.tsx`
- `crates/folio-core/src/core/presets.rs`

### Docs

- `docs/HARDWARE_MODEL_GUIDE.md`: representative base, Pro, and Max chips from M1 Pro through base M6.
- `README.md` and `PROJECT.md` describe first launch and the four-file download cap.
- Decorative badges and emoji were removed from docs. Measured OCR numbers stayed.

## What was verified

These checks ran on this Mac after a wipe of Folio app data, `~/Library/Application Support/Folio/models`, `~/.mineru`, and the MinerU venv:

- Reinstalled `mineru==4.5.6` into `~/mineru-venv`.
- Built a local release `Folio.app` and ad-hoc signed it with `--pagesize=4096`.
- Completed first-run download of 17 model files. That live download was still serial.
- `mineru-api` started on port 8000.
- Imported PDF, scanned raster PDF, math image, 90° rotated image, multipage PDF, and a two-chapter EPUB.
- PDF and image books reached parse tier `high`.
- In-document search found `two-column`.
- After the chat fix, companion and translation showed the unconfigured messages instead of a raw socket error.

Automated checks on the parallel-download commit:

```bash
cargo fmt --all
npm run typecheck
npm run test
cargo test -p folio-core --offline
cargo test -p folio-mac --lib --offline
cargo clippy -p folio-core -p folio-mac --all-targets --offline -- -D warnings
```

`npm run test` includes `src/lib/downloadPool.test.ts`: the pool keeps the concurrency cap, and it stops taking new jobs after the first failure.

## What was not verified

Treat these as open until someone runs them:

1. **Live parallel download.** After `7058ce9`, nobody rebuilt the app and watched four `.part` files download together. The unit test covers the pool, not the Tauri command path.
2. **Release assets for `v0.1.0-alpha.4`.** Confirm the workflow, the pre-release badge, quarantine commands, and checksums.
3. **CI on `main` after the merge.** Confirm both `ubuntu-24.04` and `macos-15` jobs on `295d92e`.
4. **Physical 16 GB M1 Pro `high` / `xhigh` timings.** The committed OCR baseline is still MinerU 4.5.3 CPU ONNX in `docs/OCR_BENCHMARK.md`. The app now launches MinerU 4.5.6.
5. **Chat or translation with a real generation model.** The clean install only proved the unconfigured path. oMLX was not running, and no cloud key was saved.
6. **Hy-MT3 local translation download and inference.** First-run setup does not download the translator.

## Local machine state at handoff

This is the Cloud Agent Mac, not the user's own machine.

| Item | State |
| :--- | :--- |
| MinerU | `~/mineru-venv`, version 4.5.6, Python 3.12.16 |
| Folio models | `~/Library/Application Support/Folio/models`: ONNX 432 MB, GGUF 1.2 GB |
| Folio database | `~/Library/Application Support/com.folio-mac.app/folio.db` |
| Running app | `target/aarch64-apple-darwin/release/bundle/macos/Folio.app` from the serial-download build |
| Screenshots | `/opt/cursor/artifacts/` (`setup-first-run.png`, `library-seven-books.png`, `reader-high-parse.png`, `reader-search.png`, `companion-unconfigured.png`, `translation-unconfigured.png`) |

The running app does **not** include the parallel download change. Rebuild before any live download check.

Do not wipe this environment unless the next task is another clean-install test. The user previously asked for a full wipe; that pass is already done.

## Constraints for the next change

- Keep parse accuracy and existing features unchanged.
- Prefer MinerU 4.5.x. Do not move the app back to 4.5.3.
- Keep Hy-MT3 1.8B as the default local translator. Users may download another size or quant from Hugging Face or HF-Mirror if the name loosely matches the series.
- Respect pack choice, download source, proxy settings, and the offline lock.
- Do not start a remote download while the offline lock is on, or when the source is `local`.
- Outbound HTTP stays in `crates/folio-core/src/core/http.rs`.
- UI language stays Simplified Chinese.
- Do not make the private repository public.
- Do not add a root `LICENSE` until the owner chooses one. `Cargo.toml` says MIT, but `docs/RELEASE.md` still requires that choice.
- Release tags stay `v0.1.0-alpha.N` and stay pre-releases. Include the quarantine commands from `docs/RELEASE.md`.
- Version fields that must match: `package.json`, `package-lock.json`, `Cargo.toml`, `crates/folio-core/Cargo.toml`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`.

## Suggested next work

Do these in order. Stop after the first item if the user only wants the release closed out.

### 1. Close `v0.1.0-alpha.4`

1. Open [run 52070015783](https://github.com/iF2007/folio-mac/actions/runs/52070015783).
2. If it failed, read the job logs, fix only the release break, and rerun. Do not retag unless the tag itself is wrong.
3. Confirm [the release page](https://github.com/iF2007/folio-mac/releases/tag/v0.1.0-alpha.4) is a pre-release with:
   - `Folio_v0.1.0-alpha.4_aarch64.dmg`
   - `Folio_v0.1.0-alpha.4_aarch64.app.tar.gz`
   - `Folio_0.1.0-alpha.4_amd64.deb`
   - `Folio_0.1.0-alpha.4_amd64.AppImage`
   - `SHA256SUMS.txt`
4. Confirm `main` CI is green.

### 2. Prove parallel download on the real app

1. Rebuild and sign:

```bash
npm ci
npx tauri build --bundles app --target aarch64-apple-darwin
codesign --force --deep --sign - --pagesize=4096 \
  target/aarch64-apple-darwin/release/bundle/macos/Folio.app
```

2. Quit the old `Folio.app`.
3. Move four small ONNX files out of `~/Library/Application Support/Folio/models/MinerU-4.5_models_onnx`. Keep copies so a failed download can be restored.
4. If setup is already marked completed, the first-run sheet stays closed. Either set `setup.completed` back to false, or use **设置 → 服务与模型** download.
5. Start the new app, keep the saved source, and start the download.
6. While it runs, list `*.part` under the model directory. Expect up to four part files at once.
7. Confirm the files return with the expected sizes, MinerU still starts, and the saved pack and source did not change.
8. Repeat once with **仅小模型** and confirm GGUF files are not downloaded.
9. Turn on the offline lock and confirm download is refused.

If two files collide, or a part file is left behind after success, fix that before any other feature work.

### 3. Make first-run chat usable

The unconfigured banner is correct, but a new user still cannot ask a question.

A small follow-up:

- Keep refusing embedding models for chat and translation.
- If the user has a cloud key, route chat to that provider.
- If a local generation runtime is actually listening, use it.
- Do not silently download Hy-MT3 or a chat model during first-run unless the user asks.

Verify with companion ask and bilingual translation, both when no model is configured and when one generation model is configured.

### 4. Refresh the OCR baseline

`docs/OCR_BENCHMARK.md` is still the MinerU 4.5.3 CPU ONNX record. Re-run `tests/ocr_cases/` on MinerU 4.5.6, including `high` / `standard` if the 1.2B VLM is available. Keep the old numbers labeled as the 4.5.3 baseline. Do not overwrite them with unlabeled 4.5.6 numbers.

### 5. Later product work, only if asked

These are older review items. They are not part of the last user request.

- Companion token streaming.
- Native region crop for visual Q&A.
- Root `LICENSE`, Developer ID signing, and notarization.
- Physical M1 Pro memory and latency notes for `docs/HARDWARE_MODEL_GUIDE.md`.

## Known sharp edges

- `inspect_local_runtime` also calls `sync_mineru_packs` and does not take `pack_sync`. A status refresh during a download can still overlap that sync. If a live test shows a missing or partial hard link, put the same lock on that path.
- When the last files of a MinerU pack finish together and `mineru-api` is already running, each finished file can restart MinerU. First-run setup starts MinerU only after the pool finishes, so the first download is safe. Settings **下载全部** can hit the restart path.
- `mapPool` stops scheduling new files after the first error. Files already in flight still finish. Setup then shows the thrown error.
- Settings **下载全部** calls `onDownloadModel`, which catches its own errors and toasts them. The pool therefore does not stop the remaining files when one settings download fails.
- `handlePackChange` updates the checklist immediately, but it does not persist `pack_choice` until download, later, or start. That is existing behavior.
- `docs/REVIEW_REPORT.md` and `docs/UI_UX_PLAN.md` still describe the alpha.1 / MinerU 4.5.3 review. Treat them as history unless a task asks to refresh them.
- Untracked `.audit/` files are local scratch. Do not commit them.

## How to orient in the repo

| Path | Role |
| :--- | :--- |
| `PROJECT.md` | Architecture, pins, check commands |
| `README.md` | First launch and install |
| `docs/RELEASE.md` | Tag and pre-release rules |
| `docs/HARDWARE_MODEL_GUIDE.md` | Chip and model advice |
| `src/features/setup/SetupDialog.tsx` | First-run sheet |
| `src/lib/downloadPool.ts` | Download concurrency |
| `crates/folio-core/src/core/setup.rs` | Runtime inspection and install hint |
| `crates/folio-core/src/providers/model_hub.rs` | Catalog, verified download, pack sync |
| `src-tauri/src/commands/mod.rs` | Setup and download IPC |
| `src-tauri/src/commands/workspace.rs` | Chat, translation, parse |
| `src/App.tsx` | Launch probes and setup sheet |

Default branch is `main`. Current version on `main` is `0.1.0-alpha.4`.
