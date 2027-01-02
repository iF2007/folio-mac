# macOS packaging and release runbook

Build, sign, notarize, and publish `folio-mac` for Apple Silicon macOS (`aarch64-apple-darwin`, macOS 14.0 or later).

## Release rules

1. Tag regular releases as `v0.2.0` and pre-releases with `-alpha`, `-beta`, or `-rc`.
2. Keep `windowsxd7/folio-mac` private (`isPrivate: true`) unless the owner approves making it public.
3. Include both `xattr -dr com.apple.quarantine /Applications/Folio.app` and `xattr -cr /Applications/Folio.app` in every un-notarized release body.
4. Ship Apple Silicon (`arm64`) assets only. CI runs on `macos-15`.

## Prerequisites

| Target | Required tools |
| :--- | :--- |
| Local macOS `arm64` build | macOS 14.0+, Xcode Command Line Tools, Rust 1.94+, Node.js 22.22.2+ (22.x series) |
| GitHub Actions build | `macos-15` arm64, Xcode 26.3 (macOS 26.2 SDK), Rust 1.100.0, Node.js 22.x, `rustfmt`, `clippy`, Python 3.11+ (`tomllib`) |
| Notarization | Apple Developer ID Application certificate and `xcrun notarytool` keychain profile |

## Local build and ad-hoc signing

Run all checks, build the `.app` bundle, sign it with `--pagesize=4096`, and verify the signature:

```bash
npm ci
./scripts/verify_local_mac.sh --build-app
```

On native `arm64` Macs, `verify_local_mac.sh` omits `--target aarch64-apple-darwin` to share `target/release` with `cargo build --release` and `cargo test --release`. macOS 26.5+ enforces AMFI page-size checks (`tauri#15801`), so always pass `--pagesize=4096` before packaging:

```bash
APP_PATH="target/release/bundle/macos/Folio.app"
[ -d "$APP_PATH" ] || APP_PATH="src-tauri/target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
[ -d "$APP_PATH" ] || APP_PATH="target/aarch64-apple-darwin/release/bundle/macos/Folio.app"

codesign --force --deep --sign - --pagesize=4096 "$APP_PATH"
codesign --verify --deep --strict "$APP_PATH"
```

## Developer ID signing, ULMO DMG, and notarization

Use `-format ULMO` (LZMA, macOS 10.15+) for smaller downloads (`4.31 MiB` on `v0.1.1-alpha.5` vs `11.61 MiB` `UDZO` on `alpha.4`):

```bash
export APPLE_SIGNING_IDENTITY="Developer ID Application: Your Name (TEAMID)"
CI=true npx tauri build --bundles app

APP_PATH="target/release/bundle/macos/Folio.app"
[ -d "$APP_PATH" ] || APP_PATH="src-tauri/target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
[ -d "$APP_PATH" ] || APP_PATH="target/aarch64-apple-darwin/release/bundle/macos/Folio.app"

codesign --force --deep --options runtime --timestamp --pagesize=4096 \
	--sign "$APPLE_SIGNING_IDENTITY" "$APP_PATH"
codesign --verify --deep --strict "$APP_PATH"

TAG="v$(node -p "require('./package.json').version")"
DMG_PATH="Folio_${TAG}_aarch64.dmg"
STAGING_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGING_DIR"' EXIT
ditto "$APP_PATH" "$STAGING_DIR/Folio.app"
ln -s /Applications "$STAGING_DIR/Applications"
hdiutil create -volname "Folio" -srcfolder "$STAGING_DIR" -ov -format ULMO "$DMG_PATH"
hdiutil verify "$DMG_PATH"

codesign --force --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$DMG_PATH"
xcrun notarytool submit "$DMG_PATH" --keychain-profile "folio-notary" --wait
xcrun stapler staple "$DMG_PATH"
spctl --assess --type open --context context:primary-signature --verbose "$DMG_PATH"
```

## Keychain behavior

| Scenario | Behavior |
| :--- | :--- |
| Release macOS build | Stores one DEK in Keychain (`service: com.folio-mac.app`, `account: master-dek-v1`) using the `keychain` feature instead of `protected` to avoid `-34018` errors on ad-hoc builds. |
| Headless or ad-hoc Keychain failure | Reuses an existing `master.dek`, falls back when the secrets table is empty, or honors `FOLIO_ALLOW_FILE_DEK=1` on unsigned builds (do not use on shared machines). |
| Debug builds | Use the `0600` file-backed DEK store in `~/Library/Application Support/com.folio-mac.app/`. |

