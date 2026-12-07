#!/usr/bin/env bash
set -euo pipefail

# Build, assemble, sign, and verify an independent, browser-free macOS Platinum.app bundle
# (`P3-12`, `P4-06`, `F14`, `P4-AT-24`).
#
# Signing failures are STRICTLY FATAL (zero `|| true`). You MUST choose an explicit mode:
#   Development bundle (local smoke/testing ONLY — does NOT satisfy P4-AT-24 distribution gate):
#     ./scripts/bundle-macos.sh --dev-adhoc [--profile release|debug]
#
#   Distribution bundle (Developer ID + Hardened Runtime + strict verification + optional notarization):
#     ./scripts/bundle-macos.sh --developer-id "Developer ID Application: <Org> (<TEAMID>)" \
#       [--profile release|debug] [--notarize --notary-profile <keychain-profile>]

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ENTITLEMENTS="${SCRIPT_DIR}/platinum.entitlements"
WORKSPACE_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
PROFILE="release"
SIGN_MODE=""
DEVELOPER_ID=""
DO_NOTARIZE=0
NOTARY_PROFILE="${PLATINUM_NOTARY_PROFILE:-}"

usage() {
  cat >&2 <<'USAGE'
Usage:
  ./scripts/bundle-macos.sh --dev-adhoc [--profile release|debug]
  ./scripts/bundle-macos.sh --developer-id "<Developer ID Application: ...>" [--profile release|debug] [--notarize --notary-profile <profile>]
USAGE
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile)
      PROFILE="${2:-release}"
      shift 2
      ;;
    --dev-adhoc)
      SIGN_MODE="dev-adhoc"
      shift 1
      ;;
    --developer-id)
      SIGN_MODE="developer-id"
      DEVELOPER_ID="${2:-}"
      shift 2
      ;;
    --notarize)
      DO_NOTARIZE=1
      shift 1
      ;;
    --notary-profile)
      NOTARY_PROFILE="${2:-}"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "[bundle-macos] ERROR: Unknown argument: $1" >&2
      usage
      exit 2
      ;;
  esac
done

if [[ -z "${SIGN_MODE}" ]]; then
  echo "[bundle-macos] ERROR: Explicit signing mode required (--dev-adhoc or --developer-id <IDENTITY>)." >&2
  usage
  exit 2
fi

if [[ "${SIGN_MODE}" == "developer-id" ]]; then
  if [[ -z "${DEVELOPER_ID}" ]]; then
    echo "[bundle-macos] ERROR: --developer-id requires a non-empty Developer ID Application identity." >&2
    exit 2
  fi
  if ! command -v codesign >/dev/null 2>&1; then
    echo "[bundle-macos] ERROR: codesign not found on PATH." >&2
    exit 1
  fi
  if ! security find-identity -v -p codesigning 2>/dev/null | grep -Fq "${DEVELOPER_ID}"; then
    echo "[bundle-macos] ERROR: Signing identity not found in keychain: ${DEVELOPER_ID}" >&2
    echo "[bundle-macos] Available codesigning identities:" >&2
    security find-identity -v -p codesigning >&2 || true
    exit 1
  fi
  if [[ "${DO_NOTARIZE}" -eq 1 && -z "${NOTARY_PROFILE}" ]]; then
    echo "[bundle-macos] ERROR: --notarize requires --notary-profile <profile> (or PLATINUM_NOTARY_PROFILE)." >&2
    exit 2
  fi
fi

export PATH="${HOME}/.cargo/bin:${PATH}"
cd "${WORKSPACE_DIR}"
# Cargo writes where CARGO_TARGET_DIR says when it is set.
TARGET_DIR="${CARGO_TARGET_DIR:-${WORKSPACE_DIR}/target}"

echo "[bundle-macos] Verifying browser-free production dependency tree..."
if cargo tree --locked -p platinum-desktop --edges normal | grep -Eiq 'servo|gstreamer|ladybird|t3-server|gpui-fast|theoremweb|platinum-t3-bridge|axum'; then
  echo "[bundle-macos] ERROR: forbidden browser/server dependency detected in platinum-desktop normal tree!" >&2
  exit 1
