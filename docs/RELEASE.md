# 🏷️ Release Policy & Runbook

![Convention](https://img.shields.io/badge/tag-v0.1.0--alpha.N-orange)
![Channel](https://img.shields.io/badge/channel-pre--release-yellow)
![Visibility](https://img.shields.io/badge/repo-private-red)

## 📌 Explicit Release Rules

1. **Alpha pre-releases only when asked.** Whenever the user explicitly requests a release, cut an alpha semver tag formatted **`v0.1.0-alpha.N`** (incrementing `N`; first release is `v0.1.0-alpha.1`) and mark the GitHub Release as **pre-release**.
2. **Keep repository private.** Do **not** change `iF2007/folio-mac` visibility from **private** to public unless the user explicitly confirms going public.
3. **Mandatory macOS quarantine note.** Every un-notarized release body must include the copy-pasteable `xattr -dr com.apple.quarantine` and `xattr -cr` commands.
4. **Platform framing.** State clearly that **macOS Apple Silicon (`arm64`) is primary**, and Linux `x86_64` bundles use the `pdfjs-dist` fallback.

---

## 🔢 Version Alignment Checklist

Update all 6 files to the same version (without the leading `v`, e.g., `0.1.0-alpha.1`) before tagging:

| File | Field |
| :--- | :--- |
| `package.json` | `"version"` |
| `package-lock.json` | root `"version"` and `packages[""].version` (via `npm version --no-git-tag-version`) |
| `Cargo.toml` | `[workspace.package].version` |
| `crates/folio-core/Cargo.toml` | inherits `version.workspace = true` (verify) |
| `src-tauri/Cargo.toml` | inherits `version.workspace = true` (verify) |
| `src-tauri/tauri.conf.json` | `"version"` |

Regenerate `Cargo.lock` (`cargo check -p folio-core`) after editing `Cargo.toml`.

---

## ⚙️ Automated Release Workflow (`.github/workflows/release.yml`)

| Trigger | Behavior |
| :--- | :--- |
| **Push tag `v*`** | Builds macOS `arm64` + Linux `x86_64`, generates `SHA256SUMS.txt`, creates GitHub Release (auto-marks `prerelease: true` for `-alpha`, `-beta`, `-rc`). |
| **`workflow_dispatch`** (default) | Dry-run: builds and uploads workflow artifacts without creating a release. |
| **`workflow_dispatch`** (`create_release=true`, `tag=v0.1.0-alpha.N`) | Builds artifacts and publishes the tagged GitHub Release. |

### Expected Artifacts

| File | Platform | Notes |
| :--- | :--- | :--- |
| `Folio_<tag>_aarch64.dmg` | macOS `arm64` | Contains `.app` signed with `--pagesize=4096` and `/Applications` link |
| `Folio_<tag>_aarch64.app.tar.gz` | macOS `arm64` | Compressed `.app` bundle with `--pagesize=4096` ad-hoc signature |
| `Folio_<ver>_amd64.deb` | Linux `x86_64` | Debian/Ubuntu package (`pdfjs-dist` fallback) |
| `Folio_<ver>_amd64.AppImage` | Linux `x86_64` | Portable AppImage (`NO_STRIP=true`, `pdfjs-dist` fallback) |
| `SHA256SUMS.txt` | All | Sorted SHA-256 digests (`shasum -a 256 -c` / `sha256sum -c`) |

### Release Body Quarantine Snippet

```bash
xattr -dr com.apple.quarantine /Applications/Folio.app
# If macOS still reports damaged or unidentified developer:
xattr -cr /Applications/Folio.app
```

---

## ✅ Pre-Release Gate Checklist

- [ ] Working tree is clean (`git status -s` empty; no stray logs, `.part`, `__pycache__`, or scratch files).
- [ ] All 6 version fields match the release tag (e.g., `0.1.0-alpha.1` for `v0.1.0-alpha.1`).
- [ ] `.github/workflows/ci.yml` is green on `main` (`ubuntu-24.04` + `macos-15`).
- [ ] Release tag pushed (`git tag v0.1.0-alpha.1 && git push origin v0.1.0-alpha.1`) and `.github/workflows/release.yml` completed green.
- [ ] Verify release page shows **Pre-release** badge, all 5 downloadable assets, and quarantine commands.

## 🌐 Go-Public Readiness Checklist (Before Switching Visibility)

- [ ] **Root `LICENSE` file:** `Cargo.toml` sets `license = "MIT"`, but no root `LICENSE` file exists yet. Confirm license choice and commit `LICENSE`.
- [ ] **Developer ID signing & notarization:** Configure `APPLE_SIGNING_IDENTITY` and `xcrun notarytool` secrets so macOS users skip Gatekeeper warnings (see [`docs/PACKAGING_MACOS.md`](PACKAGING_MACOS.md)).
- [ ] **Physical 16 GB M1 Pro verification:** Run `./scripts/verify_local_mac.sh --build-app --bench-mineru <venv> <mineru_home> [vlm_url]` and record MPS/Metal `high` (`standard`) and `xhigh` (`advanced`) results.
- [ ] **Security & history audit:** Confirm git history contains zero API keys, local personal paths, or copyrighted PDFs (`tests/ocr_cases/` is `CC0-1.0` synthetic).
