# Oxie Phase 1 Todo

- [x] Step 1: Initialize repo, docs, workspace `Cargo.toml`, and fetch PDFium (`chromium/8244`)
- [x] Step 2: Implement `crates/oxie-core` with unit tests
- [x] Step 3: Implement `crates/oxie-pdfium` with synthetic PDF orientation/text/link tests
- [x] Checkpoint 1: `cargo test -p oxie-core -p oxie-pdfium` (7 passed)
- [x] Step 4: Implement `crates/oxie-cache` with budget, LRU, epoch, and priority tests
- [x] Step 5: Implement `crates/oxie-search` with query and highlight rect tests
- [x] Step 6: Implement `crates/oxie-renderer` with headless Metal shader/render tests
- [x] Checkpoint 2: `cargo test --workspace` (12 passed)
- [x] Step 7: Implement `crates/oxie-macos` app lifecycle, menus, window, tabs, drag-and-drop, memory pressure monitor
- [x] Step 8: Implement `OxiePdfView` Metal canvas, trackpad gestures, links, selection/copy
- [x] Step 9: Implement sidebar (Outline + Thumbnails) and Find bar
- [x] Step 10: Bundle `dist/Oxie.app`, verify `otool`, `codesign`, clippy, tests, and launch smoke test
