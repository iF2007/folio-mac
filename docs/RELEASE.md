# macOS packaging and release runbook

Maintainer guide for building, signing, notarizing, and publishing `folio-mac` on Apple Silicon macOS (`aarch64-apple-darwin`, macOS 14.0+).

## Release rules

1. Use tags like `v0.1.1-alpha.7` and mark alpha builds as GitHub pre-releases.
2. **Repository visibility**: Keep `iF2007/folio-mac` private (`isPrivate: true`) unless the owner explicitly approves going public.
3. **Quarantine commands**: Every un-notarized release body must include both `xattr -dr com.apple.quarantine /Applications/Folio.app` and `xattr -cr /Applications/Folio.app`.
4. **Platform scope**: Build, verify, and ship Apple Silicon macOS (`arm64`) assets only. Both `build-macos-arm64` and `publish-release` run exclusively on `macos-15`.

## Prerequisites

| Target | Required tools |
| :--- | :--- |
| macOS `arm64` build | macOS 14.0+, Xcode Command Line Tools (`xcode-select --install`), Rust 1.94+ (`aarch64-apple-darwin`), Node.js 22.22.2 or later in the 22.x series |
| GitHub Actions build | `macos-15` arm64, Xcode 26.3 with macOS 26.2 SDK, Rust 1.100.0 for `aarch64-apple-darwin`, and Node.js 22.x (at least 22.22.2). CI also installs `rustfmt` and `clippy`. Release version validation uses Python 3.11+ for `tomllib` |
| macOS notarization | Apple Developer ID Application certificate and `xcrun notarytool` keychain profile |

## End-user launch (un-notarized builds)

Download one release asset and `SHA256SUMS.txt` into the same folder. Set `asset` to the exact filename you downloaded and verify its checksum.

```bash
asset='Folio_<tag>_aarch64.dmg'
awk -v asset="$asset" '$2 == asset' SHA256SUMS.txt | shasum -a 256 -c
```

After the checksum reports OK, copy `Folio.app` into `/Applications` and clear Gatekeeper quarantine.

```bash
xattr -dr com.apple.quarantine /Applications/Folio.app
# If Gatekeeper still blocks the app:
xattr -cr /Applications/Folio.app
```

## Local build and ad-hoc signing

