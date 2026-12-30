//! The menu that puts the PDF being read in its place in the library. The reader's toolbar and
//! the menu bar share it.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSEvent, NSMenu, NSMenuDelegate, NSMenuItem};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSString};

use crate::library::{self, GroupKind, Library, Mark, Place, Progress, ReadingLog, progress};
use crate::window::OxieWindowController;
use crate::{app_delegate, library_window, tags};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Add,
    Show,
    Favorite,
    WantToRead,
    Finished,
    /// Put it in this group or take it out. Tags are groups too.
    Group(u32),
    NewGroup,
    NewTag,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    Item { title: String, command: Command, on: bool, dot: Option<u8> },
    Sub { title: &'static str, entries: Vec<Entry> },
    Separator,
}

fn item(title: &str, command: Command, on: bool) -> Entry {
    Entry::Item { title: title.to_string(), command, on, dot: None }
}

/// What the menu offers for the PDF at `path`, which is the library's name for it. Without a
/// PDF that can be added, it shows what there would be.
fn entries(library: &Library, path: Option<&Path>, finished: bool) -> Vec<Entry> {
    let kept = path.is_some_and(|p| library.contains(p));
    let mark = path.and_then(|p| library.mark_of(p));
    let groups_or_tags = |tags: bool, new: Entry| {
        let mut list: Vec<Entry> = Vec::new();
        for g in library.groups.iter().filter(|g| g.is_tag() == tags) {
            list.push(Entry::Item {
                title: g.name.clone(),
                command: Command::Group(g.id),
                on: path.is_some_and(|p| g.members.iter().any(|m| m == p)),
                dot: if let GroupKind::Tag(color) = g.kind { Some(color) } else { None },
            });
        }
        if !list.is_empty() {
            list.push(Entry::Separator);
        }
        list.push(new);
        list
    };
    let mut menu = vec![
        if kept { item("Show in Library", Command::Show, false) } else { item("Add to Library", Command::Add, false) },
        Entry::Separator,
        item("Favorite", Command::Favorite, path.is_some_and(|p| library.favorites.contains(p))),
        item("Want to Read", Command::WantToRead, mark == Some(Mark::WantToRead)),
        item(if finished { "Mark as Not Finished" } else { "Mark as Finished" }, Command::Finished, false),
        Entry::Separator,
        Entry::Sub { title: "Add to Group", entries: groups_or_tags(false, item("New Group", Command::NewGroup, false)) },
        Entry::Sub { title: "Tags", entries: groups_or_tags(true, item("New Tag", Command::NewTag, false)) },
    ];
    if kept && path.is_some_and(|p| library.is_single(p)) {
        menu.extend([Entry::Separator, item("Remove from Library…", Command::Remove, false)]);
    }
    menu
}

/// The mark after choosing "Mark as Finished" or "Mark as Not Finished".
fn turned(mark: Option<Mark>, place: Option<Place>, pages: u32) -> Option<Mark> {
    if progress(mark, place, pages) != Progress::Finished {
        Some(Mark::Finished)
    } else if progress(None, place, pages) == Progress::Finished {
        Some(Mark::Unfinished)
    } else {
        None
    }
}

/// The library's name for the PDF at `path`, if it is one that can be added.
fn library_path(path: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(path).ok()?;
    (!crate::new_pdf::is_untitled(&real)).then_some(real)
}

pub fn is_kept(path: &Path) -> bool {
    library_path(path).is_some_and(|p| library::read(|l| l.contains(&p)))
}

struct Document {
    path: PathBuf,
    title: String,
    pages: u32,
    place: Option<Place>,
}

type FindReader = Box<dyn Fn() -> Option<Rc<RefCell<OxieWindowController>>>>;

pub struct LibraryMenuIvars {
    /// The window whose PDF the menu is about.
    reader: FindReader,
    /// What the items stand for, by their tags.
    commands: RefCell<Vec<Command>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieLibraryMenu"]
    #[ivars = LibraryMenuIvars]
    pub struct LibraryMenu;

    unsafe impl NSObjectProtocol for LibraryMenu {}

    unsafe impl NSMenuDelegate for LibraryMenu {
        #[unsafe(method(menuNeedsUpdate:))]
        fn fill(&self, menu: &NSMenu) {
            let doc = self.document();
            let entries = library::read(|l| {
                let finished = doc.as_ref().is_some_and(|d| {
                    progress(l.mark_of(&d.path), d.place, d.pages) == Progress::Finished
                });
                entries(l, doc.as_ref().map(|d| d.path.as_path()), finished)
            });
            self.ivars().commands.borrow_mut().clear();
            self.build(menu, &entries, doc.is_some());
        }
    }

