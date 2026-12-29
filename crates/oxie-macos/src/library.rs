//! The user's library: which folders it shows, their own groups, and how far they have read.
//!
//! PDFs stay where they are. Everything here is a list of paths kept in Application Support.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use crate::reading_state;
use crate::recent::support_dir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupKind {
    Collection,
    /// Its members are in reading order.
    Series,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: u32,
    pub name: String,
    pub kind: GroupKind,
    pub members: Vec<PathBuf>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Library {
    pub folders: Vec<PathBuf>,
    pub groups: Vec<Group>,
    pub favorites: BTreeSet<PathBuf>,
    /// Titles typed by the user.
    pub titles: HashMap<PathBuf, String>,
}

thread_local! {
    static LIBRARY: RefCell<Option<Library>> = const { RefCell::new(None) };
}

fn store_path() -> Option<PathBuf> {
    Some(support_dir()?.join("library.txt"))
}

/// Read the library.
pub fn read<R>(f: impl FnOnce(&Library) -> R) -> R {
    LIBRARY.with_borrow_mut(|slot| {
        f(slot.get_or_insert_with(|| {
            let text = store_path().and_then(|p| fs::read_to_string(p).ok());
            Library::parse(&text.unwrap_or_default())
        }))
    })
}

/// Change the library and save it.
pub fn edit<R>(f: impl FnOnce(&mut Library) -> R) -> R {
    read(|_| ());
    LIBRARY.with_borrow_mut(|slot| {
        let library = slot.get_or_insert_default();
        let result = f(library);
        if let Some(file) = store_path() {
            write_whole(&file, &library.to_text());
        }
        result
    })
}

/// Replace `file` in one step, so that it is never left half written.
pub fn write_whole(file: &Path, text: &str) {
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let draft = file.with_extension("new");
    if fs::write(&draft, text).is_ok() {
        let _ = fs::rename(&draft, file);
    }
}

/// One line of fields, whatever characters they hold.
pub fn join_fields(fields: &[&str]) -> String {
    let safe = fields.iter().map(|f| {
        f.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "\\r")
    });
    safe.collect::<Vec<_>>().join("\t")
}

pub fn split_fields(line: &str) -> Vec<String> {
    let plain = |field: &str| {
        let mut out = String::with_capacity(field.len());
        let mut chars = field.chars();
        while let Some(c) = chars.next() {
            out.push(match c {
                '\\' => match chars.next() {
                    Some('t') => '\t',
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some(other) => other,
                    None => '\\',
                },
                c => c,
            });
        }
        out
    };
    line.split('\t').map(plain).collect()
}

impl Library {
    fn parse(text: &str) -> Self {
        let mut library = Self::default();
        for line in text.lines() {
            let fields = split_fields(line);
            let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
            match fields[..] {
                ["folder", path] => library.folders.push(path.into()),
                ["favorite", path] => {
                    library.favorites.insert(path.into());
                }
                ["title", path, title] => {
                    library.titles.insert(path.into(), title.to_string());
                }
                [kind @ ("collection" | "series"), id, name] => {
                    if let Ok(id) = id.parse() {
                        let kind = if kind == "series" { GroupKind::Series } else { GroupKind::Collection };
                        library.groups.push(Group { id, name: name.to_string(), kind, members: Vec::new() });
                    }
                }
                ["member", id, path] => {
                    let id = id.parse().ok();
                    if let Some(g) = library.groups.iter_mut().find(|g| Some(g.id) == id) {
                        g.members.push(path.into());
                    }
                }
                _ => {}
            }
        }
        library
    }

