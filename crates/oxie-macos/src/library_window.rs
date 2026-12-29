//! The library window: folders and the user's own groups on the left, their PDFs on the right.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{AnyThread, ClassType, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAlert, NSAlertFirstButtonReturn, NSAutoresizingMaskOptions,
    NSBackingStoreType, NSBezelStyle, NSButton, NSCollectionView, NSCollectionViewDataSource,
    NSCollectionViewDelegate, NSCollectionViewDelegateFlowLayout, NSCollectionViewDropOperation,
    NSCollectionViewFlowLayout, NSCollectionViewItem, NSCollectionViewLayout, NSColor,
    NSControlTextEditingDelegate, NSDragOperation, NSDraggingInfo, NSFont, NSImage,
    NSImageView, NSIndexPathNSCollectionViewAdditions as _, NSLineBreakMode, NSMenu, NSMenuDelegate, NSMenuItem, NSModalResponseOK, NSOpenPanel,
    NSOutlineView, NSOutlineViewDataSource, NSOutlineViewDelegate, NSPasteboardTypeFileURL,
    NSPasteboardWriting, NSPopUpButton, NSSavePanel, NSScrollView, NSSearchField, NSSearchFieldDelegate,
    NSSegmentSwitchTracking, NSSegmentedControl, NSSplitViewController, NSSplitViewItem,
    NSTableCellView, NSTableColumn, NSTableViewStyle, NSTextAlignment, NSTextField,
    NSTextFieldDelegate, NSView, NSViewController, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    NSWindowTabbingMode, NSWindowTitleVisibility, NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSEdgeInsets, NSIndexPath, NSIndexSet, NSNotification, NSObject, NSObjectProtocol,
    NSPoint, NSRect, NSSet, NSSize, NSString, NSURL, NSUserDefaults,
};
use oxie_core::NotesSection;
use oxie_pdfium::PdfiumEngine;

use crate::glass::sf_symbol_sized;
use crate::library::{
    self, GroupKind, Progress, ReadingLog, file_name, natural_order, progress, stem, up_next,
};
use crate::library_grid::{COVER_ITEM, Card, EmptyArea, GridKey, LibraryGrid, LibraryItem, OnSpace, ROW_HEIGHT};
use crate::library_list::{Place, ResultsList, Row};
use crate::library_scan::{self, FileState, Found, Update};
use crate::library_text::{self, FileHits, Note};
use crate::welcome::dragged_files;

const WIDTH: f64 = 1080.0;
const HEIGHT: f64 = 700.0;
const SIDE: f64 = 240.0;
const HEADER: f64 = 52.0;
const STRIP: f64 = 48.0;
const MARGIN: f64 = 20.0;
const ITEM_ID: &str = "pdf";
const NOTES: &str = "Highlights & Notes";
/// Opening more than this many at once is worth a question.
const MANY: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Source {
    All,
    Reading,
    Favorites,
    Notes,
    Heading(&'static str),
    Folder(PathBuf),
    Group(u32),
}

pub struct NodeIvars {
    source: Source,
    name: String,
    count: usize,
    symbol: &'static str,
    children: Vec<Retained<Node>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieLibraryNode"]
    #[ivars = NodeIvars]
    pub struct Node;

    unsafe impl NSObjectProtocol for Node {}
);

fn node(item: &AnyObject) -> &Node {
    // SAFETY: Nodes are the only items the sidebar is given.
    unsafe { &*(item as *const AnyObject).cast::<Node>() }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Title,
    Author,
    Opened,
    Added,
}

const SORTS: [(Sort, &str); 4] = [
    (Sort::Title, "Title"),
    (Sort::Author, "Author"),
    (Sort::Opened, "Last Opened"),
    (Sort::Added, "Newest File"),
];

/// What fills the window beside the sidebar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Files,
    /// Pages with the words that are searched for.
    Found,
    Notes,
}

/// PDFs show this many found pages until asked for more.
const FEW_HITS: usize = 5;

struct Data {
    files: HashMap<PathBuf, Found>,
    unreadable: Vec<PathBuf>,
    log: ReadingLog,
    source: Source,
    search: String,
    /// What the grid shows, in order.
    shown: Vec<PathBuf>,
    scanning: bool,
    /// PDFs whose words, and whose scanned pages, are still to be read.
    unread: (usize, usize),
    hits: Vec<FileHits>,
    /// PDFs of which every found page is listed.
    all_hits: HashSet<PathBuf>,
    /// The search that `hits` answers.
    answered: String,
    notes: Vec<(PathBuf, Vec<Note>)>,
    /// Whose notes are listed.
    notes_in: Source,
    covers: HashMap<PathBuf, Option<Retained<NSImage>>>,
    roots: Vec<Retained<Node>>,
    folded: HashSet<Source>,
    unfolded: HashSet<Source>,
}

struct Views {
    window: Retained<NSWindow>,
    outline: Retained<NSOutlineView>,
    grid: Retained<LibraryGrid>,
    scroll: Retained<NSScrollView>,
    heading: Retained<NSTextField>,
    count: Retained<NSTextField>,
    search: Retained<NSSearchField>,
    layout: Retained<NSSegmentedControl>,
    sort: Retained<NSPopUpButton>,
    strip: Retained<NSView>,
    strip_text: Retained<NSTextField>,
    resume: Retained<NSButton>,
    open_all: Retained<NSButton>,
    list: ResultsList,
    /// Look for names, or inside the PDFs.
    scope: Retained<NSSegmentedControl>,
    notes_in: Retained<NSPopUpButton>,
    export: Retained<NSPopUpButton>,
    empty: Retained<EmptyArea>,
    empty_title: Retained<NSTextField>,
    empty_text: Retained<NSTextField>,
    empty_button: Retained<NSButton>,
}

pub struct LibraryIvars {
    engine: PdfiumEngine,
    on_open: OpenPdf,
    /// Stores how far the open documents have been read.
    save_reading: Box<dyn Fn()>,
    /// The notes of the open documents, saved or not.
    open_notes: OpenNotes,
    data: RefCell<Data>,
    views: std::cell::OnceCell<Views>,
    /// The sidebar is being rebuilt, so its selection is not the user's doing.
    rebuilding: Cell<bool>,
}

pub type OpenPdf = Rc<dyn Fn(PathBuf, Option<Place>)>;
pub type OpenNotes = Box<dyn Fn() -> Vec<(PathBuf, Vec<Note>)>>;

thread_local! {
    static WINDOW: RefCell<Option<Retained<LibraryController>>> = const { RefCell::new(None) };
}

fn current() -> Option<Retained<LibraryController>> {
    WINDOW.with_borrow(Clone::clone)
}

/// Bring the library forward.
pub fn show(
    mtm: MainThreadMarker,
    engine: PdfiumEngine,
    on_open: OpenPdf,
    save_reading: Box<dyn Fn()>,
    open_notes: OpenNotes,
) {
    let c = current().unwrap_or_else(|| {
        let c = LibraryController::new(mtm, engine, on_open, save_reading, open_notes);
        WINDOW.set(Some(c.clone()));
        c
    });
    let v = c.views();
    if !v.window.isVisible() {
        c.refresh();
    }
    v.window.makeKeyAndOrderFront(None);
}

