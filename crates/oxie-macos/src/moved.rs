//! Follows PDFs and library folders that were moved or renamed in Finder, so that everything
//! known about them goes along.
//!
//! Oxie knows files by their path. Beside each path it keeps the number that the disk gave the
//! file, which stays the same wherever the file goes on that disk. When a path is empty, macOS
//! is asked where the file with that number is now. Nothing is searched, and nothing is watched
//! in the meantime. If in doubt, a file counts as gone: another file's notes and groups on a PDF
//! are far worse than none.

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, OsStr};
use std::fs;
use std::io::ErrorKind;
use std::os::macos::fs::MetadataExt as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use objc2_foundation::MainThreadMarker;

use crate::library::{self, Library, join_fields, split_fields, write_whole};
use crate::recent::{path_hash, support_dir};
use crate::{links, recent, references};

/// Files that are gone are looked for this long, in seconds. They may come back from the Trash.
const LOOK_FOR: u64 = 365 * 24 * 3600;

/// What tells a file from all others, and one version of it from the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Known {
    /// Made from the name that the disk has for itself, as its number changes when it is
    /// plugged in again.
    volume: u64,
    inode: u64,
    /// This and `modified` are in nanoseconds since 1970.
    born: i64,
    size: u64,
    modified: i64,
    folder: bool,
    /// When it was first found to be gone, or 0.
    missing: u64,
}

impl Known {
    pub fn new(volumes: &Volumes, meta: &fs::Metadata) -> Option<Self> {
        let folder = meta.is_dir();
        let nanos = |seconds: i64, rest: i64| seconds.saturating_mul(1_000_000_000).saturating_add(rest);
        Some(Self {
            volume: volumes.0.iter().find(|v| v.device == meta.st_dev() as i32)?.id,
            inode: meta.st_ino(),
            born: nanos(meta.st_birthtime(), meta.st_birthtime_nsec()),
            // Those of a folder change with everything in it.
            size: if folder { 0 } else { meta.len() },
            modified: if folder { 0 } else { nanos(meta.st_mtime(), meta.st_mtime_nsec()) },
            folder,
            missing: 0,
        })
    }

    /// Whether both are the same file, changed or not. Some disks give a number out again, so
    /// the time it was made has to agree too.
    fn is(&self, other: &Self) -> bool {
        let same_age = if self.born > 0 {
            self.born == other.born
        } else {
            (self.size, self.modified) == (other.size, other.modified)
        };
        (self.volume, self.inode, self.folder) == (other.volume, other.inode, other.folder) && same_age
    }

    /// Whether one may be an exact copy of the other. Other disks may keep the time less exactly.
    fn is_like(&self, other: &Self) -> bool {
        let (a, b) = (self.modified, other.modified);
        let same_time = a == b
            || [100, 1_000, 10_000_000, 1_000_000_000, 2_000_000_000]
                .iter()
                .any(|unit| (a % unit == 0 || b % unit == 0) && a / unit == b / unit);
        self.size == other.size && self.size > 0 && a > 0 && same_time
    }

    fn row(&self, path: &Path) -> String {
        join_fields(&[
            &self.inode.to_string(),
            &format!("{:016x}", self.volume),
            &self.born.to_string(),
            &self.size.to_string(),
            &self.modified.to_string(),
            if self.folder { "folder" } else { "file" },
            &self.missing.to_string(),
            &path.to_string_lossy(),
        ])
    }

    fn parse(line: &str) -> Option<(PathBuf, Self)> {
        // There are thousands of lines, and only the path may hold odd characters.
        let mut fields = line.splitn(8, '\t');
        let [inode, volume, born, size, modified, kind, missing, path] = std::array::from_fn(|_| fields.next());
        let (kind, path) = (kind?, split_fields(path?).into_iter().next()?);
        let known = Self {
            volume: u64::from_str_radix(volume?, 16).ok()?,
            inode: inode?.parse().ok()?,
            born: born?.parse().ok()?,
            size: size?.parse().ok()?,
            modified: modified?.parse().ok()?,
            folder: kind == "folder",
            missing: missing?.parse().ok()?,
        };
        Some((path.into(), known))
    }
}

struct Volume {
    id: u64,
    device: i32,
    system_id: [i32; 2],
}

/// The disks that are there now.
pub struct Volumes(Vec<Volume>);

impl Volumes {
    pub fn now() -> Self {
        // SAFETY: Null asks for the number of disks. The list has room for as many as it says.
        let mounted = unsafe {
            let count = libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT).max(0) as usize + 4;
            let mut list: Vec<libc::statfs> = Vec::with_capacity(count);
            let bytes = (count * size_of::<libc::statfs>()) as i32;
            let found = libc::getfsstat(list.as_mut_ptr(), bytes, libc::MNT_NOWAIT).max(0) as usize;
            list.set_len(found.min(count));
            list
        };
        let volume = |fs: &libc::statfs| {
            // SAFETY: Both names end with a zero, and the number of a disk is two integers.
            let (from, on, system_id) = unsafe {
                let name = |n: &[libc::c_char]| CStr::from_ptr(n.as_ptr()).to_owned();
                let id = std::mem::transmute::<libc::fsid_t, [i32; 2]>(fs.f_fsid);
                (name(&fs.f_mntfromname), name(&fs.f_mntonname), id)
            };
            let local = fs.f_flags & libc::MNT_LOCAL as u32 != 0;
            // One on the network is not asked, as that could take long.
            let uuid = if local { volume_uuid(&on) } else { None };
            let name = match &uuid {
                Some(uuid) => uuid.iter().map(|b| format!("{b:02x}")).collect(),
                None if local => on.to_string_lossy().into_owned(),
                None => from.to_string_lossy().into_owned(),
            };
            Volume { id: path_hash(Path::new(&name)), device: system_id[0], system_id }
        };
        // Snapshots have the name of the disk that they are of.
        Self(mounted.iter().filter(|fs| fs.f_flags & libc::MNT_SNAPSHOT as u32 == 0).map(volume).collect())
    }

    /// Where a file is now. Its old path is empty or taken by another file.
    fn look_up(&self, old: &Path, known: &Known) -> Whereabouts {
        let mut same = self.0.iter().filter(|v| v.id == known.volume);
        // Two disks with one name are copies of each other.
        let (Some(volume), None) = (same.next(), same.next()) else { return Whereabouts::OutOfReach };
        let path = match path_of(volume, known.inode) {
            Ok(path) => path,
            Err(libc::ENOENT | libc::ENOTSUP | libc::EINVAL) => return Whereabouts::Gone,
            Err(_) => return Whereabouts::OutOfReach,
        };
        match fs::symlink_metadata(&path) {
            Ok(meta) if Self::now_is(self, &meta, known) && may_follow(old, &path, known.folder) => {
                Whereabouts::At(path)
            }
            Ok(_) => Whereabouts::Gone,
            Err(_) => Whereabouts::OutOfReach,
        }
    }

    fn now_is(&self, meta: &fs::Metadata, known: &Known) -> bool {
        Known::new(self, meta).is_some_and(|now| now.is(known))
    }
}