    fn to_text(&self) -> String {
        let mut lines = Vec::new();
        let mut add = |fields: &[&str]| lines.push(join_fields(fields));
        for f in &self.folders {
            add(&["folder", &f.to_string_lossy()]);
        }
        for g in &self.groups {
            let id = g.id.to_string();
            let kind = if g.kind == GroupKind::Series { "series" } else { "collection" };
            add(&[kind, &id, &g.name]);
            for m in &g.members {
                add(&["member", &id, &m.to_string_lossy()]);
            }
        }
        for f in &self.favorites {
            add(&["favorite", &f.to_string_lossy()]);
        }
        let mut titles: Vec<_> = self.titles.iter().collect();
        titles.sort();
        for (path, title) in titles {
            add(&["title", &path.to_string_lossy(), title]);
        }
        lines.join("\n")
    }

    pub fn add_folder(&mut self, path: &Path) {
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !self.folders.contains(&path) {
            self.folders.push(path);
            self.folders.sort_by(|a, b| natural_order(&file_name(a), &file_name(b)));
        }
    }

    pub fn group(&self, id: u32) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub fn group_mut(&mut self, id: u32) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.id == id)
    }

    /// A new group. A series starts out in the order of its volume numbers.
    pub fn add_group(&mut self, name: &str, kind: GroupKind, members: &[PathBuf]) -> u32 {
        let id = self.groups.iter().map(|g| g.id).max().unwrap_or(0) + 1;
        let mut group = Group { id, name: name.to_string(), kind, members: Vec::new() };
        group.insert(members, usize::MAX);
        if kind == GroupKind::Series {
            group.sort_by_volume();
        }
        self.groups.push(group);
        id
    }

    pub fn set_favorite(&mut self, path: &Path, on: bool) {
        if on {
            self.favorites.insert(path.to_path_buf());
        } else {
            self.favorites.remove(path);
        }
    }

    /// The volume that follows `path` in a series.
    pub fn next_in_series(&self, path: &Path) -> Option<PathBuf> {
        self.groups.iter().filter(|g| g.kind == GroupKind::Series).find_map(|g| {
            let at = g.members.iter().position(|m| m == path)?;
            g.members[at + 1..].iter().find(|m| m.exists()).cloned()
        })
    }
}

impl Group {
    /// Put `paths` before the member now at `at`, moving those already here.
    pub fn insert(&mut self, paths: &[PathBuf], at: usize) {
        let at = at.min(self.members.len());
        let anchor = self.members[at..].iter().find(|m| !paths.contains(m)).cloned();
        self.members.retain(|m| !paths.contains(m));
        let at = anchor
            .and_then(|a| self.members.iter().position(|m| *m == a))
            .unwrap_or(self.members.len());
        let mut fresh: Vec<PathBuf> = Vec::new();
        for p in paths {
            if !fresh.contains(p) {
                fresh.push(p.clone());
            }
        }
        self.members.splice(at..at, fresh);
    }

    /// Like `insert` at the end, but leaves the ones already here where they are.
    pub fn append(&mut self, paths: &[PathBuf]) {
        for p in paths {
            if !self.members.contains(p) {
                self.members.push(p.clone());
            }
        }
    }

    pub fn sort_by_volume(&mut self) {
        self.members.sort_by(|a, b| volume_order(&stem(a), &stem(b)));
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy()).into_owned()
}