fi

if [[ "${PROFILE}" == "release" ]]; then
  echo "[bundle-macos] Building release binary (cargo build --release --locked -p platinum-desktop)..."
  cargo build --release --locked -p platinum-desktop
  BIN_PATH="${TARGET_DIR}/release/platinum-desktop"
elif [[ "${PROFILE}" == "debug" ]]; then
  echo "[bundle-macos] Building debug binary (cargo build --locked -p platinum-desktop)..."
  cargo build --locked -p platinum-desktop
  BIN_PATH="${TARGET_DIR}/debug/platinum-desktop"
else
  echo "[bundle-macos] ERROR: unsupported --profile '${PROFILE}' (expected release or debug)." >&2
  exit 2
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

# The microphone needs this entitlement under Hardened Runtime; the Info.plist purpose
# string only explains the request to the user.
verify_entitlements() {
  local signed granted
  signed="$(mktemp -t platinum-entitlements)"
  codesign -d --entitlements - --xml "${APP_DIR}" > "${signed}" 2>/dev/null
  granted="$(/usr/libexec/PlistBuddy -c 'Print :com.apple.security.device.audio-input' "${signed}" 2>/dev/null || true)"
  rm -f "${signed}"
  if [[ "${granted}" != "true" ]]; then
    echo "[bundle-macos] ERROR: signed app lacks com.apple.security.device.audio-input (microphone under Hardened Runtime)." >&2
    exit 1
  fi
  echo "[bundle-macos] Entitlements verified: com.apple.security.device.audio-input"
}

echo "[bundle-macos] Auditing dynamic libraries (must stay browser-free)..."
OTOOL_OUT="$(otool -L "${MACOS_DIR}/platinum-desktop")"
if printf '%s\n' "${OTOOL_OUT}" | grep -Eiq 'servo|gstreamer|ladybird|webkit|chromium'; then
  echo "[bundle-macos] ERROR: forbidden browser/media dynamic library linked!" >&2
  printf '%s\n' "${OTOOL_OUT}" >&2
  exit 1
fi
printf '%s\n' "${OTOOL_OUT}" | head -n 25

if [[ "${SIGN_MODE}" == "dev-adhoc" ]]; then
  echo "[bundle-macos] Signing ad-hoc development bundle (fatal on error)..."
  codesign --force --deep --entitlements "${ENTITLEMENTS}" --sign - "${APP_DIR}"
  codesign --verify --deep --strict "${APP_DIR}"
  verify_entitlements
  echo "[bundle-macos] WARNING: Ad-hoc development bundle only — NOT Developer ID signed, NOT notarized, and does NOT satisfy P4-AT-24 distribution gate."
else
  echo "[bundle-macos] Signing distribution bundle with Hardened Runtime + timestamp..."
  codesign --force --deep --options runtime --timestamp --entitlements "${ENTITLEMENTS}" \
    --sign "${DEVELOPER_ID}" "${APP_DIR}"
  codesign --verify --deep --strict --verbose=2 "${APP_DIR}"
  verify_entitlements
  if [[ "${DO_NOTARIZE}" -eq 1 ]]; then
    ZIP_PATH="${WORKSPACE_DIR}/target/bundle/Platinum-notarize.zip"
    rm -f "${ZIP_PATH}"
    echo "[bundle-macos] Archiving for notarization..."
    ditto -c -k --keepParent "${APP_DIR}" "${ZIP_PATH}"
    echo "[bundle-macos] Submitting to Apple notarization service..."
    xcrun notarytool submit "${ZIP_PATH}" --keychain-profile "${NOTARY_PROFILE}" --wait
    echo "[bundle-macos] Stapling and validating notarization ticket..."
    xcrun stapler staple "${APP_DIR}"
    xcrun stapler validate "${APP_DIR}"
    echo "[bundle-macos] Running Gatekeeper assessment..."
    spctl --assess --type execute --verbose=4 "${APP_DIR}"
    rm -f "${ZIP_PATH}"
  fi
fi

echo "[bundle-macos] Assembled ${APP_DIR} (mode=${SIGN_MODE}, profile=${PROFILE})"