#[derive(Debug, PartialEq)]
enum Whereabouts {
    At(PathBuf),
    /// Deleted, in the Trash, or on another disk.
    Gone,
    /// Its disk is not there, or may not be read.
    OutOfReach,
}

fn volume_uuid(on: &CStr) -> Option<[u8; 16]> {
    #[repr(C)]
    struct Answer {
        length: u32,
        uuid: [u8; 16],
    }
    let mut answer = Answer { length: 0, uuid: [0; 16] };
    // SAFETY: An all-zero list asks for nothing, and the answer has room for what is asked.
    let asked = unsafe {
        let mut list: libc::attrlist = std::mem::zeroed();
        list.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        list.volattr = libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID;
        let (list, out) = ((&raw mut list).cast(), (&raw mut answer).cast());
        libc::getattrlist(on.as_ptr(), list, out, size_of::<Answer>(), 0)
    };
    (asked == 0 && answer.length as usize == size_of::<Answer>() && answer.uuid != [0; 16]).then_some(answer.uuid)
}

/// The path of the file with this number, or the error of the system.
fn path_of(volume: &Volume, inode: u64) -> Result<PathBuf, i32> {
    unsafe extern "C" {
        fn fsgetpath(path: *mut libc::c_char, length: usize, volume: *const [i32; 2], inode: u64) -> isize;
    }
    let mut path = [0_u8; libc::PATH_MAX as usize];
    // SAFETY: The buffer is as long as it says.
    let length = unsafe { fsgetpath(path.as_mut_ptr().cast(), path.len(), &volume.system_id, inode) };
    if length < 0 {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0));
    }
    let path = CStr::from_bytes_until_nul(&path).map_err(|_| 0)?;
    Ok(PathBuf::from(OsStr::from_bytes(path.to_bytes())))
}

/// Whether this is a place where users keep files. Apps move files to hidden and temporary
/// places while they save.
fn may_follow(old: &Path, new: &Path, folder: bool) -> bool {
    let named = |p: &Path, test: &dyn Fn(&str) -> bool| {
        p.components().any(|c| matches!(c, Component::Normal(n) if test(&n.to_string_lossy())))
    };
    let hidden = |p: &Path| named(p, &|n| n.starts_with('.'));
    let temporary = fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| "/private/var/folders".into());
    let is_pdf = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
    !named(new, &|n| n == ".Trash" || n == ".Trashes")
        && (hidden(old) || !hidden(new))
        && (old.starts_with(&temporary) || !new.starts_with(&temporary))
        && (folder || is_pdf(new) || !is_pdf(old))
}

/// The same path with other capitals.
fn only_capitals(a: &Path, b: &Path) -> bool {
    a != b && a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

fn is_missing(path: &Path) -> bool {
    fs::metadata(path).is_err_and(|e| matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory))
}

/// Whether a file that cannot be found may only be waiting for its disk.
pub fn is_out_of_reach(path: &Path) -> bool {
    let disk: PathBuf = path.components().take(3).collect();
    !path.exists() && (!is_missing(path) || (disk.starts_with("/Volumes") && !disk.exists()))
}

/// Files and folders with their old and new paths. All of them moved at the same time.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Moves {
    files: HashMap<PathBuf, PathBuf>,
    folders: Vec<(PathBuf, PathBuf)>,
}

impl Moves {
    /// One file, as is known for certain.
    pub fn one(old: PathBuf, new: PathBuf) -> Self {
        Self { files: HashMap::from([(old, new)]), folders: Vec::new() }
    }

    /// These files and those folders.
    pub fn and(&self, folders: Self) -> Self {
        Self { files: self.files.clone(), folders: folders.folders }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.folders.is_empty()
    }

    /// The new path of a file, or of anything in a folder that moved.
    pub fn to(&self, path: &Path) -> Option<PathBuf> {
        if let Some(new) = self.files.get(path) {
            return Some(new.clone());
        }
        let around = self.folders.iter().filter(|f| path.starts_with(&f.0));
        let (old, new) = around.max_by_key(|f| f.0.as_os_str().len())?;
        let rest = path.strip_prefix(old).ok()?;
        Some(if rest.as_os_str().is_empty() { new.clone() } else { new.join(rest) })
    }

    pub fn new_or_same(&self, path: PathBuf) -> PathBuf {
        self.to(&path).unwrap_or(path)
    }

    /// Whether this path is only spelled in another way now.
    pub fn respells(&self, path: &Path) -> bool {
        self.to(path).is_some_and(|new| only_capitals(path, &new))
    }

    /// Move what is known by path. What is known about the new path already stays.
    pub fn rekey<T>(&self, map: &mut HashMap<PathBuf, T>) -> bool {
        let mut moving: Vec<_> = map.keys().filter_map(|p| Some((p.clone(), self.to(p)?))).collect();
        moving.sort();
        // All are taken out first, as two files may have changed places.
        let taken: Vec<_> = moving.into_iter().filter_map(|(old, new)| Some((new, map.remove(&old)?))).collect();
        let any = !taken.is_empty();
        for (new, value) in taken {
            map.entry(new).or_insert(value);
        }
        any
    }

