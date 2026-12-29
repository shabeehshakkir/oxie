# Oxie Intent

- Outcome: A standalone, fast macOS PDF viewer (`Oxie.app`) written in Rust with clean modular architecture, tight memory and CPU budgets, and native macOS feel, built as the base for Acrobat-class editing in later phases.
- User: Personal daily driver on Mac first, structured cleanly and permissively licensed so it can be open-sourced later.
- Why now: Preview and Adobe Acrobat feel slow, heavy on RAM, or clunky for daily PDF reading and work.
- Success: Opens large PDFs near-instantly, scrolls and pinch-zooms smoothly at 60/120Hz with bounded RAM (LRU tile cache, priority worker queue, epoch cancellation), and covers daily viewing needs (tabs, continuous/single/spread layouts, thumbnails, outline, full-text search, text selection and copy, links, reading themes, Finder and drag-and-drop open).
- Constraint: Pure Rust codebase (Cargo-built, no Xcode required), Metal GPU rendering with `objc2` macOS bindings, PDFium wrapped behind a clean `PdfEngine` trait and bundled inside a self-contained `Oxie.app` that runs on any Mac (Apple Silicon first, universal-ready).
- Out of scope (Phase 1): Annotations and markup, page manipulation (merge/split/reorder), AcroForms, in-place text/image editing, OCR, redaction, digital signatures, cloud sync. Core engine and command boundaries leave clean seams for Phase 2+.
