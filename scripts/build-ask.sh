#!/usr/bin/env bash
# Builds the library that talks to Apple's on-device model and translator, for Apple silicon.
# usage: build-ask.sh <output.dylib>
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# FoundationModels and Translation are missing before macOS 26, where this must still load without harm.
xcrun swiftc -O -swift-version 6 -parse-as-library -emit-library -module-name OxieAsk \
  -target arm64-apple-macosx13.0 -sdk "$(xcrun --sdk macosx --show-sdk-path)" \
  -Xlinker -weak_framework -Xlinker FoundationModels \
  -Xlinker -weak_framework -Xlinker Translation \
  -Xlinker -install_name -Xlinker @rpath/libOxieAsk.dylib \
  "${ROOT_DIR}/swift/OxieAsk.swift" "${ROOT_DIR}/swift/OxieTranslate.swift" -o "$1"
