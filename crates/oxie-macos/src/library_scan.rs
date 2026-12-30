//! Finds the PDFs in the library's folders and reads their details and covers, off the main
//! thread. What it learns is kept, so a file is read once and again only after it changes.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::macos::fs::MetadataExt as _;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use objc2::rc::autoreleasepool;
use oxie_core::{EngineError, PageIndex, PageRotation, PdfEngine};
use oxie_pdfium::PdfiumEngine;

use crate::library::{join_fields, split_fields, useful_title, write_whole};
use crate::library_text::{self, Reading};
use crate::moved::{self, Moves, Seen, Table};
use crate::power;
use crate::recent::support_dir;
use crate::spotlight;

const COVER_WIDTH_PX: u32 = 300;
const MAX_DEPTH: usize = 16;
const MAX_FILES: usize = 20_000;
/// Folders that look like files in the Finder, or that hold programs rather than documents.
const SKIPPED: [&str; 8] =
    ["app", "bundle", "framework", "photoslibrary", "rtfd", "pages", "key", "numbers"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    pub pages: u32,
    pub title: Option<String>,
    pub author: Option<String>,
    pub state: FileState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    Readable,
    Locked,
    Damaged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    size: u64,
    pub modified: u64,
    /// In iCloud only. Reading it would download it.
    pub offline: bool,
    pub details: Option<Details>,
}

pub enum Update {
    /// Files or folders were moved in Finder. A listing follows.
    Moved(Arc<Moves>),
    Listing { files: Vec<Found>, unreadable: Vec<PathBuf> },
    Details(Vec<(PathBuf, Details)>),
    /// PDFs whose words have not been read yet, and those with scanned pages left to read.
    /// `waiting` if the rest is put off to save energy.
    Words { unread: usize, scans: usize, waiting: bool },
    Done,
}

/// The newest scan. Older ones stop when they see that they are not it.
static CURRENT: AtomicU64 = AtomicU64::new(0);
/// Held by the scan that is using the files below.
static RUNNING: Mutex<()> = Mutex::new(());
/// Wakes a scan that waits for power when a newer one begins.
static NEWER: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

fn index_path() -> Option<PathBuf> {
    Some(support_dir()?.join("library-index.tsv"))
}

fn covers_dir() -> Option<PathBuf> {
    Some(support_dir()?.join("library-covers"))
}

pub fn cover_path(path: &Path) -> Option<PathBuf> {
    Some(covers_dir()?.join(format!("{:016x}.jpg", crate::recent::path_hash(path))))
}

/// Look through `folders` and also at `files`, which may be anywhere. Only on the main thread.
pub fn start(
    engine: PdfiumEngine,
    folders: Vec<PathBuf>,
    files: Vec<PathBuf>,
    send: impl Fn(Update) + Send + 'static,
) {
    let turn = {
        let _held = NEWER.0.lock().unwrap_or_else(|e| e.into_inner());
        CURRENT.fetch_add(1, Ordering::SeqCst) + 1
    };
    NEWER.1.notify_all();
    let moves_known = moved::count();
    let scan = move || {
        // Reading a whole library may take a while and should not be felt.
        unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0) };
        let _running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        let stopped = || CURRENT.load(Ordering::SeqCst) != turn;
        if !stopped() {
            // The scan before this one may have found that these were moved.
            let moves = moved::since(moves_known);
            let now = |p: PathBuf| moves.iter().fold(p, |p, m| m.new_or_same(p));
            let (folders, files) = [folders, files].map(|l| l.into_iter().map(now).collect::<Vec<_>>()).into();
            // The main thread never waits for a scan, so a scan may wait for it.
            let bring = |moves: Arc<Moves>| dispatch2::DispatchQueue::main().exec_sync(move || moved::apply(&moves));
            run(&engine, folders, files, &bring, &send, &stopped);
        }
    };
    let _ = std::thread::Builder::new().name("oxie-library".into()).spawn(scan);
}

