# folio-mac project notes

Target: Apple Silicon macOS, 16 GB M1 Pro baseline. Linux x86_64 is the fallback with `pdfjs-dist`. Default UI language is Simplified Chinese.

Current version: `0.1.0-alpha.4`.

Handoff for the next session: [`docs/HANDOFF.md`](docs/HANDOFF.md).

## Layout

- `crates/folio-core/`: domain logic. No Tauri or webkit2gtk dependency.
- `src-tauri/`: Tauri 2.13.1 shell, 59 IPC commands, `folio://` protocol, macOS PDF bridge.
- `src/`: React 19.3.1, Vite 8.4.6, Tailwind CSS v4.

## Runtime contracts

1. Outbound HTTP goes through `crates/folio-core/src/core/http.rs`. The offline lock checks send and every redirect hop.
2. Model calls go through `crates/folio-core/src/providers/llm.rs`.
3. Parse jobs go through `crates/folio-core/src/engine/scheduler.rs` with concurrency 1.
4. Untrusted HTML and math go through `src/lib/markdown.ts`.

## MinerU

Folio reads `folio.yaml`, writes MinerU `config.yaml`, and starts `mineru-api` with the configured ceiling. Defaults: ceiling `standard`, small backend `onnx`, VLM engine `llama-cpp`.

On startup Folio inspects Python, `mineru-api`, and the packs required by the saved choice. A deferred choice still requires those packs before Folio treats the runtime as ready. If the local runtime is ready and auto-start is on, Folio starts MinerU. If the runtime is incomplete and the user has not deferred setup, Folio opens the first-run sheet. The sheet installs MinerU into `~/mineru-venv`, which Folio searches even when the GUI `PATH` is short. After the user picks a pack and download source, Folio downloads the missing files of that pack together, up to four at a time.

A leftover `mineru-api` on the local port is replaced before OCR.

## Pins

- Rust workspace version `0.1.0-alpha.4`, `rust-version = "1.94"`, CI toolchain `1.100.0`
- `tauri 2.13.1`, `reqwest 0.13.5`, `rusqlite 0.44.0`, `zip 9.10.1`
- Frontend: `react 19.3.1`, `vite 8.4.6`, `pdfjs-dist 6.5.438`, `katex 0.16.47`

## Checks

```bash
cargo test -p folio-core
cargo clippy -p folio-core --all-targets -- -D warnings
cargo test -p folio-mac --lib
npm run typecheck
npm run test
```
