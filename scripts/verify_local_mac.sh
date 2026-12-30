#!/usr/bin/env bash
set -euo pipefail

SCRIPT_PATH="${BASH_SOURCE[0]:-$0}"
REPO_ROOT="$(cd "$(dirname "$SCRIPT_PATH")/.." && pwd)"
BUILD_APP=0
BENCH_MINERU=0
MINERU_VENV=""
MINERU_HOME=""
MODEL_DIR=""
VLM_URL=""
LOCAL_VLM=0
BENCH_MODES=""
BENCH_CASES=""
BENCH_OUTPUT_JSON=""

usage() {
  cat <<'EOF'
Usage: scripts/verify_local_mac.sh [OPTIONS]

Run local verification checks for folio-mac on Apple Silicon macOS (16 GB M1 Pro baseline).

Options:
  --build-app                                       Build unsigned macOS arm64 .app, ad-hoc sign (--pagesize=4096), verify codesign
  --bench-mineru <venv> [mineru_home] [vlm_url]     Run scripts/eval_ocr.py with MINERU_PROFILE_STAGES=1
                                                    (defaults to --model-dir "$HOME/Library/Application Support/com.folio-mac.app/models",
                                                    falling back to legacy "$HOME/Library/Application Support/Folio/models" when present)
  --model-dir <dir>                                 Model pack directory passed to eval_ocr.py --model-dir
  --mineru-home <dir>                               Optional MINERU_HOME directory passed to eval_ocr.py
  --local-vlm                                       Enable local llama-cpp Metal VLM for standard tier
                                                    (defaults to simple single-page cases on 16 GB hosts unless --cases is set)
  --vlm-url <url>                                   OpenAI-compatible VLM base URL (e.g. http://127.0.0.1:18080/v1)
  --modes <csv>                                     Comma-separated modes (flash,basic_auto,basic_ocr,standard,advanced)
  --cases <csv>                                     Comma-separated OCR case IDs (e.g. 05_img_clean_printed,08_img_bilingual_para)
  --output-json <path>                              Override benchmark JSON output path
  -h, --help                                        Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --build-app)
      BUILD_APP=1
      shift
      ;;
    --bench-mineru)
      if [[ $# -lt 2 ]]; then
        echo "Error: --bench-mineru requires <mineru_venv> [mineru_home] [vlm_url]" >&2
        exit 2
      fi
      BENCH_MINERU=1
      MINERU_VENV="$2"
      shift 2
      if [[ $# -gt 0 && "$1" != -* ]]; then
        MINERU_HOME="$1"
        shift
      fi
      if [[ $# -gt 0 && "$1" != -* ]]; then
        VLM_URL="$1"
        shift
      fi
      ;;
    --model-dir)
      if [[ $# -lt 2 ]]; then
        echo "Error: --model-dir requires <dir>" >&2
        exit 2
      fi
      MODEL_DIR="$2"
      shift 2
      ;;
    --mineru-home)
      if [[ $# -lt 2 ]]; then
        echo "Error: --mineru-home requires <dir>" >&2
        exit 2
      fi
      MINERU_HOME="$2"
      shift 2
      ;;
    --local-vlm)
      LOCAL_VLM=1
      shift
      ;;
    --vlm-url)
      if [[ $# -lt 2 ]]; then
        echo "Error: --vlm-url requires <url>" >&2
        exit 2
      fi
      VLM_URL="$2"
      shift 2
      ;;
    --modes)
      if [[ $# -lt 2 ]]; then
        echo "Error: --modes requires <csv>" >&2
        exit 2
      fi
      BENCH_MODES="$2"
      shift 2
      ;;
    --cases)
      if [[ $# -lt 2 ]]; then
        echo "Error: --cases requires <csv>" >&2
        exit 2
      fi
      BENCH_CASES="$2"
      shift 2
      ;;
    --output-json)
      if [[ $# -lt 2 ]]; then
        echo "Error: --output-json requires <path>" >&2
        exit 2
      fi
      BENCH_OUTPUT_JSON="$2"
      shift 2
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

OS_NAME="$(uname -s)"
ARCH_NAME="$(uname -m)"
if [[ "$OS_NAME" != "Darwin" ]]; then
  echo "Error: scripts/verify_local_mac.sh supports macOS (Darwin) only; detected $OS_NAME." >&2
  exit 1
fi

section "System & Toolchain Inventory"
printf '  %-10s %s (%s)\n' "OS/Arch:" "$(uname -srm)" "$ARCH_NAME"
command -v sw_vers >/dev/null 2>&1 && printf '  %-10s %s (%s)\n' "macOS:" "$(sw_vers -productVersion)" "$(sw_vers -buildVersion)"
command -v sysctl >/dev/null 2>&1 && printf '  %-10s %s\n' "CPU:" "$(sysctl -n machdep.cpu.brand_string 2>/dev/null || echo unknown)"
if MEM_BYTES="$(sysctl -n hw.memsize 2>/dev/null)"; then
  MEM_GB="$(awk -v b="$MEM_BYTES" 'BEGIN { printf "%.1f", b / 1073741824 }')"
  printf '  %-10s %s GiB\n' "Memory:" "$MEM_GB"
fi

print_tool_version "rustc" rustc --version
print_tool_version "cargo" cargo --version
print_tool_version "node" node --version
print_tool_version "npm" npm --version
print_tool_version "python3" python3 --version
print_tool_version "uv" uv --version
print_tool_version "swiftc" swiftc --version

if [[ "$ARCH_NAME" != "arm64" ]]; then
  echo "Warning: expected arm64 Apple Silicon host, detected $ARCH_NAME." >&2
fi

cd "$REPO_ROOT"

section "Rust Format Check"
cargo fmt --all -- --check

section "Workspace Clippy (-D warnings)"
cargo clippy --workspace --all-targets -- -D warnings

section "Rust Unit & Golden OCR Integration Tests"
cargo test -p folio-core
cargo test -p folio-mac --lib

section "Frontend Typecheck & Tests"
npm run typecheck
npm run test

if [[ "$BUILD_APP" -eq 1 ]]; then
  section "Tauri App Bundle Build & Codesign Verification"
  TARGET_ARGS=()
  if [[ "$ARCH_NAME" != "arm64" ]]; then
    TARGET_ARGS=(--target aarch64-apple-darwin)
  fi
  APP_CANDIDATES=(
    "$REPO_ROOT/target/release/bundle/macos/Folio.app"
    "$REPO_ROOT/src-tauri/target/release/bundle/macos/Folio.app"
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
  echo "  # If Gatekeeper still blocks the app:"
  echo "  xattr -cr /Applications/Folio.app"
else
  section "Frontend Production Build"
  npm run build
fi

if [[ "$BENCH_MINERU" -eq 1 ]]; then
  section "MinerU OCR Benchmark (MINERU_PROFILE_STAGES=1)"
  PYTHON_BIN="$MINERU_VENV/bin/python"
  if [[ ! -x "$PYTHON_BIN" ]]; then
    echo "Error: Python executable not found at $PYTHON_BIN" >&2
    exit 1
  fi

  BENCH_ARGS=()
  if [[ -n "$MODEL_DIR" ]]; then
    if [[ ! -d "$MODEL_DIR" ]]; then
      echo "Error: --model-dir directory not found at $MODEL_DIR" >&2
      exit 1
    fi
    BENCH_ARGS+=(--model-dir "$MODEL_DIR")
  elif [[ -n "$MINERU_HOME" ]]; then
    if [[ ! -d "$MINERU_HOME" ]]; then
      echo "Error: MINERU_HOME directory not found at $MINERU_HOME" >&2
      exit 1
    fi
    BENCH_ARGS+=(--mineru-home "$MINERU_HOME")
  else
    DEFAULT_MODEL_DIR="$HOME/Library/Application Support/com.folio-mac.app/models"
    LEGACY_MODEL_DIR="$HOME/Library/Application Support/Folio/models"
    if [[ -d "$DEFAULT_MODEL_DIR" ]]; then
      BENCH_ARGS+=(--model-dir "$DEFAULT_MODEL_DIR")
    elif [[ -d "$LEGACY_MODEL_DIR" ]]; then
      echo "Note: falling back to legacy model directory at $LEGACY_MODEL_DIR"
      BENCH_ARGS+=(--model-dir "$LEGACY_MODEL_DIR")
    else
      echo "Error: default model directory not found at $DEFAULT_MODEL_DIR (pass --model-dir or --mineru-home)" >&2
      exit 1
    fi
  fi

  if [[ -n "$VLM_URL" ]]; then
    MODES="${BENCH_MODES:-flash,basic_auto,basic_ocr,standard}"
    OUT_JSON="${BENCH_OUTPUT_JSON:-$REPO_ROOT/tests/ocr_cases/results/mineru_4_5_6_apple_silicon_vlm.json}"
    BENCH_ARGS+=(
      --modes "$MODES"
      --vlm-server-url "$VLM_URL"
      --output-json "$OUT_JSON"
    )
  elif [[ "$LOCAL_VLM" -eq 1 ]]; then
    MODES="${BENCH_MODES:-standard}"
    CASES="${BENCH_CASES:-05_img_clean_printed,08_img_bilingual_para}"
    OUT_JSON="${BENCH_OUTPUT_JSON:-$REPO_ROOT/tests/ocr_cases/results/mineru_4_5_6_apple_silicon_standard_simple.json}"
    BENCH_ARGS+=(
      --modes "$MODES"
      --cases "$CASES"
      --local-vlm
      --output-json "$OUT_JSON"
    )
    BENCH_CASES=""
  else
    MODES="${BENCH_MODES:-flash,basic_auto,basic_ocr}"
    OUT_JSON="${BENCH_OUTPUT_JSON:-$REPO_ROOT/tests/ocr_cases/results/mineru_4_5_6_apple_silicon_onnx.json}"
    BENCH_ARGS+=(
      --modes "$MODES"
      --output-json "$OUT_JSON"
    )
  fi

  if [[ -n "$BENCH_CASES" ]]; then
    BENCH_ARGS+=(--cases "$BENCH_CASES")
  fi

  MINERU_PROFILE_STAGES=1 \
  MINERU_MODEL_SOURCE=local \
  MINERU_TELEMETRY_DISABLED=1 \
  HF_HUB_OFFLINE=1 \
    "$PYTHON_BIN" "$REPO_ROOT/scripts/eval_ocr.py" "${BENCH_ARGS[@]}"
fi

section "Verification Complete"
echo "All requested checks passed."
