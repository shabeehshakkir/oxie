#!/usr/bin/env bash
# Builds the library that talks to Apple's on-device model, which only Apple silicon Macs have.
# usage: build-ask.sh <output.dylib>
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# FoundationModels is missing before macOS 26, where this must still load without harm.
xcrun swiftc -O -swift-version 6 -parse-as-library -emit-library -module-name OxieAsk \
  -target arm64-apple-macosx13.0 -sdk "$(xcrun --sdk macosx --show-sdk-path)" \
  -Xlinker -weak_framework -Xlinker FoundationModels \
  -Xlinker -install_name -Xlinker @rpath/libOxieAsk.dylib \
  "${ROOT_DIR}/swift/OxieAsk.swift" -o "$1"
