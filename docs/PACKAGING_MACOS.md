# macOS Apple Silicon packaging

`folio-mac` targets `aarch64-apple-darwin` on macOS 14.0 or newer. This guide covers unsigned smoke builds, Developer ID signing, notarization, and verification.

## Prerequisites

- Apple Silicon Mac running macOS 14.0 or newer
- Xcode Command Line Tools (`xcode-select --install`)
- Rust toolchain with `aarch64-apple-darwin` target
- Node.js 22 and npm
- For distribution: Apple Developer ID Application certificate and an `xcrun notarytool` keychain profile

## Unsigned local build and ad-hoc signing

```bash
npm ci
npm run build
npx tauri build --bundles app --target aarch64-apple-darwin
```

macOS 26.5+ (Tahoe) enforces page-size checks under AMFI that can send `SIGKILL` to binaries signed with the default 16 KB page size (`tauri#15801`). Pass `--pagesize=4096` when signing locally:

```bash
APP_PATH="target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
codesign --force --deep --sign - --pagesize=4096 "$APP_PATH"
codesign --verify --deep --strict "$APP_PATH"
codesign -dv --verbose=2 "$APP_PATH"
```

## Signed `.dmg` release build

Set your certificate identity and build the `.app` and `.dmg`:

```bash
export APPLE_SIGNING_IDENTITY="Developer ID Application: Your Name (TEAMID)"
npx tauri build --bundles app,dmg --target aarch64-apple-darwin
```

Re-verify the app bundle signature and page size before notarizing:

```bash
APP_PATH="target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
codesign --force --deep --options runtime --timestamp --pagesize=4096 \
  --sign "$APPLE_SIGNING_IDENTITY" "$APP_PATH"
codesign --verify --deep --strict "$APP_PATH"
```

## Notarization and stapling

Submit the `.dmg` with `notarytool` using a stored keychain profile, then staple the ticket:

```bash
DMG_PATH="target/aarch64-apple-darwin/release/bundle/dmg/Folio_0.1.0_aarch64.dmg"
xcrun notarytool submit "$DMG_PATH" --keychain-profile "folio-notary" --wait
xcrun stapler staple "$DMG_PATH"
spctl --assess --type open --context context:primary-signature --verbose "$DMG_PATH"
```

## Keychain behavior note

Release builds store one master data encryption key (DEK) in macOS Keychain under service `com.folio-mac.app` and account `master-dek-v1`. Individual API keys are encrypted with AES-256-GCM inside SQLite. Consistent Developer ID signing avoids repeated Keychain prompts after app updates.
