#!/usr/bin/env bash
# Run once: makes the key that signs updates. The private key stays in your Keychain and goes to
# GitHub as an encrypted secret. The public key is written into the app's Info.plist.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KEYS="${ROOT_DIR}/vendor/sparkle/bin/generate_keys"
ACCOUNT="dev.oxie.pdfviewer"
INFO="${ROOT_DIR}/crates/oxie-macos/resources/Info.plist"

"${ROOT_DIR}/scripts/fetch-sparkle.sh"
"${KEYS}" --account "${ACCOUNT}" > /dev/null
PUBLIC="$("${KEYS}" --account "${ACCOUNT}" -p)"

TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT
"${KEYS}" --account "${ACCOUNT}" -x "${TMP}/key" > /dev/null
(cd "${ROOT_DIR}" && gh secret set SPARKLE_PRIVATE_KEY < "${TMP}/key")

plutil -replace SUPublicEDKey -string "${PUBLIC}" "${INFO}"
echo "Done. Updates are signed from now on. Keep your Keychain backed up: without this key,"
echo "installed copies of Oxie cannot be updated."
