#!/usr/bin/env bash
# Prints the app's version, which is set in Cargo.toml.
set -euo pipefail
sed -n 's/^version = "\(.*\)"$/\1/p' "$(dirname "${BASH_SOURCE[0]}")/../Cargo.toml" | head -1
