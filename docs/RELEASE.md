# macOS packaging and release runbook

Maintainer guide for building, signing, notarizing, and publishing `folio-mac` on Apple Silicon macOS (`aarch64-apple-darwin`, macOS 14.0+).

## Release rules

1. **Alpha pre-releases**: Tag releases as `v0.1.X-alpha.N` (current target: `v0.1.1-alpha.5`) and mark them as GitHub Pre-releases.
2. **Repository visibility**: Keep `iF2007/folio-mac` private (`isPrivate: true`) unless the owner explicitly approves going public.
3. **Quarantine commands**: Every un-notarized release body must include both `xattr -dr com.apple.quarantine /Applications/Folio.app` and `xattr -cr /Applications/Folio.app`.
4. **Platform scope**: Build, verify, and ship Apple Silicon macOS (`arm64`) assets only. Both `build-macos-arm64` and `publish-release` run exclusively on `macos-15`.

## Prerequisites

| Target | Required tools |
| :--- | :--- |
| macOS `arm64` build | macOS 14.0+, Xcode Command Line Tools (`xcode-select --install`), Rust 1.94+ (`aarch64-apple-darwin`), Node.js 22 + npm |
| macOS notarization | Apple Developer ID Application certificate and `xcrun notarytool` keychain profile |

## End-user launch (un-notarized builds)

Verify the digest before installing, then strip the Gatekeeper quarantine attribute after copying `Folio.app` into `/Applications`:

```bash
shasum -a 256 -c SHA256SUMS.txt
xattr -dr com.apple.quarantine /Applications/Folio.app
# If macOS still reports damaged or unidentified developer:
xattr -cr /Applications/Folio.app
```

## Local build and ad-hoc signing

```bash
npm ci
npm run build
npx tauri build --bundles app --target aarch64-apple-darwin
# Or run checks, build, ad-hoc signing, and codesign verification in one command:
./scripts/verify_local_mac.sh --build-app
```

macOS 26.5+ enforces AMFI page-size checks that can `SIGKILL` binaries signed with the default 16 KB page size (`tauri#15801`). Always pass `--pagesize=4096` before packaging `.dmg` or `.app.tar.gz`:

```bash
APP_PATH="src-tauri/target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
[ -d "$APP_PATH" ] || APP_PATH="target/aarch64-apple-darwin/release/bundle/macos/Folio.app"

codesign --force --deep --sign - --pagesize=4096 "$APP_PATH"
codesign --verify --deep --strict "$APP_PATH"
codesign -dv --verbose=2 "$APP_PATH"
```

## `ULMO` DMG packaging, Developer ID signing, and notarization

Use `-format ULMO` (LZMA; supported macOS 10.15+, app minOS is 14.0) to reduce `.dmg` download size (`4.31 MiB` on `v0.1.1-alpha.5` vs `11.61 MiB` `UDZO` on `alpha.4`):

```bash
export APPLE_SIGNING_IDENTITY="Developer ID Application: Your Name (TEAMID)"
CI=true npx tauri build --bundles app --target aarch64-apple-darwin

APP_PATH="src-tauri/target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
[ -d "$APP_PATH" ] || APP_PATH="target/aarch64-apple-darwin/release/bundle/macos/Folio.app"

codesign --force --deep --options runtime --timestamp --pagesize=4096 \
  --sign "$APPLE_SIGNING_IDENTITY" "$APP_PATH"
codesign --verify --deep --strict "$APP_PATH"

TAG="v$(node -p "require('./package.json').version")"
DMG_PATH="Folio_${TAG}_aarch64.dmg"
STAGING_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGING_DIR"' EXIT
cp -R "$APP_PATH" "$STAGING_DIR/Folio.app"
ln -s /Applications "$STAGING_DIR/Applications"
hdiutil create -volname "Folio" -srcfolder "$STAGING_DIR" -ov -format ULMO "$DMG_PATH"
hdiutil verify "$DMG_PATH"

codesign --force --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$DMG_PATH"
xcrun notarytool submit "$DMG_PATH" --keychain-profile "folio-notary" --wait
xcrun stapler staple "$DMG_PATH"
spctl --assess --type open --context context:primary-signature --verbose "$DMG_PATH"
```

