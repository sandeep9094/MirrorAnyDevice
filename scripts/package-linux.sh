#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "Error: package-linux.sh must be run on Linux." >&2
  exit 1
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_NAME="Mirror Any Device"
ARTIFACT_SLUG="MirrorAnyDevice"
APP_ID="com.developidea.mirroranydevice"
VERSION="$(awk -F'"' '/^version[[:space:]]*=/{print $2; exit}' "${ROOT_DIR}/Cargo.toml")"
ARTIFACT_SUFFIX="${ARTIFACT_SUFFIX:-}"
VERSION_TAG="${VERSION}${ARTIFACT_SUFFIX:+-${ARTIFACT_SUFFIX}}"
ARCH="$(uname -m)"

SERVER_JAR="${ROOT_DIR}/assets/scrcpy-server-v5.0.1"
ADB_BIN="${ROOT_DIR}/assets/platform-tools/adb"
ADB_NOTICE="${ROOT_DIR}/assets/platform-tools/NOTICE.txt"
ICON_PNG="${ROOT_DIR}/assets/icon.png"

for req in "${SERVER_JAR}" "${ADB_BIN}" "${ICON_PNG}"; do
  if [[ ! -f "${req}" ]]; then
    echo "Missing ${req}. Run ./scripts/fetch-server.sh and ./scripts/fetch-adb.sh first." >&2
    exit 1
  fi
done

echo "Building release binary (${ARCH})..."
cargo build --release --locked -p mirror-app --manifest-path "${ROOT_DIR}/Cargo.toml"

BIN_SRC="${ROOT_DIR}/target/release/mirror-app"
DIST_DIR="${ROOT_DIR}/dist"
BUNDLE_NAME="${ARTIFACT_SLUG}-${VERSION_TAG}-linux-${ARCH}"
STAGE_DIR="${DIST_DIR}/${BUNDLE_NAME}"
TARBALL_PATH="${DIST_DIR}/${BUNDLE_NAME}.tar.gz"

rm -rf "${STAGE_DIR}" "${TARBALL_PATH}"
mkdir -p "${STAGE_DIR}/lib" "${STAGE_DIR}/platform-tools"

cp "${BIN_SRC}" "${STAGE_DIR}/mirror-app"
chmod +x "${STAGE_DIR}/mirror-app"
cp "${SERVER_JAR}" "${STAGE_DIR}/scrcpy-server-v5.0.1"
cp "${ADB_BIN}" "${STAGE_DIR}/platform-tools/adb"
chmod +x "${STAGE_DIR}/platform-tools/adb"
if [[ -f "${ADB_NOTICE}" ]]; then
  cp "${ADB_NOTICE}" "${STAGE_DIR}/platform-tools/NOTICE.txt"
fi
cp "${ICON_PNG}" "${STAGE_DIR}/${APP_ID}.png"

# Copy non-system shared libraries (FFmpeg + codec deps) into lib/.
is_system_so() {
  case "$(basename "$1")" in
    linux-vdso.so*|ld-linux*.so*|libc.so*|libm.so*|libpthread.so*|libdl.so*|librt.so*|libresolv.so*|\
    libstdc++.so*|libgcc_s.so*|libasound.so*|libdbus-1.so*|libGL*.so*|libEGL*.so*|libvulkan.so*|\
    libwayland*.so*|libX11*.so*|libXext.so*|libXrender.so*|libXi.so*|libXrandr.so*|libXcursor.so*|\
    libxcb*.so*|libxkbcommon*.so*|libfontconfig.so*|libfreetype.so*|libexpat.so*|libz.so*|\
    libsystemd.so*|libudev.so*)
      return 0
      ;;
    *)
      return 1
      ;;
  esac
}

while IFS= read -r lib_path; do
  [[ -z "${lib_path}" || ! -f "${lib_path}" ]] && continue
  if is_system_so "${lib_path}"; then
    continue
  fi
  base="$(basename "${lib_path}")"
  if [[ ! -f "${STAGE_DIR}/lib/${base}" ]]; then
    cp -L "${lib_path}" "${STAGE_DIR}/lib/${base}"
  fi
done < <(ldd "${BIN_SRC}" | awk '/=> \//{print $3}')

if command -v patchelf >/dev/null 2>&1; then
  patchelf --set-rpath '$ORIGIN/lib' "${STAGE_DIR}/mirror-app"
  for so in "${STAGE_DIR}"/lib/*.so*; do
    [[ -f "${so}" ]] && patchelf --set-rpath '$ORIGIN' "${so}" || true
  done
fi

cat > "${STAGE_DIR}/MirrorAnyDevice.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export LD_LIBRARY_PATH="${HERE}/lib${LD_LIBRARY_PATH:+:${LD_LIBRARY_PATH}}"
exec "${HERE}/mirror-app" "$@"
EOF
chmod +x "${STAGE_DIR}/MirrorAnyDevice.sh"

cat > "${STAGE_DIR}/${APP_ID}.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=${APP_NAME}
Comment=Android screen mirroring desktop app
Exec=mirror-app
Icon=${APP_ID}
Categories=Utility;
Terminal=false
StartupWMClass=${APP_NAME}
EOF

tar -C "${DIST_DIR}" -czf "${TARBALL_PATH}" "${BUNDLE_NAME}"
echo "Created Linux bundle: ${TARBALL_PATH}"
