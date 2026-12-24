#!/usr/bin/env bash
set -euo pipefail

VERSION="v5.0.1"
EXPECTED_SHA256="764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536"
URL="https://github.com/Genymobile/scrcpy/releases/download/${VERSION}/scrcpy-server-${VERSION}"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_PATH="${ROOT_DIR}/assets/scrcpy-server-${VERSION}"

mkdir -p "${ROOT_DIR}/assets"

tmp_path="$(mktemp "${OUT_PATH}.tmp.XXXXXX")"
trap 'rm -f "${tmp_path}"' EXIT

echo "Downloading scrcpy-server ${VERSION}..."
curl -fSL "${URL}" -o "${tmp_path}"

if command -v sha256sum >/dev/null 2>&1; then
  actual_sha256="$(sha256sum "${tmp_path}" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  actual_sha256="$(shasum -a 256 "${tmp_path}" | awk '{print $1}')"
else
  echo "Error: neither sha256sum nor shasum found" >&2
  exit 1
fi

if [[ "${actual_sha256}" != "${EXPECTED_SHA256}" ]]; then
  echo "SHA-256 mismatch!" >&2
  echo "  expected: ${EXPECTED_SHA256}" >&2
  echo "  actual:   ${actual_sha256}" >&2
  exit 1
fi

mv "${tmp_path}" "${OUT_PATH}"
echo "Verified ${OUT_PATH} (${actual_sha256})"