    /// Rename files that are named after the number of a path. With `replace`, one that is there
    /// already gives way. If not, both stay as they are.
    pub fn rename_kept(&self, dir: &Path, extension: &str, replace: bool) {
        if !dir.is_dir() {
            return;
        }
        let file = |p: &Path| dir.join(format!("{:016x}.{extension}", path_hash(p)));
        let mut left: Vec<_> = self.files.iter().map(|(old, new)| (file(old), file(new))).collect();
        left.retain(|(old, new)| old != new && old.exists());
        left.sort();
        while !left.is_empty() {
            let sources: HashSet<PathBuf> = left.iter().map(|m| m.0.clone()).collect();
            let (blocked, free): (Vec<_>, Vec<_>) = left.into_iter().partition(|m| sources.contains(&m.1));
            left = blocked;
            if free.is_empty() {
                // They go round in a circle. Step aside with one to open it.
                let aside = left[0].0.with_extension("aside");
                if fs::rename(&left[0].0, &aside).is_err() {
                    return;
                }
                left[0].0 = aside;
            }
            for (old, new) in free {
                if replace || !new.exists() {
                    let _ = fs::rename(old, new);
                }
            }
        }
    }
}

fn table_path(dir: &Path) -> PathBuf {
    dir.join("file-ids.tsv")
}

/// Held while the table is changed. Never taken on the main thread, which a scan waits for.
static CHANGING: Mutex<()> = Mutex::new(());

/// What was found about files that are not where they were.
#[derive(Debug, Default)]
pub struct Search {
    pub moves: Moves,
    /// Their disk is not there, so nothing about them may be forgotten.
    pub out_of_reach: HashSet<PathBuf>,
    gone: HashSet<PathBuf>,
}

/// A file that was just looked at.
#[derive(Debug, Clone, Copy)]
pub struct Seen {
    pub known: Known,
    /// Its name was read from its folder, so it is spelled as on the disk.
    pub listed: bool,
}

/// Every path that is known, with the file that was there.
pub struct Table {
    dir: PathBuf,
    rows: HashMap<PathBuf, Known>,
    pub volumes: Volumes,
    changed: bool,
    _held: MutexGuard<'static, ()>,
}

impl Table {
    pub fn open(dir: &Path) -> Self {
        let held = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
        let text = fs::read_to_string(table_path(dir)).unwrap_or_default();
        Self {
            dir: dir.to_path_buf(),
            rows: text.lines().filter_map(Known::parse).collect(),
            volumes: Volumes::now(),
            changed: false,
            _held: held,
        }
    }

    pub fn look_at(&self, path: &Path) -> Option<Known> {
        Known::new(&self.volumes, &fs::metadata(path).ok()?)
    }

    /// How the disk spells the path of this file, if with other capitals.
    fn respelled(&self, path: &Path, known: &Known) -> Option<PathBuf> {
        match self.volumes.look_up(path, known) {
            Whereabouts::At(spelled) if only_capitals(path, &spelled) => Some(spelled),
            _ => None,
        }
    }

    /// Find out which of the known folders have moved.
    pub fn find_folders(&self) -> Search {
        self.find(true, &HashMap::new())
    }

    /// Find out which of the known files have moved. `seen` are those that a scan just found.
    pub fn find_files(&self, seen: &HashMap<PathBuf, Seen>) -> Search {
        self.find(false, seen)
    }

    fn find(&self, folders: bool, seen: &HashMap<PathBuf, Seen>) -> Search {
        let mut found = Search::default();
        let mut moves: HashMap<PathBuf, PathBuf> = HashMap::new();
        // Paths that have another file now, which may just be a new version.
        let mut replaced = Vec::new();
        for (path, known) in self.rows.iter().filter(|r| r.1.folder == folders) {
            let now = match seen.get(path) {
                Some(s) => Some(*s),
                None => self.look_at(path).map(|known| Seen { known, listed: false }),
            };
            match now {
                Some(now) if now.known.is(known) => {
                    if !now.listed
                        && let Some(spelled) = self.respelled(path, known)
                    {
                        moves.insert(path.clone(), spelled);
                    }
                }
                Some(now) => replaced.push((path, known, now.known)),
                None if !is_missing(path) => {
                    found.out_of_reach.insert(path.clone());
                }
                None => match self.volumes.look_up(path, known) {
                    Whereabouts::At(new) => {
                        moves.insert(path.clone(), new);
                    }
                    Whereabouts::Gone => {
                        found.gone.insert(path.clone());
                    }
                    Whereabouts::OutOfReach => {
                        found.out_of_reach.insert(path.clone());
                    }
                },
            }
        }
        if !replaced.is_empty() {
            // The file that is there now was at another known path before, so it is no new
            // version, and the one that was here had to make room for it.
            let left: HashSet<&PathBuf> = replaced.iter().map(|r| r.0).chain(moves.keys()).collect();
            let mut came: HashMap<u64, Vec<&Known>> = HashMap::new();
            for known in self.rows.iter().filter(|r| left.contains(r.0)).map(|r| r.1) {
                came.entry(known.inode).or_default().push(known);
            }
            let mut more = Vec::new();
            for (path, known, now) in &replaced {
                if came.get(&now.inode).is_some_and(|from| from.iter().any(|k| k.is(now)))
                    && let Whereabouts::At(new) = self.volumes.look_up(path, known)
                {
                    more.push(((*path).clone(), new));
                }
            }
            moves.extend(more);
        }
        if !folders && !found.gone.is_empty() {
            let copies = self.find_copies(&found.gone, seen, &moves);
            for (old, _) in &copies {
                found.gone.remove(old);
            }
            moves.extend(copies);
        }
        if folders {
            found.moves.folders = moves.into_iter().collect();
        } else {
            found.moves.files = moves;
        }
        found
    }