## Keychain `-34018` and `FOLIO_ALLOW_FILE_DEK=1`

| Scenario | Behavior and action |
| :--- | :--- |
| Release macOS build | Stores one DEK in Keychain (`service: com.folio-mac.app`, `account: master-dek-v1`) via `apple-native-keyring-store`'s `keychain` feature (not `protected`) to avoid `-34018` entitlement errors on ad-hoc builds |
| Headless or ad-hoc Keychain failure | Reuses an existing `master.dek`, falls back when the secrets table is empty, or honors `FOLIO_ALLOW_FILE_DEK=1` for unsigned builds (do not enable on shared machines) |
| Repeated upgrade prompts | Sign consistently with the same Developer ID Application certificate |
| Debug builds | Use the `0600` file-backed DEK store in `~/Library/Application Support/com.folio-mac.app/` |

## Version alignment checklist (`0.1.1-alpha.5`)

Synchronize the version string (without leading `v`) before tagging:

| File | Field / reference |
| :--- | :--- |
| `Cargo.toml` / `crates/folio-core/Cargo.toml` / `src-tauri/Cargo.toml` | `[workspace.package].version` and `version.workspace = true` |
| `Cargo.lock` | Regenerate via `cargo check --workspace` |
| `src-tauri/tauri.conf.json` / `package.json` / `package-lock.json` | `"version"` (and `packages[""].version`) |
| `PROJECT.md` / `docs/RELEASE.md` / `.github/workflows/release.yml` | Version string and `workflow_dispatch` `tag` example |
| `src/App.test.tsx` / `src/challenger.regressions.test.tsx` | Mocked app version string |

## Automated release workflow (`.github/workflows/release.yml`)

| Trigger | Behavior |
| :--- | :--- |
| Push tag `v*` | Runs `build-macos-arm64` + `publish-release` on `macos-15`, signs with `--pagesize=4096`, builds `ULMO` `.dmg` and `.app.tar.gz`, generates `SHA256SUMS.txt`, and publishes GitHub Release (`prerelease: true` for `-alpha`/`-beta`/`-rc`) |
| `workflow_dispatch` (default) | Dry-run: builds and uploads workflow artifacts without publishing |
| `workflow_dispatch` (`create_release=true`, `tag=v0.1.1-alpha.5`) | Builds and publishes the tagged GitHub Release |

Expected assets (3 files): `Folio_<tag>_aarch64.dmg` (`ULMO` LZMA), `Folio_<tag>_aarch64.app.tar.gz`, and `SHA256SUMS.txt`. Keep `SHA256SUMS.txt` filenames exact — the in-app GitHub updater requires it along with matching `CFBundleIdentifier` and `codesign --verify --deep --strict`.

## Pre-release gate checklist

- [ ] Clean working tree (`git status -s` empty; no `.part`, `__pycache__`, or stray logs).
- [ ] All version manifests match `0.1.1-alpha.5`.
- [ ] `.github/workflows/ci.yml` is green on `main` (`macos-15`).
- [ ] Tag pushed (`git tag v0.1.1-alpha.5 && git push origin v0.1.1-alpha.5`) and `release.yml` completed green.
- [ ] Release shows **Pre-release**, all 3 assets, and `xattr` commands.
- [ ] `gh repo view iF2007/folio-mac --json isPrivate` confirms `isPrivate: true`.

## Go-public readiness checklist

- [ ] Commit root `LICENSE` matching `Cargo.toml` (`license = "MIT"`).
- [ ] Configure `APPLE_SIGNING_IDENTITY` and `xcrun notarytool` secrets using the signing flow above.
- [ ] Run `./scripts/verify_local_mac.sh --build-app --bench-mineru ~/mineru-venv --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models"` and OvisOCR 3.0 checks in [`docs/OCR_BENCHMARK.md`](OCR_BENCHMARK.md).
- [ ] Audit git history for API keys, personal local paths, or copyrighted files (`tests/ocr_cases/` is `CC0-1.0` synthetic).
