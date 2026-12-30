//! Puts the highlights and notes of the library's PDFs into Spotlight. Each one opens at its
//! place. Spotlight already knows the words of the PDFs themselves.
//!
//! What was handed over is kept in a list, so that only PDFs with other notes than before are
//! handed over again. The index is this Mac's own, and nothing is sent anywhere.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_core_spotlight::{CSSearchableIndex, CSSearchableItem, CSSearchableItemAttributeSet};
use objc2_foundation::{NSArray, NSError, NSString, NSUserDefaults};
use oxie_core::PagePoint;

use crate::library::write_whole;
use crate::library_text::{self, Note};
use crate::links;
use crate::recent::{path_hash, support_dir};

const OFF: &str = "NotesNotInSpotlight";
/// The kind of activity macOS starts the app with, and where it says which note was chosen.
pub const ACTIVITY: &str = "com.apple.corespotlightitem";
pub const ACTIVITY_ITEM: &str = "kCSSearchableItemActivityIdentifier";

/// Held while the list and the index are changed.
static LIST: Mutex<()> = Mutex::new(());

pub fn is_on() -> bool {
    !NSUserDefaults::standardUserDefaults().boolForKey(&NSString::from_str(OFF))
}

/// Turn it on or off. Off also takes everything out of Spotlight again.
pub fn set_on(on: bool) {
    NSUserDefaults::standardUserDefaults().setBool_forKey(!on, &NSString::from_str(OFF));
    let _ = std::thread::Builder::new().name("oxie-spotlight".into()).spawn(move || {
        if on {
            sync(&library_text::with_notes(crate::library_scan::readable_files()));
        } else {
            let _held = LIST.lock().unwrap_or_else(|e| e.into_inner());
            let sent = |index: &CSSearchableIndex, done: &Done| unsafe {
                index.deleteAllSearchableItemsWithCompletionHandler(Some(done));
            };
            if ask(sent) {
                save(&HashMap::new());
            }
        }
    });
}

fn list_path() -> Option<PathBuf> {
    Some(support_dir()?.join("spotlight.tsv"))
}

/// For each PDF, by the number of its path, a number for the notes that were handed over.
fn load() -> HashMap<u64, u64> {
    let text = list_path().and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default();
    let number = |s: &str| u64::from_str_radix(s, 16).ok();
    text.lines().filter_map(|l| l.split_once('\t')).filter_map(|(a, b)| Some((number(a)?, number(b)?))).collect()
}

fn save(list: &HashMap<u64, u64>) {
    if let Some(file) = list_path() {
        write_whole(&file, &list.iter().map(|(p, n)| format!("{p:016x}\t{n:016x}")).collect::<Vec<_>>().join("\n"));
    }
}

/// Make Spotlight hold the notes of these PDFs and no others.
pub fn sync(files: &[(PathBuf, Vec<Note>)]) {
    let kept: HashSet<u64> = files.iter().map(|f| path_hash(&f.0)).collect();
    change(files, |known| !kept.contains(&known));
}

/// Bring one PDF's notes up to date.
pub fn update(path: &Path, notes: Vec<Note>) {
    change(&[(path.to_path_buf(), notes)], |_| false);
}

fn change(files: &[(PathBuf, Vec<Note>)], gone: impl Fn(u64) -> bool) {
    if !is_on() {
        return;
    }
    let _held = LIST.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = load();
    let before = list.clone();
    let mut old: Vec<u64> = list.keys().copied().filter(|p| gone(*p)).collect();
    let mut fresh = Vec::new();
    for (path, notes) in files {
        let id = path_hash(path);
        let now = if notes.is_empty() { None } else { Some(print_of(path, notes)) };
        if list.get(&id).copied() == now {
            continue;
        }
        if list.contains_key(&id) {
            old.push(id);
        }
        if let Some(now) = now {
            fresh.push((id, now, path, notes));
        }
    }
    if !old.is_empty() {
        let names: Vec<_> = old.iter().map(|id| NSString::from_str(&format!("{id:016x}"))).collect();
        let names = NSArray::from_retained_slice(&names);
        if !ask(|index, done| unsafe {
            index.deleteSearchableItemsWithDomainIdentifiers_completionHandler(&names, Some(done));
        }) {
            return;
        }
        list.retain(|p, _| !old.contains(p));
    }
    for (id, now, path, notes) in fresh {
        let items: Vec<_> = objc2::rc::autoreleasepool(|_| entries(id, path, notes));
        let items = NSArray::from_retained_slice(&items);
        if ask(|index, done| unsafe { index.indexSearchableItems_completionHandler(&items, Some(done)) }) {
            list.insert(id, now);
        }
    }
    if list != before {
        save(&list);
    }
}

