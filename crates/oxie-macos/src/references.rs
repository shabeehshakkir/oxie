//! What each PDF is cited as.
//!
//! The details come from the service behind the PDF's DOI. They are asked for only when a PDF
//! is cited, and kept after that. Nothing but the DOI is sent.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::os::macos::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2_foundation::{
    NSBundle, NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSString, NSURL, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration, NSUserDefaults,
};
use oxie_core::citation::{CitationStyle, Reference, find_dois, title_is_in};
use oxie_core::{OcrMode, PageIndex, PdfEngine};
use oxie_pdfium::PdfiumEngine;

use crate::library::{join_fields, split_fields, write_whole};
use crate::moved::Moves;
use crate::recent::support_dir;

const STYLE: &str = "CitationStyle";
const OFFLINE: &str = "CiteOffline";
/// Papers have their DOI on the first page, books behind the title.
const PAGES_TO_READ: u32 = 5;
/// The first DOI is nearly always the right one.
const DOIS_TO_TRY: usize = 3;
const PATIENCE: Duration = Duration::from_secs(12);

thread_local! {
    static KNOWN: RefCell<Option<HashMap<PathBuf, Reference>>> = const { RefCell::new(None) };
}

fn store_path() -> Option<PathBuf> {
    Some(support_dir()?.join("references.tsv"))
}

fn with<R>(f: impl FnOnce(&mut HashMap<PathBuf, Reference>) -> R) -> R {
    KNOWN.with_borrow_mut(|known| {
        f(known.get_or_insert_with(|| {
            let text = store_path().and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default();
            text.lines().filter_map(parse_row).collect()
        }))
    })
}

fn row(path: &Path, reference: &Reference) -> String {
    join_fields(&[&path.to_string_lossy(), &reference.to_json()])
}

fn parse_row(line: &str) -> Option<(PathBuf, Reference)> {
    let [path, json] = split_fields(line).try_into().ok()?;
    Some((path.into(), Reference::from_json(&json)?))
}

/// The details that were looked up or typed for a PDF.
pub fn known(path: &Path) -> Option<Reference> {
    with(|k| k.get(path).cloned())
}

pub fn keep(found: Vec<(PathBuf, Reference)>) {
    if found.is_empty() {
        return;
    }
    with(|k| k.extend(found));
    save();
}

/// Go on with the details of PDFs that were moved.
pub fn repath(moves: &Moves) {
    if with(|k| moves.rekey(k)) {
        save();
    }
}

fn save() {
    let text = with(|k| {
        let mut rows: Vec<String> = k.iter().map(|(p, r)| row(p, r)).collect();
        rows.sort();
        rows.join("\n")
    });
    if let Some(file) = store_path() {
        write_whole(&file, &text);
    }
}

pub fn style() -> CitationStyle {
    let at = NSUserDefaults::standardUserDefaults().integerForKey(&NSString::from_str(STYLE));
    CitationStyle::ALL.get(at as usize).copied().unwrap_or_default()
}

pub fn set_style(style: CitationStyle) {
    let at = CitationStyle::ALL.iter().position(|s| *s == style).unwrap_or(0);
    NSUserDefaults::standardUserDefaults().setInteger_forKey(at as isize, &NSString::from_str(STYLE));
}

/// Whether details may be looked up online.
pub fn looks_up() -> bool {
    !NSUserDefaults::standardUserDefaults().boolForKey(&NSString::from_str(OFFLINE))
}

pub fn set_looks_up(on: bool) {
    NSUserDefaults::standardUserDefaults().setBool_forKey(!on, &NSString::from_str(OFFLINE));
}

/// Look up those of `paths` that nothing is known about yet, away from the main thread, and
/// keep what is found. `done` runs on the main thread, also if there was nothing to do.
pub fn complete(engine: PdfiumEngine, paths: Vec<PathBuf>, done: impl FnOnce() + 'static) {
    let missing: Vec<PathBuf> = paths.into_iter().filter(|p| known(p).is_none()).collect();
    if missing.is_empty() || !looks_up() {
        done();
        return;
    }
    let done = MainOnly::new(done);
    let work = move || {
        let find = |p: PathBuf| {
            let found = autoreleasepool(|_| look_up(&engine, &p))?;
            Some((p, found))
        };
        let found: Vec<_> = missing.into_iter().filter_map(find).collect();
        dispatch2::DispatchQueue::main().exec_async(move || {
            keep(found);
            done.take()();
        });
    };
    let _ = std::thread::Builder::new().name("oxie-references".into()).spawn(work);
}

/// Something of the main thread that travels through another one untouched.
pub struct MainOnly<T>(T, std::thread::ThreadId);

