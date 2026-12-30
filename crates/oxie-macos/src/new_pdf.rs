//! New PDFs. Until one is saved somewhere it is a file in Oxie's own folder.

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use oxie_core::{DocumentCommand, EngineError};
use oxie_pdfium::PdfiumEngine;

use crate::recent::support_dir;

/// A page with nothing on it takes less than this, and a picture more.
const BLANK: u64 = 4096;

fn folder() -> Option<PathBuf> {
    Some(support_dir()?.join("untitled"))
}

/// Whether the user has not saved this one anywhere yet.
pub fn is_untitled(path: &Path) -> bool {
    folder().is_some_and(|f| is_in(path, &f))
}

fn is_in(path: &Path, folder: &Path) -> bool {
    let real = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    path.parent().is_some_and(|p| p == folder || real(p) == real(folder))
}

/// Whether closing this one would lose something, apart from edits to it.
pub fn has_content(path: &Path) -> bool {
    is_untitled(path) && fs::metadata(path).is_ok_and(|m| m.len() > BLANK)
}

/// Where other files that belong to this PDF should go, if that is up to its place.
pub fn home(path: &Path) -> Option<&Path> {
    path.parent().filter(|_| !is_untitled(path))
}

/// Make a PDF of the pages that `pages` adds.
pub fn create(engine: &PdfiumEngine, pages: &DocumentCommand) -> Result<PathBuf, EngineError> {
    let folder = folder().ok_or_else(|| EngineError::Edit("There is no place for a new PDF.".into()))?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let path = free_name(&folder);
    engine.create_file(pages, &path)?;
    Ok(path)
}

fn free_name(folder: &Path) -> PathBuf {
    let names = std::iter::once("Untitled.pdf".to_string()).chain((2..).map(|n| format!("Untitled {n}.pdf")));
    names.map(|n| folder.join(n)).find(|p| !p.exists()).unwrap_or_default()
}

/// It was saved elsewhere, or is not wanted.
pub fn discard(path: &Path) {
    if is_untitled(path) {
        let _ = fs::remove_file(path);
    }
}

/// Those that were open when Oxie ended without asking. Empty ones are cleared away.
pub fn left_over() -> Vec<PathBuf> {
    let Some(entries) = folder().and_then(|f| fs::read_dir(f).ok()) else { return Vec::new() };
    let edited = crate::drafts::all().map(|d| d.waiting()).unwrap_or_default();
    let mut found = Vec::new();
    for path in entries.flatten().map(|e| e.path()) {
        if edited.contains(&path) || has_content(&path) {
            found.push(path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_ones_get_names_of_their_own() {
        let dir = std::env::temp_dir().join(format!("oxie-new-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(free_name(&dir), dir.join("Untitled.pdf"));
        fs::write(dir.join("Untitled.pdf"), "x").unwrap();
        assert_eq!(free_name(&dir), dir.join("Untitled 2.pdf"));
        assert!(is_in(&dir.join("Untitled.pdf"), &dir));
        assert!(!is_in(&dir.join("deeper/Untitled.pdf"), &dir));
        fs::remove_dir_all(dir).unwrap();
    }
}
