# Oxie

A fast, memory-bounded macOS PDF viewer written in Rust. Uses native AppKit (`objc2`), Metal GPU tiled rendering, and bundled PDFium behind a clean `PdfEngine` trait.

## Download

Get the disk image from the [latest release](https://github.com/shabeehshakkir/oxie/releases/latest), open it and drag Oxie to Applications. It runs on macOS 13 or later, on Apple silicon and Intel Macs.

The app is not notarized by Apple yet, so macOS stops it the first time. Open System Settings › Privacy & Security, scroll down and choose Open Anyway.

After that Oxie keeps itself up to date: it looks for a new version when it opens and every hour, and installs it when you quit, or right away with the Update button. You can turn this off with Update Automatically in the Oxie menu.

## Research

- Rest the pointer on a citation, figure or table link to see it without leaving the page. Click to go there, and press Back to return to the line you were reading.
- Copy with Citation (⌥⌘C) copies the selected text with its source and a link back to the page.
- Tools › Citation… looks up a paper by its DOI. Only the DOI is sent, to doi.org, and you can turn this off there.
- View › Side by Side puts two PDFs next to each other.
- Ask This PDF (⌥⌘A, or ✦ in the toolbar) opens a panel beside the page that answers questions with Apple's on-device model and shows the pages it read. Nothing leaves the Mac. It needs macOS 26, Apple silicon and Apple Intelligence. Answers can be wrong, so check the pages.
- Tools › Translate Page shows the page in your language, in its own layout, by the paragraph. The bar above it switches to the original or to a panel beside the page, where a click on a paragraph shows where it stands. Formulas, code and names of sources stay as printed, and the PDF is not changed. For just a part, select text and choose Translate from its menu. It uses the translator of macOS, so nothing leaves the Mac. It needs macOS 26 and Apple silicon.
- PDFs and folders can be moved and renamed in Finder. Their groups, tags, title and reading place go along.
- Mark PDFs as Want to Read or Finished. The library button beside the bookmark puts the PDF you are reading in the library, a group, your favorites or a tag.
- Highlights and notes in your library show up in Spotlight and open at their place. Turn this off with Oxie › Show Notes in Spotlight.

## New PDFs and forms

- File › New PDF (⌘N) starts with an empty page. New PDF from Pictures… and from Clipboard make pages of pictures.
- Edit › Fields & Links puts text fields, checkboxes, choices, buttons and links on a page. Fill Blanks turns the printed lines and boxes of a page into fields.

## Saving

- Nothing is written to your PDF until you press ⌘S. File › Revert to Saved goes back to the last saved version.
- Edits you have not saved are kept on this Mac every few seconds, so they come back if Oxie or the Mac stops. Saving or choosing Don’t Save deletes them.
- Oxie follows a PDF that is moved or renamed while it is open, and asks before replacing one that another app has changed.
- File › Export As › Compressed PDF… makes a smaller copy and shows the real size of each choice before you pick one. Text stays sharp, and a password stays in place.

## Battery and memory

- On battery or in Low Power Mode, Oxie puts off reading a large library and recognizing the text of scans.
- On battery, only the pages around the one you read are read ahead. Search, Ask and the outline read the rest when you use them.
- The text of the PDFs opened last is kept, so the next time nothing has to be read again. Clearing the recent PDFs deletes it, and PDFs with a password are never kept.
- On Apple silicon, work nobody waits for runs on the efficiency cores.
- Tabs in the background give back most of their memory after a short while.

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