/// The library, if it is the window being used.
pub fn focused() -> Option<Retained<LibraryController>> {
    current().filter(|c| c.views().window.isKeyWindow())
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieLibraryController"]
    #[ivars = LibraryIvars]
    pub struct LibraryController;

    unsafe impl NSObjectProtocol for LibraryController {}
    unsafe impl NSControlTextEditingDelegate for LibraryController {}
    unsafe impl NSTextFieldDelegate for LibraryController {}
    unsafe impl NSSearchFieldDelegate for LibraryController {}

    unsafe impl NSWindowDelegate for LibraryController {
        #[unsafe(method(windowDidBecomeKey:))]
        fn became_key(&self, _n: &NSNotification) {
            // Files may have been added or read in the meantime.
            self.refresh();
        }
    }

    unsafe impl NSOutlineViewDataSource for LibraryController {
        #[unsafe(method(outlineView:numberOfChildrenOfItem:))]
        fn child_count(&self, _ov: &NSOutlineView, item: Option<&AnyObject>) -> isize {
            item.map_or_else(|| self.ivars().data.borrow().roots.len(), |i| node(i).ivars().children.len()) as isize
        }

        #[unsafe(method(outlineView:isItemExpandable:))]
        fn expandable(&self, _ov: &NSOutlineView, item: &AnyObject) -> bool {
            !node(item).ivars().children.is_empty()
        }

        #[unsafe(method_id(outlineView:child:ofItem:))]
        fn child(&self, _ov: &NSOutlineView, index: isize, item: Option<&AnyObject>) -> Retained<AnyObject> {
            let child = match item {
                None => self.ivars().data.borrow().roots[index as usize].clone(),
                Some(i) => node(i).ivars().children[index as usize].clone(),
            };
            Retained::into_super(Retained::into_super(child))
        }

        #[unsafe(method(outlineView:validateDrop:proposedItem:proposedChildIndex:))]
        fn validate_drop(
            &self,
            ov: &NSOutlineView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            item: Option<&AnyObject>,
            index: isize,
        ) -> NSDragOperation {
            let files = dragged_files(info);
            if files.iter().any(|f| f.is_dir()) {
                unsafe { ov.setDropItem_dropChildIndex(None, -1) };
                return NSDragOperation::Link;
            }
            let on_group = item.is_some_and(|i| matches!(node(i).ivars().source, Source::Group(_)));
            if on_group && index == -1 && files.iter().any(|f| is_pdf(f)) {
                NSDragOperation::Link
            } else {
                NSDragOperation::None
            }
        }

        #[unsafe(method(outlineView:acceptDrop:item:childIndex:))]
        fn accept_drop(
            &self,
            _ov: &NSOutlineView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            item: Option<&AnyObject>,
            _index: isize,
        ) -> bool {
            self.drop_on_sidebar(dragged_files(info), item.map(|i| node(i).ivars().source.clone()))
        }
    }

    unsafe impl NSOutlineViewDelegate for LibraryController {
        #[unsafe(method_id(outlineView:viewForTableColumn:item:))]
        fn cell(&self, _ov: &NSOutlineView, _col: Option<&NSTableColumn>, item: &AnyObject) -> Option<Retained<NSView>> {
            Some(Retained::into_super(sidebar_cell(self.mtm(), node(item))))
        }

        #[unsafe(method(outlineView:isGroupItem:))]
        fn is_heading(&self, _ov: &NSOutlineView, item: &AnyObject) -> bool {
            matches!(node(item).ivars().source, Source::Heading(_))
        }

        #[unsafe(method(outlineView:shouldSelectItem:))]
        fn can_select(&self, _ov: &NSOutlineView, item: &AnyObject) -> bool {
            !matches!(node(item).ivars().source, Source::Heading(_))
        }

        #[unsafe(method(outlineViewSelectionDidChange:))]
        fn picked(&self, _n: &NSNotification) {
            if !self.ivars().rebuilding.get()
                && let Some(source) = self.source_at(self.views().outline.selectedRow())
            {
                self.go_to(source);
            }
        }

        #[unsafe(method(outlineViewItemDidExpand:))]
        fn expanded(&self, _n: &NSNotification) {
            self.remember_folds();
        }

        #[unsafe(method(outlineViewItemDidCollapse:))]
        fn collapsed(&self, _n: &NSNotification) {
            self.remember_folds();
        }
    }

    unsafe impl NSCollectionViewDataSource for LibraryController {
        #[unsafe(method(collectionView:numberOfItemsInSection:))]
        fn item_count(&self, _cv: &NSCollectionView, _section: isize) -> isize {
            self.ivars().data.borrow().shown.len() as isize
        }

        #[unsafe(method_id(collectionView:itemForRepresentedObjectAtIndexPath:))]
        fn item(&self, cv: &NSCollectionView, at: &NSIndexPath) -> Retained<NSCollectionViewItem> {
            let item = cv.makeItemWithIdentifier_forIndexPath(&NSString::from_str(ITEM_ID), at);
            if let (Some(item), Some(card)) = (item.downcast_ref::<LibraryItem>(), self.card(at.item() as usize)) {
                item.show(card);
            }
            item
        }
    }

    unsafe impl NSCollectionViewDelegate for LibraryController {
        #[unsafe(method_id(collectionView:pasteboardWriterForItemAtIndexPath:))]
        fn dragged(&self, _cv: &NSCollectionView, at: &NSIndexPath) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            self.ivars()
                .data
                .borrow()
                .shown
                .get(at.item() as usize)
                .map(|p| ProtocolObject::from_retained(file_url(p)))
        }

        #[unsafe(method(collectionView:acceptDrop:indexPath:dropOperation:))]
        fn drop(
            &self,
            _cv: &NSCollectionView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            at: &NSIndexPath,
            _operation: NSCollectionViewDropOperation,
        ) -> bool {
            self.drop_on_grid(dragged_files(info), at.item() as usize)
        }
    }

    unsafe impl NSCollectionViewDelegateFlowLayout for LibraryController {
        #[unsafe(method(collectionView:layout:sizeForItemAtIndexPath:))]
        fn item_size(&self, cv: &NSCollectionView, _l: &NSCollectionViewLayout, _at: &NSIndexPath) -> NSSize {
            if shows_rows() {
                NSSize::new((cv.bounds().size.width - MARGIN * 2.0).max(200.0), ROW_HEIGHT)
            } else {
                COVER_ITEM
            }
        }
    }

    unsafe impl NSMenuDelegate for LibraryController {
        #[unsafe(method(menuNeedsUpdate:))]
        fn fill_sidebar_menu(&self, menu: &NSMenu) {
            menu.removeAllItems();
            match self.source_at(self.views().outline.clickedRow()) {
                Some(Source::Folder(path)) => {
                    self.add_item(menu, "Open All as Tabs", sel!(sideOpenAll:));
                    self.add_item(menu, "Show in Finder", sel!(sideShowInFinder:));
                    self.add_item(menu, "Make a Series from This Folder…", sel!(sideMakeSeries:));
                    if library::read(|l| l.folders.contains(&path)) {
                        menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
                        self.add_item(menu, "Remove Folder from Library", sel!(sideRemove:));
                    }
                }
                Some(Source::Group(id)) => {
                    self.add_item(menu, "Open All as Tabs", sel!(sideOpenAll:));
                    if library::read(|l| l.group(id).is_some_and(|g| g.kind == GroupKind::Series)) {
                        self.add_item(menu, "Sort by Volume Number", sel!(sideSortVolumes:));
                    }
                    self.add_item(menu, "Rename…", sel!(sideRename:));
                    menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
                    self.add_item(menu, "Delete…", sel!(sideRemove:));
                }
                _ => {}
            }
        }
    }

    impl LibraryController {
        // Here rather than with the delegate methods, because objc2 cannot hand over the index path
        // as the protocol declares it.
        #[unsafe(method(collectionView:validateDrop:proposedIndexPath:dropOperation:))]
        unsafe fn can_drop(
            &self,
            _cv: &NSCollectionView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            _at: *mut *mut NSIndexPath,
            operation: std::ptr::NonNull<NSCollectionViewDropOperation>,
        ) -> NSDragOperation {
            let files = dragged_files(info);
            if files.iter().any(|f| f.is_dir()) {
                return NSDragOperation::Link;
            }
            let inside = info.draggingSource().is_some();
            match self.open_group() {
                Some((_, kind)) if files.iter().any(|f| is_pdf(f)) && (kind == GroupKind::Series || !inside) => {
                    // SAFETY: AppKit passes a valid pointer for the duration of the call.
                    unsafe { operation.write(NSCollectionViewDropOperation::Before) };
                    if inside { NSDragOperation::Move } else { NSDragOperation::Link }
                }
                _ => NSDragOperation::None,
            }
        }

        #[unsafe(method(controlTextDidChange:))]
        fn typed(&self, _n: &NSNotification) {
            self.search_changed();
        }

        // The clear button may only send the field's action.
        #[unsafe(method(librarySearch:))]
        fn searched(&self, _s: Option<&AnyObject>) {
            self.search_changed();
        }

        #[unsafe(method(libraryAddFolder:))]
        fn add_folder(&self, _s: Option<&AnyObject>) {
            let panel = NSOpenPanel::openPanel(self.mtm());
            panel.setCanChooseFiles(false);
            panel.setCanChooseDirectories(true);
            panel.setAllowsMultipleSelection(true);
            panel.setPrompt(Some(&NSString::from_str("Add")));
            panel.setMessage(Some(&NSString::from_str(
                "Choose folders of PDFs. Your files stay where they are.",
            )));
            if panel.runModal() == NSModalResponseOK {
                let folders: Vec<PathBuf> =
                    panel.URLs().iter().filter_map(|u| u.path()).map(|p| PathBuf::from(p.to_string())).collect();
                self.add_dropped_folders(&folders);
            }
        }

        #[unsafe(method(libraryNewCollection:))]
        fn new_collection(&self, _s: Option<&AnyObject>) {
            self.make_group(GroupKind::Collection, "", self.selection());
        }

        #[unsafe(method(libraryNewSeries:))]
        fn new_series(&self, _s: Option<&AnyObject>) {
            self.make_group(GroupKind::Series, "", self.selection());
        }

        #[unsafe(method(libraryLayout:))]
        fn change_layout(&self, _s: Option<&AnyObject>) {
            NSUserDefaults::standardUserDefaults().setBool_forKey(
                self.views().layout.selectedSegment() == 1,
                &NSString::from_str("LibraryRows"),
            );
            self.update_grid();
        }

        #[unsafe(method(libraryScope:))]
        fn change_scope(&self, _s: Option<&AnyObject>) {
            NSUserDefaults::standardUserDefaults()
                .setBool_forKey(self.views().scope.selectedSegment() == 1, &NSString::from_str("LibrarySearchNames"));
            self.update_grid();
            self.look_inside();
        }

        #[unsafe(method(libraryNotesIn:))]
        fn change_notes_in(&self, _s: Option<&AnyObject>) {
            let at = self.views().notes_in.indexOfSelectedItem();
            let source = self.note_sources().into_iter().filter_map(|s| s.map(|s| s.0)).nth(self.choices_before(at));
            self.ivars().data.borrow_mut().notes_in = source.unwrap_or(Source::All);
            self.gather_notes();
        }

        #[unsafe(method(libraryExportWord:))]
        fn export_word(&self, _s: Option<&AnyObject>) {
            self.export_notes(true);
        }

        #[unsafe(method(libraryExportMarkdown:))]
        fn export_markdown(&self, _s: Option<&AnyObject>) {
            self.export_notes(false);
        }

        #[unsafe(method(librarySort:))]
        fn change_sort(&self, _s: Option<&AnyObject>) {
            NSUserDefaults::standardUserDefaults()
                .setInteger_forKey(self.views().sort.indexOfSelectedItem(), &NSString::from_str("LibrarySort"));
            self.update_grid();
        }

        #[unsafe(method(libraryResume:))]
        fn resume(&self, _s: Option<&AnyObject>) {
            if let Some((path, ..)) = self.up_next() {
                (self.ivars().on_open)(path, None);
            }
        }

        #[unsafe(method(libraryOpenAll:))]
        fn open_all(&self, _s: Option<&AnyObject>) {
            let shown = self.ivars().data.borrow().shown.clone();
            self.open_files(shown);
        }

        #[unsafe(method(gridOpen:))]
        fn open_selected(&self, _s: Option<&AnyObject>) {
            self.open_files(self.selection());
        }

        #[unsafe(method(gridShowInFinder:))]
        fn show_selected(&self, _s: Option<&AnyObject>) {
            show_in_finder(&self.selection());
        }

        #[unsafe(method(gridFavorite:))]
        fn favorite(&self, _s: Option<&AnyObject>) {
            let picked = self.selection();
            library::edit(|l| {
                let on = !picked.iter().all(|p| l.favorites.contains(p));
                for p in &picked {
                    l.set_favorite(p, on);
                }
            });
            self.update();
        }

        #[unsafe(method(gridEditTitle:))]
        fn edit_title(&self, _s: Option<&AnyObject>) {
            let Some(path) = self.selection().into_iter().next() else { return };
            let old = self.title(&path);
            let info = "Only the name shown in your library changes. Leave it empty to go back to the original.";
            if let Some(title) = ask_for_text(self.mtm(), "Edit Title", info, "Save", &old, true) {
                library::edit(|l| {
                    if title.is_empty() {
                        l.titles.remove(&path);
                    } else {
                        l.titles.insert(path, title);
                    }
                });
                self.update();
            }
        }

        #[unsafe(method(gridAddToGroup:))]
        fn add_selected(&self, item: &NSMenuItem) {
            self.add_to_group(item.tag() as u32, &self.selection(), None);
        }

        #[unsafe(method(gridRemove:))]
        fn remove_selected(&self, _s: Option<&AnyObject>) {
            let picked = self.selection();
            let source = self.ivars().data.borrow().source.clone();
            library::edit(|l| match source {
                Source::Group(id) => {
                    if let Some(g) = l.group_mut(id) {
                        g.members.retain(|m| !picked.contains(m));
                    }
                }
                Source::Favorites => picked.iter().for_each(|p| l.set_favorite(p, false)),
                _ => {}
            });
            self.update();
        }

        #[unsafe(method(sideOpenAll:))]
        fn side_open_all(&self, _s: Option<&AnyObject>) {
            if let Some(source) = self.source_at(self.views().outline.clickedRow()) {
                let files = self.files_of(&source);
                self.open_files(files);
            }
        }

        #[unsafe(method(sideShowInFinder:))]
        fn side_show(&self, _s: Option<&AnyObject>) {
            if let Some(Source::Folder(path)) = self.source_at(self.views().outline.clickedRow()) {
                show_in_finder(&[path]);
            }
        }

        #[unsafe(method(sideMakeSeries:))]
        fn side_series(&self, _s: Option<&AnyObject>) {
            if let Some(source @ Source::Folder(_)) = self.source_at(self.views().outline.clickedRow()) {
                let files = self.files_of(&source);
                if let Source::Folder(path) = &source {
                    self.make_group(GroupKind::Series, &file_name(path), files);
                }
            }
        }

        #[unsafe(method(sideSortVolumes:))]
        fn side_sort(&self, _s: Option<&AnyObject>) {
            if let Some(Source::Group(id)) = self.source_at(self.views().outline.clickedRow()) {
                library::edit(|l| l.group_mut(id).map(|g| g.sort_by_volume()));
                self.update();
            }
        }

        #[unsafe(method(sideRename:))]
        fn side_rename(&self, _s: Option<&AnyObject>) {
            let Some(Source::Group(id)) = self.source_at(self.views().outline.clickedRow()) else { return };
            let old = library::read(|l| l.group(id).map(|g| g.name.clone())).unwrap_or_default();
            if let Some(name) = ask_for_text(self.mtm(), "Rename", "", "Rename", &old, false) {
                library::edit(|l| l.group_mut(id).map(|g| g.name = name));
                self.update();
            }
        }

        #[unsafe(method(sideRemove:))]
        fn side_remove(&self, _s: Option<&AnyObject>) {
            match self.source_at(self.views().outline.clickedRow()) {
                Some(Source::Folder(path)) => {
                    library::edit(|l| l.folders.retain(|f| *f != path));
                    self.refresh();
                }
                Some(Source::Group(id)) => {
                    let name = library::read(|l| l.group(id).map(|g| g.name.clone())).unwrap_or_default();
                    let text = "The PDFs in it stay in your library and on your Mac.";
                    if confirm(self.mtm(), &format!("Delete “{name}”?"), text, "Delete") {
                        library::edit(|l| l.groups.retain(|g| g.id != id));
                        self.update();
                    }
                }
                _ => {}
            }
        }
    }
);