## Version alignment checklist (`0.2.0`)

Keep the version string (without leading `v`) identical across these files before tagging:

| File | Field |
| :--- | :--- |
| `Cargo.toml` | `[workspace.package].version` (`folio-core` and `folio-mac` inherit it) |
| `Cargo.lock` | Local `folio-core` and `folio-mac` entries |
| `package.json` | `"version"` |
| `package-lock.json` | `"version"` and `packages[""].version` |
| `src-tauri/tauri.conf.json` | `"version"` |
| `PROJECT.md`, `README.md`, `README.zh-CN.md`, `docs/RELEASE.md`, `.github/workflows/release.yml` | Version references and `workflow_dispatch` example |

## Automated workflow (`.github/workflows/release.yml`)

| Trigger | Behavior |
| :--- | :--- |
| Push tag `v*` | Runs `build-macos-arm64` and `publish-release` on `macos-15`, signs with `--pagesize=4096`, builds `ULMO` `.dmg` and `.app.tar.gz`, writes `SHA256SUMS.txt`, and publishes a GitHub Release (`prerelease: true` only for `-alpha`, `-beta`, or `-rc` tags). |
| `workflow_dispatch` (default) | Builds and uploads artifacts without creating a release. |
| `workflow_dispatch` (`create_release=true`, `tag=v0.2.0`) | Builds the selected ref and publishes the tag. |

The in-app updater checks the latest non-draft release, verifies `SHA256SUMS.txt`, checks `CFBundleIdentifier` and version, and verifies `codesign`. Private repository updates require read token access in the app process; users without a token can install once from the signed-in release page.

## Manual release when the hosted build cannot start

Use this path when GitHub fails to allocate a `macos-15` runner and the workflow ends without publishing.

1. Check out the reviewed commit merged into `main`, verify version alignment, record `BUILD_SHA="$(git rev-parse HEAD)"`, and set `TAG` to `v` plus the manifest version.
2. Run `npm ci` and `CI=true ./scripts/verify_local_mac.sh --build-app`. Record local tool versions that differ from CI in the release notes.
3. Package `Folio_${TAG}_aarch64.dmg` (`ULMO`) and `Folio_${TAG}_aarch64.app.tar.gz` from the signed `Folio.app`, then generate and verify `SHA256SUMS.txt`.
4. Confirm the remote tag points to `BUILD_SHA` and publish the three assets. Pass `--prerelease` only for `-alpha`, `-beta`, or `-rc` tags.

```bash
(
	set -euo pipefail
	test "$(git rev-parse HEAD)" = "$BUILD_SHA"
	git ls-remote --tags origin "refs/tags/$TAG" "refs/tags/$TAG^{}" |
		awk -v sha="$BUILD_SHA" '/\^\{\}$/ { peeled=$1; next } { direct=$1 } END { exit ((peeled ? peeled : direct) != sha) }'
	shasum -a 256 -c release-assets/SHA256SUMS.txt
	gh release create "$TAG" --repo windowsxd7/folio-mac --verify-tag --title "Folio $TAG" --notes-file RELEASE_NOTES.md \
		"release-assets/Folio_${TAG}_aarch64.dmg" "release-assets/Folio_${TAG}_aarch64.app.tar.gz" release-assets/SHA256SUMS.txt
)
```

To refresh an existing release after replacing assets, re-upload with `gh release upload --clobber`, update the tag if the commit changed, download the assets again, and verify `SHA256SUMS.txt`.

## Pre-release checklist

- [ ] Clean working tree (`git status -s` empty).
- [ ] All version manifests match `0.2.0`.
- [ ] CI or `verify_local_mac.sh --build-app` passed on the release commit.
- [ ] Remote tag points to the release commit.
- [ ] Release contains the DMG, app tarball, `SHA256SUMS.txt`, and both `xattr` commands (`--prerelease` set only for prerelease tags).
- [ ] `gh repo view windowsxd7/folio-mac --json isPrivate` returns `isPrivate: true`.
