# Release policy and runbook

Alpha tags use `v0.1.X-alpha.N` (currently `v0.1.1-alpha.1`) and publish as GitHub Pre-releases for Apple Silicon macOS (`aarch64-apple-darwin`). The repository stays private unless the owner explicitly approves going public.

## Release rules

1. **Alpha pre-releases**: Cut semver tags formatted `v0.1.X-alpha.N` (e.g., `v0.1.1-alpha.1`) and mark the GitHub Release as a pre-release.
2. **Repository visibility**: Keep `iF2007/folio-mac` private (`isPrivate: true`) unless explicitly instructed to change visibility.
3. **Mandatory macOS quarantine commands**: Every un-notarized release body must include `xattr -dr com.apple.quarantine /Applications/Folio.app` and `xattr -cr /Applications/Folio.app`.
4. **Platform scope**: Build, verify, and ship Apple Silicon macOS (`arm64`, macOS 14.0+) assets only. Both `build-macos-arm64` and `publish-release` run exclusively on `macos-15` with zero Linux runners or artifacts.

## Version alignment checklist

Synchronize the version string (without the leading `v`, e.g., `0.1.1-alpha.1`) across all manifests and references before tagging:

| File | Field / reference |
| :--- | :--- |
| `Cargo.toml` | `[workspace.package].version` |
| `crates/folio-core/Cargo.toml` | `version.workspace = true` (verify) |
| `src-tauri/Cargo.toml` | `version.workspace = true` (verify) |
| `Cargo.lock` | Regenerate with `cargo check --workspace` |
| `src-tauri/tauri.conf.json` | `"version"` |
| `package.json` | `"version"` |
| `package-lock.json` | Root `"version"` and `packages[""].version` |
| `PROJECT.md` | Workspace version |
| `docs/RELEASE.md` | Current release tag examples |
| `.github/workflows/release.yml` | `workflow_dispatch` `tag` description example |
| `src/App.test.tsx` | Mocked app version string |
| `src/challenger.regressions.test.tsx` | Mocked app version string |

## Automated release workflow

| Trigger | Behavior |
| :--- | :--- |
| Push tag `v*` | Runs `build-macos-arm64` (`macos-15`) and `publish-release` (`macos-15`): builds macOS `arm64`, signs with `--pagesize=4096`, generates `SHA256SUMS.txt` via `shasum -a 256`, and publishes GitHub Release (`prerelease: true` for `-alpha`, `-beta`, `-rc`). |
| `workflow_dispatch` (default) | Dry-run: builds and uploads macOS `arm64` workflow artifacts without creating a release. |
| `workflow_dispatch` (`create_release=true`, `tag=v0.1.1-alpha.1`) | Builds artifacts and publishes the tagged GitHub Release. |

### Expected assets (3 files)

| File | Platform | Notes |
| :--- | :--- | :--- |
| `Folio_<tag>_aarch64.dmg` | macOS `arm64` | Contains `Folio.app` signed with `--pagesize=4096` and `/Applications` symlink |
| `Folio_<tag>_aarch64.app.tar.gz` | macOS `arm64` | Compressed `Folio.app` bundle with `--pagesize=4096` ad-hoc signature |
| `SHA256SUMS.txt` | macOS `arm64` | Sorted SHA-256 digests (`shasum -a 256 -c SHA256SUMS.txt`) |

### Release body quarantine snippet

```bash
xattr -dr com.apple.quarantine /Applications/Folio.app
# If macOS still reports damaged or unidentified developer:
xattr -cr /Applications/Folio.app
```

## Pre-release gate checklist

- [ ] Working tree is clean (`git status -s` empty; no stray logs, `.part`, `__pycache__`, or temporary files).
- [ ] All version manifests match the release tag (e.g., `0.1.1-alpha.1` for `v0.1.1-alpha.1`).
- [ ] `.github/workflows/ci.yml` is green on `main` (`macos-15`).
- [ ] Tag pushed (`git tag v0.1.1-alpha.1 && git push origin v0.1.1-alpha.1`) and `.github/workflows/release.yml` completed green (`macos-15` only).
- [ ] Release page shows the **Pre-release** badge, all 3 macOS assets, and quarantine commands.
- [ ] `gh repo view iF2007/folio-mac --json isPrivate` confirms `isPrivate: true`.

## Go-public readiness checklist

- [ ] **Root `LICENSE` file**: `Cargo.toml` sets `license = "MIT"`, and no root `LICENSE` file is committed yet. Confirm the license choice and add `LICENSE` before going public.
- [ ] **Developer ID signing and notarization**: Configure `APPLE_SIGNING_IDENTITY` and `xcrun notarytool` secrets so macOS users skip Gatekeeper warnings (see [`docs/PACKAGING_MACOS.md`](PACKAGING_MACOS.md)).
- [ ] **Apple Silicon full-tier verification**: Run `./scripts/verify_local_mac.sh --build-app --bench-mineru ~/mineru-venv --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models"` and `~/mineru-venv/bin/python scripts/eval_ocr.py --engine ovis_ocr3 --modes structured,markdown --parallel 2`, and verify [`docs/OCR_BENCHMARK.md`](OCR_BENCHMARK.md).
- [ ] **Security and history audit**: Confirm git history contains zero API keys, local personal paths, or copyrighted PDFs (`tests/ocr_cases/` is `CC0-1.0` synthetic).
