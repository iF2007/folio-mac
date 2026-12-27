# macOS packaging and signing

`folio-mac` targets Apple Silicon macOS (`aarch64-apple-darwin`, macOS 14.0+).

## Prerequisites

| Target | Required tools |
| :--- | :--- |
| macOS `arm64` build | macOS 14.0+, Xcode Command Line Tools (`xcode-select --install`), Rust (`aarch64-apple-darwin`), Node.js 22 + npm |
| macOS notarization | Apple Developer ID Application certificate and `xcrun notarytool` keychain profile |

## End-user launch for un-notarized builds

GitHub Release alpha builds are ad-hoc signed with `--pagesize=4096` and are not notarized yet. Verify the checksum before installing:

```bash
shasum -a 256 -c SHA256SUMS.txt
```

After dragging `Folio.app` into `/Applications`, clear the Gatekeeper quarantine attribute before launching:

```bash
xattr -dr com.apple.quarantine /Applications/Folio.app
# If macOS still reports damaged or unidentified developer:
xattr -cr /Applications/Folio.app
```

## Unsigned local build and ad-hoc signing

```bash
npm ci
npm run build
npx tauri build --bundles app --target aarch64-apple-darwin
# Or run checks, build, ad-hoc signing, and codesign verification in one command:
./scripts/verify_local_mac.sh --build-app
```

macOS 26.5 and later enforce AMFI page-size checks that can send `SIGKILL` to binaries signed with the default 16 KB page size (`tauri#15801`). Pass `--pagesize=4096` when signing, and sign before creating `.dmg` or `.app.tar.gz` archives:

```bash
APP_PATH="src-tauri/target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
if [ ! -d "$APP_PATH" ]; then
  APP_PATH="target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
fi

codesign --force --deep --sign - --pagesize=4096 "$APP_PATH"
codesign --verify --deep --strict "$APP_PATH"
codesign -dv --verbose=2 "$APP_PATH"
```

## Signed `.dmg` build and notarization

Sign `Folio.app` with `--pagesize=4096` before packaging the `.dmg` so the notarized disk image carries the signed bundle:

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
hdiutil create -volname "Folio" -srcfolder "$STAGING_DIR" -ov -format UDZO "$DMG_PATH"
hdiutil verify "$DMG_PATH"

codesign --force --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$DMG_PATH"
xcrun notarytool submit "$DMG_PATH" --keychain-profile "folio-notary" --wait
xcrun stapler staple "$DMG_PATH"
spctl --assess --type open --context context:primary-signature --verbose "$DMG_PATH"
```

## Keychain `-34018` and `FOLIO_ALLOW_FILE_DEK=1`

| Build / scenario | Behavior and action |
| :--- | :--- |
| Release macOS build | Stores one DEK in Keychain (`service: com.folio-mac.app`, `account: master-dek-v1`) using `apple-native-keyring-store`'s `keychain` feature (not `protected`) to avoid entitlement error `-34018` on ad-hoc builds. |
| Headless or ad-hoc Keychain failure | If Keychain denies access, Folio reuses an existing `master.dek`, falls back when the secrets table is empty, or honors `FOLIO_ALLOW_FILE_DEK=1` for unsigned builds (do not enable on shared machines). |
| Repeated prompts on upgrades | Sign consistently with the same Developer ID Application certificate. |
| Debug builds | Use the `0600` file-backed DEK store in `~/Library/Application Support/com.folio-mac.app/`. |
