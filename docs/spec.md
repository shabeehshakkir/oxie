# Spec: Oxie Phase 1 (macOS PDF Viewer)

## Objective
Build Oxie, a fast, memory-bounded, native-feeling macOS PDF viewer written in Rust. Phase 1 delivers a daily-driver viewer bundled as a self-contained `Oxie.app` with zero Xcode requirement. Core engine boundaries include clean seams so Phase 2+ editing features (markup, page manipulation, forms, in-place editing) can plug in without rewriting the viewer.

## Tech Stack
- Language: Rust (edition 2024, workspace resolver 2)
- PDF engine: PDFium (`bblanchon/pdfium-binaries` pinned to `chromium/8244`), loaded dynamically via `libloading` and bundled inside `Oxie.app/Contents/Frameworks/libpdfium.dylib`
- File I/O: zero-copy `memmap2`
- macOS UI & integration: `objc2` 0.6, `objc2-foundation` 0.3, `objc2-app-kit` 0.3, `objc2-quartz-core` 0.3, `objc2-core-foundation` 0.3, `objc2-core-graphics` 0.3, `dispatch2` 0.3, `block2` 0.6
- GPU rendering: `objc2-metal` 0.3 with runtime-compiled MSL shaders (`MTLDevice::newLibraryWithSource_options_error`, no `xcrun metal` dependency)
- Concurrency & utilities: `crossbeam-channel`, `parking_lot`, `thiserror`, `tracing`, `tracing-subscriber`

## Commands
- Fetch PDFium binary: `./scripts/fetch-pdfium.sh` (pass `--universal` for x64 + arm64 universal dylib)
- Test all crates: `cargo test --workspace`
- Lint: `cargo clippy --workspace --all-targets`
- Run viewer locally: `cargo run -p oxie-macos -- /path/to/file.pdf`
- Build self-contained app bundle: `./scripts/bundle-macos.sh`
- Verify app bundle signature: `codesign --verify --deep --strict dist/Oxie.app`

## Project Structure
- `crates/oxie-core` -> Domain types, coordinate spaces, `PdfEngine` and `DocumentMutator` traits, `LayoutEngine`, `TileKey` / `ZoomBucket` planner, `ViewportState`
- `crates/oxie-pdfium` -> Dynamic `libpdfium.dylib` loader, mmap document session, BGRA8 tile rasterizer (`FPDF_RenderPageBitmapWithMatrix`), text extraction, outline, links
- `crates/oxie-cache` -> Recycled 512x512 tile buffer pool, byte-budgeted dual-tier LRU cache (overview + tile tiers), priority single-owner PDFium worker scheduler with `AtomicU64` epoch cancellation
- `crates/oxie-search` -> Incremental per-page text index and search returning exact `PageRect` highlight ranges
- `crates/oxie-renderer` -> Metal renderer, runtime-compiled `oxie.metal` shaders, `MTLTextureType::Type2DArray` tile and overview pools, analytical page shadows, GPU reading themes, selection/search overlay quads
- `crates/oxie-macos` -> AppKit shell (`oxie` binary): app delegate, menus, native tabbed window, unified toolbar, vibrant sidebar (Outline and Thumbnails), Find bar, Metal-backed flipped `NSView` with trackpad gestures
- `scripts/` -> `fetch-pdfium.sh`, `bundle-macos.sh`
- `docs/` -> `intent.md`, `spec.md`
- `tasks/` -> `plan.md`, `todo.md`

## Code Style
- Edition 2024 Rust, small focused modules, explicit newtypes for coordinate spaces so bottom-up PDF points cannot be mixed with top-down page or document points.
- Example:
```rust
/// Convert a bottom-up PDF point (origin bottom-left, +Y up) into a top-down page point.
pub fn pdf_to_page_point(pt: PdfPoint, page_height_pt: f32) -> PagePoint {
    PagePoint::new(pt.x, page_height_pt - pt.y)
}
```
- Keep all `unsafe` confined to `oxie-pdfium`, `oxie-renderer` Metal FFI boundaries, and `oxie-macos` `objc2` boundaries.
- Document every `SAFETY:` invariant next to `unsafe` blocks.
- Use plain, direct wording in comments, docs, and UI labels.

## Testing Strategy
- `oxie-core`: unit tests for coordinate transforms, all 4 layout modes, `O(log N)` binary-search visibility on 5,000-page layout, zoom-at-cursor invariance, zoom-bucket quantization, tile grid coverage, text selection rect coalescing.
- `oxie-pdfium`: synthetic 3-page PDF integration tests verifying mmap open, metadata, outline, links, text bounding boxes, and 4-colored-corner tile pixel orientation (`FS_MATRIX` proof).
- `oxie-cache`: unit tests for byte-budget LRU eviction, buffer pool reuse, memory-pressure trimming, epoch cancellation, priority ordering.
- `oxie-search`: unit tests for case-insensitive, case-sensitive, whole-word, multi-page ordering, exact highlight rects.
- `oxie-renderer`: headless Metal integration test compiling `oxie.metal` at runtime, uploading a BGRA8 tile to a `Type2DArray` slice, rendering to an offscreen texture, reading pixels back, and confirming Normal vs SmartDark output.
- `oxie-macos`: release bundle verification (`otool -L`, `codesign --verify --deep --strict`) plus headless launch smoke test against a generated multi-page PDF.

## Boundaries
- Always: Keep PDFium calls strictly single-threaded inside the worker; keep `Mmap` alive strictly longer than `FPDF_DOCUMENT`; never invoke `xcrun metal`; keep tests green before finishing milestones.
- Ask first: Adding major new external dependencies, changing bundle identifier or minimum macOS version, adding Phase 2 editing features into Phase 1.
- Never: Commit `vendor/pdfium/` binaries or `dist/Oxie.app`, bypass PDFium safety guards, silently swallow corrupt-file or FFI errors.

## Success Criteria
1. `cargo test --workspace` passes including PDFium pixel orientation tests and headless Metal shader/render tests.
2. `cargo clippy --workspace --all-targets` completes cleanly.
3. `./scripts/bundle-macos.sh` produces a self-contained, ad-hoc signed `dist/Oxie.app` linking only Apple system frameworks plus bundled `@rpath/libpdfium.dylib`.
4. Launching `dist/Oxie.app/Contents/MacOS/oxie <pdf>` opens the window with zero crashes, zero Metal compilation errors, and zero AppKit exceptions.
5. Scrolling and zoom use overview fallback + tiled HiDPI rendering with bounded LRU cache budgets (32 MB overview, 192 MB tile default) and memory-pressure trimming.

## Open Questions
- None blocking Phase 1. Code signing with a Developer ID certificate and notarization can be added when preparing public releases.