fn is_pdf(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

fn pdfs(files: Vec<PathBuf>) -> Vec<PathBuf> {
    files.into_iter().filter(|f| is_pdf(f)).map(|f| std::fs::canonicalize(&f).unwrap_or(f)).collect()
}

fn file_url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

fn show_in_finder(paths: &[PathBuf]) {
    let urls: Vec<_> = paths.iter().map(|p| file_url(p)).collect();
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&urls));
}

fn shows_rows() -> bool {
    NSUserDefaults::standardUserDefaults().boolForKey(&NSString::from_str("LibraryRows"))
}

fn searches_names() -> bool {
    NSUserDefaults::standardUserDefaults().boolForKey(&NSString::from_str("LibrarySearchNames"))
}

fn counted(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn chosen_sort() -> Sort {
    let at = NSUserDefaults::standardUserDefaults().integerForKey(&NSString::from_str("LibrarySort"));
    SORTS.get(at as usize).map_or(Sort::Title, |s| s.0)
}

fn confirm(mtm: MainThreadMarker, title: &str, text: &str, action: &str) -> bool {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));
    alert.addButtonWithTitle(&NSString::from_str(action));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    alert.runModal() == NSAlertFirstButtonReturn
}

fn ask_for_text(
    mtm: MainThreadMarker,
    title: &str,
    text: &str,
    action: &str,
    value: &str,
    may_be_empty: bool,
) -> Option<String> {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));
    alert.addButtonWithTitle(&NSString::from_str(action));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    let field = NSTextField::initWithFrame(mtm.alloc(), rect(0.0, 0.0, 260.0, 24.0));
    field.setStringValue(&NSString::from_str(value));
    alert.setAccessoryView(Some(&field));
    alert.window().setInitialFirstResponder(Some(&field));
    let agreed = alert.runModal() == NSAlertFirstButtonReturn;
    let typed = field.stringValue().to_string().trim().to_string();
    (agreed && (may_be_empty || !typed.is_empty())).then_some(typed)
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn label(mtm: MainThreadMarker, size: f64, weight: f64, color: &NSColor, frame: NSRect) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    l.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
    l.setTextColor(Some(color));
    l.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    l.setFrame(frame);
    l
}

fn sidebar_cell(mtm: MainThreadMarker, node: &Node) -> Retained<NSTableCellView> {
    let iv = node.ivars();
    let (w, h) = (SIDE - 24.0, 28.0);
    let cell = NSTableCellView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, w, h));
    let heading = matches!(iv.source, Source::Heading(_));
    let counted = !heading && iv.source != Source::Notes;
    let (x, room) = if heading { (0.0, w) } else { (26.0, w - 26.0 - if counted { 38.0 } else { 0.0 }) };
    let (size, weight) = if heading { (11.0, 0.3) } else { (13.0, 0.0) };
    let color = if heading { NSColor::secondaryLabelColor() } else { NSColor::labelColor() };
    let text = label(mtm, size, weight, &color, rect(x, 6.0, room, 17.0));
    text.setStringValue(&NSString::from_str(&iv.name));
    text.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    cell.addSubview(&text);
    unsafe { cell.setTextField(Some(&text)) };
    if !heading {
        let icon = NSImageView::initWithFrame(mtm.alloc(), rect(2.0, 5.0, 18.0, 18.0));
        icon.setImage(sf_symbol_sized(iv.symbol, "", 13.0, 0.0).as_deref());
        cell.addSubview(&icon);
        unsafe { cell.setImageView(Some(&icon)) };
        let count = label(mtm, 11.0, 0.0, &NSColor::secondaryLabelColor(), rect(w - 40.0, 7.0, 38.0, 14.0));
        count.setHidden(!counted);
        count.setAlignment(NSTextAlignment::Right);
        count.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        count.setStringValue(&NSString::from_str(&iv.count.to_string()));
        cell.addSubview(&count);
    }
    cell
}

