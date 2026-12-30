//! What the library's PDFs say: the words on every page, and the highlights and notes in them.
//!
//! It is kept in one small text file per PDF, so that a search does not have to open the PDFs.
//! The first line tells which version of the PDF was read. The highlights follow, then a line
//! with `---`, then one line for each page.

use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use oxie_core::{ExportedNote, OcrMode, PageIndex, PageText, PdfEngine};
use oxie_pdfium::PdfiumEngine;
use oxie_search::{Finder, IndexedPage, PageHit};

use crate::annotations_io;
use crate::library::{join_fields, split_fields};
use crate::moved::Moves;
use crate::notes::merge_notes;
use crate::recent::{path_hash, support_dir};

const VERSION: &str = "oxie-text-2";
const PAGES_START: &str = "---";
/// A page with fewer letters may be a scan.
const FEW_LETTERS: usize = 15;

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    /// Counted from 0.
    pub page: u32,
    /// Its place on the page.
    pub at: (f32, f32),
    /// "Highlight", "Underline" and so on.
    pub kind: String,
    pub color: [u8; 3],
    pub quote: String,
    pub note: String,
}

impl Note {
    pub fn exported(&self) -> ExportedNote {
        ExportedNote { page: self.page + 1, quote: self.quote.clone(), note: self.note.clone() }
    }
}

#[derive(Debug, Clone)]
pub struct FileHits {
    pub path: PathBuf,
    /// Page, counted from 0, and what was found on it.
    pub pages: Vec<(u32, PageHit)>,
    pub count: usize,
}

/// How much of a PDF has been read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    Missing,
    /// Some pages have no letters and were not yet looked at as pictures.
    WithoutScans,
    Complete,
}

fn dir() -> Option<PathBuf> {
    Some(support_dir()?.join("library-text"))
}

fn file_for(path: &Path) -> Option<PathBuf> {
    Some(dir()?.join(format!("{:016x}.txt", path_hash(path))))
}

fn reader(path: &Path) -> Option<BufReader<fs::File>> {
    Some(BufReader::new(fs::File::open(file_for(path)?).ok()?))
}

pub fn state_of(path: &Path, size: u64, modified: u64) -> Reading {
    let mut line = String::new();
    if reader(path).and_then(|mut r| r.read_line(&mut line).ok()).is_none() {
        return Reading::Missing;
    }
    let (size, modified) = (size.to_string(), modified.to_string());
    match line.trim_end().split('\t').collect::<Vec<_>>()[..] {
        [VERSION, s, m, scans] if s == size && m == modified => {
            if scans == "done" { Reading::Complete } else { Reading::WithoutScans }
        }
        _ => Reading::Missing,
    }
}

/// One page's words with single spaces between them.
fn page_line(text: PageText) -> String {
    let text = IndexedPage::build(text).norm_text;
    text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

fn is_short(line: &str) -> bool {
    line.chars().filter(|c| !c.is_whitespace()).take(FEW_LETTERS).count() < FEW_LETTERS
}

/// Read a PDF's words and notes. With `scans`, also recognise the words on scanned pages.
/// Stops halfway if `stopped` says so; what was recognised until then is kept.
pub fn read_file(
    engine: &PdfiumEngine,
    path: &Path,
    size: u64,
    modified: u64,
    scans: bool,
    stopped: &dyn Fn() -> bool,
) -> Option<()> {
    let session = engine.open_file(path, None).ok()?;
    let count = session.metadata().page_count;
    let save = |notes: &[Note], pages: &[String], done: bool| write_file(path, size, modified, notes, pages, done);

    if scans {
        let (notes, mut pages) = load(path)?;
        pages.resize(count as usize, String::new());
        let mut fresh = 0;
        for i in 0..count {
            if !is_short(&pages[i as usize]) {
                continue;
            }
            if stopped() {
                if fresh > 0 {
                    save(&notes, &pages, false);
                }
                return None;
            }
            let read = || session.extract_page_text_with_options(PageIndex::new(i), true, OcrMode::Fast);
            if let Ok(text) = objc2::rc::autoreleasepool(|_| read()) {
                pages[i as usize] = page_line(text);
                fresh += 1;
            }
            if fresh == 20 {
                save(&notes, &pages, false);
                fresh = 0;
            }
        }
        save(&notes, &pages, true);
        return Some(());
    }

    let mut pages = Vec::with_capacity(count as usize);
    let mut notes = Vec::new();
    for i in 0..count {
        if stopped() {
            return None;
        }
        let page = PageIndex::new(i);
        let text = session.extract_page_text_with_options(page, false, OcrMode::Fast);
        pages.push(text.map(page_line).unwrap_or_default());
        let found = session.extract_page_markups(page).unwrap_or_default();
        notes.extend(merge_notes(page, &found, &[]).iter().map(|n| n.for_library()));
    }
    let done = !pages.iter().any(|p| is_short(p));
    save(&notes, &pages, done);
    Some(())
}

/// The words of private documents: only this user may read them.
fn write_file(path: &Path, size: u64, modified: u64, notes: &[Note], pages: &[String], done: bool) {
    let (Some(dir), Some(file)) = (dir(), file_for(path)) else { return };
    let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
    let draft = file.with_extension("new");
    let open = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&draft);
    if let Ok(mut out) = open
        && out.write_all(to_text(size, modified, notes, pages, done).as_bytes()).is_ok()
    {
        let _ = fs::rename(&draft, &file);
    }
}

