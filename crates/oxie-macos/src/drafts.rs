//! Unsaved edits, kept on the side until they are saved or thrown away, so that a crash or an
//! empty battery does not lose them. The PDF itself only changes when the user saves.

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::kept_text::Stamp;
use crate::moved;
use crate::recent::{path_hash, support_dir};
use crate::signature_store::write_private;

/// Edits whose PDF is gone are given up after this long.
const KEEP_LOST: Duration = Duration::from_secs(30 * 24 * 3600);
/// Bringing edits back this often without success means that they may be the problem.
const MAX_TRIES: u32 = 2;

#[derive(Debug, PartialEq)]
pub struct Draft {
    pub file: PathBuf,
    /// The PDF is as it was when the edits were made, and they did not cause trouble.
    pub fits: bool,
}

pub struct Drafts(PathBuf);

/// Those of the user.
pub fn all() -> Option<Drafts> {
    Some(Drafts(support_dir()?.join("unsaved")))
}

/// Those kept in this support folder.
pub fn beside(support: &Path) -> Drafts {
    Drafts(support.join("unsaved"))
}

impl Drafts {
    /// Where the edited version of `path` goes.
    pub fn file_for(&self, path: &Path) -> PathBuf {
        // By its folder, because the name has to come out the same once the PDF is gone.
        let real = path.parent().and_then(|p| fs::canonicalize(p).ok()).zip(path.file_name());
        let path = real.map_or_else(|| path.to_path_buf(), |(folder, name)| folder.join(name));
        self.0.join(format!("{:016x}.pdf", path_hash(&path)))
    }

    pub fn prepare(&self) -> bool {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.0).is_ok()
    }

    /// The edited version was written. Only now does it count.
    pub fn note(&self, path: &Path, stamp: Stamp) {
        self.write_note(path, stamp, 0);
    }

    fn write_note(&self, path: &Path, stamp: Stamp, tries: u32) {
        let text = format!("{}\n{tries}\n{}", stamp.to_hex(), path.to_string_lossy());
        if let Err(e) = write_private(&self.file_for(path).with_extension("txt"), text.as_bytes()) {
            tracing::warn!("Could not keep unsaved edits: {e}");
        }
    }

    /// The edits were saved, undone or thrown away.
    pub fn forget(&self, path: &Path) {
        let file = self.file_for(path);
        let _ = fs::remove_file(file.with_extension("txt"));
        let _ = fs::remove_file(file);
    }

    /// Edits to bring back into `path`, which counts as a try.
    pub fn take(&self, path: &Path) -> Option<Draft> {
        let file = self.file_for(path);
        let (stamp, tries, _) = read_note(&file.with_extension("txt"))?;
        if !file.is_file() {
            return None;
        }
        let fits = Stamp::of(path).is_some_and(|s| s.to_hex() == stamp) && tries < MAX_TRIES;
        let text = format!("{stamp}\n{}\n{}", tries + 1, path.to_string_lossy());
        let _ = write_private(&file.with_extension("txt"), text.as_bytes());
        Some(Draft { file, fits })
    }

    /// The PDF was moved to `new`. Its edits go along if they are certain to belong to it.
    pub fn follow(&self, old: &Path, new: &Path) -> bool {
        self.bring(&self.file_for(old), new)
    }

    fn bring(&self, file: &Path, new: &Path) -> bool {
        let Some((stamp, tries, _)) = read_note(&file.with_extension("txt")) else { return false };
        let target = self.file_for(new);
        let fits = Stamp::of(new).is_some_and(|s| s.to_hex() == stamp);
        if !fits || !file.is_file() || target.exists() || target.with_extension("txt").exists() {
            return false;
        }
        // The old ones go only when the new ones are complete.
        let text = format!("{stamp}\n{tries}\n{}", new.to_string_lossy());
        if (fs::hard_link(file, &target).is_err() && fs::copy(file, &target).is_err())
            || write_private(&target.with_extension("txt"), text.as_bytes()).is_err()
        {
            let _ = fs::remove_file(target);
            return false;
        }
        let _ = fs::remove_file(file.with_extension("txt"));
        let _ = fs::remove_file(file);
        true
    }

    /// Where a PDF with edits was moved to.
    fn moved(&self, path: &Path) -> Option<PathBuf> {
        moved::look_for(self.0.parent()?, &[path.to_path_buf()]).to(path)
    }

    /// PDFs that were left with unsaved edits. Forgets what is of no use any more.
    pub fn waiting(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let file = entry.path();
            if file.extension().is_none_or(|e| e != "pdf") {
                // A note without edits, or a file that was never finished.
                if !file.with_extension("pdf").is_file() || file.extension().is_none_or(|e| e != "txt") {
                    let _ = fs::remove_file(&file);
                }
                continue;
            }
            match read_note(&file.with_extension("txt")) {
                Some((_, tries, path)) if path.is_file() => {
                    if tries < MAX_TRIES {
                        found.push(path);
                    }
                }
                Some((_, tries, path)) => {
                    if let Some(new) = self.moved(&path)
                        && self.bring(&file, &new)
                    {
                        if tries < MAX_TRIES {
                            found.push(new);
                        }
                        continue;
                    }
                    let age = entry.metadata().ok().and_then(|m| m.modified().ok()?.elapsed().ok());
                    if age.is_some_and(|a| a > KEEP_LOST) {
                        let _ = fs::remove_file(file.with_extension("txt"));
                        let _ = fs::remove_file(&file);
                    }
                }
                None => {
                    let _ = fs::remove_file(&file);
                }
            }
        }
        found
    }
}