impl LibraryController {
    fn new(
        mtm: MainThreadMarker,
        engine: PdfiumEngine,
        on_open: OpenPdf,
        save_reading: Box<dyn Fn()>,
        open_notes: OpenNotes,
    ) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(LibraryIvars {
            engine,
            on_open,
            save_reading,
            open_notes,
            data: RefCell::new(Data {
                files: HashMap::new(),
                unreadable: Vec::new(),
                log: ReadingLog::load(),
                source: Source::All,
                search: String::new(),
                shown: Vec::new(),
                scanning: false,
                unread: (0, 0),
                hits: Vec::new(),
                all_hits: HashSet::new(),
                answered: String::new(),
                notes: Vec::new(),
                notes_in: Source::All,
                covers: HashMap::new(),
                roots: Vec::new(),
                folded: HashSet::new(),
                unfolded: HashSet::new(),
            }),
            views: std::cell::OnceCell::new(),
            rebuilding: Cell::new(false),
        });
        let c: Retained<Self> = unsafe { msg_send![super(this), init] };
        let views = build_views(mtm, &c);
        let _ = c.ivars().views.set(views);
        c
    }

    fn views(&self) -> &Views {
        self.ivars().views.get().expect("the views are made with the controller")
    }

    pub fn focus_search(&self) {
        let v = self.views();
        v.window.makeFirstResponder(Some(&v.search));
    }

    pub fn select_all(&self) {
        let v = self.views();
        if self.mode() != Mode::Files {
            return;
        }
        v.window.makeFirstResponder(Some(&v.grid));
        unsafe { v.grid.selectAll(None) };
    }

    /// Look for new files and read again how far each one has been read.
    fn refresh(&self) {
        (self.ivars().save_reading)();
        let (folders, members) = library::read(|l| {
            let mut members: Vec<PathBuf> = l.groups.iter().flat_map(|g| g.members.clone()).collect();
            members.extend(l.favorites.iter().cloned());
            (l.folders.clone(), members)
        });
        {
            let mut d = self.ivars().data.borrow_mut();
            d.log = ReadingLog::load();
            d.scanning = true;
        }
        library_scan::start(self.ivars().engine.clone(), folders, members, |update| {
            DispatchQueue::main().exec_async(move || {
                if let Some(c) = current() {
                    c.receive(update);
                }
            });
        });
        self.update();
    }

    fn receive(&self, update: Update) {
        let mut d = self.ivars().data.borrow_mut();
        match update {
            Update::Listing { files, unreadable } => {
                d.files = files.into_iter().map(|f| (f.path.clone(), f)).collect();
                d.unreadable = unreadable;
            }
            Update::Details(batch) => {
                for (path, details) in batch {
                    d.covers.remove(&path);
                    if let Some(f) = d.files.get_mut(&path) {
                        f.details = Some(details);
                    }
                }
            }
            Update::Words { unread, scans } => {
                d.unread = (unread, scans);
                drop(d);
                self.update_grid();
                self.look_inside();
                self.gather_notes();
                return;
            }
            Update::Done => d.scanning = false,
        }
        drop(d);
        self.update();
    }

    /// Show the sidebar and the grid as they are now.
    fn update(&self) {
        self.update_sidebar();
        self.update_grid();
    }

    fn make_node(
        &self,
        source: Source,
        name: &str,
        symbol: &'static str,
        count: usize,
        children: Vec<Retained<Node>>,
    ) -> Retained<Node> {
        let this = self.mtm().alloc().set_ivars(NodeIvars {
            source,
            name: name.to_string(),
            count,
            symbol,
            children,
        });
        unsafe { msg_send![super(this), init] }
    }

    fn folder_node(&self, folder: &Path, tree: &Tree, root: bool) -> Retained<Node> {
        let mut children: Vec<_> = tree.folders.iter().collect();
        children.sort_by(|a, b| natural_order(a.0, b.0));
        let children = children.iter().map(|(name, t)| self.folder_node(&folder.join(name), t, false)).collect();
        let lost = root && self.ivars().data.borrow().unreadable.iter().any(|u| u == folder);
        let symbol = if lost { "exclamationmark.triangle" } else { "folder" };
        self.make_node(Source::Folder(folder.to_path_buf()), &file_name(folder), symbol, tree.count, children)
    }

    fn update_sidebar(&self) {
        let v = self.views();
        let counts = [Source::All, Source::Reading, Source::Favorites].map(|s| {
            let n = self.files_of(&s).len();
            (s, n)
        });
        let names = [("All PDFs", "books.vertical"), ("Reading Now", "book"), ("Favorites", "star")];
        let mut roots: Vec<_> = counts
            .into_iter()
            .zip(names)
            .map(|((source, n), (name, symbol))| self.make_node(source, name, symbol, n, Vec::new()))
            .collect();
        roots.push(self.make_node(Source::Notes, NOTES, "highlighter", 0, Vec::new()));
        let (folders, groups) = library::read(|l| (l.folders.clone(), l.groups.clone()));
        if !folders.is_empty() {
            let nodes = folders.iter().map(|folder| {
                let mut tree = Tree::default();
                for path in self.ivars().data.borrow().files.keys() {
                    if let Ok(rest) = path.strip_prefix(folder) {
                        tree.add(rest);
                    }
                }
                self.folder_node(folder, &tree, true)
            });
            let nodes = nodes.collect();
            roots.push(self.make_node(Source::Heading("Folders"), "Folders", "", 0, nodes));
        }
        if !groups.is_empty() {
            let nodes = groups.iter().map(|g| {
                let symbol = if g.kind == GroupKind::Series { "square.stack" } else { "tray.full" };
                let n = self.files_of(&Source::Group(g.id)).len();
                self.make_node(Source::Group(g.id), &g.name, symbol, n, Vec::new())
            });
            let nodes = nodes.collect();
            roots.push(self.make_node(Source::Heading("Collections"), "Collections", "", 0, nodes));
        }

        self.ivars().rebuilding.set(true);
        self.ivars().data.borrow_mut().roots = roots.clone();
        v.outline.reloadData();
        for root in &roots {
            self.restore_folds(root, 0);
        }
        // What was shown may have been removed.
        let source = self.ivars().data.borrow().source.clone();
        let row = (0..v.outline.numberOfRows()).find(|&r| self.source_at(r).as_ref() == Some(&source));
        let hidden = || match &source {
            Source::Folder(f) => folders.iter().any(|root| f.starts_with(root)),
            _ => false,
        };
        if let Some(row) = row {
            v.outline.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row as usize), false);
        } else if hidden() {
            unsafe { v.outline.deselectAll(None) };
        } else {
            self.ivars().data.borrow_mut().source = Source::All;
            v.outline.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(0), false);
        }
        self.ivars().rebuilding.set(false);
    }

    /// Headings and the folders themselves start unfolded, folders inside them folded.
    fn restore_folds(&self, node: &Retained<Node>, depth: usize) {
        let iv = node.ivars();
        if iv.children.is_empty() {
            return;
        }
        let open = {
            let d = self.ivars().data.borrow();
            if depth < 1 { !d.folded.contains(&iv.source) } else { d.unfolded.contains(&iv.source) }
        };
        if open {
            unsafe { self.views().outline.expandItem(Some(node)) };
            for child in &iv.children {
                self.restore_folds(child, depth + 1);
            }
        }
    }

    fn remember_folds(&self) {
        if self.ivars().rebuilding.get() {
            return;
        }
        let outline = &self.views().outline;
        let mut d = self.ivars().data.borrow_mut();
        for row in 0..outline.numberOfRows() {
            let Some(item) = outline.itemAtRow(row) else { continue };
            let source = node(&item).ivars().source.clone();
            if unsafe { outline.isItemExpanded(Some(&item)) } {
                d.folded.remove(&source);
                d.unfolded.insert(source);
            } else {
                d.unfolded.remove(&source);
                d.folded.insert(source);
            }
        }
    }

    fn source_at(&self, row: isize) -> Option<Source> {
        let item = (row >= 0).then(|| self.views().outline.itemAtRow(row))??;
        Some(node(&item).ivars().source.clone())
    }

    fn go_to(&self, source: Source) {
        if self.ivars().data.borrow().source != source {
            self.ivars().data.borrow_mut().source = source;
            self.update_grid();
            self.views().grid.scrollPoint(NSPoint::ZERO);
            self.look_inside();
            self.gather_notes();
        }
    }

    fn title(&self, path: &Path) -> String {
        if let Some(own) = library::read(|l| l.titles.get(path).cloned()) {
            return own;
        }
        let d = self.ivars().data.borrow();
        let stored = d.files.get(path).and_then(|f| f.details.as_ref()?.title.clone());
        stored.unwrap_or_else(|| stem(path))
    }

    fn pages(&self, path: &Path) -> u32 {
        let d = self.ivars().data.borrow();
        d.files.get(path).and_then(|f| f.details.as_ref()).map_or(0, |i| i.pages)
    }

    fn progress(&self, path: &Path) -> Progress {
        let pages = self.pages(path);
        let last = self.ivars().data.borrow().log.last_page(path);
        if pages == 0 { Progress::New } else { progress(last, pages) }
    }

    /// The files of `source` in its own order: a group's members, or by title.
    fn files_of(&self, source: &Source) -> Vec<PathBuf> {
        let d = self.ivars().data.borrow();
        let all = || d.files.keys().cloned();
        let mut files: Vec<PathBuf> = match source {
            Source::All | Source::Notes | Source::Heading(_) => all().collect(),
            Source::Folder(folder) => all().filter(|p| p.starts_with(folder)).collect(),
            Source::Favorites => library::read(|l| all().filter(|p| l.favorites.contains(p)).collect()),
            Source::Reading => {
                let reading = |p: &PathBuf| {
                    let pages = d.files.get(p).and_then(|f| f.details.as_ref()).map_or(0, |i| i.pages);
                    pages > 0 && matches!(progress(d.log.last_page(p), pages), Progress::Reading(_))
                };
                let mut files: Vec<_> = all().filter(reading).collect();
                files.sort_by_key(|p| d.log.rank(p));
                return files;
            }
            Source::Group(id) => {
                return library::read(|l| {
                    let members = l.group(*id).map(|g| g.members.clone()).unwrap_or_default();
                    members.into_iter().filter(|m| d.files.contains_key(m)).collect()
                });
            }
        };
        files.sort_by(|a, b| natural_order(&stem(a), &stem(b)));
        files
    }

    fn open_group(&self) -> Option<(u32, GroupKind)> {
        match self.ivars().data.borrow().source {
            Source::Group(id) => library::read(|l| l.group(id).map(|g| (id, g.kind))),
            _ => None,
        }
    }

    fn author(&self, path: &Path) -> String {
        let d = self.ivars().data.borrow();
        d.files.get(path).and_then(|f| f.details.as_ref()?.author.clone()).unwrap_or_default()
    }

    fn update_grid(&self) {
        let v = self.views();
        let picked = self.selection();
        let source = self.ivars().data.borrow().source.clone();
        let in_series = matches!(self.open_group(), Some((_, GroupKind::Series)));
        let keeps_order = in_series || source == Source::Reading;

        let mut files = self.files_of(&source);
        let whole = files.len();
        let search = self.ivars().data.borrow().search.to_lowercase();
        let words: Vec<&str> = search.split_whitespace().collect();
        if !words.is_empty() {
            files.retain(|p| {
                let text = format!("{} {} {}", self.title(p), file_name(p), self.author(p)).to_lowercase();
                words.iter().all(|w| text.contains(w))
            });
        }
        if !keeps_order {
            match chosen_sort() {
                Sort::Title => files.sort_by_cached_key(|p| NaturalKey(self.title(p))),
                Sort::Author => files.sort_by_cached_key(|p| {
                    let author = self.author(p);
                    (author.is_empty(), NaturalKey(author), NaturalKey(self.title(p)))
                }),
                Sort::Opened => files.sort_by_key(|p| self.ivars().data.borrow().log.rank(p)),
                Sort::Added => files.sort_by_key(|p| {
                    std::cmp::Reverse(self.ivars().data.borrow().files.get(p).map_or(0, |f| f.modified))
                }),
            }
        }
        let shown = files.len();
        let same = self.ivars().data.borrow().shown == files;
        self.ivars().data.borrow_mut().shown = files;

        let name = match &source {
            Source::All | Source::Heading(_) => "All PDFs".to_string(),
            Source::Notes => NOTES.into(),
            Source::Reading => "Reading Now".into(),
            Source::Favorites => "Favorites".into(),
            Source::Folder(f) => file_name(f),
            Source::Group(id) => library::read(|l| l.group(*id).map(|g| g.name.clone())).unwrap_or_default(),
        };
        v.heading.setStringValue(&NSString::from_str(&name));
        let unread = {
            let d = self.ivars().data.borrow();
            if d.scanning { d.files.values().filter(|f| f.details.is_none() && !f.offline).count() } else { 0 }
        };
        let plural = if shown == 1 { "" } else { "s" };
        let mut count = if words.is_empty() { format!("{shown} PDF{plural}") } else { format!("{shown} of {whole} PDFs") };
        if unread > 0 && self.mode() == Mode::Files {
            count.push_str(&format!("  ·  Reading {unread} more"));
        }
        v.count.setStringValue(&NSString::from_str(&count));
        v.layout.setSelectedSegment(isize::from(shows_rows()));

        let mode = self.mode();
        v.layout.setHidden(mode != Mode::Files);
        v.sort.setHidden(mode != Mode::Files || keeps_order);
        v.notes_in.setHidden(mode != Mode::Notes);
        let hint = if mode == Mode::Notes { "Search Notes" } else { "Search Library" };
        v.search.setPlaceholderString(Some(&NSString::from_str(hint)));
        v.export.setHidden(mode != Mode::Notes);
        v.scroll.setHidden(mode != Mode::Files);
        v.list.scroll.setHidden(mode == Mode::Files);
        self.update_strip(&source, shown);
        match mode {
            Mode::Files => self.update_empty(&source, shown, whole),
            Mode::Found => self.show_hits(false),
            Mode::Notes => self.show_notes(false),
        }

        // Items keep their place on screen while covers arrive.
        if same {
            let visible = v.grid.indexPathsForVisibleItems();
            v.grid.reloadItemsAtIndexPaths(&visible);
            if let Some(layout) = v.grid.collectionViewLayout() {
                layout.invalidateLayout();
            }
        } else {
            v.grid.reloadData();
        }
        let d = self.ivars().data.borrow();
        let again: Vec<_> = d
            .shown
            .iter()
            .enumerate()
            .filter(|(_, p)| picked.contains(p))
            .map(|(i, _)| NSIndexPath::indexPathForItem_inSection(i as isize, 0))
            .collect();
        drop(d);
        v.grid.setSelectionIndexPaths(&NSSet::from_retained_slice(&again));
    }

    /// What to read next in what is shown: the file, its page, and whether it is a fresh start.
    fn up_next(&self) -> Option<(PathBuf, Progress)> {
        let kind = self.open_group().map(|g| g.1);
        let shown = self.ivars().data.borrow().shown.clone();
        let states: Vec<_> = shown
            .iter()
            .map(|p| (self.progress(p), self.ivars().data.borrow().log.rank(p)))
            .collect();
        let at = up_next(&states, kind)?;
        Some((shown[at].clone(), states[at].0))
    }

    fn update_strip(&self, source: &Source, shown: usize) {
        let v = self.views();
        let mode = self.mode();
        let searching = *source != Source::Notes && !self.ivars().data.borrow().search.trim().is_empty();
        let next = if searching || mode != Mode::Files { None } else { self.up_next() };
        let grouped =
            mode == Mode::Files && matches!(source, Source::Folder(_) | Source::Group(_)) && shown > 1;
        let visible = searching || next.is_some() || grouped;
        v.scope.setHidden(!searching);
        v.scope.setSelectedSegment(isize::from(mode == Mode::Files));
        v.strip_text.setHidden(searching);
        v.strip.setHidden(!visible);
        v.resume.setHidden(next.is_none());
        v.open_all.setHidden(!grouped);
        let (text, button) = match &next {
            Some((path, Progress::Reading(page))) => {
                (format!("{}  ·  Page {page} of {}", self.title(path), self.pages(path)), "Continue")
            }
            Some((path, _)) => (format!("Up next: {}", self.title(path)), "Start"),
            None => ("Open these PDFs together, each in its own tab.".to_string(), "Continue"),
        };
        v.strip_text.setStringValue(&NSString::from_str(&text));
        v.resume.setTitle(&NSString::from_str(button));
        // The buttons sit at the right end, whichever of them there are.
        let width = v.strip.frame().size.width;
        let mut right = width - 10.0;
        for (button, w) in [(&v.resume, 92.0), (&v.open_all, 92.0)] {
            if !button.isHidden() {
                button.setFrame(rect(right - w, 6.0, w, 28.0));
                right -= w + 8.0;
            }
        }
        v.strip_text.setFrame(rect(14.0, 11.0, (right - 14.0).max(40.0), 18.0));

        let area = unsafe { v.scroll.superview() }.map_or(NSSize::ZERO, |s| s.bounds().size);
        let top = HEADER + if visible { STRIP } else { 0.0 };
        v.scroll.setFrame(rect(0.0, 0.0, area.width, area.height - top));
        v.list.scroll.setFrame(v.scroll.frame());
    }

    fn update_empty(&self, source: &Source, shown: usize, whole: usize) {
        let v = self.views();
        if shown > 0 {
            v.empty.setHidden(true);
            return;
        }
        let (no_folders, scanning, lost) = {
            let d = self.ivars().data.borrow();
            let lost = matches!(source, Source::Folder(f) if d.unreadable.iter().any(|u| f.starts_with(u)));
            (library::read(|l| l.folders.is_empty()), d.scanning && d.files.is_empty(), lost)
        };
        let (title, text, button) = if whole > 0 {
            ("No Matches", "Try another title, author or file name.", false)
        } else if lost {
            (
                "Oxie Can’t Open This Folder",
                "Check that it is still there. If it is, allow Oxie under System Settings › Privacy & Security › Files and Folders.",
                false,
            )
        } else {
            match source {
                Source::All if no_folders => (
                    "Bring Your PDFs Together",
                    "Add a folder of papers or books. Your files stay where they are.",
                    true,
                ),
                _ if scanning => ("Looking for PDFs…", "", false),
                Source::Reading => ("Nothing Started Yet", "PDFs you are partway through show up here.", false),
                Source::Favorites => ("No Favorites Yet", "Right-click a PDF and choose Add to Favorites.", false),
                Source::Group(_) => ("Nothing Here Yet", "Drag PDFs here from the Finder, or from your library onto its name.", false),
                _ => ("No PDFs Here", "PDFs you put in this folder show up here.", false),
            }
        };
        self.show_empty(title, text, button);
    }

    fn show_empty(&self, title: &str, text: &str, button: bool) {
        let v = self.views();
        v.empty.setHidden(false);
        v.empty_title.setStringValue(&NSString::from_str(title));
        v.empty_text.setStringValue(&NSString::from_str(text));
        v.empty_button.setHidden(!button);
    }

    fn search_changed(&self) {
        let text = self.views().search.stringValue().to_string();
        {
            let mut d = self.ivars().data.borrow_mut();
            if d.search == text {
                return;
            }
            d.search = text;
            d.all_hits.clear();
        }
        self.update_grid();
        self.look_inside();
    }

    fn mode(&self) -> Mode {
        let d = self.ivars().data.borrow();
        if d.source == Source::Notes {
            Mode::Notes
        } else if d.search.trim().is_empty() || searches_names() {
            Mode::Files
        } else {
            Mode::Found
        }
    }

    /// Search the words of the PDFs, if that is what is asked for.
    fn look_inside(&self) {
        if self.mode() != Mode::Found {
            return;
        }
        let (source, query) = {
            let d = self.ivars().data.borrow();
            (d.source.clone(), d.search.clone())
        };
        let asked = query.clone();
        library_text::search(self.files_of(&source), &query, move |hits| {
            let asked = asked.clone();
            DispatchQueue::main().exec_async(move || {
                if let Some(c) = current() {
                    c.found(asked, hits);
                }
            });
        });
    }

    fn found(&self, asked: String, hits: Vec<FileHits>) {
        let fresh = {
            let mut d = self.ivars().data.borrow_mut();
            if d.search != asked {
                return;
            }
            d.hits = hits;
            std::mem::replace(&mut d.answered, asked.clone()) != asked
        };
        if self.mode() == Mode::Found {
            self.show_hits(fresh);
        }
    }

    fn heading(&self, path: &Path, what: &str) -> Row {
        let mut detail = vec![self.author(path), what.to_string(), file_name(path)];
        detail.retain(|d| !d.is_empty());
        Row::Heading { path: path.to_path_buf(), title: self.title(path), detail: detail.join("  ·  ") }
    }

    fn show_hits(&self, from_top: bool) {
        let v = self.views();
        let (hits, all, unread, waiting, query) = {
            let d = self.ivars().data.borrow();
            (d.hits.clone(), d.all_hits.clone(), d.unread, d.answered != d.search, d.search.trim().to_string())
        };
        let mut rows = Vec::new();
        for f in &hits {
            rows.push(self.heading(&f.path, &format!("Found on {}", counted(f.pages.len(), "page"))));
            let shown = if all.contains(&f.path) || f.pages.len() <= FEW_HITS + 1 { f.pages.len() } else { FEW_HITS };
            rows.extend(f.pages[..shown].iter().map(|(page, hit)| Row::Hit {
                path: f.path.clone(),
                page: *page,
                snippet: hit.snippet.clone(),
                marks: hit.marks.clone(),
                // Scattered words cannot be found as one phrase in the PDF itself.
                find: match hit.marks.first() {
                    Some(m) if !hit.exact => hit.snippet[m.clone()].to_string(),
                    _ => query.clone(),
                },
            }));
            if shown < f.pages.len() {
                rows.push(Row::More { path: f.path.clone(), count: f.pages.len() - shown });
            }
        }
        let pages = hits.iter().map(|f| f.pages.len()).sum();
        let mut count = if waiting && hits.is_empty() {
            "Searching…".to_string()
        } else {
            format!("{} in {}", counted(pages, "page"), counted(hits.len(), "PDF"))
        };
        let still = match unread {
            (0, 0) => None,
            (0, n) => Some(format!("Reading scanned pages in {}", counted(n, "PDF"))),
            (n, _) => Some(format!("Reading {n} more")),
        };
        if let Some(still) = &still {
            count.push_str(&format!("  ·  {still}"));
        }
        v.count.setStringValue(&NSString::from_str(&count));
        if !rows.is_empty() || waiting {
            v.empty.setHidden(true);
        } else if still.is_some() {
            self.show_empty("Nothing Found Yet", "Oxie is still reading your PDFs. More may turn up.", false);
        } else {
            self.show_empty("No Matches", &format!("None of these PDFs contains “{query}”."), false);
        }
        v.list.show(rows, from_top);
    }

    /// Whose notes can be listed, with a gap (`None`) between kinds.
    fn note_sources(&self) -> Vec<Option<(Source, String)>> {
        let mut out = vec![Some((Source::All, "All PDFs".to_string())), Some((Source::Favorites, "Favorites".into()))];
        let (folders, groups) = library::read(|l| (l.folders.clone(), l.groups.clone()));
        if !groups.is_empty() {
            out.push(None);
            out.extend(groups.into_iter().map(|g| Some((Source::Group(g.id), g.name))));
        }
        if !folders.is_empty() {
            out.push(None);
            out.extend(folders.into_iter().map(|f| Some((Source::Folder(f.clone()), file_name(&f)))));
        }
        out
    }

    /// How many choices come before menu item `at`, not counting the gaps.
    fn choices_before(&self, at: isize) -> usize {
        self.note_sources().iter().take(at.max(0) as usize).flatten().count()
    }

    fn gather_notes(&self) {
        if self.mode() != Mode::Notes {
            return;
        }
        let source = self.ivars().data.borrow().notes_in.clone();
        library_text::collect_notes(self.files_of(&source), move |notes| {
            let source = source.clone();
            DispatchQueue::main().exec_async(move || {
                if let Some(c) = current()
                    && c.ivars().data.borrow().notes_in == source
                {
                    c.gathered(notes);
                }
            });
        });
    }

    fn gathered(&self, mut notes: Vec<(PathBuf, Vec<Note>)>) {
        let source = self.ivars().data.borrow().notes_in.clone();
        let files = self.files_of(&source);
        for (path, current) in (self.ivars().open_notes)() {
            let path = std::fs::canonicalize(&path).unwrap_or(path);
            if files.contains(&path) {
                notes.retain(|n| n.0 != path);
                if !current.is_empty() {
                    notes.push((path, current));
                }
            }
        }
        notes.sort_by_cached_key(|n| NaturalKey(self.title(&n.0)));
        self.ivars().data.borrow_mut().notes = notes;
        if self.mode() == Mode::Notes {
            self.show_notes(false);
        }
    }

    /// The listed notes: those with every word of the search in them or in the PDF's title.
    fn shown_notes(&self) -> Vec<(PathBuf, Vec<Note>)> {
        let (mut notes, search) = {
            let d = self.ivars().data.borrow();
            (d.notes.clone(), d.search.to_lowercase())
        };
        let words: Vec<&str> = search.split_whitespace().collect();
        for (path, list) in &mut notes {
            let title = format!("{} {}", self.title(path), self.author(path)).to_lowercase();
            list.retain(|n| {
                let text = format!("{} {} {title}", n.quote, n.note).to_lowercase();
                words.iter().all(|w| text.contains(w))
            });
        }
        notes.retain(|n| !n.1.is_empty());
        notes
    }

    fn show_notes(&self, from_top: bool) {
        let v = self.views();
        let menu = self.note_sources();
        v.notes_in.removeAllItems();
        if let Some(items) = v.notes_in.menu() {
            for entry in &menu {
                match entry {
                    // Added one by one, as names may be alike.
                    Some((_, name)) => {
                        let item = NSMenuItem::new(self.mtm());
                        item.setTitle(&NSString::from_str(name));
                        items.addItem(&item);
                    }
                    None => items.addItem(&NSMenuItem::separatorItem(self.mtm())),
                }
            }
        }
        let (source, unread, searching) = {
            let d = self.ivars().data.borrow();
            (d.notes_in.clone(), d.unread.0, !d.search.trim().is_empty())
        };
        let at = menu.iter().position(|e| e.as_ref().is_some_and(|e| e.0 == source));
        v.notes_in.selectItemAtIndex(at.unwrap_or(0) as isize);

        let notes = self.shown_notes();
        let total = notes.iter().map(|n| n.1.len()).sum();
        let mut count = format!("{} in {}", counted(total, "note"), counted(notes.len(), "PDF"));
        if unread > 0 {
            count.push_str(&format!("  ·  Reading {unread} more"));
        }
        v.count.setStringValue(&NSString::from_str(&count));
        v.export.setEnabled(total > 0);
        if total > 0 {
            v.empty.setHidden(true);
        } else if searching {
            self.show_empty("No Matches", "Try other words from the highlight, your note or the title.", false);
        } else {
            let text = "What you highlight, underline or comment on in your PDFs shows up here.";
            self.show_empty("No Highlights Yet", text, false);
        }
        let mut rows = Vec::new();
        for (path, list) in notes {
            rows.push(self.heading(&path, &counted(list.len(), "note")));
            rows.extend(list.into_iter().map(|note| Row::Note { path: path.clone(), note }));
        }
        v.list.show(rows, from_top);
    }

    fn export_notes(&self, word: bool) {
        let source = self.ivars().data.borrow().notes_in.clone();
        let place = self.note_sources().into_iter().flatten().find(|s| s.0 == source).map(|s| s.1);
        let title = match place {
            Some(name) if source != Source::All => format!("{NOTES} – {name}"),
            _ => NOTES.to_string(),
        };
        let sections: Vec<NotesSection> = self
            .shown_notes()
            .iter()
            .map(|(path, notes)| {
                let mut detail = vec![self.author(path), file_name(path)];
                detail.retain(|d| !d.is_empty());
                NotesSection {
                    title: self.title(path),
                    detail: detail.join(" · "),
                    notes: notes
                        .iter()
                        .filter(|n| !(n.quote.is_empty() && n.note.is_empty()))
                        .map(Note::exported)
                        .collect(),
                }
            })
            .filter(|s| !s.notes.is_empty())
            .collect();
        let extension = if word { "docx" } else { "md" };
        let panel = NSSavePanel::savePanel(self.mtm());
        panel.setNameFieldStringValue(&NSString::from_str(&format!("{}.{extension}", title.replace(['/', ':'], "-"))));
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[NSString::from_str(extension)])));
        if panel.runModal() != NSModalResponseOK {
            return;
        }
        let Some(path) = panel.URL().and_then(|u| u.path()) else { return };
        let path = PathBuf::from(path.to_string());
        let bytes = if word {
            oxie_core::notes_to_docx(&title, &sections)
        } else {
            oxie_core::notes_to_markdown(&title, &sections).into_bytes()
        };
        match std::fs::write(&path, bytes) {
            Ok(()) => show_in_finder(&[path]),
            Err(e) => {
                let alert = NSAlert::new(self.mtm());
                alert.setMessageText(&NSString::from_str("The Notes Were Not Exported"));
                alert.setInformativeText(&NSString::from_str(&e.to_string()));
                alert.runModal();
            }
        }
    }

    fn open_row(&self, row: &Row) {
        if let Row::More { path, .. } = row {
            self.ivars().data.borrow_mut().all_hits.insert(path.clone());
            self.show_hits(false);
        } else {
            (self.ivars().on_open)(row.path().clone(), row.place());
        }
    }

    /// Copy the selected result, if results are listed.
    pub fn copy_selection(&self) {
        if self.mode() != Mode::Files {
            self.views().list.copy_selected();
        }
    }

    fn card(&self, at: usize) -> Option<Card> {
        let path = self.ivars().data.borrow().shown.get(at)?.clone();
        let number = matches!(self.open_group(), Some((_, GroupKind::Series)))
            .then(|| self.files_of(&self.ivars().data.borrow().source.clone()).iter().position(|p| *p == path))
            .flatten()
            .map(|i| i + 1);
        let (title, author, reading) = (self.title(&path), self.author(&path), self.progress(&path));
        let favorite = library::read(|l| l.favorites.contains(&path));
        let place = path.parent().map(file_name).unwrap_or_default();
        let mut d = self.ivars().data.borrow_mut();
        let file = d.files.get(&path)?;
        let (offline, state) = (file.offline, file.details.as_ref().map(|i| i.state));
        let pages = file.details.as_ref().map_or(0, |i| i.pages);
        if d.covers.len() > 600 {
            d.covers.clear();
        }
        let cover = match state {
            Some(FileState::Readable) => d
                .covers
                .entry(path.clone())
                .or_insert_with(|| {
                    let file = library_scan::cover_path(&path)?;
                    NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&file.to_string_lossy()))
                })
                .clone(),
            _ => None,
        };
        Some(Card { path, title, author, place, pages, progress: reading, favorite, offline, state, number, cover })
    }

    fn selection(&self) -> Vec<PathBuf> {
        let Some(v) = self.ivars().views.get() else { return Vec::new() };
        if self.mode() != Mode::Files {
            return Vec::new();
        }
        let mut at: Vec<usize> = v.grid.selectionIndexPaths().iter().map(|i| i.item() as usize).collect();
        at.sort_unstable();
        let d = self.ivars().data.borrow();
        at.into_iter().filter_map(|i| d.shown.get(i).cloned()).collect()
    }

    fn open_files(&self, files: Vec<PathBuf>) {
        let question = format!("Open {} PDFs?", files.len());
        if files.len() > MANY && !confirm(self.mtm(), &question, "Each one opens in its own tab.", "Open All") {
            return;
        }
        for file in &files {
            (self.ivars().on_open)(file.clone(), None);
        }
        // Start with the first one.
        if files.len() > 1 {
            (self.ivars().on_open)(files[0].clone(), None);
        }
    }

    fn add_dropped_folders(&self, files: &[PathBuf]) -> bool {
        let folders: Vec<_> = files.iter().filter(|f| f.is_dir()).collect();
        let Some(first) = folders.first() else { return false };
        library::edit(|l| folders.iter().for_each(|f| l.add_folder(f)));
        let first = std::fs::canonicalize(first).unwrap_or_else(|_| first.to_path_buf());
        self.ivars().data.borrow_mut().source = Source::Folder(first);
        self.refresh();
        true
    }

    fn drop_on_sidebar(&self, files: Vec<PathBuf>, target: Option<Source>) -> bool {
        if self.add_dropped_folders(&files) {
            return true;
        }
        let Some(Source::Group(id)) = target else { return false };
        self.add_to_group(id, &pdfs(files), None);
        true
    }

    /// PDFs in the empty space go to the end of the group, folders go into the library.
    fn over_space(&self, info: &ProtocolObject<dyn NSDraggingInfo>, drop: bool) -> bool {
        let files = dragged_files(info);
        let inside = info.draggingSource().is_some();
        let fits = files.iter().any(|f| f.is_dir())
            || files.iter().any(|f| is_pdf(f))
                && self.open_group().is_some_and(|g| g.1 == GroupKind::Series || !inside);
        fits && (!drop || self.drop_on_grid(files, usize::MAX))
    }

    fn drop_on_grid(&self, files: Vec<PathBuf>, at: usize) -> bool {
        if self.add_dropped_folders(&files) {
            return true;
        }
        let Some((id, _)) = self.open_group() else { return false };
        let before = self.ivars().data.borrow().shown.get(at).cloned();
        self.add_to_group(id, &pdfs(files), before.as_deref());
        true
    }

    fn add_to_group(&self, id: u32, files: &[PathBuf], before: Option<&Path>) {
        let is_open = self.open_group().is_some_and(|o| o.0 == id);
        library::edit(|l| {
            let Some(g) = l.group_mut(id) else { return };
            match before.and_then(|b| g.members.iter().position(|m| m == b)) {
                Some(at) if g.kind == GroupKind::Series => g.insert(files, at),
                None if g.kind == GroupKind::Series && is_open => {
                    g.insert(files, usize::MAX);
                }
                _ => g.append(files),
            }
        });
        let new = files.iter().any(|f| !self.ivars().data.borrow().files.contains_key(f));
        if new { self.refresh() } else { self.update() }
    }

    fn make_group(&self, kind: GroupKind, name: &str, files: Vec<PathBuf>) {
        let (title, text) = match kind {
            GroupKind::Collection => ("New Collection", "A group of PDFs from any folder. The files don’t move."),
            GroupKind::Series => ("New Series", "PDFs in reading order, such as the volumes of a book."),
        };
        let Some(name) = ask_for_text(self.mtm(), title, text, "Create", name, false) else { return };
        let id = library::edit(|l| l.add_group(&name, kind, &files));
        self.ivars().data.borrow_mut().source = Source::Group(id);
        self.update();
    }

    fn add_item(&self, menu: &NSMenu, title: &str, action: Sel) -> Retained<NSMenuItem> {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                self.mtm().alloc(),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(""),
            )
        };
        unsafe { item.setTarget(Some(self)) };
        menu.addItem(&item);
        item
    }

    fn selection_menu(&self) -> Option<Retained<NSMenu>> {
        let picked = self.selection();
        if picked.is_empty() {
            return None;
        }
        let mtm = self.mtm();
        let menu = NSMenu::new(mtm);
        let title = if picked.len() > 1 { format!("Open {} PDFs", picked.len()) } else { "Open".into() };
        self.add_item(&menu, &title, sel!(gridOpen:));
        self.add_item(&menu, "Show in Finder", sel!(gridShowInFinder:));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let all_favorites = library::read(|l| picked.iter().all(|p| l.favorites.contains(p)));
        let title = if all_favorites { "Remove from Favorites" } else { "Add to Favorites" };
        self.add_item(&menu, title, sel!(gridFavorite:));

        let groups = NSMenu::new(mtm);
        for g in library::read(|l| l.groups.clone()) {
            let item = self.add_item(&groups, &g.name, sel!(gridAddToGroup:));
            item.setTag(g.id as isize);
        }
        if groups.numberOfItems() > 0 {
            groups.addItem(&NSMenuItem::separatorItem(mtm));
        }
        self.add_item(&groups, "New Collection…", sel!(libraryNewCollection:));
        self.add_item(&groups, "New Series…", sel!(libraryNewSeries:));
        let holder = NSMenuItem::new(mtm);
        holder.setTitle(&NSString::from_str("Add to Collection"));
        holder.setSubmenu(Some(&groups));
        menu.addItem(&holder);
        if picked.len() == 1 {
            self.add_item(&menu, "Edit Title…", sel!(gridEditTitle:));
        }
        if let Some((id, _)) = self.open_group() {
            let name = library::read(|l| l.group(id).map(|g| g.name.clone())).unwrap_or_default();
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            self.add_item(&menu, &format!("Remove from “{name}”"), sel!(gridRemove:));
        }
        Some(menu)
    }
}

