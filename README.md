# Oxie

A fast, memory-bounded macOS PDF viewer written in Rust. Uses native AppKit (`objc2`), Metal GPU tiled rendering, and bundled PDFium behind a clean `PdfEngine` trait.

## Download

Get the disk image from the [latest release](https://github.com/shabeehshakkir/oxie/releases/latest), open it and drag Oxie to Applications. It runs on macOS 13 or later, on Apple silicon and Intel Macs.

The app is not notarized by Apple yet, so macOS stops it the first time. Open System Settings › Privacy & Security, scroll down and choose Open Anyway.

After that Oxie keeps itself up to date: it looks for a new version every few hours and installs it when you quit, or right away with the Update button. You can turn this off with Update Automatically in the Oxie menu.

## Quick start

```bash
./scripts/fetch-pdfium.sh
cargo test --workspace
cargo run -p oxie-macos -- /path/to/document.pdf
```

## Build `Oxie.app`

```bash
./scripts/bundle-macos.sh
open dist/Oxie.app
```

No Xcode installation is required; Metal shaders compile at runtime via the Metal framework.

## Release a new version

Raise `version` in `Cargo.toml`, run `cargo check` so that `Cargo.lock` follows, and push to `master`. GitHub checks the code, builds the app, signs the update and publishes the release. The key for that is made once with `scripts/setup-update-key.sh`.
