#!/usr/bin/env bash
set -euo pipefail

VERSION="r37.0.4"
BASE_URL="https://dl.google.com/android/repository"

uname_s="$(uname -s)"
case "${uname_s}" in
  Darwin)
    ARCHIVE="platform-tools_${VERSION}-darwin.zip"
    EXPECTED_SHA1="d3a7b6bec229a1f6d4a820ca5b22eefbafdeb08f"
    FILES=("platform-tools/adb" "platform-tools/NOTICE.txt")
    IS_WINDOWS=0
    ;;
  Linux)
    ARCHIVE="platform-tools_${VERSION}-linux.zip"
    EXPECTED_SHA1="ea47cb02c83c6194957d618fe62c3d68bccd7f38"
    FILES=("platform-tools/adb" "platform-tools/NOTICE.txt")
    IS_WINDOWS=0
    ;;
  MINGW*|MSYS*|CYGWIN*)
    ARCHIVE="platform-tools_${VERSION}-win.zip"
    EXPECTED_SHA1="1f41bf0a29e264e62226a9800c7e5b7c0f2b39e8"
    FILES=(
      "platform-tools/adb.exe"
      "platform-tools/AdbWinApi.dll"
      "platform-tools/AdbWinUsbApi.dll"
      "platform-tools/NOTICE.txt"
    )
    IS_WINDOWS=1
    ;;
  *)
    echo "Unsupported OS: ${uname_s}" >&2
    exit 1
    ;;
esac

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${ROOT_DIR}/assets/platform-tools"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

ZIP_PATH="${TMP_DIR}/${ARCHIVE}"
echo "Downloading ${ARCHIVE}..."
curl -fSL "${BASE_URL}/${ARCHIVE}" -o "${ZIP_PATH}"

if command -v sha1sum >/dev/null 2>&1; then
  actual_sha1="$(sha1sum "${ZIP_PATH}" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  actual_sha1="$(shasum -a 1 "${ZIP_PATH}" | awk '{print $1}')"
else
  echo "Error: neither sha1sum nor shasum found" >&2
  exit 1
fi

if [[ "${actual_sha1}" != "${EXPECTED_SHA1}" ]]; then
  echo "SHA-1 mismatch!" >&2
  echo "  expected: ${EXPECTED_SHA1}" >&2
  echo "  actual:   ${actual_sha1}" >&2
  exit 1
fi

mkdir -p "${OUT_DIR}"
if command -v unzip >/dev/null 2>&1; then
  unzip -o -j "${ZIP_PATH}" "${FILES[@]}" -d "${OUT_DIR}"
elif command -v powershell.exe >/dev/null 2>&1; then
  EXTRACT_DIR="${TMP_DIR}/extract"
  mkdir -p "${EXTRACT_DIR}"
  WIN_ZIP="$(cygpath -w "${ZIP_PATH}")" \
  WIN_EXTRACT="$(cygpath -w "${EXTRACT_DIR}")" \
    powershell.exe -NoProfile -NonInteractive -Command \
      'Expand-Archive -LiteralPath $env:WIN_ZIP -DestinationPath $env:WIN_EXTRACT -Force'
  for f in "${FILES[@]}"; do
    cp -f "${EXTRACT_DIR}/${f}" "${OUT_DIR}/"
  done
elif command -v python3 >/dev/null 2>&1; then
  python3 - "${ZIP_PATH}" "${OUT_DIR}" "${FILES[@]}" <<'PY'
import os, shutil, sys, zipfile
zip_path, out_dir, *files = sys.argv[1:]
with zipfile.ZipFile(zip_path) as zf:
    for member in files:
        dest = os.path.join(out_dir, os.path.basename(member))
        with zf.open(member) as src, open(dest, "wb") as dst:
            shutil.copyfileobj(src, dst)
PY
else
  echo "Error: no zip extractor found (need unzip, powershell.exe, or python3)" >&2
  exit 1
fi

if [[ "${IS_WINDOWS}" -eq 0 ]]; then
  chmod +x "${OUT_DIR}/adb"
fi

echo "Verified and extracted adb to ${OUT_DIR} (${actual_sha1})"
