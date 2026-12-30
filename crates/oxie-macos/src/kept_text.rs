//! The text of the PDFs opened last, so that it need not be read again. It goes when the list of
//! recent PDFs is cleared, and PDFs with a password are never kept.

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use oxie_search::DocumentSearchIndex;

use crate::recent::{RecentFile, path_hash, support_dir};
use crate::signature_store::write_private;

const VERSION: &[u8; 8] = b"oxietxt1";

/// Tells one version of a file from the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp([u8; 16]);

impl Stamp {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos() as u64;
        let mut stamp = [0; 16];
        stamp[..8].copy_from_slice(&meta.len().to_le_bytes());
        stamp[8..].copy_from_slice(&modified.to_le_bytes());
        Some(Self(stamp))
    }

    pub fn to_hex(self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

fn dir() -> Option<PathBuf> {
    Some(support_dir()?.join("page-text"))
}

fn file_for(path: &Path) -> Option<PathBuf> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Some(dir()?.join(format!("{:016x}.bin", path_hash(&path))))
}

pub fn load(path: &Path, stamp: Stamp, pages: u32) -> Option<DocumentSearchIndex> {
    let bytes = fs::read(file_for(path)?).ok()?;
    let rest = bytes.strip_prefix(VERSION)?.strip_prefix(&stamp.0)?;
    DocumentSearchIndex::from_file(rest, pages)
}

/// Keep what was read of `path`, on the side.
pub fn save(path: &Path, stamp: Stamp, index: &DocumentSearchIndex) {
    let Some(file) = file_for(path) else { return };
    let (finish, path) = (index.to_file(), path.to_path_buf());
    let _ = std::thread::Builder::new().name("oxie-page-text".into()).spawn(move || {
        unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_BACKGROUND, 0) };
        let text = finish();
        // The list may have been cleared meanwhile.
        let wanted = crate::recent::load_recent().iter().any(|r| file_for(&r.path).as_ref() == Some(&file));
        if !wanted || Stamp::of(&path) != Some(stamp) {
            return;
        }
        if let Some(dir) = file.parent() {
            let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
        }
        let out = [&VERSION[..], &stamp.0, &text].concat();
        if let Err(e) = write_private(&file, &out) {
            tracing::warn!("Could not keep the text of a PDF: {e}");
        }
    });
}

/// Delete the text of PDFs that are no longer listed.
pub fn tidy(recent: &[RecentFile]) {
    let Some(entries) = dir().and_then(|d| fs::read_dir(d).ok()) else { return };
    let kept: Vec<_> = recent.iter().filter_map(|r| file_for(&r.path)).collect();
    for entry in entries.flatten() {
        if !kept.contains(&entry.path()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}