type Done = block2::DynBlock<dyn Fn(*mut NSError)>;

/// Ask Spotlight for a change and wait until it is made.
fn ask(send: impl Fn(&CSSearchableIndex, &Done)) -> bool {
    if !unsafe { CSSearchableIndex::isIndexingAvailable() } {
        return false;
    }
    let (tell, told): (Sender<bool>, _) = channel();
    let done = RcBlock::new(move |error: *mut NSError| {
        if let Some(error) = unsafe { error.as_ref() } {
            tracing::warn!("Spotlight: {}", error.localizedDescription());
        }
        let _ = tell.send(error.is_null());
    });
    let index = unsafe { CSSearchableIndex::defaultSearchableIndex() };
    send(&index, &done);
    told.recv_timeout(Duration::from_secs(20)).unwrap_or(false)
}

/// A number that changes when the notes or the name of the PDF do.
fn print_of(path: &Path, notes: &[Note]) -> u64 {
    let mut all = path.to_string_lossy().into_owned();
    for n in notes {
        all += &format!("\n{} {:?} {} {}", n.page, n.at, n.quote, n.note);
    }
    path_hash(Path::new(&all))
}

/// What Spotlight shows in the first and second line.
fn lines(name: &str, note: &Note) -> (String, String) {
    let place = format!("{name}, page {}", note.page + 1);
    match (note.note.trim(), note.quote.trim()) {
        ("", "") => (note.kind.clone(), place),
        ("", quote) => (quote.to_string(), place),
        (text, "") => (text.to_string(), place),
        (text, quote) => (text.to_string(), format!("“{quote}”\n{place}")),
    }
}

fn entries(id: u64, path: &Path, notes: &[Note]) -> Vec<Retained<CSSearchableItem>> {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let link = links::maker(path);
    let entry = |(i, note): (usize, &Note)| {
        let (first, second) = lines(&name, note);
        let place = link(note.page, PagePoint::new(note.at.0, note.at.1));
        let s = NSString::from_str;
        unsafe {
            #[allow(deprecated)]
            let about = CSSearchableItemAttributeSet::initWithItemContentType(
                CSSearchableItemAttributeSet::alloc(),
                &s("public.text"),
            );
            about.setTitle(Some(&s(&first)));
            about.setContentDescription(Some(&s(&second)));
            CSSearchableItem::initWithUniqueIdentifier_domainIdentifier_attributeSet(
                CSSearchableItem::alloc(),
                // Two notes may be at the same place.
                Some(&s(&format!("{place}&n={i}"))),
                Some(&s(&format!("{id:016x}"))),
                &about,
            )
        }
    };
    notes.iter().enumerate().map(entry).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(quote: &str, note: &str) -> Note {
        Note { page: 3, at: (1.0, 2.0), kind: "Ink".into(), color: [0; 3], quote: quote.into(), note: note.into() }
    }

    #[test]
    fn notes_are_shown_with_their_place() {
        assert_eq!(lines("Paper", &note("the words", "")), ("the words".into(), "Paper, page 4".into()));
        assert_eq!(lines("Paper", &note("the words", "why?")), ("why?".into(), "“the words”\nPaper, page 4".into()));
        assert_eq!(lines("Paper", &note(" ", "")).0, "Ink");
    }

    #[test]
    fn other_notes_have_another_number() {
        let path = Path::new("/a.pdf");
        assert_eq!(print_of(path, &[note("a", "b")]), print_of(path, &[note("a", "b")]));
        assert_ne!(print_of(path, &[note("a", "b")]), print_of(path, &[note("a", "c")]));
        assert_ne!(print_of(path, &[note("a", "b")]), print_of(Path::new("/b.pdf"), &[note("a", "b")]));
    }
}
