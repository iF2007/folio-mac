#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILD_APP=0
BENCH_MINERU=0
MINERU_VENV=""
MINERU_HOME=""
VLM_URL=""

usage() {
  cat <<'EOF'
Usage: scripts/verify_local_mac.sh [OPTIONS]

Run local verification checks for folio-mac (designed for a 16 GB Apple Silicon MacBook Pro).

Options:
  --build-app                                Build unsigned .app, ad-hoc sign (--pagesize=4096), verify codesign
  --bench-mineru <venv> <mineru_home> [url]  Run scripts/eval_ocr.py with MINERU_PROFILE_STAGES=1
                                             (pass optional VLM base URL, e.g. http://127.0.0.1:18080/v1,
                                             to benchmark standard/advanced tiers)
  -h, --help                                 Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --build-app)
      BUILD_APP=1
      shift
      ;;
    --bench-mineru)
      if [[ $# -lt 3 ]]; then
        echo "Error: --bench-mineru requires <mineru_venv> <mineru_home> [vlm_url]" >&2
        exit 2
      fi
      BENCH_MINERU=1
      MINERU_VENV="$2"
      MINERU_HOME="$3"
      shift 3
      if [[ $# -gt 0 && "$1" != -* ]]; then
        VLM_URL="$1"
        shift
      fi
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Error: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

section() {
  printf '\n==> %s\n' "$1"
}

print_tool_version() {
  local label="$1"
  shift
  if command -v "$1" >/dev/null 2>&1; then
    printf '  %-10s %s\n' "${label}:" "$("$@" 2>&1 | head -n 1)"
  else
    printf '  %-10s (not installed)\n' "${label}:"
  fi
}

section "System & Toolchain Inventory"
OS_NAME="$(uname -s)"
ARCH_NAME="$(uname -m)"
printf '  %-10s %s (%s)\n' "OS/Arch:" "$(uname -srm)" "$ARCH_NAME"

if [[ "$OS_NAME" == "Darwin" ]]; then
  command -v sw_vers >/dev/null 2>&1 && printf '  %-10s %s (%s)\n' "macOS:" "$(sw_vers -productVersion)" "$(sw_vers -buildVersion)"
  command -v sysctl >/dev/null 2>&1 && printf '  %-10s %s\n' "CPU:" "$(sysctl -n machdep.cpu.brand_string 2>/dev/null || echo unknown)"
  if MEM_BYTES="$(sysctl -n hw.memsize 2>/dev/null)"; then
    MEM_GB="$(awk -v b="$MEM_BYTES" 'BEGIN { printf "%.1f", b / 1073741824 }')"
    printf '  %-10s %s GiB\n' "Memory:" "$MEM_GB"
  fi
else
  if [[ -r /proc/meminfo ]]; then
    MEM_KB="$(awk '/^MemTotal:/ { print $2 }' /proc/meminfo)"
    MEM_GB="$(awk -v k="$MEM_KB" 'BEGIN { printf "%.1f", k / 1048576 }')"
    printf '  %-10s %s GiB\n' "Memory:" "$MEM_GB"
  fi
fi

print_tool_version "rustc" rustc --version
print_tool_version "cargo" cargo --version
print_tool_version "node" node --version
print_tool_version "npm" npm --version
print_tool_version "python3" python3 --version
print_tool_version "uv" uv --version
[[ "$OS_NAME" == "Darwin" ]] && print_tool_version "swiftc" swiftc --version

if [[ "$OS_NAME" == "Darwin" && "$ARCH_NAME" != "arm64" ]]; then
  echo "Warning: expected arm64 Apple Silicon host, detected $ARCH_NAME." >&2
fi

cd "$REPO_ROOT"

section "Rust Format Check"
cargo fmt --all -- --check

section "Rust Core Clippy (-D warnings)"
cargo clippy -p folio-core --all-targets -- -D warnings

section "Rust Core Unit & Golden OCR Integration Tests"
cargo test -p folio-core

if [[ "$OS_NAME" == "Darwin" ]] || (command -v pkg-config >/dev/null 2>&1 && pkg-config --exists webkit2gtk-4.1); then
  section "Tauri Shell Check & Unit Tests"
  cargo check -p folio-mac --all-targets
  cargo test -p folio-mac --lib
else
  section "Tauri Shell Check (skipped: webkit2gtk-4.1 not installed)"
fi

section "Frontend Typecheck, Tests & Production Build"
npm run typecheck
npm run test
npm run build

if [[ "$BUILD_APP" -eq 1 ]]; then
  section "Tauri App Bundle Build & Codesign Verification"
  TARGET_ARGS=()
  APP_CANDIDATES=()
  if [[ "$OS_NAME" == "Darwin" ]]; then
    TARGET_ARGS=(--target aarch64-apple-darwin)
    APP_CANDIDATES=(
      "$REPO_ROOT/src-tauri/target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
      "$REPO_ROOT/target/aarch64-apple-darwin/release/bundle/macos/Folio.app"
    )
    npx tauri build --bundles app "${TARGET_ARGS[@]}"

    APP_PATH=""
    for candidate in "${APP_CANDIDATES[@]}"; do
      if [[ -d "$candidate" ]]; then
        APP_PATH="$candidate"
        break
      fi
    done
    if [[ -z "$APP_PATH" ]]; then
      echo "Error: Folio.app not found in expected bundle output paths." >&2
      exit 1
    fi

    echo "Signing with --pagesize=4096 (mitigates tauri#15801 AMFI SIGKILL)..."
    codesign --force --deep --sign - --pagesize=4096 "$APP_PATH"
    codesign --verify --deep --strict "$APP_PATH"
    codesign -dv --verbose=2 "$APP_PATH"

    echo ""
    echo "Bundle ready: $APP_PATH"
    echo "If downloaded without notarization, run before launching:"
    echo "  xattr -dr com.apple.quarantine /Applications/Folio.app"
    echo "  # If Gatekeeper still reports damaged or unidentified developer:"
    echo "  xattr -cr /Applications/Folio.app"
  else
    echo "Note: --build-app macOS signing checks require Darwin; building Linux deb/appimage instead."
    APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=true npx tauri build --bundles deb,appimage
  fi
fi

if [[ "$BENCH_MINERU" -eq 1 ]]; then
  section "MinerU OCR Benchmark (MINERU_PROFILE_STAGES=1)"
  PYTHON_BIN="$MINERU_VENV/bin/python"
  if [[ ! -x "$PYTHON_BIN" ]]; then
    echo "Error: Python executable not found at $PYTHON_BIN" >&2
    exit 1
  fi
  if [[ ! -d "$MINERU_HOME" ]]; then
    echo "Error: MINERU_HOME directory not found at $MINERU_HOME" >&2
    exit 1
  fi

  BENCH_ARGS=(
    --mineru-home "$MINERU_HOME"
  )
  if [[ -n "$VLM_URL" ]]; then
    BENCH_ARGS+=(
      --modes "flash,basic_auto,basic_ocr,standard,advanced"
      --vlm-server-url "$VLM_URL"
      --output-json "$REPO_ROOT/tests/ocr_cases/results/apple_silicon_vlm.json"
    )
  else
    BENCH_ARGS+=(
      --modes "flash,basic_auto,basic_ocr"
      --output-json "$REPO_ROOT/tests/ocr_cases/results/apple_silicon_local.json"
    )
  fi

  MINERU_PROFILE_STAGES=1 \
  MINERU_MODEL_SOURCE=local \
  MINERU_TELEMETRY_DISABLED=1 \
  HF_HUB_OFFLINE=1 \
    "$PYTHON_BIN" "$REPO_ROOT/scripts/eval_ocr.py" "${BENCH_ARGS[@]}"
fi

section "Verification Complete"
echo "All requested checks passed."