    /// Files that are gone, but of which there is exactly one new copy, as when they were moved
    /// to another disk.
    fn find_copies(
        &self,
        gone: &HashSet<PathBuf>,
        seen: &HashMap<PathBuf, Seen>,
        moves: &HashMap<PathBuf, PathBuf>,
    ) -> Vec<(PathBuf, PathBuf)> {
        let taken: HashSet<&PathBuf> = moves.values().collect();
        let mut fresh: HashMap<u64, Vec<(&PathBuf, &Known)>> = HashMap::new();
        for (path, s) in seen.iter().filter(|s| !self.rows.contains_key(s.0) && !taken.contains(s.0)) {
            fresh.entry(s.known.size).or_default().push((path, &s.known));
        }
        if fresh.is_empty() {
            return Vec::new();
        }
        // Copies of a file that is still there, or may be, belong to that one.
        let mut pairs: HashMap<&PathBuf, Vec<&PathBuf>> = HashMap::new();
        for (old, known) in self.rows.iter().filter(|r| !r.1.folder) {
            for (new, _) in fresh.get(&known.size).into_iter().flatten().filter(|f| f.1.is_like(known)) {
                pairs.entry(new).or_default().push(old);
            }
        }
        let mut uses: HashMap<&PathBuf, usize> = HashMap::new();
        for old in pairs.values().flatten() {
            *uses.entry(old).or_default() += 1;
        }
        let only = |(new, olds): (&&PathBuf, &Vec<&PathBuf>)| match olds[..] {
            [old] if uses[old] == 1 && gone.contains(old) && may_follow(old, new, false) => {
                Some((old.clone(), (*new).clone()))
            }
            _ => None,
        };
        pairs.iter().filter_map(only).collect()
    }

    /// Know these paths by the files that are there now.
    pub fn note(&mut self, path: PathBuf, known: Known) {
        self.changed |= self.rows.insert(path, known) != Some(known);
    }

    /// Take the result of a search over. Paths that still have a file are known by that.
    pub fn follow(&mut self, search: &Search) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let drafts = crate::drafts::beside(&self.dir);
        let mut fresh = Vec::new();
        for (old, new) in search.moves.files.iter().chain(search.moves.folders.iter().map(|f| (&f.0, &f.1))) {
            // Unsaved edits are only brought along when Oxie starts, and are found by this.
            if !drafts.file_for(old).exists() {
                self.changed |= self.rows.remove(old).is_some();
            }
            // Another file may be at the old path by now.
            let left = Some(old).filter(|old| !only_capitals(old, new));
            fresh.extend(left.into_iter().chain([new]).map(|p| (p.clone(), self.look_at(p))));
        }
        for (path, known) in fresh {
            if let Some(known) = known {
                self.note(path, known);
            }
        }
        for path in &search.gone {
            let Some(known) = self.rows.get_mut(path) else { continue };
            if known.missing == 0 {
                known.missing = now.max(1);
                self.changed = true;
            } else if now.saturating_sub(known.missing) > LOOK_FOR {
                self.rows.remove(path);
                self.changed = true;
            }
        }
    }

    /// Paths that a scan does not come by. They are looked at if they have to be.
    pub fn note_others(&mut self, seen: &HashMap<PathBuf, Seen>, searches: &[&Search], others: Vec<PathBuf>) {
        let known: Vec<PathBuf> = self.rows.keys().filter(|p| !seen.contains_key(*p)).cloned().collect();
        let lost = |p: &PathBuf| searches.iter().any(|s| s.gone.contains(p) || s.out_of_reach.contains(p));
        let paths: HashSet<PathBuf> = known.into_iter().chain(others).filter(|p| !lost(p)).collect();
        for path in paths.into_iter().filter(|p| !seen.contains_key(p)) {
            if let Some(now) = self.look_at(&path)
                // An old spelling would be found to have moved every time.
                && (self.rows.contains_key(&path) || self.respelled(&path, &now).is_none())
            {
                self.note(path, now);
            }
        }
    }

    pub fn save(&mut self) {
        if !std::mem::take(&mut self.changed) {
            return;
        }
        let mut rows: Vec<_> = self.rows.iter().collect();
        rows.sort_by_key(|r| r.0);
        write_whole(&table_path(&self.dir), &rows.iter().map(|(p, k)| k.row(p)).collect::<Vec<_>>().join("\n"));
    }
}

/// Remember which file is at `path`, as it was opened or saved.
pub fn note(path: &Path) {
    let Some(dir) = support_dir() else { return };
    let path = path.to_path_buf();
    let _ = std::thread::Builder::new().name("oxie-file-ids".into()).spawn(move || note_in(&dir, &path));
}

pub fn note_in(dir: &Path, path: &Path) {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut table = Table::open(dir);
    if let Some(known) = table.look_at(&path) {
        table.note(path, known);
        table.save();
    }
}

/// Where those of `paths` are that are missing but not gone. Reads only what it needs, as this
/// may be asked while Oxie starts.
pub fn look_for(dir: &Path, paths: &[PathBuf]) -> Moves {
    let missing: HashSet<&PathBuf> = paths.iter().filter(|p| is_missing(p)).collect();
    let mut moves = Moves::default();
    if missing.is_empty() {
        return moves;
    }
    let text = fs::read_to_string(table_path(dir)).unwrap_or_default();
    let ends: Vec<String> = missing.iter().map(|p| format!("\t{}", join_fields(&[&p.to_string_lossy()]))).collect();
    let mut volumes = None;
    for line in text.lines().filter(|l| ends.iter().any(|e| l.ends_with(e.as_str()))) {
        let Some((path, known)) = Known::parse(line).filter(|r| missing.contains(&r.0)) else { continue };
        if let Whereabouts::At(new) = volumes.get_or_insert_with(Volumes::now).look_up(&path, &known) {
            moves.files.insert(path, new);
        }
    }
    moves
}

/// Bring along what is known about those of `paths` that were moved. Says whether any were.
pub fn follow_missing(paths: &[PathBuf]) -> bool {
    let (Some(dir), true) = (support_dir(), MainThreadMarker::new().is_some()) else { return false };
    let moves = look_for(&dir, paths);
    apply(&moves);
    !moves.is_empty()
}

