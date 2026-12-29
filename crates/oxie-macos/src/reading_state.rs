//! Per-document reading state (last page, zoom, layout, theme, rotation, bookmarks)
//! persisted in `~/Library/Application Support/Oxie/reading_state.tsv`.

use std::fs;
use std::path::{Path, PathBuf};

use oxie_core::{LayoutMode, PageRotation, ReadingTheme};

const MAX_ENTRIES: usize = 2000;

#[derive(Debug, Clone, PartialEq)]
pub struct SavedDocState {
    pub last_page: u32,
    pub zoom: f32,
    pub layout_mode: LayoutMode,
    pub theme: ReadingTheme,
    pub rotation: PageRotation,
    pub bookmarks: Vec<u32>,
}

impl Default for SavedDocState {
    fn default() -> Self {
        Self {
            last_page: 0,
            zoom: 1.0,
            layout_mode: LayoutMode::ContinuousSingle,
            theme: ReadingTheme::Normal,
            rotation: PageRotation::Deg0,
            bookmarks: Vec::new(),
        }
    }
}

fn store_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("Oxie")
            .join("reading_state.tsv"),
    )
}

pub fn load_doc_state(path: &Path) -> Option<SavedDocState> {
    let file = store_path()?;
    load_doc_state_from(&file, path)
}

pub fn save_doc_state(path: &Path, state: &SavedDocState) {
    if let Some(file) = store_path() {
        save_doc_state_in(&file, path, state);
    }
}

fn canonical_key(path: &Path) -> String {
    let p = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    p.to_string_lossy().replace(['\t', '\n', '\r'], " ")
}

/// The page each file was left on, most recently open first.
pub fn last_pages() -> Vec<(PathBuf, u32)> {
    let text = store_path().and_then(|f| fs::read_to_string(f).ok()).unwrap_or_default();
    let rows = text.lines().filter_map(|line| {
        let mut parts = line.split('\t');
        Some((PathBuf::from(parts.next()?), parts.next()?.parse().ok()?))
    });
    rows.collect()
}

pub fn load_doc_state_from(store: &Path, doc_path: &Path) -> Option<SavedDocState> {
    let text = fs::read_to_string(store).ok()?;
    let key = canonical_key(doc_path);
    for line in text.lines() {
        let mut parts = line.split('\t');
        let Some(p) = parts.next() else { continue };
        if p != key {
            continue;
        }
        let last_page = parts.next()?.parse().ok()?;
        let zoom = parts.next()?.parse::<f32>().ok()?.clamp(0.1, 32.0);
        let layout_mode = LayoutMode::from_u8(parts.next()?.parse().ok()?);
        let theme = ReadingTheme::from_u32(parts.next()?.parse().ok()?);
        let rotation = PageRotation::from_u8(parts.next()?.parse().ok()?);
        let bm_raw = parts.next().unwrap_or("");
        let bookmarks = bm_raw
            .split(',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<u32>().ok())
            .collect();
        return Some(SavedDocState {
            last_page,
            zoom,
            layout_mode,
            theme,
            rotation,
            bookmarks,
        });
    }
    None
}

pub fn save_doc_state_in(store: &Path, doc_path: &Path, state: &SavedDocState) {
    let key = canonical_key(doc_path);
    let mut rows: Vec<(String, String)> = Vec::new();
    if let Ok(text) = fs::read_to_string(store) {
        for line in text.lines() {
            if let Some((k, _)) = line.split_once('\t')
                && k != key
                && !k.is_empty()
            {
                rows.push((k.to_string(), line.to_string()));
            }
        }
    }

    let bm = state
        .bookmarks
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let encoded = format!(
        "{key}\t{}\t{:.4}\t{}\t{}\t{}\t{bm}",
        state.last_page,
        state.zoom,
        state.layout_mode.to_u8(),
        state.theme as u32,
        state.rotation.quarter_turns(),
    );
    rows.insert(0, (key, encoded));
    rows.truncate(MAX_ENTRIES);

    if let Some(dir) = store.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let body = rows
        .into_iter()
        .map(|(_, line)| line)
        .collect::<Vec<_>>()
        .join("\n");
    let _ = fs::write(store, body);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_state_roundtrip() {
        let dir = std::env::temp_dir().join(format!("oxie_state_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let store = dir.join("reading_state.tsv");
        let doc = dir.join("paper.pdf");
        fs::write(&doc, b"%PDF-1.4").unwrap();

        let saved = SavedDocState {
            last_page: 12,
            zoom: 1.45,
            layout_mode: LayoutMode::TwoPageSpread,
            theme: ReadingTheme::SmartDark,
            rotation: PageRotation::Deg90,
            bookmarks: vec![2, 7, 12],
        };
        save_doc_state_in(&store, &doc, &saved);
        let loaded = load_doc_state_from(&store, &doc).expect("loaded state");
        assert_eq!(loaded.last_page, 12);
        assert!((loaded.zoom - 1.45).abs() < 0.001);
        assert_eq!(loaded.layout_mode, LayoutMode::TwoPageSpread);
        assert_eq!(loaded.theme, ReadingTheme::SmartDark);
        assert_eq!(loaded.rotation, PageRotation::Deg90);
        assert_eq!(loaded.bookmarks, vec![2, 7, 12]);

        let _ = fs::remove_dir_all(&dir);
    }
}
