#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "Error: package-macos.sh must be run on macOS." >&2
  exit 1
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_NAME="Mirror Any Device"
ARTIFACT_SLUG="MirrorAnyDevice"
BUNDLE_ID="com.developidea.mirroranydevice"
VERSION="$(awk -F'"' '/^version[[:space:]]*=/{print $2; exit}' "${ROOT_DIR}/Cargo.toml")"
ARTIFACT_SUFFIX="${ARTIFACT_SUFFIX:-}"
VERSION_TAG="${VERSION}${ARTIFACT_SUFFIX:+-${ARTIFACT_SUFFIX}}"
ARCH="$(uname -m)"

SERVER_JAR="${ROOT_DIR}/assets/scrcpy-server-v5.0.1"
ADB_BIN="${ROOT_DIR}/assets/platform-tools/adb"
ADB_NOTICE="${ROOT_DIR}/assets/platform-tools/NOTICE.txt"
ICON_ICNS="${ROOT_DIR}/assets/icon.icns"

if [[ ! -f "${SERVER_JAR}" ]]; then
  echo "Missing ${SERVER_JAR}. Run ./scripts/fetch-server.sh first." >&2
  exit 1
fi
if [[ ! -f "${ADB_BIN}" ]]; then
  echo "Missing ${ADB_BIN}. Run ./scripts/fetch-adb.sh first." >&2
  exit 1
fi
if [[ ! -f "${ICON_ICNS}" ]]; then
  echo "Missing ${ICON_ICNS}." >&2
  exit 1
fi

echo "Building release binary (${ARCH})..."
cargo build --release --locked -p mirror-app --manifest-path "${ROOT_DIR}/Cargo.toml"

BIN_SRC="${ROOT_DIR}/target/release/mirror-app"
DIST_DIR="${ROOT_DIR}/dist"
APP_DIR="${DIST_DIR}/${APP_NAME}.app"
CONTENTS_DIR="${APP_DIR}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
FRAMEWORKS_DIR="${CONTENTS_DIR}/Frameworks"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"
DMG_PATH="${DIST_DIR}/${ARTIFACT_SLUG}-${VERSION_TAG}-macos-${ARCH}.dmg"
DMG_STAGE="${DIST_DIR}/dmg-stage"

rm -rf "${APP_DIR}" "${DIST_DIR}/MirrorAnyDevice.app" "${DMG_STAGE}" "${DMG_PATH}"
mkdir -p "${MACOS_DIR}" "${FRAMEWORKS_DIR}" "${RESOURCES_DIR}/platform-tools" "${DMG_STAGE}"

cp "${BIN_SRC}" "${MACOS_DIR}/${APP_NAME}"
chmod +x "${MACOS_DIR}/${APP_NAME}"
cp "${ICON_ICNS}" "${RESOURCES_DIR}/AppIcon.icns"
cp "${SERVER_JAR}" "${RESOURCES_DIR}/scrcpy-server-v5.0.1"
cp "${ADB_BIN}" "${RESOURCES_DIR}/platform-tools/adb"
chmod +x "${RESOURCES_DIR}/platform-tools/adb"
if [[ -f "${ADB_NOTICE}" ]]; then
  cp "${ADB_NOTICE}" "${RESOURCES_DIR}/platform-tools/NOTICE.txt"
fi

cat > "${CONTENTS_DIR}/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>${APP_NAME}</string>
  <key>CFBundleExecutable</key>
  <string>${APP_NAME}</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>${BUNDLE_ID}</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>${APP_NAME}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>12.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

