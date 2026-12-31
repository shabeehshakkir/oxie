#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PDFIUM_DYLIB="${ROOT_DIR}/vendor/pdfium/lib/libpdfium.dylib"
APP_DIR="${ROOT_DIR}/dist/Oxie.app"
CONTENTS="${APP_DIR}/Contents"
VERSION="$("${ROOT_DIR}/scripts/version.sh")"

# With --universal the app runs on both Apple silicon and Intel Macs.
UNIVERSAL=0
if [[ "${1:-}" == "--universal" ]]; then
  UNIVERSAL=1
fi
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"

if [[ "${UNIVERSAL}" -eq 1 ]]; then
  "${ROOT_DIR}/scripts/fetch-pdfium.sh" --universal
elif [[ ! -f "${PDFIUM_DYLIB}" ]]; then
  echo "PDFium not found; fetching..."
  "${ROOT_DIR}/scripts/fetch-pdfium.sh"
fi

"${ROOT_DIR}/scripts/fetch-sparkle.sh"

echo "Building oxie-macos ${VERSION} (release)..."
BUILD=(cargo build --release --locked -p oxie-macos --manifest-path "${ROOT_DIR}/Cargo.toml")
BINARIES=("${ROOT_DIR}/target/release/oxie")
if [[ "${UNIVERSAL}" -eq 1 ]]; then
  BUILD+=(--target aarch64-apple-darwin --target x86_64-apple-darwin)
  BINARIES=("${ROOT_DIR}"/target/{aarch64,x86_64}-apple-darwin/release/oxie)
fi
"${BUILD[@]}"

rm -rf "${APP_DIR}"
mkdir -p "${CONTENTS}/MacOS" "${CONTENTS}/Frameworks" "${CONTENTS}/Resources"

lipo -create "${BINARIES[@]}" -output "${CONTENTS}/MacOS/oxie"
cp "${PDFIUM_DYLIB}" "${CONTENTS}/Frameworks/libpdfium.dylib"
cp "${ROOT_DIR}/crates/oxie-macos/resources/Info.plist" "${CONTENTS}/Info.plist"
plutil -replace CFBundleShortVersionString -string "${VERSION}" "${CONTENTS}/Info.plist"
plutil -replace CFBundleVersion -string "$(git -C "${ROOT_DIR}" rev-list --count HEAD 2>/dev/null || echo 1)" "${CONTENTS}/Info.plist"
# The About window shows the day of the release.
plutil -insert OxieReleaseDate -string "$(git -C "${ROOT_DIR}" log -1 --format=%cs 2>/dev/null || date +%F)" "${CONTENTS}/Info.plist"
# PDFium and the libraries in it ask for their licences to be passed on.
"${ROOT_DIR}/scripts/build-ask.sh" "${CONTENTS}/Frameworks/libOxieAsk.dylib"
mkdir -p "${CONTENTS}/Resources/Licenses"
cp "${ROOT_DIR}/vendor/pdfium/LICENSE" "${CONTENTS}/Resources/Licenses/PDFium.txt"
cp -R "${ROOT_DIR}/vendor/pdfium/licenses/." "${CONTENTS}/Resources/Licenses/"

echo "Generating Oxie.icns..."
python3 "${ROOT_DIR}/scripts/make-icon.py" "${CONTENTS}/Resources/Oxie.icns"

# Sparkle's services are only for sandboxed apps.
SPARKLE="${CONTENTS}/Frameworks/Sparkle.framework"
ditto "${ROOT_DIR}/vendor/sparkle/Sparkle.framework" "${SPARKLE}"
rm -rf "${SPARKLE}/XPCServices" "${SPARKLE}/Versions/B/"{XPCServices,Headers,PrivateHeaders,Modules} \
  "${SPARKLE}/"{Headers,PrivateHeaders,Modules}
cp "${ROOT_DIR}/vendor/sparkle/LICENSE" "${CONTENTS}/Resources/Licenses/Sparkle.txt"

install_name_tool -id @rpath/libpdfium.dylib "${CONTENTS}/Frameworks/libpdfium.dylib"

echo "Ad-hoc signing Oxie.app..."
for part in "${SPARKLE}/Versions/B/Autoupdate" "${SPARKLE}/Versions/B/Updater.app" "${SPARKLE}" \
  "${CONTENTS}/Frameworks/libpdfium.dylib" "${CONTENTS}/Frameworks/libOxieAsk.dylib" "${APP_DIR}"; do
  codesign --force --sign - "${part}"
done

echo "Verifying binary links..."
otool -L "${CONTENTS}/MacOS/oxie"
echo "Verifying signature..."
codesign --verify --deep --strict "${APP_DIR}"

echo "Built self-contained bundle: ${APP_DIR}"