```bash
npm ci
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

## Version alignment checklist (`0.1.1-alpha.7`)

Synchronize the version string (without leading `v`) before tagging:

| File | Field / reference |
| :--- | :--- |
| `Cargo.toml` / `crates/folio-core/Cargo.toml` / `src-tauri/Cargo.toml` | `[workspace.package].version` and `version.workspace = true` |
| `Cargo.lock` | Local `folio-core` and `folio-mac` package version entries |
| `src-tauri/tauri.conf.json` / `package.json` / `package-lock.json` | `"version"` (and `packages[""].version`) |
| `PROJECT.md` / `docs/RELEASE.md` / `.github/workflows/release.yml` | Version string and `workflow_dispatch` `tag` example |

## Automated release workflow (`.github/workflows/release.yml`)

| Trigger | Behavior |
| :--- | :--- |
| Push tag `v*` | Runs `build-macos-arm64` + `publish-release` on `macos-15`, signs with `--pagesize=4096`, builds `ULMO` `.dmg` and `.app.tar.gz`, generates `SHA256SUMS.txt`, and publishes GitHub Release (`prerelease: true` for `-alpha`/`-beta`/`-rc`) |
| `workflow_dispatch` (default) | Builds and uploads workflow artifacts for the selected ref |
| `workflow_dispatch` (`create_release=true`, `tag=v0.1.1-alpha.7`) | Builds the selected ref and publishes the tag. An existing tag must point to the build commit. A new tag is created from that commit |

The build job verifies the version in the Cargo, npm, and Tauri manifests and locks before packaging. The publish job uses the build's tag and commit SHA. CI and Release select Xcode 26.3 on `macos-15` for its macOS 26 SDK and retain macOS 14 as the deployment target.

The release includes `Folio_<tag>_aarch64.dmg` (`ULMO` LZMA), `Folio_<tag>_aarch64.app.tar.gz`, and `SHA256SUMS.txt`. The in-app updater verifies the archive digest, the bundle identifier and version, and the code signature.

Users upgrading from `v0.1.1-alpha.5` on the private repository should install the new release from the signed-in GitHub release page once. The upgraded app can fetch private assets when its process receives a token with read access to the repository.

### Refresh an existing prerelease

Save the current tag target and all three release assets before replacing them. For a documentation-only follow-up after building the app, verify the tag commit differs only in documentation and record both commits in the release notes. After updating the tag and assets, download them again and verify the checksums. Users on the same version can replace `Folio.app` manually with the refreshed package.

## Manual alpha release when the hosted build cannot start

Use this path after GitHub reports a runner allocation failure and the hosted publish job has ended without creating the release.

1. Use a clean checkout of the reviewed commit merged into `main`. Check the version alignment above, record `BUILD_SHA="$(git rev-parse HEAD)"`, and set `TAG` to `v` plus the manifest version. Use the CI toolchain where available. Select a macOS 26 SDK or later and record any local Xcode, Rust, or Node versions that differ from CI. Run `npm ci` and `CI=true ./scripts/verify_local_mac.sh --build-app` to check, build, and sign the app.
2. Set `APP_PATH` as above and run the packaging block from `PLIST=...` through `hdiutil verify` in one subshell. This checks the bundle version and architecture and packages both assets from the signed app. [Release workflow](../.github/workflows/release.yml)
3. The maintainer creates the remote tag from `BUILD_SHA` if it is absent. Prepare `RELEASE_NOTES.md` with the end-user checksum and quarantine instructions above. Run the following in the same shell to verify the remote tag and publish the three assets as a pre-release.

```bash
(
  set -euo pipefail
  test "$(git rev-parse HEAD)" = "$BUILD_SHA"
  git ls-remote --tags origin "refs/tags/$TAG" "refs/tags/$TAG^{}" |
    awk -v sha="$BUILD_SHA" '/\^\{\}$/ { peeled=$1; next } { direct=$1 } END { exit ((peeled ? peeled : direct) != sha) }'
  (
    cd release-assets
    shasum -a 256 -- "Folio_${TAG}_aarch64.dmg" "Folio_${TAG}_aarch64.app.tar.gz" > SHA256SUMS.txt
    shasum -a 256 -c SHA256SUMS.txt
  )
  gh release create "$TAG" --repo iF2007/folio-mac --verify-tag --prerelease --title "Folio $TAG" --notes-file RELEASE_NOTES.md \
    "release-assets/Folio_${TAG}_aarch64.dmg" "release-assets/Folio_${TAG}_aarch64.app.tar.gz" release-assets/SHA256SUMS.txt
)
```

## Pre-release gate checklist

- [ ] Clean working tree (`git status -s` empty; no `.part`, `__pycache__`, or stray logs).
- [ ] All version manifests match `0.1.1-alpha.7`.
- [ ] CI passed for the merge commit, or the manual path above passed the equivalent checks on that commit after a hosted runner allocation failure.
- [ ] The remote tag points to the build commit. Release completed through the GitHub workflow or the manual path above.
- [ ] The packaged app uses structured Vision OCR for the scanned table fixture on macOS 26 or later. Launch and check legacy Vision OCR on macOS 14 or 15.
- [ ] Release shows **Pre-release**, all 3 assets, and `xattr` commands.
- [ ] `gh repo view iF2007/folio-mac --json isPrivate` confirms `isPrivate: true`.

## Go-public readiness checklist

- [ ] Commit root `LICENSE` matching `Cargo.toml` (`license = "MIT"`).
- [ ] Configure `APPLE_SIGNING_IDENTITY` and `xcrun notarytool` secrets using the signing flow above.
- [ ] Run `./scripts/verify_local_mac.sh --build-app --bench-mineru ~/mineru-venv --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models"` and OvisOCR 3.0 checks in [`docs/OCR_BENCHMARK.md`](OCR_BENCHMARK.md).
- [ ] Audit git history for API keys, personal local paths, or copyrighted files (`tests/ocr_cases/` is `CC0-1.0` synthetic).
