# Oxie

A fast, memory-bounded macOS PDF viewer written in Rust. Uses native AppKit (`objc2`), Metal GPU tiled rendering, and bundled PDFium behind a clean `PdfEngine` trait.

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