fn to_text(size: u64, modified: u64, notes: &[Note], pages: &[String], done: bool) -> String {
    let mut text = format!("{VERSION}\t{size}\t{modified}\t{}\n", if done { "done" } else { "scans" });
    for n in notes {
        let [r, g, b] = n.color;
        let at = format!("{} {}", n.at.0, n.at.1);
        text += &join_fields(&[&n.page.to_string(), &at, &n.kind, &format!("{r} {g} {b}"), &n.quote, &n.note]);
        text.push('\n');
    }
    text += PAGES_START;
    text.push('\n');
    for page in pages {
        text += page;
        text.push('\n');
    }
    text
}

fn parse_note(line: &str) -> Option<Note> {
    let [page, at, kind, color, quote, note] = split_fields(line).try_into().ok()?;
    let color: Vec<u8> = color.split(' ').filter_map(|c| c.parse().ok()).collect();
    let (x, y) = at.split_once(' ')?;
    let at = (x.parse().ok()?, y.parse().ok()?);
    Some(Note { page: page.parse().ok()?, at, kind, color: color.try_into().ok()?, quote, note })
}

fn parse_notes(lines: impl Iterator<Item = String>) -> Vec<Note> {
    lines.skip(1).take_while(|l| l != PAGES_START).filter_map(|l| parse_note(&l)).collect()
}

fn load(path: &Path) -> Option<(Vec<Note>, Vec<String>)> {
    let text = fs::read_to_string(file_for(path)?).ok()?;
    let lines = || text.lines().map(str::to_string);
    Some((parse_notes(lines()), lines().skip_while(|l| l != PAGES_START).skip(1).collect()))
}

/// The highlights and notes of one PDF, with those older versions of Oxie kept beside it.
pub fn notes_of(path: &Path) -> Vec<Note> {
    let mut notes = reader(path).map(|r| parse_notes(r.lines().map_while(Result::ok))).unwrap_or_default();
    let known: HashSet<(u32, String)> = notes.iter().map(|n| (n.page, n.quote.clone())).collect();
    let older = annotations_io::load_annotations(path);
    notes.extend(
        older
            .into_iter()
            .map(|a| Note {
                page: a.page.0,
                at: a.rects.first().map_or((0.0, 0.0), |r| (r.x, r.y)),
                kind: "Highlight".into(),
                color: a.color.rgb(),
                quote: a.quote.split_whitespace().collect::<Vec<_>>().join(" "),
                note: a.note,
            })
            .filter(|n| !known.contains(&(n.page, n.quote.clone()))),
    );
    notes.sort_by(|a, b| a.page.cmp(&b.page).then(a.at.1.total_cmp(&b.at.1)));
    notes
}

/// The PDFs that have been read, with their highlights and notes.
pub fn with_notes(files: Vec<PathBuf>) -> Vec<(PathBuf, Vec<Note>)> {
    files.into_iter().map(|p| (notes_of(&p), p)).map(|(n, p)| (p, n)).collect()
}