pub fn stem(path: &Path) -> String {
    path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Alphabetical, ignoring case, with numbers in counting order.
pub fn natural_order(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (a.as_str(), b.as_str());
    let number = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    loop {
        let (nx, ny) = (number(x), number(y));
        let order = if nx > 0 && ny > 0 {
            let (dx, dy) = (x[..nx].trim_start_matches('0'), y[..ny].trim_start_matches('0'));
            (x, y) = (&x[nx..], &y[ny..]);
            dx.len().cmp(&dy.len()).then_with(|| dx.cmp(dy))
        } else {
            match (x.chars().next(), y.chars().next()) {
                (Some(cx), Some(cy)) => {
                    (x, y) = (&x[cx.len_utf8()..], &y[cy.len_utf8()..]);
                    cx.cmp(&cy)
                }
                (cx, cy) => return cx.is_some().cmp(&cy.is_some()),
            }
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// The number after a word such as "Vol." or "Chapter".
fn volume_number(name: &str) -> Option<u32> {
    const WORDS: [&str; 10] =
        ["volume", "vol", "book", "part", "chapter", "chap", "ch", "band", "lecture", "v"];
    let name = name.to_lowercase();
    let mut words = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .peekable();
    while let Some(word) = words.next() {
        for label in WORDS {
            let Some(rest) = word.strip_prefix(label) else { continue };
            let digits = if rest.is_empty() { words.peek().copied().unwrap_or("") } else { rest };
            if let Ok(n) = digits.parse() {
                return Some(n);
            }
        }
    }
    None
}

pub fn volume_order(a: &str, b: &str) -> Ordering {
    match (volume_number(a), volume_number(b)) {
        (Some(x), Some(y)) => x.cmp(&y).then_with(|| natural_order(a, b)),
        (None, None) => natural_order(a, b),
        // Without a number it is most likely an introduction or an overview.
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
    }
}

/// The title stored in a PDF, unless it is one of the leftovers that programs put there.
pub fn useful_title(title: &str) -> Option<String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = title.to_lowercase();
    let leftover = lower.starts_with("microsoft ")
        || lower.starts_with("untitled")
        || lower.starts_with("doi:")
        || lower.starts_with("pii:")
        || lower.contains(".indd")
        || lower.contains(".qxd")
        || [".doc", ".docx", ".dvi", ".tex", ".pdf", ".rtf", ".ps", ".ppt", ".pptx"]
            .iter()
            .any(|e| lower.ends_with(e));
    let letters = title.chars().filter(|c| c.is_alphabetic()).count();
    (!leftover && letters >= 4 && letters * 2 >= title.chars().count() && title.contains(' '))
        .then_some(title)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    New,
    /// On this page, counted from 1.
    Reading(u32),
    Finished,
}

/// How far someone has read who left off on `last_page`, counted from 0.
pub fn progress(last_page: Option<u32>, pages: u32) -> Progress {
    match last_page {
        None => Progress::New,
        Some(0) if pages != 1 => Progress::New,
        // The page in the middle of the window is often the one before the last.
        Some(p) if p + 1 >= pages || (pages >= 4 && p + 2 >= pages) => Progress::Finished,
        Some(p) => Progress::Reading(p + 1),
    }
}

/// Where the user left off in each file, most recent first.
pub struct ReadingLog(HashMap<PathBuf, (usize, u32)>);

impl ReadingLog {
    pub fn load() -> Self {
        Self::new(reading_state::last_pages())
    }

    fn new(list: Vec<(PathBuf, u32)>) -> Self {
        Self(list.into_iter().enumerate().map(|(i, (path, page))| (path, (i, page))).collect())
    }

    pub fn last_page(&self, path: &Path) -> Option<u32> {
        self.0.get(path).map(|e| e.1)
    }

    /// Lower is more recent.
    pub fn rank(&self, path: &Path) -> usize {
        self.0.get(path).map_or(usize::MAX, |e| e.0)
    }
}

/// What to read next out of `files`, each with its progress and how recently it was open.
pub fn up_next(files: &[(Progress, usize)], kind: Option<GroupKind>) -> Option<usize> {
    let open = files
        .iter()
        .enumerate()
        .filter(|(_, f)| matches!(f.0, Progress::Reading(_)))
        .min_by_key(|(_, f)| f.1)
        .map(|(i, _)| i);
    if open.is_some() || kind != Some(GroupKind::Series) {
        return open;
    }
    let after = files.iter().rposition(|f| f.0 == Progress::Finished).map_or(0, |i| i + 1);
    let mut order = (after..files.len()).chain(0..after);
    order.find(|&i| files[i].0 == Progress::New)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn a_library_reads_back_as_it_was_saved() {
        let folders = paths(&["/b/Papers", "/a\tb\\n"]);
        let mut lib = Library { folders, ..Default::default() };
        let id = lib.add_group("Springer\nLNCS", GroupKind::Series, &paths(&["/x/Vol 10.pdf", "/x/Vol 2.pdf"]));
        lib.add_group("Thesis", GroupKind::Collection, &paths(&["/x/b.pdf", "/x/a.pdf"]));
        lib.set_favorite(Path::new("/x/a.pdf"), true);
        lib.titles.insert("/x/a.pdf".into(), "A better\ttitle".into());
        assert_eq!(Library::parse(&lib.to_text()), lib);
        assert_eq!(lib.group(id).unwrap().members, paths(&["/x/Vol 2.pdf", "/x/Vol 10.pdf"]));
        assert_eq!(lib.groups[1].members, paths(&["/x/b.pdf", "/x/a.pdf"]), "a collection keeps its order");
    }

    #[test]
    fn volumes_sort_by_their_number() {
        let mut names = vec![
            "Algorithms Vol. 10 - Graphs", "Algorithms_vol2", "Algorithms Volume 1", "Algorithms overview",
            "Algorithms, Part 3",
        ];
        names.sort_by(|a, b| volume_order(a, b));
        assert_eq!(names, [
            "Algorithms overview", "Algorithms Volume 1", "Algorithms_vol2", "Algorithms, Part 3",
            "Algorithms Vol. 10 - Graphs",
        ]);
        let mut plain = vec!["7601", "paper 12", "paper 9", "Paper 010"];
        plain.sort_by(|a, b| volume_order(a, b));
        assert_eq!(plain, ["7601", "paper 9", "Paper 010", "paper 12"]);
        assert_eq!(volume_number("Convolution networks 2019"), None);
        assert_eq!(volume_number("a vast v3 draft"), Some(3));
    }

    #[test]
    fn moving_members_keeps_the_rest_in_order() {
        let mut g = Group { id: 1, name: String::new(), kind: GroupKind::Series, members: paths(&["a", "b", "c", "d"]) };
        g.insert(&paths(&["a", "b"]), 3);
        assert_eq!(g.members, paths(&["c", "a", "b", "d"]));
        g.insert(&paths(&["d", "new"]), 0);
        assert_eq!(g.members, paths(&["d", "new", "c", "a", "b"]));
        g.insert(&paths(&["c"]), 2);
        assert_eq!(g.members, paths(&["d", "new", "c", "a", "b"]), "dropped where it was");
        g.append(&paths(&["d", "z"]));
        assert_eq!(g.members, paths(&["d", "new", "c", "a", "b", "z"]));
    }

    #[test]
    fn progress_and_what_comes_next() {
        use Progress::{Finished, New, Reading};
        assert_eq!(progress(None, 10), New);
        assert_eq!(progress(Some(0), 10), New);
        assert_eq!(progress(Some(4), 10), Reading(5));
        assert_eq!(progress(Some(8), 10), Finished);
        assert_eq!(progress(Some(0), 1), Finished);
        assert_eq!(progress(None, 1), New);

        let series = Some(GroupKind::Series);
        assert_eq!(up_next(&[(Finished, 1), (New, 9), (New, 9)], series), Some(1));
        assert_eq!(up_next(&[(Finished, 1), (Reading(3), 2), (Reading(2), 0)], series), Some(2));
        assert_eq!(up_next(&[(New, 9), (New, 9)], series), Some(0));
        assert_eq!(up_next(&[(New, 9), (New, 9)], None), None);
        assert_eq!(up_next(&[(New, 9), (Finished, 1)], series), Some(0), "a volume left out before");
        assert_eq!(up_next(&[(Finished, 0)], series), None);
    }

    #[test]
    fn leftover_titles_are_ignored() {
        for bad in ["Microsoft Word - thesis.doc", "untitled", "PII: S0305-0548(20)30222-7", "7123", "main.dvi", "x y 12345678"] {
            assert_eq!(useful_title(bad), None, "{bad}");
        }
        assert_eq!(useful_title(" Integrated  supply chain\nscheduling ").as_deref(), Some("Integrated supply chain scheduling"));
    }
}
