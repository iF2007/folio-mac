# 📦 macOS & Linux Packaging Guide

![macOS](https://img.shields.io/badge/macOS-14.0%2B%20aarch64%20(primary)-informational)
![Codesign](https://img.shields.io/badge/codesign---pagesize%3D4096-yellow)
![Linux](https://img.shields.io/badge/Linux-x86__64%20deb%20%7C%20AppImage%20(fallback)-lightgrey)

`folio-mac` targets Apple Silicon macOS (`aarch64-apple-darwin`, macOS 14.0+) as its primary platform, with Linux `x86_64` `.deb` and `.AppImage` packages running on the `pdfjs-dist` fallback.

---

## 🔧 Prerequisites

| Platform | Required Tools |
| :--- | :--- |
| **macOS (`arm64`)** | macOS 14.0+, Xcode Command Line Tools (`xcode-select --install`), Rust (`aarch64-apple-darwin`), Node.js 22 + npm |
| **macOS Notarization** | Apple Developer ID Application certificate + `xcrun notarytool` keychain profile |
| **Linux (`ubuntu-24.04`)** | `libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev patchelf cmake libfuse2t64` |

---

## 🍎 End-User Launch (Un-notarized macOS Build)

GitHub Release alpha builds are ad-hoc signed with `--pagesize=4096` and are **not notarized** with Apple yet. After dragging `Folio.app` into `/Applications`, clear the Gatekeeper quarantine attribute before launching:

```bash
xattr -dr com.apple.quarantine /Applications/Folio.app
# If macOS still reports damaged or unidentified developer:
xattr -cr /Applications/Folio.app
```

Verify archive checksums before installing:

```bash
shasum -a 256 -c SHA256SUMS.txt
```

---

## 🛠️ Unsigned Local macOS Build & Ad-Hoc Signing

```bash
npm ci
npm run build
npx tauri build --bundles app --target aarch64-apple-darwin
```

> ⚠️ **Why `--pagesize=4096` matters:** macOS 26.5+ (Tahoe) enforces AMFI page-size checks that can send `SIGKILL` to binaries signed with the default 16 KB page size (`tauri#15801`). Always pass `--pagesize=4096` when signing and sign **before** creating `.dmg` or `.tar.gz` archives.

```bash
APP_PATH="src-tauri/target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
if [ ! -d "$APP_PATH" ]; then
  APP_PATH="target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
fi

codesign --force --deep --sign - --pagesize=4096 "$APP_PATH"
codesign --verify --deep --strict "$APP_PATH"
codesign -dv --verbose=2 "$APP_PATH"
```

---

## 🔐 Signed `.dmg` Build & Notarization

```bash
export APPLE_SIGNING_IDENTITY="Developer ID Application: Your Name (TEAMID)"
npx tauri build --bundles app,dmg --target aarch64-apple-darwin

APP_PATH="src-tauri/target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
[ -d "$APP_PATH" ] || APP_PATH="target/aarch64-apple-darwin/release/bundle/macos/Folio.app"

codesign --force --deep --options runtime --timestamp --pagesize=4096 \
  --sign "$APPLE_SIGNING_IDENTITY" "$APP_PATH"
codesign --verify --deep --strict "$APP_PATH"

DMG_PATH="$(find src-tauri/target target -path '*/aarch64-apple-darwin/release/bundle/dmg/Folio_*_aarch64.dmg' 2>/dev/null | head -n 1)"
xcrun notarytool submit "$DMG_PATH" --keychain-profile "folio-notary" --wait
xcrun stapler staple "$DMG_PATH"
spctl --assess --type open --context context:primary-signature --verbose "$DMG_PATH"
```

---

## 🔑 Keychain (`-34018`) & `FOLIO_ALLOW_FILE_DEK=1` Troubleshooting

| Symptom / Build | Behavior & Action |
| :--- | :--- |
| **Release macOS build** | Stores one DEK in Keychain (`service: com.folio-mac.app`, `account: master-dek-v1`) using `apple-native-keyring-store`'s `keychain` feature (not `protected`) to avoid entitlement error `-34018` on ad-hoc/local builds. |
| **Headless / ad-hoc Keychain failure** | If Keychain denies access, Folio reuses an existing `master.dek`, falls back when the secrets table is empty, or honors `FOLIO_ALLOW_FILE_DEK=1` for unsigned builds (do not enable for shared/production machines). |
| **Repeated prompts on upgrades** | Sign consistently with the same Developer ID Application certificate. |
| **Linux / debug builds** | Automatically use the `0600` file-backed DEK store in the app data directory. |

---

## 🐧 Linux `x86_64` Packaging (`.deb` & `.AppImage`)

Linux builds use `pdfjs-dist` instead of native `CoreGraphics`/`PDFKit` and do not include MPS or Metal acceleration. On Ubuntu 24.04, set `APPIMAGE_EXTRACT_AND_RUN=1` (no FUSE mount required on CI) and `NO_STRIP=true` (avoids `linuxdeploy` `strip` failures on `.relr.dyn` ELF sections):

```bash
npm ci
npm run build
APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=true npx tauri build --bundles deb,appimage
```

Outputs land in `target/release/bundle/{deb,appimage}/` (or `src-tauri/target/release/bundle/{deb,appimage}/`).
