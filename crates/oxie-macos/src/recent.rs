//! Persistent store of recently opened PDF paths in Application Support.

use std::fs;
use std::path::{Path, PathBuf};

const MAX_RECENT: usize = 12;

fn store_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("Oxie")
            .join("recent.txt"),
    )
}

pub fn load_recent() -> Vec<PathBuf> {
    let Some(file) = store_path() else {
        return Vec::new();
    };
    load_recent_from(&file)
}

pub fn record_recent(path: &Path) {
    let Some(file) = store_path() else {
        return;
    };
    record_recent_in(&file, path);
}

pub fn clear_recent() {
    let Some(file) = store_path() else {
        return;
    };
    let _ = fs::remove_file(file);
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

pub fn load_recent_from(file: &Path) -> Vec<PathBuf> {
    let Ok(text) = fs::read_to_string(file) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let p = PathBuf::from(trimmed);
        if p.exists() && !out.contains(&p) {
            out.push(p);
        }
        if out.len() >= MAX_RECENT {
            break;
        }
    }
    out
}

pub fn record_recent_in(file: &Path, path: &Path) {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut list = load_recent_from(file);
    list.retain(|p| p != &canonical);
    list.insert(0, canonical);
    list.truncate(MAX_RECENT);

    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let body = list
        .iter()
        .map(|p| p.to_string_lossy())
        .collect::<Vec<_>>()
        .join("\n");
    let _ = fs::write(file, body);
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
            record_recent_in(&store, f);
        }
        // Re-record an older file: it should move to index 0 without duplicating.
        record_recent_in(&store, &files[5]);
        let list = load_recent_from(&store);
        assert_eq!(list.len(), MAX_RECENT);
        assert_eq!(list[0], fs::canonicalize(&files[5]).unwrap());
        assert_eq!(
            list.iter()
                .filter(|p| **p == fs::canonicalize(&files[5]).unwrap())
                .count(),
            1
        );

        // Removing a file filters it out on load.
        fs::remove_file(&files[5]).unwrap();
        let after = load_recent_from(&store);
        assert!(!after.iter().any(|p| p.ends_with("doc_5.pdf")));

        let _ = fs::remove_dir_all(&dir);
    }
}