fn run(
    engine: &PdfiumEngine,
    folders: Vec<PathBuf>,
    extra: Vec<PathBuf>,
    bring: &dyn Fn(Arc<Moves>),
    send: &dyn Fn(Update),
    stopped: &dyn Fn() -> bool,
) {
    let Some(support) = support_dir() else { return };
    let mut table = Table::open(&support);
    let mut moved_folders = table.find_folders();
    let folders: Vec<_> = folders.into_iter().map(|f| moved_folders.moves.new_or_same(f)).collect();

    let mut unreadable = Vec::new();
    let mut paths = Vec::new();
    for folder in &folders {
        if !walk(folder, 0, &mut paths, stopped) {
            unreadable.push(folder.clone());
        }
    }
    let listed = paths.len();
    paths.extend(extra.iter().cloned());
    if stopped() {
        return;
    }

    let mut index = load_index();
    let mut seen = HashSet::new();
    let mut files: Vec<Found> = Vec::new();
    let mut here: HashMap<PathBuf, Seen> = HashMap::new();
    for (i, path) in paths.into_iter().enumerate() {
        let Some((file, known)) = look_at(&table, &path) else { continue };
        if !seen.insert(path.clone()) {
            continue;
        }
        if let Some(known) = known {
            here.insert(path, Seen { known, listed: i < listed });
        }
        files.push(file);
    }

    let mut search = table.find_files(&here);
    let moves = search.moves.and(std::mem::take(&mut moved_folders.moves));
    if !moves.is_empty() {
        files.retain(|f| !moves.respells(&f.path));
        here.retain(|p, _| !moves.respells(p));
        seen.retain(|p| !moves.respells(p));
        for path in extra.iter().filter_map(|p| moves.to(p)) {
            if !seen.contains(&path)
                && let Some((file, known)) = look_at(&table, &path)
            {
                here.extend(known.map(|known| (path.clone(), Seen { known, listed: true })));
                seen.insert(path);
                files.push(file);
            }
        }
        let moves = Arc::new(moves);
        repath_own_files(&mut index, &moves);
        bring(Arc::clone(&moves));
        save_index(&index);
        send(Update::Moved(Arc::clone(&moves)));
        search.moves = Arc::unwrap_or_clone(moves);
    }
    for search in [&search, &moved_folders] {
        table.follow(search);
    }
    for (path, seen) in &here {
        table.note(path.clone(), seen.known);
    }
    let places = crate::reading_state::places().into_iter().map(|p| p.0);
    let recent = crate::recent::listed().into_iter().map(|r| r.path);
    table.note_others(&here, &[&search, &moved_folders], folders.into_iter().chain(places).chain(recent).collect());
    table.save();
    drop(table);

    for file in &mut files {
        if let Some(known) = index.get(&file.path)
            && (known.size, known.modified) == (file.size, file.modified)
        {
            file.details.clone_from(&known.details);
        }
    }
    // Forget files that are gone, unless they are only out of reach for now.
    index.retain(|p, _| {
        seen.contains(p) || search.out_of_reach.contains(p) || unreadable.iter().any(|f| p.starts_with(f))
    });
    tidy_covers(&index);
    library_text::tidy(index.keys());
    send(Update::Listing { files: files.clone(), unreadable });

    let mut batch = Vec::new();
    let mut last = Instant::now();
    let mut unsaved = 0;
    for mut file in files {
        if stopped() {
            break;
        }
        let has_cover = || cover_path(&file.path).is_some_and(|c| c.exists());
        let ready = file.details.as_ref().is_some_and(|d| d.state != FileState::Readable || has_cover());
        if ready || file.offline {
            continue;
        }
        // The pool frees each cover's bitmap here, not when the whole scan is over.
        let read = || autoreleasepool(|_| read(engine, &file.path));
        let details = std::panic::catch_unwind(AssertUnwindSafe(read))
            .unwrap_or(Details { pages: 0, title: None, author: None, state: FileState::Damaged });
        file.details = Some(details.clone());
        batch.push((file.path.clone(), details));
        index.insert(file.path.clone(), file);
        unsaved += 1;
        if last.elapsed() > Duration::from_millis(400) {
            send(Update::Details(std::mem::take(&mut batch)));
            last = Instant::now();
        }
        if unsaved >= 50 {
            save_index(&index);
            unsaved = 0;
        }
        // Leave room for the pages of a document that is open.
        std::thread::sleep(Duration::from_millis(4));
    }
    save_index(&index);
    if !batch.is_empty() {
        send(Update::Details(batch));
    }
    read_words(engine, &index, &seen, send, stopped);
    if !stopped() {
        send(Update::Done);
    }
}