/// A PDF is about to be opened. If it was moved here, everything known about it comes along
/// first, such as the page it was left on.
pub fn follow_opened(path: &Path) {
    if let Some(dir) = support_dir() {
        apply(&came_from(&dir, path));
    }
}

fn came_from(dir: &Path, path: &Path) -> Moves {
    let mut moves = Moves::default();
    let Ok(path) = fs::canonicalize(path) else { return moves };
    let Ok(meta) = fs::metadata(&path) else { return moves };
    let text = fs::read_to_string(table_path(dir)).unwrap_or_default();
    let start = format!("{}\t", meta.st_ino());
    let rows = text.lines().filter(|l| l.starts_with(&start)).filter_map(Known::parse);
    let others: Vec<_> = rows.filter(|r| r.0 != path).collect();
    if others.is_empty() {
        return moves;
    }
    let volumes = Volumes::now();
    for (old, known) in others {
        if volumes.now_is(&meta, &known)
            && (is_missing(&old) || only_capitals(&old, &path))
            && may_follow(&old, &path, false)
        {
            moves.files.insert(old, path.clone());
        }
    }
    moves
}

/// Every move since Oxie started.
static DONE: Mutex<Vec<Arc<Moves>>> = Mutex::new(Vec::new());

fn done() -> MutexGuard<'static, Vec<Arc<Moves>>> {
    DONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// How many there were until now.
pub fn count() -> usize {
    done().len()
}

/// The moves after the first `count`, for someone who still has the paths from then.
pub fn since(count: usize) -> Vec<Arc<Moves>> {
    done().get(count..).unwrap_or_default().to_vec()
}

/// Bring everything along that Oxie knows by path, but for what belongs to the scan of the
/// library. That finds the same moves again and does its part, so nothing is lost if this is all
/// that happens now. Doing it twice changes nothing. Only on the main thread, like the library.
pub fn apply(moves: &Moves) {
    let Some(dir) = support_dir().filter(|_| !moves.is_empty()) else { return };
    if library::read(|l| concerns(l, moves)) {
        library::edit(|l| repath(l, moves));
    }
    references::repath(moves);
    apply_in(&dir, moves);
    done().push(Arc::new(moves.clone()));
}

/// The part of it that is only files.
fn apply_in(dir: &Path, moves: &Moves) {
    links::repath(&dir.join("links.tsv"), moves);
    recent::repath(&dir.join("recent.txt"), moves);
    repath_reading(&dir.join("reading_state.tsv"), moves);
    moves.rename_kept(&dir.join("covers"), "png", true);
    moves.rename_kept(&dir.join("page-text"), "bin", true);
    // Written by the user, so never replaced.
    moves.rename_kept(&dir.join("annotations"), "tsv", false);
}

fn concerns(l: &Library, moves: &Moves) -> bool {
    let members = l.groups.iter().flat_map(|g| &g.members);
    let mut all = members.chain(&l.folders).chain(&l.files).chain(&l.favorites).chain(l.titles.keys()).chain(l.marks.keys());
    all.any(|p| moves.to(p).is_some())
}

fn repath(l: &mut Library, moves: &Moves) {
    // A PDF has one title and one mark, and those of the new path stay.
    let (mut titles, mut marks) = (std::mem::take(&mut l.titles), std::mem::take(&mut l.marks));
    moves.rekey(&mut titles);
    moves.rekey(&mut marks);
    let before = l.folders.clone();
    l.repath(&|p| moves.to(p));
    (l.titles, l.marks) = (titles, marks);
    if l.folders != before {
        for folder in std::mem::take(&mut l.folders) {
            l.add_folder(&folder);
        }
    }
}