fn read_note(file: &Path) -> Option<(String, u32, PathBuf)> {
    let text = fs::read_to_string(file).ok()?;
    let mut parts = text.splitn(3, '\n');
    Some((parts.next()?.to_string(), parts.next()?.parse().ok()?, PathBuf::from(parts.next()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_come_back_until_they_are_saved() {
        let dir = std::env::temp_dir().join(format!("oxie-drafts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let drafts = Drafts(dir.join("unsaved"));
        assert!(drafts.prepare());
        let pdf = dir.join("a report.pdf");
        fs::write(&pdf, "original").unwrap();
        let stamp = Stamp::of(&pdf).unwrap();
        let file = drafts.file_for(&pdf);

        // Written but never finished: of no use, and cleared away.
        fs::write(&file, "edited").unwrap();
        assert_eq!(drafts.take(&pdf), None);
        assert!(drafts.waiting().is_empty());
        assert!(!file.exists());

        fs::write(&file, "edited").unwrap();
        drafts.note(&pdf, stamp);
        assert_eq!(drafts.waiting(), std::slice::from_ref(&pdf));
        assert_eq!(drafts.take(&pdf), Some(Draft { file: file.clone(), fits: true }));
        assert_eq!(drafts.take(&pdf), Some(Draft { file: file.clone(), fits: true }));
        // It keeps going wrong, so the user is asked, and Oxie opens without it.
        assert_eq!(drafts.take(&pdf), Some(Draft { file: file.clone(), fits: false }));
        assert!(drafts.waiting().is_empty());

        // The PDF was changed by something else in the meantime.
        drafts.note(&pdf, stamp);
        fs::write(&pdf, "changed since").unwrap();
        assert_eq!(drafts.take(&pdf).map(|d| d.fits), Some(false));

        // The PDF is away, perhaps with its disk.
        drafts.note(&pdf, stamp);
        fs::remove_file(&pdf).unwrap();
        assert!(drafts.waiting().is_empty());
        assert!(file.exists());

        drafts.forget(&pdf);
        assert_eq!(fs::read_dir(dir.join("unsaved")).unwrap().count(), 0);
        fs::remove_dir_all(dir).unwrap();
    }
}
