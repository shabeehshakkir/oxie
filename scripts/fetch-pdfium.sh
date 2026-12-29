#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PDFIUM_TAG="${PDFIUM_TAG:-chromium/8244}"
OUT_DIR="${ROOT_DIR}/vendor/pdfium"

UNIVERSAL=0
if [[ "${1:-}" == "--universal" ]]; then
  UNIVERSAL=1
fi

if [[ "${UNIVERSAL}" -eq 1 ]]; then
  ASSET="pdfium-mac-univ.tgz"
else
  ARCH="$(uname -m)"
  case "${ARCH}" in
    arm64) ASSET="pdfium-mac-arm64.tgz" ;;
    x86_64) ASSET="pdfium-mac-x64.tgz" ;;
    *)
      echo "Unsupported macOS architecture: ${ARCH}" >&2
      exit 1
      ;;
  esac
fi

ENCODED_TAG="${PDFIUM_TAG//\//%2F}"
URL="https://github.com/bblanchon/pdfium-binaries/releases/download/${ENCODED_TAG}/${ASSET}"

mkdir -p "${OUT_DIR}"
TMP_TGZ="$(mktemp "${TMPDIR:-/tmp}/pdfium.XXXXXX.tgz")"
trap 'rm -f "${TMP_TGZ}"' EXIT

echo "Downloading ${URL}"
curl -fL --retry 3 -o "${TMP_TGZ}" "${URL}"

rm -rf "${OUT_DIR}/lib" "${OUT_DIR}/include"
tar -xzf "${TMP_TGZ}" -C "${OUT_DIR}"

if [[ ! -f "${OUT_DIR}/lib/libpdfium.dylib" ]]; then
  echo "Expected ${OUT_DIR}/lib/libpdfium.dylib after extraction" >&2
  exit 1
fi

file "${OUT_DIR}/lib/libpdfium.dylib"
echo "PDFium ${PDFIUM_TAG} (${ASSET}) installed in ${OUT_DIR}"