    impl LibraryMenu {
        // Without this, AppKit fills the menu at every shortcut to look for its key. objc2 leaves
        // it out of the protocol.
        #[unsafe(method(menuHasKeyEquivalent:forEvent:target:action:))]
        fn has_key(&self, _menu: &NSMenu, _event: &NSEvent, _target: *mut *mut AnyObject, _action: *mut c_void) -> bool {
            false
        }

        #[unsafe(method(libraryMenuPick:))]
        fn pick(&self, item: &NSMenuItem) {
            let command = self.ivars().commands.borrow().get(item.tag() as usize).copied();
            if let (Some(command), Some(doc)) = (command, self.document()) {
                self.run(command, &doc);
            }
        }
    }
);

impl LibraryMenu {
    pub fn new(mtm: MainThreadMarker, reader: FindReader) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(LibraryMenuIvars { reader, commands: RefCell::default() });
        unsafe { msg_send![super(this), init] }
    }

    /// A menu that is filled in each time it opens. It does not keep `self` alive.
    pub fn menu(&self) -> Retained<NSMenu> {
        let menu = NSMenu::initWithTitle(self.mtm().alloc(), &NSString::from_str("Library"));
        menu.setAutoenablesItems(false);
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        menu
    }

    fn document(&self) -> Option<Document> {
        let reader = (self.ivars().reader)()?;
        let reader = reader.try_borrow().ok()?;
        let state = reader.state.try_borrow().ok()?;
        let path = library_path(&state.path)?;
        state.save_reading_state();
        let place = ReadingLog::load().place(&path);
        Some(Document { path, title: state.title.clone(), pages: state.page_count(), place })
    }

    fn build(&self, menu: &NSMenu, entries: &[Entry], enabled: bool) {
        let mtm = self.mtm();
        menu.removeAllItems();
        for entry in entries {
            let line = match entry {
                Entry::Separator => NSMenuItem::separatorItem(mtm),
                Entry::Sub { title, entries } => {
                    let line = NSMenuItem::new(mtm);
                    line.setTitle(&NSString::from_str(title));
                    line.setEnabled(enabled);
                    if enabled {
                        let sub = NSMenu::new(mtm);
                        sub.setAutoenablesItems(false);
                        self.build(&sub, entries, enabled);
                        line.setSubmenu(Some(&sub));
                    }
                    line
                }
                Entry::Item { title, command, on, dot } => {
                    let line = NSMenuItem::new(mtm);
                    line.setTitle(&NSString::from_str(title));
                    line.setEnabled(enabled);
                    line.setState(isize::from(*on));
                    line.setImage(dot.map(|color| tags::dot(color, 16.0)).as_deref());
                    let mut commands = self.ivars().commands.borrow_mut();
                    line.setTag(commands.len() as isize);
                    commands.push(*command);
                    unsafe {
                        line.setTarget(Some(self));
                        line.setAction(Some(sel!(libraryMenuPick:)));
                    }
                    line
                }
            };
            menu.addItem(&line);
        }
    }

    fn run(&self, command: Command, doc: &Document) {
        let mtm = self.mtm();
        let path = &doc.path;
        let one = std::slice::from_ref(path);
        match command {
            Command::Show => {
                app_delegate::show_library(mtm);
                library_window::reveal(path);
                return;
            }
            Command::NewGroup | Command::NewTag => {
                // Before the library looks for its files, so that it finds this one.
                keep(path);
                app_delegate::show_library(mtm);
                library_window::name_new_group(path, command == Command::NewTag);
            }
            Command::Add => keep(path),
            Command::Favorite => library::edit(|l| l.set_favorite(path, !l.favorites.contains(path))),
            Command::WantToRead => library::edit(|l| {
                let on = l.mark_of(path) == Some(Mark::WantToRead);
                l.set_mark(one, (!on).then_some(Mark::WantToRead));
            }),
            Command::Finished => library::edit(|l| l.set_mark(one, turned(l.mark_of(path), doc.place, doc.pages))),
            Command::Group(id) => library::edit(|l| l.toggle_tag(id, one)),
            Command::Remove => {
                let title = format!("Remove “{}” from your library?", doc.title);
                let text = "It stays on your Mac, but leaves its groups and tags.";
                if !library_window::confirm(mtm, &title, text, "Remove") {
                    return;
                }
                library::edit(|l| l.remove_files(one));
            }
        }
        library_window::changed(path);
        app_delegate::library_changed(mtm);
    }
}