// SAFETY: `take` gives the value back only on the thread it came from.
unsafe impl<T> Send for MainOnly<T> {}

impl<T> MainOnly<T> {
    pub fn new(value: T) -> Self {
        Self(value, std::thread::current().id())
    }

    pub fn take(self) -> T {
        assert_eq!(self.1, std::thread::current().id());
        self.0
    }
}

fn look_up(engine: &PdfiumEngine, path: &Path) -> Option<Reference> {
    const DATALESS: u32 = 0x4000_0000;
    // Reading a file that is only in iCloud would download it.
    if fs::metadata(path).ok()?.st_flags() & DATALESS != 0 {
        return None;
    }
    let session = engine.open_file(path, None).ok()?;
    let pages = session.metadata().page_count.min(PAGES_TO_READ);
    let read = |page: u32, ocr: bool| {
        let text = session.extract_page_text_with_options(PageIndex::new(page), ocr, OcrMode::Fast).ok();
        text.map(|t| t.chars.iter().map(|c| c.ch).collect::<String>()).unwrap_or_default()
    };
    let mut text: String = (0..pages).map(|p| read(p, false) + "\n").collect();
    if text.trim().is_empty() && pages > 0 {
        text = read(0, true);
    }
    drop(session);
    let dois = find_dois(&text);
    dois.iter().take(DOIS_TO_TRY).filter_map(|d| fetch(d)).find(|r| title_is_in(&r.title, &text))
}

fn address(doi: &str) -> String {
    let mut out = String::from("https://doi.org/");
    for b in doi.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Ask for the details of a DOI. This waits for the answer, so not on the main thread.
pub fn fetch(doi: &str) -> Option<Reference> {
    let url = NSURL::URLWithString(&NSString::from_str(&address(doi)))?;
    let request = NSMutableURLRequest::requestWithURL(&url);
    request.setTimeoutInterval(PATIENCE.as_secs_f64());
    let version = NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str("CFBundleShortVersionString"))
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|v| v.to_string())
        .unwrap_or_default();
    for (name, value) in
        [("Accept", "application/vnd.citationstyles.csl+json"), ("User-Agent", format!("Oxie/{version}").as_str())]
    {
        request.setValue_forHTTPHeaderField(Some(&NSString::from_str(value)), &NSString::from_str(name));
    }
    // It leaves no cookies and no copies of the answers behind.
    let session = NSURLSession::sessionWithConfiguration(&NSURLSessionConfiguration::ephemeralSessionConfiguration());
    let (send, answer) = mpsc::channel();
    let finished = RcBlock::new(move |data: *mut NSData, response: *mut NSURLResponse, _error: *mut NSError| {
        // SAFETY: These are valid for the length of this call, or null.
        let (data, response) = unsafe { (data.as_ref(), response.as_ref()) };
        let ok = response.and_then(|r| r.downcast_ref::<NSHTTPURLResponse>()).is_some_and(|r| r.statusCode() == 200);
        let _ = send.send(data.filter(|_| ok).map(|d| d.to_vec()));
    });
    let task = unsafe { session.dataTaskWithRequest_completionHandler(&request, &finished) };
    task.resume();
    let bytes = answer.recv_timeout(PATIENCE + Duration::from_secs(3)).ok().flatten();
    session.finishTasksAndInvalidate();
    let mut found = Reference::from_json(std::str::from_utf8(&bytes?).ok()?)?;
    if found.doi.is_empty() {
        found.doi = doi.to_string();
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_and_addresses_survive_odd_characters() {
        let r = Reference { title: "Some “quotes” \\ and more".into(), doi: "10.1/x".into(), ..Reference::default() };
        let path = Path::new("/a\tb/c.pdf");
        assert_eq!(parse_row(&row(path, &r)), Some((path.to_path_buf(), r)));
        assert_eq!(address("10.1002/(SICI)1<2>#a?"), "https://doi.org/10.1002/%28SICI%291%3C2%3E%23a%3F");
    }

    /// Needs the internet: `cargo test -p oxie-macos -- --ignored`
    #[test]
    #[ignore]
    fn details_are_looked_up() {
        let paper = fetch("10.1016/j.cor.2020.105105").unwrap();
        assert!(paper.title.starts_with("Integrated supply chain scheduling"), "{paper:?}");
        assert_eq!((paper.authors[0].family.as_str(), paper.year.as_str()), ("Wang", "2021"));
        assert!(fetch("10.48550/arXiv.1706.03762").unwrap().title.starts_with("Attention"));
        assert_eq!(fetch("10.1016/no.such.thing.here"), None);
    }
}
