//! Per-document reading state (last page, zoom, layout, theme, rotation, bookmarks)
//! and the pages that were read, persisted in `~/Library/Application Support/Oxie/reading_state.tsv`.

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use oxie_core::{LayoutMode, PageRotation, ReadingTheme};

use crate::library::{Place, Progress, progress};

const MAX_ENTRIES: usize = 2000;
/// A page that is on show for less is only passed on the way to another.
const READ_AFTER: Duration = Duration::from_secs(2);

/// A set of pages, counted from 0, as runs of first and last page in order.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Pages(Vec<(u32, u32)>);

impl Pages {
    pub fn add(&mut self, pages: Range<u32>) {
        if pages.is_empty() {
            return;
        }
        let (mut first, mut last) = (pages.start, pages.end - 1);
        // Runs that overlap or touch become one.
        self.0.retain(|&(a, b)| {
            let apart = b.saturating_add(1) < first || last.saturating_add(1) < a;
            if !apart {
                (first, last) = (first.min(a), last.max(b));
            }
            apart
        });
        let at = self.0.partition_point(|run| run.0 < first);
        self.0.insert(at, (first, last));
    }

    /// Leave out what is past the end of a document with `count` pages.
    fn cut(&mut self, count: u32) {
        self.0.retain(|run| run.0 < count);
        if let Some(run) = self.0.last_mut() {
            run.1 = run.1.min(count - 1);
        }
    }

    pub fn count(&self) -> u32 {
        let pages: u64 = self.0.iter().map(|(a, b)| u64::from(b - a) + 1).sum();
        // Leaves room to calculate with, however damaged the file is.
        pages.min(u64::from(u32::MAX / 4)) as u32
    }

    /// Such as `0-14,17`.
    fn to_text(&self) -> String {
        let run = |&(a, b): &(u32, u32)| if a == b { a.to_string() } else { format!("{a}-{b}") };
        self.0.iter().map(run).collect::<Vec<_>>().join(",")
    }

    fn from_text(text: &str) -> Option<Self> {
        let mut pages = Self::default();
        for run in text.split(',').filter(|run| !run.is_empty()) {
            let (a, b) = run.split_once('-').unwrap_or((run, run));
            let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
            pages.add(a..b.checked_add(1)?);
        }
        Some(pages)
    }
}

/// Whether someone got to the end of a PDF with this many pages since they were at `before`.
pub fn just_finished(before: Option<Place>, now: Place, pages: u32) -> bool {
    let done = |place| progress(None, place, pages) == Progress::Finished;
    done(Some(now)) && !done(before)
}

/// Finds out which pages of an open document are read, from how long each one stays on show.
/// It compares times when something changes, so nothing has to run in between.
#[derive(Debug, Default)]
pub struct PageWatch {
    read: Pages,
    /// The pages on show in the window in front, each with the time it came up.
    on_show: Vec<(u32, Instant)>,
}

impl PageWatch {
    pub fn new(saved: Option<&SavedDocState>) -> Self {
        let read = saved.map(|s| s.seen.clone().unwrap_or_else(|| read_before(s.last_page)));
        Self { read: read.unwrap_or_default(), on_show: Vec::new() }
    }

    /// These pages of `count` are on show from now on, or none if the window is not in front.
    pub fn show(&mut self, pages: Range<u32>, now: Instant, count: u32) {
        if self.on_show.iter().map(|s| s.0).eq(pages.clone()) {
            return;
        }
        self.read = self.pages(now, count);
        let since = |page| self.on_show.iter().find(|s| s.0 == page).map_or(now, |s| s.1);
        self.on_show = pages.map(|page| (page, since(page))).collect();
    }

    /// The pages read until now in a document that has `count` of them. All of them once it was
    /// finished, so that it stays finished when something is looked up in it.
    pub fn pages(&self, now: Instant, count: u32) -> Pages {
        let mut read = self.read.clone();
        let stayed = |s: &&(u32, Instant)| now.saturating_duration_since(s.1) >= READ_AFTER;
        let mut last = None;
        for (page, _) in self.on_show.iter().filter(stayed) {
            read.add(*page..page + 1);
            last = Some(*page);
        }
        read.cut(count);
        let place = last.map(|last_page| Place { last_page, seen: Some(read.count()) });
        if progress(None, place, count) == Progress::Finished {
            read.add(0..count);
        }
        read
    }
}

/// Older versions only kept the last page. Taking those before it as read keeps what they said:
/// finished stays finished, and nobody has to start over.
fn read_before(last_page: u32) -> Pages {
    // They took the page before the last for the end, but not in very short documents.
    Pages(vec![(0, if last_page >= 2 { last_page.saturating_add(1) } else { last_page })])
}