/// PDFs were moved. Their words need not be read again.
pub fn repath(moves: &Moves) {
    if let Some(dir) = dir() {
        moves.rename_kept(&dir, "txt", true);
    }
}

/// Forget the words of one PDF.
pub fn forget(path: &Path) {
    if let Some(file) = file_for(path) {
        let _ = fs::remove_file(file);
    }
}

/// Forget PDFs that are no longer in the library.
pub fn tidy<'a>(kept: impl Iterator<Item = &'a PathBuf>) {
    let Some(entries) = dir().and_then(|d| fs::read_dir(d).ok()) else { return };
    let kept: HashSet<PathBuf> = kept.filter_map(|p| file_for(p)).collect();
    for entry in entries.flatten() {
        if !kept.contains(&entry.path()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

static SEARCH: AtomicU64 = AtomicU64::new(0);

/// Search `files` off the main thread. Only the newest search gives an answer.
pub fn search(files: Vec<PathBuf>, query: &str, answer: impl Fn(Vec<FileHits>) + Send + 'static) {
    let turn = SEARCH.fetch_add(1, Ordering::SeqCst) + 1;
    let Some(finder) = Finder::new(query) else {
        answer(Vec::new());
        return;
    };
    let _ = std::thread::Builder::new().name("oxie-library-search".into()).spawn(move || {
        let current = || SEARCH.load(Ordering::SeqCst) == turn;
        let mut found = Vec::new();
        for path in files {
            if !current() {
                return;
            }
            let Some(text) = file_for(&path).and_then(|f| fs::read_to_string(f).ok()) else { continue };
            found.extend(search_text(&finder, path, &text));
        }
        // PDFs with the whole phrase first, and among them those that use it most.
        found.sort_by_key(|f| std::cmp::Reverse((f.pages[0].1.exact, f.count)));
        if current() {
            answer(found);
        }
    });
}

fn search_text(finder: &Finder, path: PathBuf, text: &str) -> Option<FileHits> {
    let lines = text.lines().skip_while(|l| *l != PAGES_START).skip(1);
    let mut pages: Vec<(u32, PageHit)> = (0..).zip(lines).filter_map(|(i, l)| Some((i, finder.find(l)?))).collect();
    // Pages that merely hold all the words say little next to ones with the phrase.
    if pages.iter().any(|p| p.1.exact) {
        pages.retain(|p| p.1.exact);
    }
    let count = pages.iter().map(|p| p.1.count).sum();
    (!pages.is_empty()).then_some(FileHits { path, pages, count })
}

static NOTES: AtomicU64 = AtomicU64::new(0);

/// Collect the notes of `files` off the main thread. PDFs without any are left out.
pub fn collect_notes(files: Vec<PathBuf>, answer: impl Fn(Vec<(PathBuf, Vec<Note>)>) + Send + 'static) {
    let turn = NOTES.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = std::thread::Builder::new().name("oxie-library-notes".into()).spawn(move || {
        let all = files.into_iter().map(|p| {
            let notes = notes_of(&p);
            (p, notes)
        });
        let all = all.filter(|(_, n)| !n.is_empty()).collect();
        if NOTES.load(Ordering::SeqCst) == turn {
            answer(all);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_pdf_is_searched_page_by_page() {
        let note = Note {
            page: 1,
            at: (12.5, 300.25),
            kind: "Underline".into(),
            color: [1, 2, 3],
            quote: "a\tquote".into(),
            note: "---\nsecond line".into(),
        };
        let pages = ["The flow of a shop", "", "A flow shop. Another flow shop.", "flow shop"].map(String::from);
        let text = to_text(5, 6, std::slice::from_ref(&note), &pages, true);
        assert_eq!(parse_notes(text.lines().map(str::to_string)), [note]);

        let hits = search_text(&Finder::new("flow shop").unwrap(), "/a.pdf".into(), &text).unwrap();
        assert_eq!(hits.pages.iter().map(|p| p.0).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(hits.count, 3);
        let loose = search_text(&Finder::new("shop flow").unwrap(), "/a.pdf".into(), &text).unwrap();
        assert_eq!(loose.pages.len(), 3);
        assert!(search_text(&Finder::new("quote").unwrap(), "/a.pdf".into(), &text).is_none());
    }
}
