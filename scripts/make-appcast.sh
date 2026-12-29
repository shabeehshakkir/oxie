#!/usr/bin/env bash
# Writes dist/appcast.xml, which tells installed copies of Oxie about the disk image in dist.
# Needs the private update key in SPARKLE_PRIVATE_KEY.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="$("${ROOT_DIR}/scripts/version.sh")"
INFO="${ROOT_DIR}/dist/Oxie.app/Contents/Info.plist"
DMG="${ROOT_DIR}/dist/Oxie-${VERSION}.dmg"
FEED="${ROOT_DIR}/dist/appcast.xml"
SIGN="${ROOT_DIR}/vendor/sparkle/bin/sign_update"
URL="${DOWNLOAD_URL:-https://github.com/shabeehshakkir/oxie/releases/download/v${VERSION}}"

if [[ -z "${SPARKLE_PRIVATE_KEY:-}" ]]; then
  echo "There is no update key. Run scripts/setup-update-key.sh once." >&2
  exit 1
fi

SIGNATURE="$(printf '%s' "${SPARKLE_PRIVATE_KEY}" | "${SIGN}" --ed-key-file - -p "${DMG}")"
# An update signed with another key than the app expects would never install.
swift "${ROOT_DIR}/scripts/check-signature.swift" "${DMG}" "${SIGNATURE}" \
  "$(plutil -extract SUPublicEDKey raw "${INFO}")"

cat > "${FEED}" <<EOF
<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
  <channel>
    <title>Oxie</title>
    <item>
      <title>Oxie ${VERSION}</title>
      <pubDate>$(LC_ALL=C date -u '+%a, %d %b %Y %H:%M:%S +0000')</pubDate>
      <sparkle:version>$(plutil -extract CFBundleVersion raw "${INFO}")</sparkle:version>
      <sparkle:shortVersionString>${VERSION}</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>$(plutil -extract LSMinimumSystemVersion raw "${INFO}")</sparkle:minimumSystemVersion>
      <sparkle:fullReleaseNotesLink>https://github.com/shabeehshakkir/oxie/releases</sparkle:fullReleaseNotesLink>
      <enclosure url="${URL}/Oxie-${VERSION}.dmg" length="$(stat -f %z "${DMG}")" type="application/octet-stream" sparkle:edSignature="${SIGNATURE}"/>
    </item>
  </channel>
</rss>
EOF
printf '%s' "${SPARKLE_PRIVATE_KEY}" | "${SIGN}" --ed-key-file - "${FEED}"
