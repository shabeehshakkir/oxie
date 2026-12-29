#!/usr/bin/env bash
# Packs dist/Oxie.app into a disk image with a link to Applications.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NAME="Oxie-$("${ROOT_DIR}/scripts/version.sh").dmg"
STAGE="$(mktemp -d)"
trap 'rm -rf "${STAGE}"' EXIT

ditto "${ROOT_DIR}/dist/Oxie.app" "${STAGE}/Oxie.app"
ln -s /Applications "${STAGE}/Applications"
cd "${ROOT_DIR}/dist"
hdiutil create -volname Oxie -srcfolder "${STAGE}" -format UDZO -ov "${NAME}"
shasum -a 256 "${NAME}" > "${NAME}.sha256"
