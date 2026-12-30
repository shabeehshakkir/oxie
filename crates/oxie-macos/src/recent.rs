//! Recently opened PDFs, with a small picture of each first page, in Application Support.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RECENT: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFile {
    pub path: PathBuf,
    /// Seconds since 1970. Lists from older versions have no date.
    pub opened: Option<u64>,
}

pub fn support_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library").join("Application Support").join("Oxie"))
}

fn store_path() -> Option<PathBuf> {
    Some(support_dir()?.join("recent.txt"))
}

pub fn load_recent() -> Vec<RecentFile> {
    store_path().map(|file| load_recent_from(&file)).unwrap_or_default()
}

pub fn record_recent(path: &Path) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).ok();
    if let Some(file) = store_path() {
        record_recent_in(&file, path, now);
        tidy_covers();
    }
}

pub fn forget_recent(path: &Path) {
    if let Some(file) = store_path() {
        let mut list = load_recent_from(&file);
        list.retain(|r| r.path != path);
        write_recent(&file, &list);
        tidy_covers();
    }
}

pub fn clear_recent() {
    if let Some(file) = store_path() {
        let _ = fs::remove_file(file);
        tidy_covers();
    }
}

fn covers_dir() -> Option<PathBuf> {
    Some(support_dir()?.join("covers"))
}

/// Where the picture of a file's first page is kept.
pub fn cover_path(path: &Path) -> Option<PathBuf> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Some(covers_dir()?.join(format!("{:016x}.png", path_hash(&path))))
}

/// FNV-1a, because file names made from it have to stay the same between versions of the app.
pub fn path_hash(path: &Path) -> u64 {
    path.to_string_lossy().bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Keep `png` as the picture for `path`. It shows what is in the document, so only this user
/// may read it.
pub fn save_cover(path: &Path, png: &[u8]) {
    let (Some(dir), Some(file)) = (covers_dir(), cover_path(path)) else { return };
    let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
    if let Ok(mut out) = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(file) {
        let _ = out.write_all(png);
    }
}

/// Delete the pictures and the text of files that are no longer listed.
fn tidy_covers() {
    crate::kept_text::tidy(&load_recent());
    let Some(entries) = covers_dir().and_then(|d| fs::read_dir(d).ok()) else { return };
    let kept: Vec<_> = load_recent().iter().filter_map(|r| cover_path(&r.path)).collect();
    for entry in entries.flatten() {
        if !kept.contains(&entry.path()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Format parent directory for UI display, replacing `$HOME` with `~`.
pub fn display_parent(path: &Path) -> String {
    let parent = path.parent().unwrap_or(path);
    let raw = parent.to_string_lossy();
    if let Ok(home) = std::env::var("HOME")
        && let Some(rest) = raw.strip_prefix(&home)
    {
        if rest.is_empty() {
            return "~".to_string();
        }
        return format!("~{rest}");
    }
    raw.to_string()
}

/// One file per line: its path, then a tab and the time it was opened.
pub fn load_recent_from(file: &Path) -> Vec<RecentFile> {
    let Ok(text) = fs::read_to_string(file) else {
        return Vec::new();
    };
    let mut out: Vec<RecentFile> = Vec::new();
    for line in text.lines() {
        let (path, opened) = match line.rsplit_once('\t') {
            Some((path, time)) if time.parse::<u64>().is_ok() => (path, time.parse().ok()),
            _ => (line, None),
        };
        let path = PathBuf::from(path.trim());
        if path.exists() && !out.iter().any(|r| r.path == path) {
            out.push(RecentFile { path, opened });
        }
        if out.len() >= MAX_RECENT {
            break;
        }
    }
    out
}

pub fn record_recent_in(file: &Path, path: &Path, opened: Option<u64>) {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut list = load_recent_from(file);
    list.retain(|r| r.path != path);
    list.insert(0, RecentFile { path, opened });
    list.truncate(MAX_RECENT);
    write_recent(file, &list);
}

fn write_recent(file: &Path, list: &[RecentFile]) {
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let lines = list.iter().map(|r| match r.opened {
        Some(time) => format!("{}\t{time}", r.path.display()),
        None => r.path.display().to_string(),
    });
    let _ = fs::write(file, lines.collect::<Vec<_>>().join("\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_dedups_caps_and_filters_missing() {
        let dir = std::env::temp_dir().join(format!("oxie_recent_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let store = dir.join("recent.txt");

        let mut files = Vec::new();
        for i in 0..15 {
            let f = dir.join(format!("doc_{i}.pdf"));
            fs::write(&f, b"%PDF-1.4").unwrap();
            files.push(f);
        }

        for f in &files {
            record_recent_in(&store, f, Some(7));
        }
        // Re-record an older file: it should move to index 0 without duplicating.
        record_recent_in(&store, &files[5], None);
        let list = load_recent_from(&store);
        assert_eq!(list.len(), MAX_RECENT);
        assert_eq!(list[0].path, fs::canonicalize(&files[5]).unwrap());
        assert_eq!((list[0].opened, list[1].opened), (None, Some(7)));
        assert_eq!(
            list.iter()
                .filter(|r| r.path == fs::canonicalize(&files[5]).unwrap())
                .count(),
            1
        );

        // Removing a file filters it out on load.
        fs::remove_file(&files[5]).unwrap();
        let after = load_recent_from(&store);
        assert!(!after.iter().any(|r| r.path.ends_with("doc_5.pdf")));

        let _ = fs::remove_dir_all(&dir);
    }
}
