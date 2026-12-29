# Implementation Plan: Oxie Phase 1

## Overview
Build Oxie in `/Users/shabeehshakkir/Projects/oxie` as a pure-Rust, Cargo-built, self-contained macOS `.app` bundle (`Oxie.app`) using AppKit (`objc2-app-kit`), Metal (`objc2-metal` + `objc2-quartz-core`), and bundled PDFium (`bblanchon/pdfium-binaries`) behind a clean `PdfEngine` trait.

## Architecture Decisions
1. **PDFium behind `PdfEngine` trait**: Gives reliable rendering of real-world PDFs now while preserving a clean boundary for future backends or pure-Rust tooling.
2. **Runtime-compiled Metal shaders**: Compiles `oxie.metal` via `MTLDevice::newLibraryWithSource_options_error` so builds never need full Xcode or `xcrun metal`.
3. **Dual-tier LRU cache + single-owner worker**: Respects PDFium thread safety, prevents blank white flashes during fast scroll/zoom via overview fallback, bounds CPU/GPU RAM, and cancels stale render jobs via `AtomicU64` epoch.
4. **Zero-copy `memmap2` loading**: Avoids copying large PDFs into heap memory; enforces strict drop order so `FPDF_DOCUMENT` closes before the mapping drops.
5. **Typed coordinate spaces**: Separates bottom-up PDF points, top-down page points, document canvas points, and pixel sizes to eliminate Y-flip bugs.

## Milestones
- Milestone 1: Scaffolding, specs, PDFium fetch, `oxie-core`, `oxie-pdfium`.
- Milestone 2: `oxie-cache`, `oxie-search`, `oxie-renderer`.
- Milestone 3: `oxie-macos`, `scripts/bundle-macos.sh`, end-to-end verification.

## Risks and Mitigations
| Risk | Impact | Mitigation |
| --- | --- | --- |
| `FPDF_RenderPageBitmapWithMatrix` orientation mismatch | High | Verify C signatures from extracted headers and assert 4-colored-corner tile pixels in tests |
| `objc2` 0.6 macro/API differences on macOS 27.2 SDK | Med | Keep AppKit shell minimal, use `define_class!`, verify incrementally with `cargo check` |
| PDFium thread safety | High | Route all `FPDF_*` calls through one dedicated worker thread |
| Memory growth on huge PDFs | Med | Bounded LRU tile + overview pools, buffer recycling, GCD memory pressure trimming |