/// A PDF as it is now, and what tells it from others.
fn look_at(table: &Table, path: &Path) -> Option<(Found, Option<moved::Known>)> {
    const DATALESS: u32 = 0x4000_0000;
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    let file = Found {
        path: path.to_path_buf(),
        size: meta.len(),
        modified: modified.map_or(0, |d| d.as_secs()),
        offline: meta.st_flags() & DATALESS != 0,
        details: None,
    };
    Some((file, moved::Known::new(&table.volumes, &meta)))
}

/// Bring along what was read of files that were moved, before it is forgotten.
fn repath_own_files(index: &mut HashMap<PathBuf, Found>, moves: &Moves) {
    repath_index(index, moves);
    if let Some(dir) = covers_dir() {
        moves.rename_kept(&dir, "jpg", true);
    }
    library_text::repath(moves);
}

fn repath_index(index: &mut HashMap<PathBuf, Found>, moves: &Moves) {
    let moving: Vec<_> = index.keys().filter_map(|p| Some((p.clone(), moves.to(p)?))).collect();
    let taken: Vec<_> = moving.into_iter().filter_map(|(old, new)| Some((new, index.remove(&old)?))).collect();
    // What was read of the file itself is right, and not what was read of one before it.
    index.extend(taken.into_iter().map(|(new, f)| (new.clone(), Found { path: new, ..f })));
}

/// Read the words in every PDF that is new or changed, and after that those in scanned pages,
/// which takes much longer.
fn read_words(
    engine: &PdfiumEngine,
    index: &HashMap<PathBuf, Found>,
    seen: &HashSet<PathBuf>,
    send: &dyn Fn(Update),
    stopped: &dyn Fn() -> bool,
) {
    let readable = |f: &&Found| {
        !f.offline && seen.contains(&f.path) && f.details.as_ref().is_some_and(|d| d.state == FileState::Readable)
    };
    let mut files: Vec<&Found> = index.values().filter(readable).collect();
    for f in index.values().filter(|f| f.details.as_ref().is_some_and(|d| d.state == FileState::Locked)) {
        library_text::forget(&f.path);
    }
    spotlight::sync(&library_text::with_notes(files.iter().map(|f| f.path.clone()).collect()));
    // The newest files are the ones most likely to be looked for.
    files.sort_by_key(|f| std::cmp::Reverse(f.modified));
    let state = |f: &Found| library_text::state_of(&f.path, f.size, f.modified);
    let mut last = Instant::now();
    for (wanted, scans) in [(Reading::Missing, false), (Reading::WithoutScans, true)] {
        let list: Vec<_> = files.iter().filter(|f| state(f) == wanted).collect();
        let progress = |done: usize, waiting: bool| {
            let left = list.len() - done;
            let (unread, scans) = if scans { (0, left) } else { (left, 0) };
            send(Update::Words { unread, scans, waiting });
        };
        progress(0, false);
        // Asked for on every page, so it is not looked up each time.
        let checked = Cell::new((Instant::now(), power::now().puts_off(list.len(), scans)));
        let put_off = || {
            if checked.get().0.elapsed() > Duration::from_secs(5) {
                checked.set((Instant::now(), power::now().puts_off(list.len(), scans)));
            }
            checked.get().1
        };
        for (i, f) in list.iter().enumerate() {
            loop {
                if put_off() {
                    progress(i, true);
                    while put_off() && !stopped() {
                        wait_for_newer(stopped);
                    }
                    progress(i, false);
                }
                if stopped() {
                    return;
                }
                let work = || library_text::read_file(engine, &f.path, f.size, f.modified, scans, &|| stopped() || put_off());
                let read = std::panic::catch_unwind(AssertUnwindSafe(|| autoreleasepool(|_| work())));
                if !scans && matches!(read, Ok(Some(()))) {
                    spotlight::update(&f.path, library_text::notes_of(&f.path));
                }
                // Go on with this one if it was only interrupted to save energy.
                if stopped() || !put_off() {
                    break;
                }
            }
            if last.elapsed() > Duration::from_secs(2) {
                progress(i + 1, false);
                last = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        if !stopped() {
            progress(list.len(), false);
        }
    }
}

/// Sleep for a while, or until a newer scan begins.
fn wait_for_newer(stopped: &dyn Fn() -> bool) {
    let held = NEWER.0.lock().unwrap_or_else(|e| e.into_inner());
    let _ = NEWER.1.wait_timeout_while(held, Duration::from_secs(30), |()| !stopped());
}

/// Read a PDF again that was just saved, if it is in the library, so that its new notes are
/// found right away.
pub fn read_again(engine: PdfiumEngine, path: PathBuf) {
    let read = move || {
        if let Some(support) = support_dir() {
            // Saving put another file in its place.
            moved::note_in(&support, &path);
        }
        if !load_index().contains_key(&path) {
            return;
        }
        let Ok(meta) = fs::metadata(&path) else { return };
        let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        if library_text::read_file(&engine, &path, meta.len(), modified, false, &|| false).is_some() {
            spotlight::update(&path, library_text::notes_of(&path));
        }
    };
    let _ = std::thread::Builder::new().name("oxie-library-saved".into()).spawn(move || {
        unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0) };
        autoreleasepool(|_| read());
    });
}

