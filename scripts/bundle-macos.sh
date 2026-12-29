#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PDFIUM_DYLIB="${ROOT_DIR}/vendor/pdfium/lib/libpdfium.dylib"
APP_DIR="${ROOT_DIR}/dist/Oxie.app"
CONTENTS="${APP_DIR}/Contents"

if [[ ! -f "${PDFIUM_DYLIB}" ]]; then
  echo "PDFium not found; fetching..."
  "${ROOT_DIR}/scripts/fetch-pdfium.sh"
fi

echo "Building oxie-macos (release)..."
cargo build --release -p oxie-macos --manifest-path "${ROOT_DIR}/Cargo.toml"

rm -rf "${APP_DIR}"
mkdir -p "${CONTENTS}/MacOS" "${CONTENTS}/Frameworks" "${CONTENTS}/Resources"

cp "${ROOT_DIR}/target/release/oxie" "${CONTENTS}/MacOS/oxie"
cp "${PDFIUM_DYLIB}" "${CONTENTS}/Frameworks/libpdfium.dylib"
cp "${ROOT_DIR}/crates/oxie-macos/resources/Info.plist" "${CONTENTS}/Info.plist"

echo "Generating Oxie.icns..."
python3 "${ROOT_DIR}/scripts/make-icon.py" "${CONTENTS}/Resources/Oxie.icns"

install_name_tool -id @rpath/libpdfium.dylib "${CONTENTS}/Frameworks/libpdfium.dylib"

echo "Ad-hoc signing Oxie.app..."
codesign --force --deep --sign - "${APP_DIR}"

echo "Verifying binary links..."
otool -L "${CONTENTS}/MacOS/oxie"
echo "Verifying signature..."
codesign --verify --deep --strict "${APP_DIR}"

echo "Built self-contained bundle: ${APP_DIR}"