# Recursively collect and relocate all non-system dylib dependencies into Contents/Frameworks.
is_system_dep() {
  case "$1" in
    /System/*|/usr/lib/*|@executable_path/*|@loader_path/*|@rpath/*) return 0 ;;
    *) return 1 ;;
  esac
}

resolve_dep_path() {
  local dep="$1"
  local parent="$2"
  case "${dep}" in
    @loader_path/*)
      echo "$(dirname "${parent}")/${dep#@loader_path/}"
      ;;
    @rpath/*)
      local base="${dep#@rpath/}"
      if [[ -f "/opt/homebrew/opt/ffmpeg/lib/${base}" ]]; then
        echo "/opt/homebrew/opt/ffmpeg/lib/${base}"
      elif [[ -f "/opt/homebrew/lib/${base}" ]]; then
        echo "/opt/homebrew/lib/${base}"
      elif [[ -f "/usr/local/lib/${base}" ]]; then
        echo "/usr/local/lib/${base}"
      else
        echo "${dep}"
      fi
      ;;
    *)
      echo "${dep}"
      ;;
  esac
}

bundle_deps_for() {
  local target="$1"
  local orig_src="$2"
  local deps
  deps="$(otool -L "${orig_src}" | tail -n +2 | awk '{print $1}')"
  local dep
  for dep in ${deps}; do
    if [[ "${dep}" == /* ]] && ! is_system_dep "${dep}"; then
      :
    elif [[ "${dep}" == @loader_path/* || "${dep}" == @rpath/* ]]; then
      :
    else
      continue
    fi

    # Skip self-install-name on dylibs when otool -L repeats the library's own id.
    local base
    base="$(basename "${dep}")"
    if [[ "$(basename "${target}")" == "${base}" ]]; then
      continue
    fi
    if [[ -f "${FRAMEWORKS_DIR}/${base}" ]]; then
      install_name_tool -change "${dep}" "@rpath/${base}" "${target}" 2>/dev/null || true
      continue
    fi

    local src
    src="$(resolve_dep_path "${dep}" "${orig_src}")"
    if [[ ! -f "${src}" ]]; then
      if [[ "${dep}" == @rpath/* || "${dep}" == @loader_path/* ]]; then
        continue
      fi
      echo "Error: cannot resolve dynamic library '${dep}' needed by '${orig_src}'" >&2
      exit 1
    fi

    local dst="${FRAMEWORKS_DIR}/${base}"
    if [[ ! -f "${dst}" ]]; then
      cp -L "${src}" "${dst}"
      chmod 644 "${dst}"
      install_name_tool -id "@rpath/${base}" "${dst}"
      install_name_tool -add_rpath "@loader_path" "${dst}" 2>/dev/null || true
      bundle_deps_for "${dst}" "${src}"
    fi
    install_name_tool -change "${dep}" "@rpath/${base}" "${target}"
  done
}

install_name_tool -add_rpath "@executable_path/../Frameworks" "${MACOS_DIR}/${APP_NAME}" 2>/dev/null || true
bundle_deps_for "${MACOS_DIR}/${APP_NAME}" "${BIN_SRC}"

# Re-rewrite any transitive references using original Cellar paths inside Frameworks.
for lib in "${FRAMEWORKS_DIR}"/*.dylib; do
  while IFS= read -r dep; do
    if ! is_system_dep "${dep}"; then
      base="$(basename "${dep}")"
      if [[ -f "${FRAMEWORKS_DIR}/${base}" ]]; then
        install_name_tool -change "${dep}" "@rpath/${base}" "${lib}"
      fi
    fi
  done < <(otool -L "${lib}" | tail -n +2 | awk '{print $1}')
done

# Verify no external Homebrew/MacPorts/local paths remain anywhere in the bundle.
for bin in "${MACOS_DIR}/${APP_NAME}" "${FRAMEWORKS_DIR}"/*.dylib; do
  bad="$(otool -L "${bin}" | tail -n +2 | awk '{print $1}' | grep -E '^/(opt/homebrew|usr/local|opt/local)/' || true)"
  if [[ -n "${bad}" ]]; then
    echo "Error: unrelocated library reference(s) in ${bin}:" >&2
    echo "${bad}" >&2
    exit 1
  fi
done

if ls "${FRAMEWORKS_DIR}"/libx264*.dylib "${FRAMEWORKS_DIR}"/libx265*.dylib >/dev/null 2>&1; then
  echo "Note: bundled FFmpeg dylibs link GPL codecs (libx264/libx265). Use an LGPL FFmpeg build before public redistribution."
fi

SIGN_ID="${APPLE_SIGN_IDENTITY:--}"
echo "Code signing (${SIGN_ID})..."
SIGN_ARGS=(--force --sign "${SIGN_ID}")
if [[ "${SIGN_ID}" != "-" ]]; then
  SIGN_ARGS+=(--options runtime --timestamp)
fi

for lib in "${FRAMEWORKS_DIR}"/*.dylib; do
  codesign "${SIGN_ARGS[@]}" "${lib}"
done
codesign "${SIGN_ARGS[@]}" "${RESOURCES_DIR}/platform-tools/adb"
codesign "${SIGN_ARGS[@]}" "${APP_DIR}"
codesign --verify --deep --strict "${APP_DIR}"

cp -R "${APP_DIR}" "${DMG_STAGE}/"
ln -s /Applications "${DMG_STAGE}/Applications"

echo "Creating ${DMG_PATH}..."
hdiutil create -volname "${APP_NAME}" -srcfolder "${DMG_STAGE}" -ov -format UDZO "${DMG_PATH}" >/dev/null
rm -rf "${DMG_STAGE}"

if [[ -n "${APPLE_NOTARY_PROFILE:-}" && "${SIGN_ID}" != "-" ]]; then
  echo "Submitting for notarization (profile: ${APPLE_NOTARY_PROFILE})..."
  xcrun notarytool submit "${DMG_PATH}" --keychain-profile "${APPLE_NOTARY_PROFILE}" --wait
  xcrun stapler staple "${DMG_PATH}"
fi

echo "Created bundle: ${APP_DIR}"
echo "Created DMG:    ${DMG_PATH}"