/// Sorts text the way the Finder does.
#[derive(PartialEq, Eq)]
struct NaturalKey(String);

impl Ord for NaturalKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        natural_order(&self.0, &other.0)
    }
}

impl PartialOrd for NaturalKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// The folders that lead to PDFs, and how many PDFs each holds in all.
#[derive(Default)]
struct Tree {
    folders: BTreeMap<String, Tree>,
    count: usize,
}

impl Tree {
    fn add(&mut self, file: &Path) {
        self.count += 1;
        let mut parts = file.components();
        if let Some(first) = parts.next()
            && parts.clone().next().is_some()
        {
            let name = first.as_os_str().to_string_lossy().into_owned();
            self.folders.entry(name).or_default().add(parts.as_path());
        }
    }
}

fn build_views(mtm: MainThreadMarker, c: &Retained<LibraryController>) -> Views {
    use NSAutoresizingMaskOptions as Mask;
    let both = Mask::ViewWidthSizable | Mask::ViewHeightSizable;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            rect(0.0, 0.0, WIDTH, HEIGHT),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    window.setTitle(&NSString::from_str("Library"));
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTabbingMode(NSWindowTabbingMode::Disallowed);
    unsafe { window.setReleasedWhenClosed(false) };

    // Sidebar.
    let side = NSView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, SIDE, HEIGHT));
    let side_scroll = NSScrollView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, SIDE, HEIGHT - 44.0));
    side_scroll.setAutoresizingMask(both);
    side_scroll.setHasVerticalScroller(true);
    side_scroll.setAutohidesScrollers(true);
    side_scroll.setDrawsBackground(false);
    let outline = NSOutlineView::initWithFrame(mtm.alloc(), side_scroll.bounds());
    outline.setHeaderView(None);
    outline.setBackgroundColor(&NSColor::clearColor());
    outline.setStyle(NSTableViewStyle::SourceList);
    outline.setRowHeight(28.0);
    outline.setFloatsGroupRows(false);
    let column = NSTableColumn::initWithIdentifier(mtm.alloc(), &NSString::from_str("source"));
    column.setWidth(SIDE - 24.0);
    outline.addTableColumn(&column);
    let file_types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
    outline.registerForDraggedTypes(&file_types);
    let side_menu = NSMenu::new(mtm);
    side_menu.setDelegate(Some(ProtocolObject::from_ref(&**c)));
    unsafe {
        outline.setOutlineTableColumn(Some(&column));
        outline.setDataSource(Some(ProtocolObject::from_ref(&**c)));
        outline.setDelegate(Some(ProtocolObject::from_ref(&**c)));
        outline.setMenu(Some(&side_menu));
    }
    side_scroll.setDocumentView(Some(&outline));
    side.addSubview(&side_scroll);

    // Header.
    let w = WIDTH - SIDE;
    let main = NSVisualEffectView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, w, HEIGHT));
    main.setMaterial(NSVisualEffectMaterial::ContentBackground);
    main.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    let top = Mask::ViewMinYMargin;
    let right = Mask::ViewMinXMargin | top;
    let heading = label(mtm, 15.0, 0.4, &NSColor::labelColor(), rect(MARGIN, HEIGHT - 28.0, w - 540.0, 20.0));
    let count = label(mtm, 11.0, 0.0, &NSColor::secondaryLabelColor(), rect(MARGIN, HEIGHT - 45.0, w - 540.0, 15.0));
    for l in [&heading, &count] {
        l.setAutoresizingMask(Mask::ViewWidthSizable | top);
        main.addSubview(l);
    }

    let y = HEIGHT - 40.0;
    let add = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), rect(w - MARGIN - 48.0, y, 48.0, 28.0), true);
    add.setBezelStyle(NSBezelStyle::Push);
    add.addItemWithTitle(&NSString::from_str(""));
    if let Some(first) = add.itemAtIndex(0) {
        first.setImage(sf_symbol_sized("plus", "Add", 13.0, 0.3).as_deref());
    }
    if let Some(menu) = add.menu() {
        c.add_item(&menu, "Add Folder…", sel!(libraryAddFolder:));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        c.add_item(&menu, "New Collection…", sel!(libraryNewCollection:));
        c.add_item(&menu, "New Series…", sel!(libraryNewSeries:));
    }
    add.setToolTip(Some(&NSString::from_str("Add a folder, collection or series")));
    add.setAccessibilityLabel(Some(&NSString::from_str("Add")));

    let sort = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), rect(w - MARGIN - 186.0, y, 130.0, 28.0), false);
    for (_, name) in SORTS {
        sort.addItemWithTitle(&NSString::from_str(name));
    }
    sort.selectItemAtIndex(SORTS.iter().position(|s| s.0 == chosen_sort()).unwrap_or(0) as isize);
    sort.setToolTip(Some(&NSString::from_str("Sort by")));
    sort.setAccessibilityLabel(Some(&NSString::from_str("Sort by")));
    unsafe {
        sort.setTarget(Some(c));
        sort.setAction(Some(sel!(librarySort:)));
    }

    let images: Vec<Retained<NSImage>> = [("square.grid.2x2", "Covers"), ("list.bullet", "List")]
        .iter()
        .filter_map(|(s, d)| sf_symbol_sized(s, d, 13.0, 0.0))
        .collect();
    let layout = unsafe {
        NSSegmentedControl::segmentedControlWithImages_trackingMode_target_action(
            &NSArray::from_retained_slice(&images),
            NSSegmentSwitchTracking::SelectOne,
            Some(c),
            Some(sel!(libraryLayout:)),
            mtm,
        )
    };
    layout.setFrame(rect(w - MARGIN - 270.0, y, 76.0, 28.0));
    let search = NSSearchField::initWithFrame(mtm.alloc(), rect(w - MARGIN - 480.0, y, 200.0, 28.0));
    search.setPlaceholderString(Some(&NSString::from_str("Search Library")));
    unsafe {
        search.setDelegate(Some(ProtocolObject::from_ref(&**c)));
        search.setTarget(Some(c));
        search.setAction(Some(sel!(librarySearch:)));
    }
    let notes_in = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), sort.frame(), false);
    notes_in.setToolTip(Some(&NSString::from_str("Show notes from")));
    notes_in.setAccessibilityLabel(Some(&NSString::from_str("Show notes from")));
    unsafe {
        notes_in.setTarget(Some(c));
        notes_in.setAction(Some(sel!(libraryNotesIn:)));
    }
    let export = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), rect(w - MARGIN - 242.0, y, 48.0, 28.0), true);
    export.setBezelStyle(NSBezelStyle::Push);
    export.addItemWithTitle(&NSString::from_str(""));
    if let Some(first) = export.itemAtIndex(0) {
        first.setImage(sf_symbol_sized("square.and.arrow.up", "Export", 13.0, 0.0).as_deref());
    }
    if let Some(menu) = export.menu() {
        menu.setAutoenablesItems(false);
        c.add_item(&menu, "Export as Word Document…", sel!(libraryExportWord:));
        c.add_item(&menu, "Export as Markdown…", sel!(libraryExportMarkdown:));
    }
    export.setToolTip(Some(&NSString::from_str("Export the notes shown")));
    export.setAccessibilityLabel(Some(&NSString::from_str("Export")));
    let controls: [&NSView; 6] = [&add, &sort, &notes_in, &layout, &export, &search];
    for view in controls {
        view.setAutoresizingMask(right);
        main.addSubview(view);
    }

    // What to read next.
    let strip = NSView::initWithFrame(mtm.alloc(), rect(MARGIN, HEIGHT - HEADER - 42.0, w - MARGIN * 2.0, 40.0));
    strip.setAutoresizingMask(Mask::ViewWidthSizable | top);
    let back = objc2_app_kit::NSBox::initWithFrame(mtm.alloc(), strip.bounds());
    back.setBoxType(objc2_app_kit::NSBoxType::Custom);
    back.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    back.setBorderWidth(0.0);
    back.setCornerRadius(10.0);
    back.setFillColor(&NSColor::quaternaryLabelColor().colorWithAlphaComponent(0.1));
    back.setAutoresizingMask(both);
    strip.addSubview(&back);
    let strip_text = label(mtm, 13.0, 0.1, &NSColor::labelColor(), rect(14.0, 11.0, 300.0, 18.0));
    strip_text.setAutoresizingMask(Mask::ViewWidthSizable);
    strip.addSubview(&strip_text);
    let button = |title: &str, action: Sel| {
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(c), Some(action), mtm)
        };
        b.setBezelStyle(NSBezelStyle::Push);
        b
    };
    let resume = button("Continue", sel!(libraryResume:));
    resume.setBezelColor(Some(&NSColor::controlAccentColor()));
    let open_all = button("Open All", sel!(libraryOpenAll:));
    open_all.setToolTip(Some(&NSString::from_str("Open every PDF shown, each in its own tab")));
    for b in [&resume, &open_all] {
        b.setAutoresizingMask(Mask::ViewMinXMargin);
        strip.addSubview(b);
    }
    let scope = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &NSArray::from_retained_slice(&["Inside PDFs", "Titles & Authors"].map(NSString::from_str)),
            NSSegmentSwitchTracking::SelectOne,
            Some(c),
            Some(sel!(libraryScope:)),
            mtm,
        )
    };
    scope.setFrame(rect(10.0, 6.0, 240.0, 28.0));
    strip.addSubview(&scope);
    main.addSubview(&strip);

    // The PDFs.
    let scroll = NSScrollView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, w, HEIGHT - HEADER));
    scroll.setAutoresizingMask(both);
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setDrawsBackground(false);
    let flow = NSCollectionViewFlowLayout::new(mtm);
    flow.setItemSize(COVER_ITEM);
    flow.setMinimumInteritemSpacing(4.0);
    flow.setMinimumLineSpacing(6.0);
    flow.setSectionInset(NSEdgeInsets { top: 8.0, left: MARGIN, bottom: MARGIN, right: MARGIN });
    let grid = LibraryGrid::new(mtm, scroll.bounds());
    grid.setCollectionViewLayout(Some(&flow));
    grid.setBackgroundColors(Some(&NSArray::from_retained_slice(&[NSColor::clearColor()])));
    grid.setSelectable(true);
    grid.setAllowsMultipleSelection(true);
    grid.setAllowsEmptySelection(true);
    grid.registerForDraggedTypes(&file_types);
    grid.setDraggingSourceOperationMask_forLocal(NSDragOperation::Move | NSDragOperation::Link | NSDragOperation::Copy, true);
    grid.setDraggingSourceOperationMask_forLocal(NSDragOperation::Copy, false);
    unsafe {
        grid.registerClass_forItemWithIdentifier(Some(LibraryItem::class()), &NSString::from_str(ITEM_ID));
    }
    grid.setDataSource(Some(ProtocolObject::from_ref(&**c)));
    grid.setDelegate(Some(ProtocolObject::from_ref(&**c)));
    grid.setAccessibilityLabel(Some(&NSString::from_str("PDFs")));
    let weak = objc2::rc::Weak::from_retained(c);
    *grid.ivars().on_key.borrow_mut() = Some(Box::new(move |key| {
        if let Some(c) = weak.load() {
            match key {
                GridKey::Open => c.open_files(c.selection()),
                GridKey::Remove => {
                    unsafe { msg_send![&*c, gridRemove: None::<&AnyObject>] }
                }
            }
        }
    }));
    let weak = objc2::rc::Weak::from_retained(c);
    *grid.ivars().menu.borrow_mut() = Some(Box::new(move || weak.load()?.selection_menu()));
    let on_space = || -> OnSpace {
        let weak = objc2::rc::Weak::from_retained(c);
        Box::new(move |info, drop| weak.load().is_some_and(|c| c.over_space(info, drop)))
    };
    *grid.ivars().on_space.borrow_mut() = Some(on_space());
    scroll.setDocumentView(Some(&grid));
    main.addSubview(&scroll);

    let weak = objc2::rc::Weak::from_retained(c);
    let list = ResultsList::new(
        mtm,
        scroll.frame(),
        Box::new(move |row| {
            if let Some(c) = weak.load() {
                c.open_row(row);
            }
        }),
        Box::new(|row| show_in_finder(std::slice::from_ref(row.path()))),
    );
    list.scroll.setHidden(true);
    main.addSubview(&list.scroll);

    // Shown when there is nothing to list.
    let empty = NSView::initWithFrame(mtm.alloc(), rect((w - 420.0) / 2.0, (HEIGHT - 200.0) / 2.0, 420.0, 170.0));
    empty.setAutoresizingMask(Mask::ViewMinXMargin | Mask::ViewMaxXMargin | Mask::ViewMinYMargin | Mask::ViewMaxYMargin);
    let symbol = NSImageView::initWithFrame(mtm.alloc(), rect(0.0, 122.0, 420.0, 48.0));
    symbol.setImage(sf_symbol_sized("books.vertical", "", 36.0, 0.0).as_deref());
    symbol.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
    empty.addSubview(&symbol);
    let empty_title = label(mtm, 17.0, 0.3, &NSColor::labelColor(), rect(0.0, 90.0, 420.0, 24.0));
    let empty_text = label(mtm, 12.5, 0.0, &NSColor::secondaryLabelColor(), rect(0.0, 48.0, 420.0, 36.0));
    empty_text.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    empty_text.setMaximumNumberOfLines(2);
    for l in [&empty_title, &empty_text] {
        l.setAlignment(NSTextAlignment::Center);
        empty.addSubview(l);
    }
    let empty_button = button("Add Folder…", sel!(libraryAddFolder:));
    empty_button.setBezelColor(Some(&NSColor::controlAccentColor()));
    empty_button.setFrame(rect(145.0, 8.0, 130.0, 30.0));
    empty.addSubview(&empty_button);
    let empty_area = EmptyArea::new(mtm, scroll.frame());
    empty_area.setAutoresizingMask(both);
    empty_area.registerForDraggedTypes(&file_types);
    *empty_area.ivars().on_space.borrow_mut() = Some(on_space());
    empty_area.addSubview(&empty);
    main.addSubview(&empty_area);

    let split = NSSplitViewController::new(mtm);
    let side_vc = NSViewController::new(mtm);
    side_vc.setView(&side);
    let side_item = NSSplitViewItem::sidebarWithViewController(&side_vc);
    side_item.setAllowsFullHeightLayout(true);
    side_item.setMinimumThickness(200.0);
    side_item.setMaximumThickness(340.0);
    split.addSplitViewItem(&side_item);
    let main_vc = NSViewController::new(mtm);
    main_vc.setView(&main);
    let main_item = NSSplitViewItem::splitViewItemWithViewController(&main_vc);
    main_item.setMinimumThickness(620.0);
    split.addSplitViewItem(&main_item);
    window.setContentViewController(Some(&split));
    window.setContentSize(NSSize::new(WIDTH, HEIGHT));
    window.center();
    window.setFrameAutosaveName(&NSString::from_str("OxieLibrary"));
    window.setDelegate(Some(ProtocolObject::from_ref(&**c)));
    window.setInitialFirstResponder(Some(&grid));

    Views {
        window,
        outline,
        grid,
        scroll,
        heading,
        count,
        search,
        layout,
        sort,
        strip,
        strip_text,
        resume,
        open_all,
        list,
        scope,
        notes_in,
        export,
        empty: empty_area,
        empty_title,
        empty_text,
        empty_button,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_count_every_pdf_beneath_them() {
        let mut tree = Tree::default();
        for file in ["a.pdf", "S/b.pdf", "S/T/c.pdf"] {
            tree.add(Path::new(file));
        }
        assert_eq!(tree.count, 3);
        assert_eq!(tree.folders["S"].count, 2);
        assert_eq!(tree.folders["S"].folders["T"].count, 1);
        assert_eq!(tree.folders.len(), 1);
    }
}