/// Collect the PDFs under `folder`. False if it could not be read.
fn walk(folder: &Path, depth: usize, out: &mut Vec<PathBuf>, stopped: &dyn Fn() -> bool) -> bool {
    let Ok(entries) = fs::read_dir(folder) else { return false };
    for entry in entries.flatten() {
        if stopped() || out.len() >= MAX_FILES {
            break;
        }
        let path = entry.path();
        let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        // Links are not followed: they could lead back here.
        let Ok(kind) = entry.file_type() else { continue };
        if hidden {
            continue;
        }
        if kind.is_file() && extension == "pdf" {
            out.push(path);
        } else if kind.is_dir()
            && depth < MAX_DEPTH
            && !SKIPPED.contains(&extension.as_str())
            && entry.file_name() != "node_modules"
        {
            walk(&path, depth + 1, out, stopped);
        }
    }
    true
}

fn read(engine: &PdfiumEngine, path: &Path) -> Details {
    let failed = |state| Details { pages: 0, title: None, author: None, state };
    let session = match engine.open_file(path, None) {
        Ok(session) => session,
        Err(EngineError::PasswordRequired) => return failed(FileState::Locked),
        Err(_) => return failed(FileState::Damaged),
    };
    let mut pixels = Vec::new();
    if let Ok(size) = session.render_overview(PageIndex::new(0), COVER_WIDTH_PX, PageRotation::Deg0, &mut pixels)
        && let Some(jpeg) = crate::state::jpeg_data(size, &pixels)
    {
        save_cover(path, &jpeg);
    }
    let meta = session.metadata();
    Details {
        pages: meta.page_count,
        title: meta.title.as_deref().and_then(useful_title),
        author: meta.author.as_deref().map(str::trim).filter(|a| a.len() > 2 && !a.eq_ignore_ascii_case("anonymous")).map(str::to_string),
        state: FileState::Readable,
    }
}

/// Covers show what is in a document, so only this user may read them.
fn save_cover(path: &Path, jpeg: &[u8]) {
    let (Some(dir), Some(file)) = (covers_dir(), cover_path(path)) else { return };
    let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
    let open = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(file);
    if let Ok(mut out) = open {
        let _ = std::io::Write::write_all(&mut out, jpeg);
    }
}

