#!/usr/bin/env bash
set -euo pipefail

# Build and assemble an independent, browser-free macOS Platinum.app bundle (`P3-12`, `P3-AT-29`).
# Usage:
#   ./scripts/bundle-macos.sh [--profile release|debug]

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORKSPACE_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
PROFILE="release"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile)
      PROFILE="${2:-release}"
      shift 2
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

export PATH="${HOME}/.cargo/bin:${PATH}"
cd "${WORKSPACE_DIR}"

echo "[bundle-macos] Verifying browser-free production dependency tree..."
if cargo tree --locked -p platinum-desktop --edges normal | grep -Eiq 'servo|gstreamer|ladybird|t3-server|gpui-fast|theoremweb|platinum-t3-bridge|axum'; then
  echo "[bundle-macos] ERROR: forbidden browser/server dependency detected in platinum-desktop normal tree!" >&2
  exit 1
fi

if [[ "${PROFILE}" == "release" ]]; then
  echo "[bundle-macos] Building release binary (cargo build --release --locked -p platinum-desktop)..."
  cargo build --release --locked -p platinum-desktop
  BIN_PATH="${WORKSPACE_DIR}/target/release/platinum-desktop"
else
  echo "[bundle-macos] Building debug binary (cargo build --locked -p platinum-desktop)..."
  cargo build --locked -p platinum-desktop
  BIN_PATH="${WORKSPACE_DIR}/target/debug/platinum-desktop"
fi

if [[ ! -x "${BIN_PATH}" ]]; then
  echo "[bundle-macos] ERROR: built binary not found at ${BIN_PATH}" >&2
  exit 1
fi

APP_DIR="${WORKSPACE_DIR}/target/bundle/Platinum.app"
CONTENTS_DIR="${APP_DIR}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"

rm -rf "${APP_DIR}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"

cp "${BIN_PATH}" "${MACOS_DIR}/platinum-desktop"
chmod +x "${MACOS_DIR}/platinum-desktop"

cat > "${CONTENTS_DIR}/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Platinum</string>
  <key>CFBundleExecutable</key>
  <string>platinum-desktop</string>
  <key>CFBundleIdentifier</key>
  <string>dev.theorem.platinum.desktop</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Platinum</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>1.0.0</string>
  <key>CFBundleVersion</key>
  <string>1.0.0</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
  <key>NSMicrophoneUsageDescription</key>
  <string>Platinum uses the microphone for local voice dictation into the active thread composer.</string>
  <key>NSSpeechRecognitionUsageDescription</key>
  <string>Platinum uses macOS speech recognition to transcribe voice dictation into the active thread draft.</string>
</dict>
</plist>
EOF

plutil -lint "${CONTENTS_DIR}/Info.plist"

if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "${APP_DIR}" >/dev/null 2>&1 || true
fi

echo "[bundle-macos] Assembled ${APP_DIR}"
echo "[bundle-macos] Dynamic library audit:"
otool -L "${MACOS_DIR}/platinum-desktop" | head -n 25
