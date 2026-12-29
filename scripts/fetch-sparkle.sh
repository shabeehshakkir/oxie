#!/usr/bin/env bash
# Fetches Sparkle, which installs updates, and its signing tools.
set -euo pipefail

VERSION="2.11.1"
SHA256="d1ab0b72bb04127d1bc3c530a65521a69399149c772d18937e4b5a18a73ade98"
OUT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/vendor/sparkle"

if [[ "$(cat "${OUT_DIR}/VERSION" 2>/dev/null)" == "${VERSION}" ]]; then
  exit 0
fi
TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT
curl -fL --retry 3 -o "${TMP}/sparkle.tar.xz" \
  "https://github.com/sparkle-project/Sparkle/releases/download/${VERSION}/Sparkle-${VERSION}.tar.xz"
echo "${SHA256}  ${TMP}/sparkle.tar.xz" | shasum -a 256 -c -
rm -rf "${OUT_DIR}"
mkdir -p "${OUT_DIR}"
tar -xJf "${TMP}/sparkle.tar.xz" -C "${OUT_DIR}"
echo "${VERSION}" > "${OUT_DIR}/VERSION"