#[derive(Debug, Clone, PartialEq)]
pub struct SavedDocState {
    pub last_page: u32,
    pub zoom: f32,
    pub layout_mode: LayoutMode,
    pub theme: ReadingTheme,
    pub rotation: PageRotation,
    pub bookmarks: Vec<u32>,
    /// The pages that were read. Older versions did not keep them.
    pub seen: Option<Pages>,
}

impl SavedDocState {
    pub fn place(&self) -> Place {
        Place { last_page: self.last_page, seen: self.seen.as_ref().map(Pages::count) }
    }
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
            seen: None,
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

/// Where each file was left, most recently open first.
pub fn places() -> Vec<(PathBuf, Place)> {
    let text = store_path().and_then(|f| fs::read_to_string(f).ok()).unwrap_or_default();
    places_in(&text)
}

fn places_in(text: &str) -> Vec<(PathBuf, Place)> {
    let rows = text.lines().filter_map(|line| {
        let mut parts = line.split('\t');
        let path = PathBuf::from(parts.next()?);
        let last_page = parts.next()?.parse().ok()?;
        let seen = parts.nth(5).and_then(Pages::from_text).map(|pages| pages.count());
        Some((path, Place { last_page, seen }))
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
        let seen = parts.next().and_then(Pages::from_text);
        return Some(SavedDocState {
            last_page,
            zoom,
            layout_mode,
            theme,
            rotation,
            bookmarks,
            seen,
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
    // Last, where versions that do not know it overlook it.
    let seen = state.seen.as_ref().map_or_else(String::new, |pages| format!("\t{}", pages.to_text()));
    let encoded = format!(
        "{key}\t{}\t{:.4}\t{}\t{}\t{}\t{bm}{seen}",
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
            seen: Pages::from_text("0-9,12"),
        };
        save_doc_state_in(&store, &doc, &saved);
        let loaded = load_doc_state_from(&store, &doc).expect("loaded state");
        assert_eq!(loaded.last_page, 12);
        assert!((loaded.zoom - 1.45).abs() < 0.001);
        assert_eq!(loaded.layout_mode, LayoutMode::TwoPageSpread);
        assert_eq!(loaded.theme, ReadingTheme::SmartDark);
        assert_eq!(loaded.rotation, PageRotation::Deg90);
        assert_eq!(loaded.bookmarks, vec![2, 7, 12]);
        assert_eq!(loaded.seen, saved.seen);

        let text = fs::read_to_string(&store).unwrap();
        let row: Vec<&str> = text.split('\t').collect();
        assert_eq!(row[0], canonical_key(&doc));
        assert_eq!(row[6..], ["2,7,12", "0-9,12"], "after the fields that older versions read");
        assert_eq!(places_in(&text)[0].1, Place { last_page: 12, seen: Some(11) });

        // Nothing read yet is not the same as not known.
        save_doc_state_in(&store, &doc, &SavedDocState { seen: Some(Pages::default()), ..Default::default() });
        assert_eq!(load_doc_state_from(&store, &doc).unwrap().seen, Some(Pages::default()));
        let text = fs::read_to_string(&store).unwrap();
        assert_eq!(places_in(&text)[0].1, Place { last_page: 0, seen: Some(0) });

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rows_of_older_versions_still_load() {
        let dir = std::env::temp_dir().join(format!("oxie_old_state_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let store = dir.join("reading_state.tsv");
        let old = "/x/old.pdf\t7\t1.0000\t0\t0\t0\t2,5\n/x/plain.pdf\t3\t1.0000\t0\t0\t0\t\n/x/odd.pdf\t3\t1.0000\t0\t0\t0\t\t1-x";
        fs::write(&store, old).unwrap();
        let state = load_doc_state_from(&store, Path::new("/x/old.pdf")).unwrap();
        assert_eq!((state.last_page, &state.bookmarks[..], &state.seen), (7, &[2, 5][..], &None));
        let seen: Vec<_> = places_in(old).iter().map(|p| (p.1.last_page, p.1.seen)).collect();
        assert_eq!(seen, [(7, None), (3, None), (3, None)]);

        // Saving one leaves the rows of the others as they are.
        save_doc_state_in(&store, Path::new("/x/new.pdf"), &SavedDocState::default());
        assert!(fs::read_to_string(&store).unwrap().ends_with(old));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_sets_are_kept_as_ranges() {
        let mut pages = Pages::default();
        for page in [3, 1, 17, 2, 0, 2] {
            pages.add(page..page + 1);
        }
        assert_eq!(pages.to_text(), "0-3,17");
        assert_eq!(pages.count(), 5);
        assert_eq!(Pages::from_text("17,0-3"), Some(pages.clone()));
        pages.add(4..17);
        assert_eq!(pages.to_text(), "0-17");
        pages.add(5..5);
        assert_eq!(pages.count(), 18);

        let mut pages = Pages::from_text("0-3,8-12,20").unwrap();
        pages.cut(10);
        assert_eq!(pages.to_text(), "0-3,8-9");
        pages.cut(0);
        assert_eq!(pages, Pages::default());

        assert_eq!(Pages::from_text(""), Some(Pages::default()));
        assert_eq!(Pages::from_text("5-2"), Some(Pages::default()));
        assert_eq!(Pages::from_text("0-4294967295"), None);
        assert_eq!(Pages::from_text("0-4294967294").unwrap().count(), u32::MAX / 4);
        assert_eq!(Pages::from_text("one"), None);
    }

    #[test]
    fn pages_count_once_they_were_on_show_for_a_while() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut watch = PageWatch::new(None);
        let text = |watch: &PageWatch, ms| watch.pages(at(ms), 20).to_text();
        watch.show(0..1, at(0), 20);
        assert_eq!(text(&watch, 1900), "");
        // Drawing the same page again does not start it over.
        watch.show(0..1, at(1900), 20);
        assert_eq!(text(&watch, 2000), "0", "saved while it is on show");
        watch.show(1..2, at(3000), 20);
        watch.show(2..3, at(3500), 20);
        watch.show(0..0, at(6000), 20);
        assert_eq!(text(&watch, 60_000), "0,2", "the second page was only passed");
        watch.show(4..6, at(60_000), 20);
        assert_eq!(text(&watch, 61_000), "0,2", "time behind other windows does not count");
        // Slides scroll by one at a time.
        watch.show(5..7, at(61_500), 20);
        watch.show(6..8, at(62_500), 20);
        assert_eq!(text(&watch, 62_600), "0,2,5", "it stayed while others came and went");
        watch.show(18..25, at(62_600), 20);
        assert_eq!(text(&watch, 65_000), "0,2,5,18-19", "none past the end");
        assert_eq!(watch.pages(at(65_000), 0), Pages::default());
        // A clock that seems to run backwards.
        assert_eq!(text(&watch, 0), "0,2,5");
    }

    #[test]
    fn a_finished_document_stays_finished() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut watch = PageWatch::new(None);
        for page in 0..9 {
            watch.show(page..page + 1, at(u64::from(page) * 3), 10);
        }
        assert_eq!(watch.pages(at(25), 10).to_text(), "0-7", "the end was only just reached");
        watch.show(2..3, at(40), 10);
        assert_eq!(watch.pages(at(41), 10).count(), 10);
        // The end counts for little if most was left out.
        let mut watch = PageWatch::new(None);
        watch.show(9..10, at(0), 10);
        watch.show(2..3, at(5), 10);
        assert_eq!(watch.pages(at(6), 10).to_text(), "9");
    }

    #[test]
    fn finishing_happens_once() {
        let at = |last_page, seen| Place { last_page, seen: Some(seen) };
        assert!(just_finished(Some(at(4, 5)), at(9, 9), 10));
        assert!(just_finished(None, at(9, 9), 10), "read in one go");
        assert!(!just_finished(Some(at(4, 5)), at(6, 7), 10));
        assert!(!just_finished(None, at(9, 1), 10), "only had a look at the end");
        assert!(!just_finished(Some(at(9, 9)), at(9, 10), 10), "it was finished before");
        assert!(!just_finished(Some(Place { last_page: 9, seen: None }), at(9, 10), 10));
    }

    #[test]
    fn documents_from_older_versions_keep_their_status() {
        for pages in 1..40 {
            for last_page in 0..pages {
                let old = SavedDocState { last_page, ..Default::default() };
                let watch = PageWatch::new(Some(&old));
                let new = SavedDocState { seen: Some(watch.pages(Instant::now(), pages)), ..old.clone() };
                let status = |s: &SavedDocState| progress(None, Some(s.place()), pages);
                assert_eq!(status(&new), status(&old), "page {last_page} of {pages}");
            }
        }
        let kept = SavedDocState { last_page: 9, seen: Pages::from_text("9"), ..Default::default() };
        assert_eq!(PageWatch::new(Some(&kept)).pages(Instant::now(), 10).to_text(), "9");
    }
}