/// Where each PDF was left. Only the path in front of each line changes, as the rest of it
/// belongs to `reading_state`.
fn repath_reading(file: &Path, moves: &Moves) {
    let Ok(text) = fs::read_to_string(file) else { return };
    // It is written there with spaces for these.
    let key = |p: &Path| p.to_string_lossy().replace(['\t', '\n', '\r'], " ");
    let odd: HashMap<String, &PathBuf> =
        moves.files.iter().map(|(old, new)| (key(old), new)).filter(|(k, _)| !moves.files.contains_key(Path::new(k))).collect();
    let rows: Vec<(&str, &str)> = text.split('\n').map(|l| l.split_at(l.find('\t').unwrap_or(l.len()))).collect();
    let new_key = |old: &str| odd.get(old).map(|p| key(p)).or_else(|| moves.to(Path::new(old)).map(|p| key(&p)));
    let new: Vec<Option<String>> = rows.iter().map(|r| new_key(r.0).filter(|n| n != r.0)).collect();
    let mut taken: HashSet<String> = rows.iter().zip(&new).filter(|r| r.1.is_none()).map(|r| r.0.0.to_string()).collect();
    let mut changed = false;
    let mut line = |((old, rest), new): (&(&str, &str), Option<String>)| match new {
        Some(new) if taken.insert(new.clone()) => {
            changed = true;
            format!("{new}{rest}")
        }
        _ => format!("{old}{rest}"),
    };
    let lines: Vec<String> = rows.iter().zip(new).map(&mut line).collect();
    if changed {
        write_whole(file, &lines.join("\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{GroupKind, Mark};

    /// A support folder and a folder of PDFs, looked through as a scan does it.
    struct Place {
        root: PathBuf,
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    impl Place {
        fn new(name: &str) -> Self {
            let root = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("oxie-moved-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("support")).unwrap();
            fs::create_dir_all(root.join("Papers")).unwrap();
            Self { root }
        }

        fn at(&self, name: &str) -> PathBuf {
            self.root.join(name)
        }

        fn support(&self) -> PathBuf {
            self.at("support")
        }

        fn write(&self, name: &str) -> PathBuf {
            let path = self.at(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("%PDF of {name}")).unwrap();
            path
        }

        fn rename(&self, from: &str, to: &str) {
            fs::create_dir_all(self.at(to).parent().unwrap()).unwrap();
            fs::rename(self.at(from), self.at(to)).unwrap();
        }

        /// Put a new file in the place of the old one, as Oxie and most apps save.
        fn save(&self, name: &str, text: &str) {
            fs::write(self.at("draft"), text).unwrap();
            fs::rename(self.at("draft"), self.at(name)).unwrap();
        }

        fn scan(&self, folder: &str, others: &[PathBuf]) -> (Moves, HashSet<PathBuf>) {
            let mut table = Table::open(&self.support());
            let folders = table.find_folders();
            let folder = folders.moves.new_or_same(self.at(folder));
            let mut seen = HashMap::new();
            let mut open = vec![folder.clone()];
            while let Some(dir) = open.pop() {
                for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                    if entry.path().is_dir() {
                        open.push(entry.path());
                    } else {
                        let known = table.look_at(&entry.path()).unwrap();
                        seen.insert(entry.path(), Seen { known, listed: true });
                    }
                }
            }
            let files = table.find_files(&seen);
            table.follow(&files);
            table.follow(&folders);
            for (path, s) in &seen {
                table.note(path.clone(), s.known);
            }
            table.note_others(&seen, &[&files, &folders], others.iter().cloned().chain([folder]).collect());
            table.save();
            (files.moves.and(folders.moves), files.out_of_reach)
        }

        fn moves(&self) -> Moves {
            self.scan("Papers", &[]).0
        }

        fn files(&self, pairs: &[(&str, &str)]) -> Moves {
            let files = pairs.iter().map(|(a, b)| (self.at(a), self.at(b))).collect();
            Moves { files, folders: Vec::new() }
        }
    }

    #[test]
    fn renamed_and_moved_files_are_found_once() {
        let p = Place::new("renamed");
        for name in ["Papers/a.pdf", "Papers/b.pdf", "Papers/c.pdf"] {
            p.write(name);
        }
        assert!(p.moves().is_empty());
        assert!(p.moves().is_empty());
        p.rename("Papers/a.pdf", "Papers/new name.pdf");
        p.rename("Papers/b.pdf", "Papers/Sub/b.pdf");
        p.rename("Papers/c.pdf", "Elsewhere/c.pdf");
        let expected = p.files(&[
            ("Papers/a.pdf", "Papers/new name.pdf"),
            ("Papers/b.pdf", "Papers/Sub/b.pdf"),
            ("Papers/c.pdf", "Elsewhere/c.pdf"),
        ]);
        assert_eq!(p.moves(), expected);
        assert!(p.moves().is_empty(), "told once");
        p.rename("Elsewhere/c.pdf", "Papers/c.pdf");
        assert_eq!(p.moves(), p.files(&[("Elsewhere/c.pdf", "Papers/c.pdf")]));
    }

    #[test]
    fn copies_and_deleted_files_are_no_moves() {
        let p = Place::new("copies");
        let a = p.write("Papers/a.pdf");
        p.write("Papers/b.pdf");
        p.moves();
        fs::copy(&a, p.at("Papers/copy.pdf")).unwrap();
        assert!(p.moves().is_empty(), "the original is still there");
        fs::remove_file(&a).unwrap();
        assert!(p.moves().is_empty(), "the copy was there before");
        p.rename("Papers/b.pdf", ".Trash/b.pdf");
        assert!(p.moves().is_empty(), "thrown away");
        p.rename(".Trash/b.pdf", "Papers/back.pdf");
        assert_eq!(p.moves(), p.files(&[("Papers/b.pdf", "Papers/back.pdf")]), "put back elsewhere");
    }

    #[test]
    fn a_saved_file_is_followed() {
        let p = Place::new("saved");
        let a = p.write("Papers/a.pdf");
        p.moves();
        p.save("Papers/a.pdf", "%PDF saved");
        note_in(&p.support(), &a);
        p.rename("Papers/a.pdf", "Papers/b.pdf");
        assert_eq!(p.moves(), p.files(&[("Papers/a.pdf", "Papers/b.pdf")]));
        // Some apps keep the version before under another name.
        p.rename("Papers/b.pdf", "Papers/b old.pdf");
        p.write("Papers/b.pdf");
        assert!(p.moves().is_empty());
    }

    #[test]
    fn files_may_change_places() {
        let p = Place::new("swap");
        for name in ["Papers/a.pdf", "Papers/b.pdf", "Papers/c.pdf"] {
            p.write(name);
        }
        p.moves();
        p.rename("Papers/a.pdf", "x");
        p.rename("Papers/b.pdf", "Papers/a.pdf");
        p.rename("x", "Papers/b.pdf");
        let swap = p.files(&[("Papers/a.pdf", "Papers/b.pdf"), ("Papers/b.pdf", "Papers/a.pdf")]);
        assert_eq!(p.moves(), swap);
        assert!(p.moves().is_empty());
        p.rename("Papers/a.pdf", "Papers/d.pdf");
        p.rename("Papers/c.pdf", "Papers/a.pdf");
        assert_eq!(p.moves(), p.files(&[("Papers/a.pdf", "Papers/d.pdf"), ("Papers/c.pdf", "Papers/a.pdf")]));
    }

    #[test]
    fn a_moved_folder_takes_its_files_along() {
        let p = Place::new("folder");
        p.write("Papers/a.pdf");
        p.write("Papers/Sub/b.pdf");
        p.moves();
        p.rename("Papers", "Work/Reading");
        let moves = p.moves();
        assert_eq!(moves.to(&p.at("Papers")), Some(p.at("Work/Reading")));
        assert_eq!(moves.to(&p.at("Papers/Sub/b.pdf")), Some(p.at("Work/Reading/Sub/b.pdf")));
        assert_eq!(moves.to(&p.at("Papers/unknown.pdf")), Some(p.at("Work/Reading/unknown.pdf")));
        assert_eq!(moves.to(&p.at("Papers 2/a.pdf")), None);
        assert!(p.scan("Work/Reading", &[]).0.is_empty());
        // A folder that is not in the library, around a file that is.
        let single = p.write("Desk/Old/s.pdf");
        p.scan("Work/Reading", &[single]);
        p.rename("Desk/Old", "Desk/New");
        assert_eq!(p.scan("Work/Reading", &[]).0, p.files(&[("Desk/Old/s.pdf", "Desk/New/s.pdf")]));
    }

    #[test]
    fn capitals_are_followed() {
        let p = Place::new("capitals");
        p.write("Papers/a.pdf");
        p.write("Papers/Sub/b.pdf");
        if !p.at("PAPERS").exists() {
            return; // This disk tells them apart.
        }
        p.moves();
        p.rename("Papers/a.pdf", "Papers/A.pdf");
        assert_eq!(p.moves(), p.files(&[("Papers/a.pdf", "Papers/A.pdf")]));
        assert!(p.moves().is_empty());
        p.rename("Papers", "papers");
        let moves = p.moves();
        assert_eq!(moves.to(&p.at("Papers/Sub/b.pdf")), Some(p.at("papers/Sub/b.pdf")));
        assert!(p.scan("papers", &[p.at("Papers/A.pdf")]).0.is_empty());
        assert!(p.scan("papers", &[p.at("Papers/A.pdf")]).0.is_empty(), "an old spelling is not learned");
    }

    #[test]
    fn a_disk_that_is_not_there_is_waited_for() {
        let p = Place::new("disk");
        let a = p.write("Papers/a.pdf");
        p.moves();
        {
            let mut table = Table::open(&p.support());
            let away = Known { volume: 7, ..table.rows[&a] };
            table.note(a.clone(), away);
            table.save();
        }
        fs::rename(&a, p.at("Papers/b.pdf")).unwrap();
        let (moves, waiting) = p.scan("Papers", &[]);
        assert!(moves.is_empty());
        assert!(waiting.contains(&a));
        assert!(is_out_of_reach(Path::new("/Volumes/No Such Disk/a.pdf")));
        assert!(!is_out_of_reach(&a));
    }

    #[test]
    fn a_file_moved_to_another_disk_is_found_by_its_only_copy() {
        let p = Place::new("copy");
        let copy = |from: &str, to: &str| {
            let time = fs::metadata(p.at(from)).unwrap().modified().unwrap();
            fs::copy(p.at(from), p.at(to)).unwrap();
            fs::File::options().write(true).open(p.at(to)).unwrap().set_modified(time).unwrap();
        };
        let a = p.write("Papers/a.pdf");
        let b = p.write("Papers/b.pdf");
        p.moves();
        copy("Papers/a.pdf", "Papers/a2.pdf");
        copy("Papers/b.pdf", "Papers/b2.pdf");
        copy("Papers/b.pdf", "Papers/b3.pdf");
        fs::remove_file(a).unwrap();
        fs::remove_file(b).unwrap();
        assert_eq!(p.moves(), p.files(&[("Papers/a.pdf", "Papers/a2.pdf")]), "either copy could be b");
        let at = |modified| Known { volume: 1, inode: 1, born: 1, size: 9, modified, folder: false, missing: 0 };
        assert!(at(1_700_000_000_123_456_789).is_like(&at(1_700_000_000_120_000_000)));
        assert!(!at(1_700_000_000_123_456_789).is_like(&at(1_700_000_000_123_456_788)));
    }

    #[test]
    fn a_missing_or_opened_file_is_followed_without_a_scan() {
        let p = Place::new("opened");
        let a = p.write("Papers/tab\tname.pdf");
        note_in(&p.support(), &a);
        assert!(look_for(&p.support(), std::slice::from_ref(&a)).is_empty());
        assert!(came_from(&p.support(), &a).is_empty());
        let b = p.at("Papers/b.pdf");
        fs::rename(&a, &b).unwrap();
        let expected = Moves::one(a.clone(), b.clone());
        assert_eq!(look_for(&p.support(), std::slice::from_ref(&a)), expected);
        assert_eq!(came_from(&p.support(), &b), expected);
        // The scan still finds it later, for the files that are its own.
        note_in(&p.support(), &b);
        assert_eq!(p.moves(), expected);
        assert!(p.moves().is_empty());
    }

    #[test]
    fn unsaved_edits_go_along_only_if_they_fit() {
        let p = Place::new("drafts");
        let drafts = crate::drafts::beside(&p.support());
        assert!(drafts.prepare());
        let keep = |path: &Path| {
            fs::write(drafts.file_for(path), "edited").unwrap();
            drafts.note(path, crate::kept_text::Stamp::of(path).unwrap());
        };
        let (a, b) = (p.write("Papers/a.pdf"), p.write("Papers/b.pdf"));
        keep(&a);
        keep(&b);
        p.moves();
        p.rename("Papers/a.pdf", "Papers/a2.pdf");
        p.rename("Papers/b.pdf", "Papers/b2.pdf");
        fs::write(p.at("Papers/b2.pdf"), "changed since").unwrap();
        assert!(!p.moves().is_empty());
        assert_eq!(drafts.waiting(), [p.at("Papers/a2.pdf")], "found even after a scan");
        assert!(drafts.take(&p.at("Papers/a2.pdf")).unwrap().fits);
        assert!(!drafts.file_for(&a).exists());
        assert!(drafts.file_for(&b).exists(), "left alone");
    }

    #[test]
    fn everything_kept_by_path_is_brought_along() {
        let p = Place::new("stores");
        let s = p.support();
        let hashed = |dir: &str, path: &Path, ext: &str| s.join(dir).join(format!("{:016x}.{ext}", path_hash(path)));
        let (a, a2) = (p.at("Papers/a.pdf"), p.write("Papers/a2.pdf"));
        let (b, b2) = (p.at("Papers/b.pdf"), p.write("Papers/b2.pdf"));
        let c = p.write("Papers/c.pdf");
        for dir in ["covers", "page-text", "annotations"] {
            fs::create_dir_all(s.join(dir)).unwrap();
        }
        for (dir, ext) in [("covers", "png"), ("page-text", "bin"), ("annotations", "tsv")] {
            for (path, text) in [(&a, "a"), (&b, "b"), (&b2, "b2")] {
                fs::write(hashed(dir, path, ext), text).unwrap();
            }
        }
        let show = |p: &Path| p.display().to_string();
        let reading = [
            format!("{}\t3\t1.0000\t0\t0\t0\t1,2\textra", show(&c)),
            format!("{}\t7\t1.2500\t1\t2\t3\t\t", show(&a)),
            format!("{}\t1\tnew", show(&b2)),
            format!("{}\t2\told", show(&b)),
        ];
        fs::write(s.join("reading_state.tsv"), reading.join("\n")).unwrap();
        fs::write(s.join("recent.txt"), format!("{}\t5\n{}\t4\n{}", show(&c), show(&a), show(&b2))).unwrap();
        let link = |id: &str, path: &Path| format!("{id}\t{}", show(path));
        fs::write(s.join("links.tsv"), link("000000000000001f", &a)).unwrap();

        let moves = p.files(&[("Papers/a.pdf", "Papers/a2.pdf"), ("Papers/b.pdf", "Papers/b2.pdf")]);
        for _ in 0..2 {
            apply_in(&s, &moves);
            let read = |file: PathBuf| fs::read_to_string(file).unwrap_or_default();
            let now = read(s.join("reading_state.tsv"));
            let expected = [&reading[0], &reading[1].replace(&show(&a), &show(&a2)), &reading[2], &reading[3]];
            assert_eq!(now.split('\n').collect::<Vec<_>>(), expected);
            let recent = recent::load_recent_from(&s.join("recent.txt"));
            let recent: Vec<_> = recent.into_iter().map(|r| (r.path, r.opened)).collect();
            assert_eq!(recent, [(c.clone(), Some(5)), (a2.clone(), Some(4)), (b2.clone(), None)]);
            assert_eq!(read(s.join("links.tsv")), link("000000000000001f", &a2));
            assert_eq!(read(hashed("covers", &a2, "png")), "a");
            assert_eq!(read(hashed("page-text", &b2, "bin")), "b");
            assert_eq!(read(hashed("annotations", &a2, "tsv")), "a");
            assert_eq!(read(hashed("annotations", &b2, "tsv")), "b2", "written by the user");
            assert_eq!(read(hashed("annotations", &b, "tsv")), "b", "nothing is thrown away");
        }

        // Two that changed places.
        let swap = p.files(&[("Papers/a2.pdf", "Papers/b2.pdf"), ("Papers/b2.pdf", "Papers/a2.pdf")]);
        apply_in(&s, &swap);
        let read = |path: &Path| fs::read_to_string(hashed("annotations", path, "tsv")).unwrap();
        assert_eq!((read(&a2), read(&b2)), ("b2".to_string(), "a".to_string()));
        assert_eq!(fs::read_dir(s.join("annotations")).unwrap().count(), 3);
        let now = fs::read_to_string(s.join("reading_state.tsv")).unwrap();
        assert!(now.contains(&format!("{}\t7\t", show(&b2))) && now.contains(&format!("{}\t1\tnew", show(&a2))));
    }

    #[test]
    fn the_library_keeps_what_the_new_path_has() {
        let path = PathBuf::from;
        let moves = Moves {
            files: HashMap::from([(path("/p/a"), path("/p/b")), (path("/p/c"), path("/p/d")), (path("/p/d"), path("/p/c"))]),
            folders: vec![(path("/z"), path("/y/n"))],
        };
        let mut l = Library { folders: vec![path("/m"), path("/z")], ..Default::default() };
        let id = l.add_group("G", GroupKind::Collection, &["/p/a", "/p/c", "/p/b", "/z/1"].map(path));
        l.titles = ["/p/a", "/p/b", "/p/c", "/z/1"].map(|p| (path(p), p.to_string())).into();
        l.set_mark(&[path("/p/c")], Some(Mark::Finished));
        l.set_mark(&[path("/p/d")], Some(Mark::WantToRead));
        assert!(concerns(&l, &moves));
        repath(&mut l, &moves);
        assert_eq!(l.group(id).unwrap().members, ["/p/b", "/p/d", "/y/n/1"].map(path));
        let title = |p: &str| l.titles.get(Path::new(p)).map(String::as_str);
        assert_eq!(["/p/a", "/p/b", "/p/c", "/p/d", "/y/n/1"].map(title), [None, Some("/p/b"), None, Some("/p/c"), Some("/z/1")]);
        assert_eq!([l.mark_of(Path::new("/p/c")), l.mark_of(Path::new("/p/d"))], [Some(Mark::WantToRead), Some(Mark::Finished)]);
        assert_eq!(l.folders, ["/m", "/y/n"].map(path));
        assert!(!concerns(&Library::default(), &moves));
    }

    /// How long the extra work takes: `cargo test -p oxie-macos -- --ignored --nocapture thousands`
    #[test]
    #[ignore]
    fn thousands_of_files_take_little_longer() {
        let p = Place::new("many");
        for i in 0..5000 {
            p.write(&format!("Papers/{}/A paper with quite a long name {i}.pdf", i % 50));
        }
        p.moves();
        for round in ["unchanged", "unchanged", "folder moved"] {
            if round == "folder moved" {
                p.rename("Papers", "Moved");
            }
            let folder = p.at(if round == "folder moved" { "Moved" } else { "Papers" });
            let dirs = fs::read_dir(folder).unwrap().flatten();
            let paths: Vec<_> = dirs.flat_map(|d| fs::read_dir(d.path()).unwrap().flatten().map(|f| f.path())).collect();
            let start = std::time::Instant::now();
            let metas: Vec<_> = paths.iter().map(|p| (p.clone(), fs::metadata(p).unwrap())).collect();
            let before = start.elapsed();
            let start = std::time::Instant::now();
            let mut table = Table::open(&p.support());
            let folders = table.find_folders();
            let known = |m| Seen { known: Known::new(&table.volumes, m).unwrap(), listed: true };
            let seen: HashMap<_, _> = metas.iter().map(|(p, m)| (p.clone(), known(m))).collect();
            let files = table.find_files(&seen);
            table.follow(&files);
            for (path, s) in &seen {
                table.note(path.clone(), s.known);
            }
            table.note_others(&seen, &[&files, &folders], Vec::new());
            table.save();
            println!("{round}: {:?} more, beside {before:?} for the details of the files; {} moves", start.elapsed(), files.moves.files.len());
        }
    }
}