fn tidy_covers(index: &HashMap<PathBuf, Found>) {
    let Some(entries) = covers_dir().and_then(|d| fs::read_dir(d).ok()) else { return };
    let kept: HashSet<_> = index.keys().filter_map(|p| cover_path(p)).collect();
    for entry in entries.flatten() {
        if !kept.contains(&entry.path()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn load_index() -> HashMap<PathBuf, Found> {
    let text = index_path().and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default();
    text.lines().filter_map(parse_row).map(|f| (f.path.clone(), f)).collect()
}

/// The files that were in the library when it was last looked through.
pub fn known_files() -> Vec<PathBuf> {
    load_index().into_keys().collect()
}

/// Those of them that can be read without a password.
pub fn readable_files() -> Vec<PathBuf> {
    let readable = |f: &Found| f.details.as_ref().is_some_and(|d| d.state == FileState::Readable);
    load_index().into_values().filter(readable).map(|f| f.path).collect()
}

fn save_index(index: &HashMap<PathBuf, Found>) {
    if let Some(file) = index_path() {
        write_whole(&file, &index.values().filter_map(row).collect::<Vec<_>>().join("\n"));
    }
}

fn row(file: &Found) -> Option<String> {
    let d = file.details.as_ref()?;
    let state = match d.state {
        FileState::Readable => "ok",
        FileState::Locked => "locked",
        FileState::Damaged => "damaged",
    };
    Some(join_fields(&[
        &file.path.to_string_lossy(),
        &file.size.to_string(),
        &file.modified.to_string(),
        &d.pages.to_string(),
        state,
        d.title.as_deref().unwrap_or(""),
        d.author.as_deref().unwrap_or(""),
    ]))
}

fn parse_row(line: &str) -> Option<Found> {
    let [path, size, modified, pages, state, title, author] = split_fields(line).try_into().ok()?;
    let text = |s: String| (!s.is_empty()).then_some(s);
    Some(Found {
        path: path.into(),
        size: size.parse().ok()?,
        modified: modified.parse().ok()?,
        offline: false,
        details: Some(Details {
            pages: pages.parse().ok()?,
            title: text(title),
            author: text(author),
            state: match state.as_str() {
                "ok" => FileState::Readable,
                "locked" => FileState::Locked,
                _ => FileState::Damaged,
            },
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_searched_and_rows_read_back() {
        let dir = std::env::temp_dir().join(format!("oxie_library_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["Springer/Series A", ".hidden", "Tool.app"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for file in ["a.pdf", "note.txt", ".b.pdf", "Springer/Series A/C.PDF", ".hidden/d.pdf", "Tool.app/e.pdf"] {
            fs::write(dir.join(file), b"%PDF").unwrap();
        }
        std::os::unix::fs::symlink(&dir, dir.join("loop")).unwrap();
        let mut out = Vec::new();
        assert!(walk(&dir, 0, &mut out, &|| false));
        out.sort();
        assert_eq!(out, [dir.join("Springer/Series A/C.PDF"), dir.join("a.pdf")]);
        assert!(!walk(&dir.join("missing"), 0, &mut out, &|| false));
        let _ = fs::remove_dir_all(&dir);

        let file = Found {
            path: "/x/a\tb.pdf".into(),
            size: 5,
            modified: 9,
            offline: false,
            details: Some(Details {
                pages: 3,
                title: Some("Tabs\tand lines".into()),
                author: None,
                state: FileState::Locked,
            }),
        };
        assert_eq!(parse_row(&row(&file).unwrap()), Some(file));
    }

    #[test]
    fn details_go_along_with_a_moved_file() {
        let file = |path: &str, size| Found { path: path.into(), size, modified: 1, offline: false, details: None };
        let mut index: HashMap<PathBuf, Found> =
            [file("/a", 1), file("/b", 2), file("/c", 3)].into_iter().map(|f| (f.path.clone(), f)).collect();
        repath_index(&mut index, &Moves::one("/a".into(), "/b".into()));
        assert_eq!(index.len(), 2);
        assert_eq!(index[Path::new("/b")], file("/b", 1), "the file that is there now");
    }

    /// Runs whole scans in a home folder of its own, which has to be given to the built test:
    /// `HOME=$(mktemp -d) OXIE_PDFIUM_PATH=… target/debug/…/oxie-… --ignored whole_scan`
    #[test]
    #[ignore]
    fn a_whole_scan_follows_moved_files() {
        use crate::library::{self, GroupKind};
        use crate::{links, reading_state, recent, references};
        let home = fs::canonicalize(std::env::var_os("HOME").unwrap()).unwrap();
        assert!(home.starts_with(fs::canonicalize(std::env::temp_dir()).unwrap()), "never the real one");
        // Keeps the notes of this test out of Spotlight. It is forgotten when the test ends.
        let off = objc2_foundation::NSDictionary::from_slices(
            &[&*objc2_foundation::NSString::from_str("NotesNotInSpotlight")],
            &[objc2_foundation::NSNumber::new_bool(true).as_ref() as &objc2::runtime::AnyObject],
        );
        unsafe { objc2_foundation::NSUserDefaults::standardUserDefaults().registerDefaults(&off) };

        let engine = PdfiumEngine::load_default().unwrap();
        let papers = home.join("Papers");
        fs::create_dir_all(papers.join("Sub")).unwrap();
        let page = oxie_core::DocumentCommand::InsertBlankPage { at_index: 0, size: oxie_core::PageSize::new(300.0, 400.0) };
        let (a, b) = (papers.join("a.pdf"), papers.join("Sub/b.pdf"));
        engine.create_file(&page, &a).unwrap();
        engine.create_file(&page, &b).unwrap();

        // Gives the paths in the listing, whether anything had moved, and how many were read.
        let scan = || {
            let folders = library::read(|l| l.folders.clone());
            let members = library::read(|l| l.groups.iter().flat_map(|g| g.members.clone()).collect());
            let updates = std::cell::RefCell::new(Vec::new());
            // The library of this test belongs to its thread.
            run(&engine, folders, members, &|m| moved::apply(&m), &|u| updates.borrow_mut().push(u), &|| false);
            let (mut listing, mut moved, mut read) = (Vec::new(), false, 0);
            for update in updates.take() {
                match update {
                    Update::Moved(_) => moved = true,
                    Update::Listing { files, .. } => listing = files.into_iter().map(|f| f.path).collect(),
                    Update::Details(d) => read += d.len(),
                    Update::Words { unread, .. } => read += unread,
                    Update::Done => {}
                }
            }
            listing.sort();
            (listing, moved, read)
        };
        library::edit(|l| {
            l.add_folder(&papers);
            l.add_group("G", GroupKind::Collection, &[a.clone(), b.clone()]);
            l.titles.insert(a.clone(), "My title".into());
        });
        reading_state::save_doc_state(&a, &reading_state::SavedDocState { last_page: 4, ..Default::default() });
        recent::record_recent(&a);
        references::keep(vec![(a.clone(), oxie_core::citation::Reference { title: "Cited".into(), ..Default::default() })]);
        let link = links::parse(&links::make(&a, PageIndex::new(0), None)).unwrap();
        let (listing, moved, read) = scan();
        assert_eq!((listing, moved), (vec![b.clone(), a.clone()], false));
        assert!(read >= 2);
        assert!(!scan().1);

        // Renamed while Oxie was not looking, and its folder too.
        let work = home.join("Work");
        let (a2, b2) = (work.join("renamed.pdf"), work.join("Sub/b.pdf"));
        fs::rename(&a, papers.join("renamed.pdf")).unwrap();
        fs::rename(&papers, &work).unwrap();
        let (listing, moved, read) = scan();
        assert_eq!((listing, moved, read), (vec![b2.clone(), a2.clone()], true, 0), "nothing is read again");
        library::read(|l| {
            assert_eq!(l.folders, std::slice::from_ref(&work));
            assert_eq!(l.groups[0].members, [a2.clone(), b2.clone()]);
            assert_eq!(l.titles.get(&a2).unwrap(), "My title");
        });
        assert_eq!(reading_state::load_doc_state(&a2).unwrap().last_page, 4);
        assert_eq!(references::known(&a2).unwrap().title, "Cited");
        assert_eq!(recent::listed()[0].path, a2);
        assert_eq!(links::find(&link), Some(a2.clone()));
        assert!(cover_path(&a2).unwrap().exists() && !cover_path(&a).unwrap().exists());
        assert_eq!(scan(), (vec![b2, a2.clone()], false, 0), "found once");

        // Moved out of the library, but in a group.
        let a3 = home.join("Desk.pdf");
        fs::rename(&a2, &a3).unwrap();
        crate::moved::follow_opened(&a3);
        assert_eq!(reading_state::load_doc_state(&a3).unwrap().last_page, 4);
        let (listing, moved, read) = scan();
        assert!(listing.contains(&a3) && listing.len() == 2 && moved && read == 0);
        assert!(library::read(|l| l.files.contains(&a3)));
    }
}