fn keep(path: &Path) {
    library::edit(|l| {
        if !l.contains(path) {
            l.files.insert(path.to_path_buf());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const PDF: &str = "/x/a.pdf";

    fn menu(library: &Library) -> Vec<Entry> {
        entries(library, Some(Path::new(PDF)), false)
    }

    /// Titles as the menu shows them, with a checkmark before those that are on.
    fn titles(entries: &[Entry]) -> Vec<String> {
        let title = |e: &Entry| match e {
            Entry::Item { title, on, .. } => format!("{}{title}", if *on { "✓ " } else { "" }),
            Entry::Sub { title, .. } => format!("{title} ▸"),
            Entry::Separator => "-".to_string(),
        };
        entries.iter().map(title).collect()
    }

    fn sub(entries: &[Entry], name: &str) -> Vec<String> {
        let find = |e: &Entry| match e {
            Entry::Sub { title, entries } if *title == name => Some(titles(entries)),
            _ => None,
        };
        entries.iter().find_map(find).unwrap()
    }

    #[test]
    fn a_pdf_outside_the_library_can_be_added_but_not_removed() {
        let menu = menu(&Library::default());
        let middle = ["-", "Favorite", "Want to Read", "Mark as Finished", "-", "Add to Group ▸", "Tags ▸"];
        assert_eq!(titles(&menu), [&["Add to Library"][..], &middle].concat());
        assert_eq!(sub(&menu, "Add to Group"), ["New Group"]);
        assert_eq!(sub(&menu, "Tags"), ["New Tag"]);
    }

    #[test]
    fn only_a_pdf_added_on_its_own_can_be_removed() {
        let single = Library { files: [PDF.into()].into(), ..Default::default() };
        let shown = titles(&menu(&single));
        assert_eq!(shown[0], "Show in Library");
        assert_eq!(shown[shown.len() - 2..], ["-", "Remove from Library…"]);

        // One that was added on its own before its folder was is there through the folder now.
        let folder = Library { folders: vec!["/x".into()], ..single };
        let shown = titles(&menu(&folder));
        assert_eq!(shown[0], "Show in Library");
        assert_eq!(shown.last().unwrap(), "Tags ▸");
    }

    #[test]
    fn checkmarks_show_where_a_pdf_is() {
        let mut library = Library { folders: vec!["/x".into()], ..Default::default() };
        let (here, other) = ([PathBuf::from(PDF)], [PathBuf::from("/x/b.pdf")]);
        library.add_group("Thesis", GroupKind::Collection, &here);
        library.add_group("LNCS", GroupKind::Series, &other);
        library.add_group("Optics", GroupKind::Tag(3), &here);
        library.set_favorite(&here[0], true);
        library.set_mark(&here, Some(Mark::WantToRead));
        let menu = menu(&library);
        assert_eq!(sub(&menu, "Add to Group"), ["✓ Thesis", "LNCS", "-", "New Group"]);
        assert_eq!(sub(&menu, "Tags"), ["✓ Optics", "-", "New Tag"]);
        assert_eq!(titles(&menu)[2..4], ["✓ Favorite", "✓ Want to Read"]);
        let dotted = |e: &Entry| matches!(e, Entry::Sub { entries, .. } if matches!(entries[0], Entry::Item { dot: Some(3), .. }));
        assert_eq!(menu.iter().filter(|e| dotted(e)).count(), 1);
    }

    #[test]
    fn a_finished_pdf_can_be_marked_as_not_finished() {
        let menu = entries(&Library::default(), Some(Path::new(PDF)), true);
        assert_eq!(titles(&menu)[4], "Mark as Not Finished");
    }

    #[test]
    fn without_a_saved_pdf_nothing_is_on() {
        let mut library = Library { files: [PDF.into()].into(), ..Default::default() };
        library.add_group("Thesis", GroupKind::Collection, &[PDF.into()]);
        let menu = entries(&library, None, false);
        assert_eq!(titles(&menu)[0], "Add to Library");
        assert_eq!(titles(&menu).last().unwrap(), "Tags ▸");
        assert_eq!(sub(&menu, "Add to Group"), ["Thesis", "-", "New Group"]);
    }

    #[test]
    fn a_file_that_is_not_there_has_no_place_in_the_library() {
        assert_eq!(library_path(&std::env::temp_dir().join("oxie-no-such-file.pdf")), None);
    }

    #[test]
    fn finished_is_turned_on_and_off() {
        let at = |last_page, seen| Some(Place { last_page, seen: Some(seen) });
        let (read, begun) = (at(9, 10), at(3, 4));
        assert_eq!(turned(None, begun, 10), Some(Mark::Finished));
        assert_eq!(turned(None, None, 10), Some(Mark::Finished));
        assert_eq!(turned(Some(Mark::WantToRead), begun, 10), Some(Mark::Finished));
        assert_eq!(turned(Some(Mark::Unfinished), read, 10), Some(Mark::Finished));
        // Taking the mark off is enough, unless it was read to the end as well.
        assert_eq!(turned(Some(Mark::Finished), begun, 10), None);
        assert_eq!(turned(Some(Mark::Finished), read, 10), Some(Mark::Unfinished));
        assert_eq!(turned(None, read, 10), Some(Mark::Unfinished));
    }
}
