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
    NSCollectionViewFlowLayout, NSCollectionViewItem, NSCollectionViewLayout, NSCollectionViewScrollPosition, NSColor,
    NSControlTextEditingDelegate, NSDragOperation, NSDraggingInfo, NSFont, NSImage,
    NSControl, NSImageView, NSTextView, NSIndexPathNSCollectionViewAdditions as _, NSLineBreakMode, NSMenu, NSMenuDelegate, NSMenuItem, NSModalResponseOK, NSOpenPanel,
    NSOutlineView, NSOutlineViewDataSource, NSOutlineViewDelegate, NSPasteboardTypeFileURL,
    NSPasteboardWriting, NSPopUpButton, NSSavePanel, NSScrollView, NSSearchField, NSSearchFieldDelegate,
    NSSegmentSwitchTracking, NSSegmentedControl, NSSplitViewController, NSSplitViewItem,
    NSTableCellView, NSTableColumn, NSTableViewStyle, NSTextAlignment, NSTextField,
    NSTextFieldDelegate, NSView, NSViewController, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    NSControlStateValueMixed, NSControlStateValueOff, NSControlStateValueOn, NSWindowTabbingMode,
    NSWindowToolbarStyle, NSWorkspace,
    NSMenuToolbarItem, NSPathControl, NSPathControlItem, NSPathStyle, NSSearchToolbarItem, NSToolbar,
    NSToolbarDelegate, NSToolbarDisplayMode, NSToolbarFlexibleSpaceItemIdentifier, NSToolbarItem,
    NSToolbarItemIdentifier, NSToolbarSidebarTrackingSeparatorItemIdentifier, NSToolbarSpaceItemIdentifier,
    NSToolbarToggleSidebarItemIdentifier,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSEdgeInsets, NSIndexPath, NSIndexSet, NSNotification, NSObject, NSObjectProtocol,
    NSPoint, NSRect, NSSet, NSSize, NSString, NSURL, NSUserDefaults,
};
use oxie_core::NotesSection;
use oxie_pdfium::PdfiumEngine;

use crate::motion;
use crate::references;
use crate::tags;
use crate::folder_art;
use crate::glass::sf_symbol_sized;
use crate::library::{
    self, GroupKind, Mark, Progress, ReadingLog, file_name, natural_order, progress, stem, up_next,
};
use crate::library_grid::{
    COVER_ITEM, Card, EmptyArea, FOLDER_ITEM, Folder, GridKey, LibraryGrid, LibraryItem, OnSpace, ROW_HEIGHT, Tile,
};
use crate::library_list::{Place, ResultsList, Row};
use crate::library_scan::{self, FileState, Found, Update};
use crate::library_text::{self, FileHits, Note};
use crate::welcome::{HOME_ID, dragged_files, home_item};

const PUT_OFF: &str = "Reading paused to save power";
const WIDTH: f64 = 1080.0;
const HEIGHT: f64 = 700.0;
/// Room for Home, the button of the sidebar and the one for updates beside each other.
const SIDE: f64 = 264.0;
const SCOPE_BAR: f64 = 40.0;
const CONTINUE_CARD: f64 = 60.0;
const PATH_BAR: f64 = 28.0;
const MARGIN: f64 = 20.0;
/// The two sections of the grid.
const FOLDERS: isize = 0;
const FILES: isize = 1;
const ITEM_ID: &str = "pdf";
const NOTES: &str = "Highlights & Notes";
const GROUPS: &str = "Groups";
const TAGS: &str = "Tags";
/// On menu items that make a group of the selected PDFs.
const WITH_SELECTION: isize = 1;

const ID_BACK: &str = "library.back";
const ID_FORWARD: &str = "library.forward";
const ID_LAYOUT: &str = "library.layout";
const ID_SORT: &str = "library.sort";
const ID_NOTES_IN: &str = "library.notesIn";
const ID_EXPORT: &str = "library.export";
const ID_ADD: &str = "library.add";
const ID_SEARCH: &str = "library.search";
/// Opening more than this many at once is worth a question.
const MANY: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Source {
    All,
    Reading,
    WantToRead,
    Finished,
    Favorites,
    /// PDFs added on their own.
    Single,
    Notes,
    Heading(&'static str),
    Folder(PathBuf),
    Group(u32),
}

impl Source {
    /// The mark that PDFs get when they are dropped here.
    fn mark(&self) -> Option<Mark> {
        match self {
            Source::WantToRead => Some(Mark::WantToRead),
            Source::Finished => Some(Mark::Finished),
            _ => None,
        }
    }
}

/// The mark that makes a PDF count as not finished. It needs none if it would not look finished
/// by `place` alone.
fn unfinished_mark(place: Option<library::Place>, pages: u32) -> Option<Mark> {
    (state_of(None, place, pages) == Progress::Finished).then_some(Mark::Unfinished)
}

/// Like `progress`, also for a PDF whose pages are not counted yet or cannot be.
fn state_of(mark: Option<Mark>, place: Option<library::Place>, pages: u32) -> Progress {
    progress(mark, place.filter(|_| pages > 0), pages)
}

/// The title of a menu item that puts something on PDFs, or takes it off if all of them have it.
fn toggle_title(all_have_it: bool, on: &'static str, off: &'static str) -> &'static str {
    if all_have_it { off } else { on }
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
    /// The folders shown before them, with the number of PDFs in each.
    folders: Vec<(PathBuf, usize)>,
    /// Where the back and forward buttons lead.
    back: Vec<Source>,
    forward: Vec<Source>,
    scanning: bool,
    /// PDFs whose words, and whose scanned pages, are still to be read.
    unread: (usize, usize),
    /// The rest is read when there is power.
    put_off: bool,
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

impl Data {
    fn pages(&self, path: &Path) -> u32 {
        self.files.get(path).and_then(|f| f.details.as_ref()).map_or(0, |i| i.pages)
    }

    fn progress(&self, path: &Path) -> Progress {
        state_of(library::read(|l| l.mark_of(path)), self.log.place(path), self.pages(path))
    }
}

struct Views {
    window: Retained<NSWindow>,
    outline: Retained<NSOutlineView>,
    grid: Retained<LibraryGrid>,
    scroll: Retained<NSScrollView>,
    main: Retained<NSVisualEffectView>,
    search: Retained<NSSearchField>,
    layout: Retained<NSSegmentedControl>,
    sort: Retained<NSMenu>,
    /// Holds the search scope, or what to read next.
    strip: Retained<NSView>,
    strip_back: Retained<objc2_app_kit::NSBox>,
    strip_cover: Retained<NSImageView>,
    strip_kicker: Retained<NSTextField>,
    strip_text: Retained<NSTextField>,
    path: Retained<NSPathControl>,
    resume: Retained<NSButton>,
    open_all: Retained<NSButton>,
    list: ResultsList,
    /// Look for names, or inside the PDFs.
    scope: Retained<NSSegmentedControl>,
    notes_in: Retained<NSPopUpButton>,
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
    toolbar_items: RefCell<HashMap<&'static str, Retained<NSToolbarItem>>>,
    /// A PDF to select as soon as it is listed.
    wanted: RefCell<Option<PathBuf>>,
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

/// Show what changed in the library, if it is open.
pub fn refresh() {
    if let Some(c) = current() {
        c.update();
    }
}

/// Show what a PDF's own window changed about it in the library.
pub fn changed(path: &Path) {
    let Some(c) = current().filter(|c| c.views().window.isVisible() || c.views().window.isMiniaturized()) else {
        return;
    };
    let listed = c.ivars().data.borrow().files.contains_key(path);
    match library::read(|l| l.contains(path)) {
        true if !listed => return c.refresh(),
        true => {}
        false => drop(c.ivars().data.borrow_mut().files.remove(path)),
    }
    c.ivars().data.borrow_mut().log = ReadingLog::load();
    c.update();
}

/// Select a PDF among all of them. The library has to be open.
pub fn reveal(path: &Path) {
    let Some(c) = current() else { return };
    c.views().search.setStringValue(&NSString::from_str(""));
    c.search_changed();
    c.visit(Source::All);
    c.ivars().wanted.replace(Some(path.to_path_buf()));
    c.select_wanted();
}

/// Make a group or tag of one PDF, ready to be named. The library has to be open.
pub fn name_new_group(path: &Path, tag: bool) {
    let Some(c) = current() else { return };
    let (kind, name) = if tag {
        (GroupKind::Tag(library::read(|l| l.unused_color())), "New Tag")
    } else {
        (GroupKind::Collection, "New Group")
    };
    c.make_group(kind, name, vec![path.to_path_buf()]);
}

/// The library, if it is the window being used.
/// Show titles and authors as they are now known.
pub fn refresh_titles() {
    if let Some(c) = current() {
        c.update();
    }
}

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

        #[unsafe(method(windowDidResize:))]
        fn resized(&self, _n: &NSNotification) {
            self.lay_out();
        }
    }

    unsafe impl NSToolbarDelegate for LibraryController {
        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn toolbar_item(&self, _t: &NSToolbar, id: &NSToolbarItemIdentifier, _new: bool) -> Option<Retained<NSToolbarItem>> {
            if id.to_string() == crate::updates::TOOLBAR_ID {
                crate::updates::toolbar_item(self.mtm(), id)
            } else {
                self.ivars().toolbar_items.borrow().get(id.to_string().as_str()).cloned()
            }
        }

        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn default_items(&self, _t: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            NSArray::from_retained_slice(&toolbar_ids())
        }

        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed_items(&self, _t: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            let mut ids = toolbar_ids();
            ids.push(NSString::from_str(crate::updates::TOOLBAR_ID));
            NSArray::from_retained_slice(&ids)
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
            let takes = |source: &Source| matches!(source, Source::Group(_)) || source.mark().is_some();
            let on_group = item.is_some_and(|i| takes(&node(i).ivars().source));
            if !files.iter().any(|f| is_pdf(f)) {
                NSDragOperation::None
            } else if on_group && index == -1 {
                NSDragOperation::Link
            } else if info.draggingSource().is_none() {
                // From elsewhere, into the library as a whole.
                unsafe { ov.setDropItem_dropChildIndex(None, -1) };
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
            Some(Retained::into_super(sidebar_cell(self, node(item))))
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
        // Folders come first, in a section of their own.
        #[unsafe(method(numberOfSectionsInCollectionView:))]
        fn section_count(&self, _cv: &NSCollectionView) -> isize {
            2
        }

        #[unsafe(method(collectionView:numberOfItemsInSection:))]
        fn item_count(&self, _cv: &NSCollectionView, section: isize) -> isize {
            let d = self.ivars().data.borrow();
            (if section == FOLDERS { d.folders.len() } else { d.shown.len() }) as isize
        }

        #[unsafe(method_id(collectionView:itemForRepresentedObjectAtIndexPath:))]
        fn item(&self, cv: &NSCollectionView, at: &NSIndexPath) -> Retained<NSCollectionViewItem> {
            let item = cv.makeItemWithIdentifier_forIndexPath(&NSString::from_str(ITEM_ID), at);
            let index = at.item() as usize;
            let tile = if at.section() == FOLDERS {
                self.folder_tile(index).map(Tile::Folder)
            } else {
                self.card(index).map(Tile::File)
            };
            if let (Some(item), Some(tile)) = (item.downcast_ref::<LibraryItem>(), tile) {
                item.show(tile);
            }
            item
        }
    }

    unsafe impl NSCollectionViewDelegate for LibraryController {
        #[unsafe(method_id(collectionView:pasteboardWriterForItemAtIndexPath:))]
        fn dragged(&self, _cv: &NSCollectionView, at: &NSIndexPath) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            self.file_at(at).map(|p| ProtocolObject::from_retained(file_url(&p)))
        }

        #[unsafe(method(collectionView:acceptDrop:indexPath:dropOperation:))]
        fn drop(
            &self,
            _cv: &NSCollectionView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            at: &NSIndexPath,
            _operation: NSCollectionViewDropOperation,
        ) -> bool {
            self.drop_on_grid(dragged_files(info), if at.section() == FILES { at.item() as usize } else { 0 })
        }
    }

    unsafe impl NSCollectionViewDelegateFlowLayout for LibraryController {
        #[unsafe(method(collectionView:layout:sizeForItemAtIndexPath:))]
        fn item_size(&self, cv: &NSCollectionView, _l: &NSCollectionViewLayout, at: &NSIndexPath) -> NSSize {
            if shows_rows() {
                NSSize::new((cv.bounds().size.width - MARGIN * 2.0).max(200.0), ROW_HEIGHT)
            } else if at.section() == FOLDERS {
                FOLDER_ITEM
            } else {
                COVER_ITEM
            }
        }

        #[unsafe(method(collectionView:layout:insetForSectionAtIndex:))]
        fn section_inset(&self, _cv: &NSCollectionView, _l: &NSCollectionViewLayout, section: isize) -> NSEdgeInsets {
            let d = self.ivars().data.borrow();
            let (empty, bottom) = if section == FOLDERS {
                (d.folders.is_empty(), if d.shown.is_empty() { MARGIN } else { 0.0 })
            } else {
                (d.shown.is_empty(), MARGIN)
            };
            let top = if section == FILES && shows_rows() && !d.folders.is_empty() { 0.0 } else { 10.0 };
            if empty {
                NSEdgeInsets { top: 0.0, left: MARGIN, bottom: 0.0, right: MARGIN }
            } else {
                NSEdgeInsets { top, left: MARGIN, bottom, right: MARGIN }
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
                    self.add_item(menu, "Make a Series from This Folder", sel!(sideMakeSeries:));
                    if library::read(|l| l.folders.contains(&path)) {
                        menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
                        self.add_item(menu, "Remove Folder from Library", sel!(sideRemove:));
                    }
                }
                Some(Source::Group(id)) => {
                    let kind = library::read(|l| l.group(id).map(|g| g.kind));
                    self.add_item(menu, "Add PDFs…", sel!(sideAdd:));
                    self.add_item(menu, "Open All as Tabs", sel!(sideOpenAll:));
                    if kind == Some(GroupKind::Series) {
                        self.add_item(menu, "Sort by Volume Number", sel!(sideSortVolumes:));
                    }
                    self.add_item(menu, "Rename", sel!(sideRename:));
                    if let Some(GroupKind::Tag(now)) = kind {
                        let colors = NSMenu::new(self.mtm());
                        for (color, name) in (0..tags::COLORS).zip(tags::NAMES) {
                            let item = self.add_item(&colors, name, sel!(sideColor:));
                            item.setImage(Some(&tags::dot(color, 16.0)));
                            item.setTag(id as isize * 16 + color as isize);
                            item.setState(if color == now { NSControlStateValueOn } else { NSControlStateValueOff });
                        }
                        let holder = NSMenuItem::new(self.mtm());
                        holder.setTitle(&NSString::from_str("Color"));
                        holder.setSubmenu(Some(&colors));
                        menu.addItem(&holder);
                    }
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
                None if !inside && files.iter().any(|f| is_pdf(f)) => NSDragOperation::Link,
                _ => NSDragOperation::None,
            }
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        fn typed_all(&self, n: &NSNotification) {
            let field = n.object().and_then(|o| o.downcast::<NSTextField>().ok());
            if let Some(field) = field
                && let Some(id) = self.group_of(&field)
            {
                let name = field.stringValue().to_string().split_whitespace().collect::<Vec<_>>().join(" ");
                if !name.is_empty() {
                    library::edit(|l| l.rename_group(id, &name));
                }
                // Once the field is done with this.
                DispatchQueue::main().exec_async(refresh);
            }
        }

        /// Escape leaves the name as it was.
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn key_in_field(&self, field: &NSControl, _editor: &NSTextView, command: Sel) -> bool {
            let id = if command == sel!(cancelOperation:) { self.group_of(field) } else { None };
            if let Some(id) = id {
                let old = library::read(|l| l.group(id).map(|g| g.name.clone())).unwrap_or_default();
                field.setStringValue(&NSString::from_str(&old));
                self.views().window.makeFirstResponder(Some(&self.views().outline));
            }
            id.is_some()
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

        #[unsafe(method(libraryAdd:))]
        fn add_files(&self, _s: Option<&AnyObject>) {
            self.choose_files(None);
        }

        /// The button in an empty library or group.
        #[unsafe(method(libraryFill:))]
        fn fill(&self, _s: Option<&AnyObject>) {
            self.choose_files(self.open_group().map(|g| g.0));
        }

        #[unsafe(method(libraryNewCollection:))]
        fn new_collection(&self, item: Option<&NSMenuItem>) {
            self.make_group(GroupKind::Collection, "New Group", self.files_for(item));
        }

        #[unsafe(method(libraryNewSeries:))]
        fn new_series(&self, item: Option<&NSMenuItem>) {
            self.make_group(GroupKind::Series, "New Series", self.files_for(item));
        }

        #[unsafe(method(libraryNewTag:))]
        fn new_tag(&self, item: Option<&NSMenuItem>) {
            let color = library::read(|l| l.unused_color());
            self.make_group(GroupKind::Tag(color), "New Tag", self.files_for(item));
        }

        #[unsafe(method(gridTag:))]
        fn tag_selected(&self, item: &NSMenuItem) {
            let picked = self.selection();
            library::edit(|l| l.toggle_tag(item.tag() as u32, &picked));
            self.update();
        }

        #[unsafe(method(libraryLayout:))]
        fn change_layout(&self, _s: Option<&AnyObject>) {
            NSUserDefaults::standardUserDefaults().setBool_forKey(
                self.views().layout.selectedSegment() == 1,
                &NSString::from_str("LibraryRows"),
            );
            motion::fade(&self.views().scroll);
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
        fn change_sort(&self, item: &NSMenuItem) {
            NSUserDefaults::standardUserDefaults()
                .setInteger_forKey(item.tag(), &NSString::from_str("LibrarySort"));
            self.update_grid();
        }

        #[unsafe(method(libraryBack:))]
        fn go_back(&self, _s: Option<&AnyObject>) {
            self.step(false);
        }

        #[unsafe(method(libraryForward:))]
        fn go_forward(&self, _s: Option<&AnyObject>) {
            self.step(true);
        }

        #[unsafe(method(libraryPath:))]
        fn path_clicked(&self, _s: Option<&AnyObject>) {
            let v = self.views();
            let Source::Folder(folder) = self.ivars().data.borrow().source.clone() else { return };
            let Some(clicked) = v.path.clickedPathItem() else { return };
            let items = v.path.pathItems();
            if let Some(at) = items.iter().position(|i| i == clicked)
                && let Some(up) = folder.ancestors().nth(items.len() - 1 - at)
            {
                self.visit(Source::Folder(up.to_path_buf()));
            }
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
            self.open_picked();
        }

        #[unsafe(method(gridShowInFinder:))]
        fn show_selected(&self, _s: Option<&AnyObject>) {
            let folder = self.picked_folder();
            show_in_finder(&folder.map_or_else(|| self.selection(), |f| vec![f]));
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

        #[unsafe(method(gridWantToRead:))]
        fn want_to_read(&self, _s: Option<&AnyObject>) {
            let picked = self.selection();
            library::edit(|l| {
                let all = picked.iter().all(|p| l.mark_of(p) == Some(Mark::WantToRead));
                l.set_mark(&picked, (!all).then_some(Mark::WantToRead));
            });
            self.update();
        }

        #[unsafe(method(gridFinished:))]
        fn finished(&self, _s: Option<&AnyObject>) {
            let picked = self.selection();
            if self.all_finished(&picked) {
                self.mark_unfinished(&picked);
            } else {
                library::edit(|l| l.set_mark(&picked, Some(Mark::Finished)));
            }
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

        #[unsafe(method(gridCopyCitation:))]
        fn copy_citation(&self, _s: Option<&AnyObject>) {
            let picked = self.selection();
            self.write_citations(&picked);
            self.look_up(picked.clone(), move |c| {
                if crate::quote::is_still_there() {
                    c.write_citations(&picked);
                }
            });
        }

        #[unsafe(method(gridEditCitation:))]
        fn edit_citation(&self, _s: Option<&AnyObject>) {
            self.show_citation();
        }

        #[unsafe(method(gridExportBibtex:))]
        fn export_bibtex(&self, _s: Option<&AnyObject>) {
            let picked = self.selection();
            let panel = objc2_app_kit::NSSavePanel::savePanel(self.mtm());
            panel.setNameFieldStringValue(&NSString::from_str("References.bib"));
            if panel.runModal() != NSModalResponseOK {
                return;
            }
            let Some(file) = panel.URL().and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string())) else { return };
            self.look_up(picked.clone(), move |c| {
                let references: Vec<_> = picked.iter().map(|p| c.reference(p)).collect();
                match std::fs::write(&file, oxie_core::citation::bibtex(&references)) {
                    Ok(()) => show_in_finder(std::slice::from_ref(&file)),
                    Err(e) => {
                        let alert = NSAlert::new(c.mtm());
                        alert.setMessageText(&NSString::from_str("The References Were Not Saved"));
                        alert.setInformativeText(&NSString::from_str(&e.to_string()));
                        alert.runModal();
                    }
                }
            });
        }

        #[unsafe(method(gridAddToGroup:))]
        fn add_selected(&self, item: &NSMenuItem) {
            self.add_to_group(item.tag() as u32, &self.selection(), None);
        }

        #[unsafe(method(gridRemove:))]
        fn remove_selected(&self, _s: Option<&AnyObject>) {
            let picked = self.selection();
            let source = self.ivars().data.borrow().source.clone();
            if source == Source::Finished {
                self.mark_unfinished(&picked);
            }
            library::edit(|l| match source {
                Source::Group(id) => {
                    if let Some(g) = l.group_mut(id) {
                        g.members.retain(|m| !picked.contains(m));
                    }
                }
                Source::Favorites => picked.iter().for_each(|p| l.set_favorite(p, false)),
                Source::WantToRead => l.set_mark(&picked, None),
                _ => {}
            });
            self.update();
        }

        #[unsafe(method(gridForget:))]
        fn forget_selected(&self, _s: Option<&AnyObject>) {
            let picked = self.selection();
            let (title, text) = if picked.len() == 1 {
                (format!("Remove “{}” from your library?", self.title(&picked[0])), "It stays on your Mac, but leaves its groups and tags.")
            } else {
                (format!("Remove {} PDFs from your library?", picked.len()), "They stay on your Mac, but leave their groups and tags.")
            };
            if confirm(self.mtm(), &title, text, "Remove") {
                library::edit(|l| l.remove_files(&picked));
                self.ivars().data.borrow_mut().files.retain(|p, _| !picked.contains(p));
                self.refresh();
            }
        }

        #[unsafe(method(sideAdd:))]
        fn side_add(&self, _s: Option<&AnyObject>) {
            if let Some(source @ Source::Group(id)) = self.source_at(self.views().outline.clickedRow()) {
                self.visit(source);
                self.choose_files(Some(id));
            }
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
            if let Some(Source::Group(id)) = self.source_at(self.views().outline.clickedRow()) {
                self.name_in_sidebar(id);
            }
        }

        #[unsafe(method(sideColor:))]
        fn side_color(&self, item: &NSMenuItem) {
            let (id, color) = (item.tag() as u32 / 16, item.tag() as u8 % 16);
            library::edit(|l| l.group_mut(id).map(|g| g.kind = GroupKind::Tag(color)));
            self.update();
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

fn toolbar_ids() -> Vec<Retained<NSToolbarItemIdentifier>> {
    let system = unsafe {
        [
            NSToolbarToggleSidebarItemIdentifier,
            NSToolbarSidebarTrackingSeparatorItemIdentifier,
            NSToolbarFlexibleSpaceItemIdentifier,
            NSToolbarSpaceItemIdentifier,
        ]
    };
    let [toggle, separator, flexible, space] = system.map(|id| id.to_string());
    let ids = [
        HOME_ID, &toggle, &separator, ID_BACK, ID_FORWARD, &flexible, ID_LAYOUT, ID_SORT, ID_NOTES_IN, ID_EXPORT, ID_ADD,
        &space, ID_SEARCH,
    ];
    ids.map(NSString::from_str).to_vec()
}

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

pub fn confirm(mtm: MainThreadMarker, title: &str, text: &str, action: &str) -> bool {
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

fn sidebar_cell(c: &LibraryController, node: &Node) -> Retained<NSTableCellView> {
    let (mtm, iv) = (c.mtm(), node.ivars());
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
    if matches!(iv.source, Source::Group(_)) {
        text.setEditable(true);
        unsafe { text.setDelegate(Some(ProtocolObject::from_ref(c))) };
    }
    cell.addSubview(&text);
    unsafe { cell.setTextField(Some(&text)) };
    if !heading {
        let icon = NSImageView::initWithFrame(mtm.alloc(), rect(2.0, 5.0, 18.0, 18.0));
        let tag = match iv.source {
            Source::Group(id) => library::read(|l| l.group(id).map(|g| g.kind)),
            _ => None,
        };
        match tag {
            Some(GroupKind::Tag(color)) => icon.setImage(Some(&tags::dot(color, 18.0))),
            _ => icon.setImage(sf_symbol_sized(iv.symbol, "", 13.0, 0.0).as_deref()),
        }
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
                folders: Vec::new(),
                back: Vec::new(),
                forward: Vec::new(),
                scanning: false,
                unread: (0, 0),
                put_off: false,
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
            toolbar_items: RefCell::default(),
            wanted: RefCell::default(),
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
            members.extend(l.favorites.iter().chain(&l.files).cloned());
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
            // The listing comes right after this, and is shown then.
            Update::Moved(moves) => {
                let follow = |s: &mut Source| {
                    if let Source::Folder(f) = s {
                        *f = moves.new_or_same(std::mem::take(f));
                    }
                };
                let d = &mut *d;
                follow(&mut d.source);
                follow(&mut d.notes_in);
                d.back.iter_mut().chain(&mut d.forward).for_each(follow);
                for set in [&mut d.folded, &mut d.unfolded] {
                    *set = set.drain().map(|mut s| (follow(&mut s), s).1).collect();
                }
                d.log = ReadingLog::load();
                // Another PDF may be at a path that had a cover.
                d.covers.clear();
                return;
            }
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
            Update::Words { unread, scans, waiting } => {
                d.unread = (unread, scans);
                d.put_off = waiting;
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
        self.select_wanted();
    }

    /// Select the PDF that was asked for, once it is listed.
    fn select_wanted(&self) {
        let (at, waiting) = {
            let d = self.ivars().data.borrow();
            let wanted = self.ivars().wanted.borrow();
            let Some(wanted) = wanted.as_ref() else { return };
            // Not when the user has gone elsewhere since.
            let here = d.source == Source::All && d.search.is_empty();
            (d.shown.iter().position(|p| here && p == wanted), here && d.scanning)
        };
        if at.is_some() || !waiting {
            self.ivars().wanted.take();
        }
        let Some(at) = at else { return };
        let v = self.views();
        let at = NSSet::from_retained_slice(&[NSIndexPath::indexPathForItem_inSection(at as isize, FILES)]);
        v.grid.layoutSubtreeIfNeeded();
        v.grid.setSelectionIndexPaths(&at);
        v.grid.scrollToItemsAtIndexPaths_scrollPosition(&at, NSCollectionViewScrollPosition::CenteredVertically);
        v.window.makeFirstResponder(Some(&v.grid));
    }

    /// Show the sidebar and the grid as they are now.
    fn update(&self) {
        crate::app_delegate::library_changed(self.mtm());
        self.update_sidebar();
        self.update_grid();
        // The notes may have been those of a group or folder that is gone.
        let notes_in = self.ivars().data.borrow().notes_in.clone();
        if !self.note_sources().iter().flatten().any(|s| s.0 == notes_in) {
            self.ivars().data.borrow_mut().notes_in = Source::All;
            self.gather_notes();
        }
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
        if self.is_naming() {
            return;
        }
        let fixed = [
            (Source::All, "All PDFs", "books.vertical"),
            (Source::Reading, "Reading Now", "book"),
            (Source::WantToRead, "Want to Read", "bookmark"),
            (Source::Finished, "Finished", "checkmark.circle"),
            (Source::Favorites, "Favorites", "star"),
        ];
        let open = self.ivars().data.borrow().source.clone();
        let mut roots = Vec::new();
        for (source, name, symbol) in fixed {
            let n = self.files_of(&source).len();
            // It stays while it is open, even if its last PDF is taken off.
            if source != Source::Finished || n > 0 || open == Source::Finished {
                roots.push(self.make_node(source, name, symbol, n, Vec::new()));
            }
        }
        let single = self.files_of(&Source::Single).len();
        if single > 0 {
            roots.push(self.make_node(Source::Single, "Single PDFs", "doc", single, Vec::new()));
        }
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
        let (tags, groups): (Vec<_>, Vec<_>) = groups.into_iter().partition(library::Group::is_tag);
        if !groups.is_empty() {
            let nodes = groups.iter().map(|g| {
                let symbol = if g.kind == GroupKind::Series { "square.stack" } else { "tray.full" };
                let n = self.files_of(&Source::Group(g.id)).len();
                self.make_node(Source::Group(g.id), &g.name, symbol, n, Vec::new())
            });
            let nodes = nodes.collect();
            roots.push(self.make_node(Source::Heading(GROUPS), GROUPS, "", 0, nodes));
        }
        if !tags.is_empty() {
            let nodes = tags.iter().map(|g| {
                let n = self.files_of(&Source::Group(g.id)).len();
                self.make_node(Source::Group(g.id), &g.name, "tag", n, Vec::new())
            });
            let nodes = nodes.collect();
            roots.push(self.make_node(Source::Heading(TAGS), TAGS, "", 0, nodes));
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
            // They may only just have been added, and not be found yet.
            Source::Single => library::read(|l| l.files.iter().any(|f| l.is_single(f))),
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
            {
                let mut d = self.ivars().data.borrow_mut();
                let left = std::mem::replace(&mut d.source, source);
                d.back.push(left);
                d.forward.clear();
            }
            self.arrive();
        }
    }

    /// Go somewhere other than by clicking it in the sidebar, which then has to follow.
    fn visit(&self, source: Source) {
        self.go_to(source);
        self.show_in_sidebar();
    }

    fn step(&self, forward: bool) {
        let moved = {
            let mut d = self.ivars().data.borrow_mut();
            let next = if forward { d.forward.pop() } else { d.back.pop() };
            next.map(|next| {
                let left = std::mem::replace(&mut d.source, next);
                if forward { d.back.push(left) } else { d.forward.push(left) }
            })
        };
        if moved.is_some() {
            self.arrive();
            self.show_in_sidebar();
        }
    }

    /// Unfold the folders above the one that is shown, so that it can be selected.
    fn show_in_sidebar(&self) {
        {
            let mut d = self.ivars().data.borrow_mut();
            if let Source::Folder(folder) = d.source.clone() {
                for up in folder.ancestors().skip(1) {
                    let up = Source::Folder(up.to_path_buf());
                    d.folded.remove(&up);
                    d.unfolded.insert(up);
                }
            }
        }
        self.update_sidebar();
    }

    fn arrive(&self) {
        motion::fade(&self.views().scroll);
        self.update_grid();
        let v = self.views();
        unsafe { v.grid.deselectAll(None) };
        // To the very top, below the toolbar.
        let clip = v.scroll.contentView();
        clip.scrollToPoint(NSPoint::new(0.0, -clip.contentInsets().top));
        v.scroll.reflectScrolledClipView(&clip);
        self.look_inside();
        self.gather_notes();
    }

    fn title(&self, path: &Path) -> String {
        if let Some(own) = library::read(|l| l.titles.get(path).cloned()) {
            return own;
        }
        let d = self.ivars().data.borrow();
        let stored = d.files.get(path).and_then(|f| f.details.as_ref()?.title.clone());
        stored.or_else(|| references::known(path).map(|r| r.title)).unwrap_or_else(|| stem(path))
    }

    fn pages(&self, path: &Path) -> u32 {
        self.ivars().data.borrow().pages(path)
    }

    fn progress(&self, path: &Path) -> Progress {
        self.ivars().data.borrow().progress(path)
    }

    fn all_finished(&self, files: &[PathBuf]) -> bool {
        files.iter().all(|p| self.progress(p) == Progress::Finished)
    }

    fn mark_unfinished(&self, files: &[PathBuf]) {
        let marks: Vec<_> = {
            let d = self.ivars().data.borrow();
            files.iter().map(|p| unfinished_mark(d.log.place(p), d.pages(p))).collect()
        };
        library::edit(|l| {
            for (path, mark) in files.iter().zip(marks) {
                l.set_mark(std::slice::from_ref(path), mark);
            }
        });
    }

    /// The files of `source` in its own order: a group's members, or by title.
    fn files_of(&self, source: &Source) -> Vec<PathBuf> {
        let d = self.ivars().data.borrow();
        let all = || d.files.keys().cloned();
        let mut files: Vec<PathBuf> = match source {
            Source::All | Source::Notes | Source::Heading(_) => all().collect(),
            Source::Folder(folder) => all().filter(|p| p.starts_with(folder)).collect(),
            Source::Favorites => library::read(|l| all().filter(|p| l.favorites.contains(p)).collect()),
            Source::Single => library::read(|l| all().filter(|p| l.is_single(p)).collect()),
            Source::WantToRead => {
                library::read(|l| all().filter(|p| l.mark_of(p) == Some(Mark::WantToRead)).collect())
            }
            Source::Reading | Source::Finished => {
                let fits = |p: &PathBuf| match d.progress(p) {
                    Progress::Reading(_) => *source == Source::Reading,
                    Progress::Finished => *source == Source::Finished,
                    Progress::New => false,
                };
                let mut files: Vec<_> = all().filter(fits).collect();
                // By name where Oxie never saw them open.
                files.sort_by_cached_key(|p| (d.log.rank(p), NaturalKey(stem(p))));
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
        let stored = d.files.get(path).and_then(|f| f.details.as_ref()?.author.clone());
        stored.or_else(|| references::known(path).map(|r| r.authors_line())).unwrap_or_default()
    }

    fn update_grid(&self) {
        let v = self.views();
        let picked = self.selection();
        let picked_folder = self.picked_folder();
        let source = self.ivars().data.borrow().source.clone();
        let in_series = matches!(self.open_group(), Some((_, GroupKind::Series)));
        let keeps_order = in_series || matches!(source, Source::Reading | Source::Finished);

        let mut files = self.files_of(&source);
        let whole = files.len();
        let search = self.ivars().data.borrow().search.to_lowercase();
        let words: Vec<&str> = search.split_whitespace().collect();
        if !words.is_empty() {
            let tags = library::read(library::Library::tag_names);
            files.retain(|p| {
                let tags = tags.get(p).map_or("", String::as_str);
                let text = format!("{} {} {} {tags}", self.title(p), file_name(p), self.author(p)).to_lowercase();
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
        // A folder shows what is directly in it, unless something is searched for.
        let mut folders = Vec::new();
        if let (Source::Folder(folder), true) = (&source, words.is_empty()) {
            let mut inside: BTreeMap<PathBuf, usize> = BTreeMap::new();
            files.retain(|p| {
                let mut rest = p.strip_prefix(folder).unwrap_or(p).components();
                let first = rest.next();
                let deeper = rest.next().is_some();
                if let (Some(first), true) = (first, deeper) {
                    *inside.entry(folder.join(first)).or_default() += 1;
                }
                !deeper
            });
            folders.extend(inside);
            folders.sort_by_cached_key(|f| NaturalKey(file_name(&f.0)));
        }
        let shown = files.len();
        let tiles = shown + folders.len();
        let folder_count = folders.len();
        let same = {
            let mut d = self.ivars().data.borrow_mut();
            let same = d.shown == files && d.folders == folders;
            d.shown = files;
            d.folders = folders;
            same
        };

        let name = match &source {
            Source::All | Source::Heading(_) => "All PDFs".to_string(),
            Source::Notes => NOTES.into(),
            Source::Reading => "Reading Now".into(),
            Source::WantToRead => "Want to Read".into(),
            Source::Finished => "Finished".into(),
            Source::Favorites => "Favorites".into(),
            Source::Single => "Single PDFs".into(),
            Source::Folder(f) => file_name(f),
            Source::Group(id) => library::read(|l| l.group(*id).map(|g| g.name.clone())).unwrap_or_default(),
        };
        v.window.setTitle(&NSString::from_str(&name));
        let unread = {
            let d = self.ivars().data.borrow();
            if d.scanning { d.files.values().filter(|f| f.details.is_none() && !f.offline).count() } else { 0 }
        };
        let mut count = if !words.is_empty() {
            format!("{shown} of {whole} PDFs")
        } else if folder_count == 0 {
            counted(shown, "PDF")
        } else if shown == 0 {
            counted(folder_count, "folder")
        } else {
            format!("{}, {}", counted(folder_count, "folder"), counted(shown, "PDF"))
        };
        if unread > 0 && self.mode() == Mode::Files {
            count.push_str(&format!("  ·  Reading {unread} more"));
        }
        v.window.setSubtitle(&NSString::from_str(&count));
        v.layout.setSelectedSegment(isize::from(shows_rows()));

        let mode = self.mode();
        self.show_item(ID_LAYOUT, mode == Mode::Files);
        self.show_item(ID_SORT, mode == Mode::Files && !keeps_order);
        self.show_item(ID_NOTES_IN, mode == Mode::Notes);
        self.show_item(ID_EXPORT, mode == Mode::Notes);
        let hint = if mode == Mode::Notes { "Search Notes" } else { "Search Library" };
        v.search.setPlaceholderString(Some(&NSString::from_str(hint)));
        for (i, (sort, _)) in SORTS.iter().enumerate() {
            if let Some(item) = v.sort.itemWithTag(i as isize) {
                item.setState(isize::from(*sort == chosen_sort()));
            }
        }
        {
            let d = self.ivars().data.borrow();
            self.enable_item(ID_BACK, !d.back.is_empty());
            self.enable_item(ID_FORWARD, !d.forward.is_empty());
        }
        self.update_path(&source);
        motion::set_shown(&v.scroll, mode == Mode::Files);
        motion::set_shown(&v.list.scroll, mode != Mode::Files);
        self.update_strip(&source, shown);
        match mode {
            Mode::Files => self.update_empty(&source, tiles, whole),
            Mode::Found => self.show_hits(false),
            Mode::Notes => self.show_notes(false),
        }

        if let Some(flow) = v.grid.collectionViewLayout().and_then(|l| l.downcast::<NSCollectionViewFlowLayout>().ok()) {
            flow.setMinimumLineSpacing(if shows_rows() { 0.0 } else { 14.0 });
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
        let mut again: Vec<_> = d
            .shown
            .iter()
            .enumerate()
            .filter(|(_, p)| picked.contains(p))
            .map(|(i, _)| NSIndexPath::indexPathForItem_inSection(i as isize, FILES))
            .collect();
        let folder = picked_folder.and_then(|f| d.folders.iter().position(|(p, _)| *p == f));
        again.extend(folder.map(|i| NSIndexPath::indexPathForItem_inSection(i as isize, FOLDERS)));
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
        // What is wanted for later is for choosing from, not for going on with.
        let no_next = searching || mode != Mode::Files || *source == Source::WantToRead;
        let next = if no_next { None } else { self.up_next() };
        let grouped = matches!(source, Source::Folder(_) | Source::Group(_)) && shown > 1;
        motion::set_shown(&v.scope, searching);
        v.scope.setSelectedSegment(isize::from(mode == Mode::Files));
        v.strip.setHidden(!searching && next.is_none());
        let card: [&NSView; 5] = [&v.strip_back, &v.strip_cover, &v.strip_kicker, &v.strip_text, &v.resume];
        card.iter().for_each(|view| view.setHidden(searching));
        v.open_all.setHidden(searching || !grouped);
        if let Some((path, state)) = &next {
            let (kicker, button) = match state {
                Progress::Reading(page) => (format!("Continue Reading  ·  Page {page} of {}", self.pages(path)), "Continue"),
                _ => ("Up Next".to_string(), "Start"),
            };
            v.strip_kicker.setStringValue(&NSString::from_str(&kicker));
            v.strip_text.setStringValue(&NSString::from_str(&self.title(path)));
            v.strip_cover.setImage(self.cover(path).as_deref());
            v.resume.setTitle(&NSString::from_str(button));
        }
        self.lay_out();
    }

    /// Everything sits below the toolbar, except that lists scroll under it if nothing is in between.
    fn lay_out(&self) {
        let Some(v) = self.ivars().views.get() else { return };
        let area = v.main.bounds().size;
        let top = area.height - v.main.safeAreaInsets().top;
        let bottom = if v.path.isHidden() { 0.0 } else { PATH_BAR };
        let height = if v.scope.isHidden() { CONTINUE_CARD } else { SCOPE_BAR };
        let width = area.width - MARGIN * 2.0;
        v.strip.setFrame(rect(MARGIN, top - height - 10.0, width, height));
        // The buttons sit at the right end, whichever of them there are.
        let mut right = width - 12.0;
        for (button, w) in [(&v.resume, 92.0), (&v.open_all, 92.0)] {
            if !button.isHidden() {
                button.setFrame(rect(right - w, (height - 28.0) / 2.0, w, 28.0));
                right -= w + 8.0;
            }
        }
        let room = (right - 60.0).max(40.0);
        v.strip_kicker.setFrame(rect(52.0, 32.0, room, 15.0));
        v.strip_text.setFrame(rect(52.0, 12.0, room, 18.0));
        let list_top = if v.strip.isHidden() { area.height } else { top - height - 14.0 };
        let list = rect(0.0, bottom, area.width, (list_top - bottom).max(0.0));
        v.scroll.setFrame(list);
        v.list.scroll.setFrame(list);
        v.path.setFrame(rect(MARGIN - 4.0, 0.0, width + 8.0, PATH_BAR));
    }

    /// Show the way to the open folder, as the Finder does at the bottom of its windows.
    fn update_path(&self, source: &Source) {
        let v = self.views();
        let roots = library::read(|l| l.folders.clone());
        let place = match source {
            Source::Folder(f) => roots.iter().filter(|r| f.starts_with(r)).max_by_key(|r| r.as_os_str().len()).map(|r| (f, r)),
            _ => None,
        };
        v.path.setHidden(place.is_none() || self.mode() != Mode::Files);
        let Some((folder, root)) = place else { return };
        let mut way: Vec<&Path> = folder.ancestors().take_while(|f| f.starts_with(root)).collect();
        way.reverse();
        let items = way.iter().map(|f| {
            let item = NSPathControlItem::new();
            item.setTitle(&NSString::from_str(&file_name(f)));
            item.setImage(Some(&folder_art::image(16.0)));
            item
        });
        v.path.setPathItems(&NSArray::from_retained_slice(&items.collect::<Vec<_>>()));
    }

    fn enable_item(&self, id: &str, on: bool) {
        if let Some(item) = self.ivars().toolbar_items.borrow().get(id) {
            item.setEnabled(on);
        }
    }

    /// Before macOS 15 toolbar items cannot be hidden, only switched off.
    fn show_item(&self, id: &str, on: bool) {
        self.enable_item(id, on);
        if let Some(item) = self.ivars().toolbar_items.borrow().get(id)
            && item.respondsToSelector(sel!(setHidden:))
            && item.isHidden() == on
        {
            item.setHidden(!on);
        }
    }

    fn folder_tile(&self, at: usize) -> Option<Folder> {
        let (path, count) = self.ivars().data.borrow().folders.get(at)?.clone();
        let covers = self.folder_covers(&path);
        Some(Folder { name: file_name(&path), count: counted(count, "PDF"), covers, path })
    }

    /// The covers of the first two PDFs in a folder, by name, that have one.
    fn folder_covers(&self, folder: &Path) -> Vec<Retained<NSImage>> {
        let mut inside: Vec<PathBuf> = {
            let d = self.ivars().data.borrow();
            let readable = |f: &library_scan::Found| {
                !f.offline && f.details.as_ref().is_some_and(|i| i.state == FileState::Readable)
            };
            d.files.values().filter(|f| f.path.starts_with(folder) && readable(f)).map(|f| f.path.clone()).collect()
        };
        inside.sort_by_cached_key(|p| NaturalKey(p.to_string_lossy().into_owned()));
        inside.iter().filter_map(|p| self.cover(p)).take(2).collect()
    }

    fn file_at(&self, at: &NSIndexPath) -> Option<PathBuf> {
        let d = self.ivars().data.borrow();
        (at.section() == FILES).then(|| d.shown.get(at.item() as usize).cloned())?
    }

    fn picked_folder(&self) -> Option<PathBuf> {
        if self.mode() != Mode::Files {
            return None;
        }
        let picked = self.views().grid.selectionIndexPaths();
        let at = picked.iter().find(|i| i.section() == FOLDERS)?;
        self.ivars().data.borrow().folders.get(at.item() as usize).map(|f| f.0.clone())
    }

    fn open_picked(&self) {
        let files = self.selection();
        match self.picked_folder() {
            Some(folder) if files.is_empty() => self.visit(Source::Folder(folder)),
            _ => self.open_files(files),
        }
    }

    fn cover(&self, path: &Path) -> Option<Retained<NSImage>> {
        let mut d = self.ivars().data.borrow_mut();
        let readable = d.files.get(path)?.details.as_ref().is_some_and(|i| i.state == FileState::Readable);
        if !readable {
            return None;
        }
        if d.covers.len() > 600 {
            d.covers.clear();
        }
        let load = || {
            let file = library_scan::cover_path(path)?;
            NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&file.to_string_lossy()))
        };
        d.covers.entry(path.to_path_buf()).or_insert_with(load).clone()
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
            ("No Matches", "Try another title, author, tag or file name.", false)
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
                    "Add papers and books, or whole folders of them. Your files stay where they are.",
                    true,
                ),
                _ if scanning => ("Looking for PDFs…", "", false),
                Source::Reading => ("Nothing Started Yet", "PDFs you are partway through show up here.", false),
                Source::WantToRead => {
                    ("Nothing to Read Yet", "Right-click a PDF and choose Add to Want to Read.", false)
                }
                Source::Finished => (
                    "Nothing Finished Yet",
                    "PDFs you have read to the end show up here. You can also right-click one and choose Mark as Finished.",
                    false,
                ),
                Source::Favorites => ("No Favorites Yet", "Right-click a PDF and choose Add to Favorites.", false),
                Source::Group(id) if library::read(|l| l.group(*id).is_some_and(library::Group::is_tag)) => {
                    ("No PDFs with This Tag", "Drag PDFs onto its name, or right-click them and choose Tags.", true)
                }
                Source::Group(_) => ("Nothing Here Yet", "Drag PDFs here from the Finder, or from your library onto its name.", true),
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
        let what = if self.open_group().is_some() { "Add PDFs…" } else { "Add PDFs or Folders…" };
        v.empty_button.setTitle(&NSString::from_str(what));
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
        let (hits, all, unread, put_off, waiting, query) = {
            let d = self.ivars().data.borrow();
            (d.hits.clone(), d.all_hits.clone(), d.unread, d.put_off, d.answered != d.search, d.search.trim().to_string())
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
            _ if put_off => Some(PUT_OFF.to_string()),
            (0, n) => Some(format!("Reading scanned pages in {}", counted(n, "PDF"))),
            (n, _) => Some(format!("Reading {n} more")),
        };
        if let Some(still) = &still {
            count.push_str(&format!("  ·  {still}"));
        }
        v.window.setSubtitle(&NSString::from_str(&count));
        if !rows.is_empty() || waiting {
            v.empty.setHidden(true);
        } else if still.is_some() {
            let why = if put_off {
                "Oxie has not read all your PDFs. It goes on when your Mac is plugged in and not in Low Power Mode."
            } else {
                "Oxie is still reading your PDFs. More may turn up."
            };
            self.show_empty("Nothing Found Yet", why, false);
        } else {
            self.show_empty("No Matches", &format!("None of these PDFs contains “{query}”."), false);
        }
        v.list.show(rows, from_top);
    }

    /// Whose notes can be listed, with a gap (`None`) between kinds.
    fn note_sources(&self) -> Vec<Option<(Source, String)>> {
        let mut out = vec![Some((Source::All, "All PDFs".to_string())), Some((Source::Favorites, "Favorites".into()))];
        let (folders, groups) = library::read(|l| (l.folders.clone(), l.groups.clone()));
        let (tags, groups): (Vec<_>, Vec<_>) = groups.into_iter().partition(library::Group::is_tag);
        for groups in [groups, tags] {
            if !groups.is_empty() {
                out.push(None);
                out.extend(groups.into_iter().map(|g| Some((Source::Group(g.id), g.name))));
            }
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
        let (source, unread, put_off, searching) = {
            let d = self.ivars().data.borrow();
            (d.notes_in.clone(), d.unread.0, d.put_off, !d.search.trim().is_empty())
        };
        let at = menu.iter().position(|e| e.as_ref().is_some_and(|e| e.0 == source));
        v.notes_in.selectItemAtIndex(at.unwrap_or(0) as isize);

        let notes = self.shown_notes();
        let total = notes.iter().map(|n| n.1.len()).sum();
        let mut count = if total == 0 {
            "No notes".to_string()
        } else {
            format!("{} in {}", counted(total, "note"), counted(notes.len(), "PDF"))
        };
        if unread > 0 {
            count.push_str("  ·  ");
            count.push_str(&if put_off { PUT_OFF.to_string() } else { format!("Reading {unread} more") });
        }
        v.window.setSubtitle(&NSString::from_str(&count));
        self.enable_item(ID_EXPORT, total > 0);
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
        let tags = library::read(|l| l.tags_of(&path));
        let place = path.parent().map(file_name).unwrap_or_default();
        let cover = self.cover(&path);
        let d = self.ivars().data.borrow();
        let file = d.files.get(&path)?;
        let (offline, state) = (file.offline, file.details.as_ref().map(|i| i.state));
        let pages = file.details.as_ref().map_or(0, |i| i.pages);
        drop(d);
        Some(Card { path, title, author, place, pages, progress: reading, favorite, tags, offline, state, number, cover })
    }

    fn selection(&self) -> Vec<PathBuf> {
        let Some(v) = self.ivars().views.get() else { return Vec::new() };
        if self.mode() != Mode::Files {
            return Vec::new();
        }
        let picked = v.grid.selectionIndexPaths();
        let mut at: Vec<usize> =
            picked.iter().filter(|i| i.section() == FILES).map(|i| i.item() as usize).collect();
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

    /// Add folders and PDFs to the library, and the PDFs to `group` if there is one.
    fn take_in(&self, files: Vec<PathBuf>, group: Option<u32>, before: Option<&Path>) -> bool {
        let (folders, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| f.is_dir());
        let files = pdfs(files);
        if folders.is_empty() && files.is_empty() {
            return false;
        }
        library::edit(|l| {
            folders.iter().for_each(|f| l.add_folder(f));
            let single: Vec<PathBuf> = files.iter().filter(|f| l.is_single(f)).cloned().collect();
            l.files.extend(single);
        });
        if let (Some(id), false) = (group, files.is_empty()) {
            self.add_to_group(id, &files, before);
        }
        // Go where the new ones are, unless they went into a group.
        let to = match folders.first() {
            Some(first) => Some(Source::Folder(std::fs::canonicalize(first).unwrap_or_else(|_| first.clone()))),
            None if group.is_some() => None,
            None if library::read(|l| files.iter().any(|f| l.is_single(f))) => Some(Source::Single),
            None => Some(Source::All),
        };
        self.refresh();
        if let Some(to) = to {
            self.visit(to);
        }
        true
    }

    /// Choose PDFs, or folders of them, to add.
    fn choose_files(&self, group: Option<u32>) {
        let name = group.and_then(|id| library::read(|l| l.group(id).map(|g| g.name.clone())));
        let text = match name {
            Some(name) => format!("Choose PDFs for “{name}”. Your files stay where they are."),
            None => "Choose PDFs, or folders of them. Your files stay where they are.".to_string(),
        };
        let panel = NSOpenPanel::openPanel(self.mtm());
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(group.is_none());
        panel.setAllowsMultipleSelection(true);
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[NSString::from_str("pdf")])));
        panel.setPrompt(Some(&NSString::from_str("Add")));
        panel.setMessage(Some(&NSString::from_str(&text)));
        if panel.runModal() == NSModalResponseOK {
            let files = panel.URLs().iter().filter_map(|u| u.path()).map(|p| PathBuf::from(p.to_string())).collect();
            self.take_in(files, group, None);
        }
    }

    fn drop_on_sidebar(&self, files: Vec<PathBuf>, target: Option<Source>) -> bool {
        match target {
            Some(Source::Group(id)) => self.take_in(files, Some(id), None),
            Some(Source::WantToRead) => self.take_marked(files, Mark::WantToRead),
            Some(Source::Finished) => self.take_marked(files, Mark::Finished),
            _ => self.take_in(files, None, None),
        }
    }

    /// Mark PDFs, and add them to the library if they are new.
    fn take_marked(&self, files: Vec<PathBuf>, mark: Mark) -> bool {
        let files = pdfs(files);
        if files.is_empty() {
            return false;
        }
        library::edit(|l| l.set_mark(&files, Some(mark)));
        self.show_added(&files);
        true
    }

    /// Show the library after `files` were put somewhere in it. New ones are looked at first.
    fn show_added(&self, files: &[PathBuf]) {
        let new = files.iter().any(|f| !self.ivars().data.borrow().files.contains_key(f));
        if new { self.refresh() } else { self.update() }
    }

    /// PDFs in the empty space go to the end of the group, folders go into the library.
    fn over_space(&self, info: &ProtocolObject<dyn NSDraggingInfo>, drop: bool) -> bool {
        let files = dragged_files(info);
        let inside = info.draggingSource().is_some();
        let sorts = self.open_group().is_some_and(|g| g.1 == GroupKind::Series);
        let fits = files.iter().any(|f| f.is_dir()) || files.iter().any(|f| is_pdf(f)) && (sorts || !inside);
        fits && (!drop || self.drop_on_grid(files, usize::MAX))
    }

    fn drop_on_grid(&self, files: Vec<PathBuf>, at: usize) -> bool {
        let mark = self.ivars().data.borrow().source.mark();
        if let (Some(mark), false) = (mark, files.iter().any(|f| f.is_dir())) {
            return self.take_marked(files, mark);
        }
        let before = self.ivars().data.borrow().shown.get(at).cloned();
        self.take_in(files, self.open_group().map(|g| g.0), before.as_deref())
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
        self.show_added(files);
    }

    fn reference(&self, path: &Path) -> oxie_core::Reference {
        references::known(path)
            .unwrap_or_else(|| oxie_core::Reference::guess(&self.title(path), Some(&self.author(path))))
    }

    /// Look up what is missing to cite `paths`, then go on.
    fn look_up(&self, paths: Vec<PathBuf>, then: impl FnOnce(&Self) + 'static) {
        if references::looks_up() && paths.iter().any(|p| references::known(p).is_none()) {
            self.views().window.setSubtitle(&NSString::from_str("Looking up citations…"));
        }
        references::complete(self.ivars().engine.clone(), paths, move || {
            if let Some(c) = current() {
                c.update();
                then(&c);
            }
        });
    }

    fn write_citations(&self, paths: &[PathBuf]) {
        let style = references::style();
        let mut entries: Vec<_> = paths.iter().map(|p| self.reference(p).cite(style)).collect();
        entries.sort_by_cached_key(|e| NaturalKey(oxie_core::citation::plain_text(e)));
        let plain: Vec<_> = entries.iter().map(|e| oxie_core::citation::plain_text(e)).collect();
        let rich: Vec<_> = entries.into_iter().map(crate::quote::pieces).collect();
        crate::quote::copy(&rich, &plain.join("\n"));
    }

    /// Show how the selected PDF is cited.
    pub fn show_citation(&self) {
        if let [path] = &self.selection()[..] {
            let guess = self.reference(path);
            let changed = Box::new(refresh_titles);
            crate::reference_sheet::show(self.mtm(), &self.views().window, self.ivars().engine.clone(), path, guess, changed);
        }
    }

    /// The PDFs a new group starts with: the selected ones, if it was made from their menu.
    fn files_for(&self, item: Option<&NSMenuItem>) -> Vec<PathBuf> {
        if item.is_some_and(|i| i.tag() == WITH_SELECTION) { self.selection() } else { Vec::new() }
    }

    /// Make a group in the sidebar, ready to be named.
    fn make_group(&self, kind: GroupKind, name: &str, files: Vec<PathBuf>) {
        let tagging = matches!(kind, GroupKind::Tag(_)) && !files.is_empty();
        let id = library::edit(|l| {
            let name = l.free_name(name);
            l.add_group(&name, kind, &files)
        });
        let heading = if matches!(kind, GroupKind::Tag(_)) { TAGS } else { GROUPS };
        self.ivars().data.borrow_mut().folded.remove(&Source::Heading(heading));
        // PDFs that get a tag stay in view.
        if tagging {
            self.update();
        } else {
            self.views().search.setStringValue(&NSString::from_str(""));
            self.search_changed();
            self.visit(Source::Group(id));
        }
        self.name_in_sidebar(id);
    }

    /// Edit the name of a group where it stands.
    fn name_in_sidebar(&self, id: u32) {
        let outline = &self.views().outline;
        let Some(row) = (0..outline.numberOfRows()).find(|&r| self.source_at(r) == Some(Source::Group(id))) else {
            return;
        };
        outline.scrollRowToVisible(row);
        let cell = outline.viewAtColumn_row_makeIfNecessary(0, row, true);
        let text = cell.and_then(|c| c.downcast::<NSTableCellView>().ok()).and_then(|c| unsafe { c.textField() });
        if let Some(text) = text {
            self.views().window.makeFirstResponder(Some(&text));
        }
    }

    /// A name in the sidebar is being typed, so its row has to stay.
    fn is_naming(&self) -> bool {
        let v = self.views();
        let editor = v.window.firstResponder().and_then(|r| r.downcast::<NSTextView>().ok());
        let field = editor.filter(|e| e.isFieldEditor()).and_then(|e| e.delegate());
        field.is_some_and(|f| {
            let f: &AnyObject = (*f).as_ref();
            f.downcast_ref::<NSView>().is_some_and(|f| f.isDescendantOf(&v.outline))
        })
    }

    /// The group whose name this field in the sidebar holds.
    fn group_of(&self, field: &NSView) -> Option<u32> {
        let outline = &self.views().outline;
        match field.isDescendantOf(outline).then(|| self.source_at(outline.rowForView(field)))?? {
            Source::Group(id) => Some(id),
            _ => None,
        }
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
        let mtm = self.mtm();
        let menu = NSMenu::new(mtm);
        if picked.is_empty() {
            self.picked_folder()?;
            self.add_item(&menu, "Open", sel!(gridOpen:));
            self.add_item(&menu, "Show in Finder", sel!(gridShowInFinder:));
            return Some(menu);
        }
        let title = if picked.len() > 1 { format!("Open {} PDFs", picked.len()) } else { "Open".into() };
        self.add_item(&menu, &title, sel!(gridOpen:));
        self.add_item(&menu, "Show in Finder", sel!(gridShowInFinder:));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let wanted = library::read(|l| picked.iter().all(|p| l.mark_of(p) == Some(Mark::WantToRead)));
        let title = toggle_title(wanted, "Add to Want to Read", "Remove from Want to Read");
        self.add_item(&menu, title, sel!(gridWantToRead:));
        let title = toggle_title(self.all_finished(&picked), "Mark as Finished", "Mark as Not Finished");
        self.add_item(&menu, title, sel!(gridFinished:));
        let all_favorites = library::read(|l| picked.iter().all(|p| l.favorites.contains(p)));
        let title = toggle_title(all_favorites, "Add to Favorites", "Remove from Favorites");
        self.add_item(&menu, title, sel!(gridFavorite:));

        let (tags, collections): (Vec<_>, Vec<_>) =
            library::read(|l| l.groups.clone()).into_iter().partition(library::Group::is_tag);
        let tag_menu = NSMenu::new(mtm);
        for t in &tags {
            let item = self.add_item(&tag_menu, &t.name, sel!(gridTag:));
            item.setTag(t.id as isize);
            if let GroupKind::Tag(color) = t.kind {
                item.setImage(Some(&tags::dot(color, 16.0)));
            }
            let with = picked.iter().filter(|p| t.members.contains(p)).count();
            item.setState(match with {
                0 => NSControlStateValueOff,
                n if n == picked.len() => NSControlStateValueOn,
                _ => NSControlStateValueMixed,
            });
        }
        if !tags.is_empty() {
            tag_menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
        self.add_item(&tag_menu, "New Tag", sel!(libraryNewTag:)).setTag(WITH_SELECTION);
        let holder = NSMenuItem::new(mtm);
        holder.setTitle(&NSString::from_str("Tags"));
        holder.setSubmenu(Some(&tag_menu));
        menu.addItem(&holder);

        let groups = NSMenu::new(mtm);
        for g in collections {
            let item = self.add_item(&groups, &g.name, sel!(gridAddToGroup:));
            item.setTag(g.id as isize);
        }
        if groups.numberOfItems() > 0 {
            groups.addItem(&NSMenuItem::separatorItem(mtm));
        }
        self.add_item(&groups, "New Group", sel!(libraryNewCollection:)).setTag(WITH_SELECTION);
        self.add_item(&groups, "New Series", sel!(libraryNewSeries:)).setTag(WITH_SELECTION);
        let holder = NSMenuItem::new(mtm);
        holder.setTitle(&NSString::from_str("Add to Group"));
        holder.setSubmenu(Some(&groups));
        menu.addItem(&holder);
        let cite = NSMenu::new(mtm);
        let title = if picked.len() > 1 { "Copy Citations" } else { "Copy Citation" };
        self.add_item(&cite, title, sel!(gridCopyCitation:));
        self.add_item(&cite, "Export as BibTeX…", sel!(gridExportBibtex:));
        if picked.len() == 1 {
            self.add_item(&cite, "Edit Citation…", sel!(gridEditCitation:));
        }
        let holder = NSMenuItem::new(mtm);
        holder.setTitle(&NSString::from_str("Cite"));
        holder.setSubmenu(Some(&cite));
        menu.addItem(&holder);
        if picked.len() == 1 {
            self.add_item(&menu, "Edit Title…", sel!(gridEditTitle:));
        }
        if library::read(|l| picked.iter().all(|p| l.is_single(p))) {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            self.add_item(&menu, "Remove from Library…", sel!(gridForget:));
        }
        if let Some((id, kind)) = self.open_group()
            && !matches!(kind, GroupKind::Tag(_))
        {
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
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);
    window.setTabbingMode(NSWindowTabbingMode::Disallowed);
    unsafe { window.setReleasedWhenClosed(false) };

    // Sidebar.
    let side = NSView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, SIDE, HEIGHT));
    let side_scroll = NSScrollView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, SIDE, HEIGHT));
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
    // Toolbar.
    let item = |id: &'static str, symbol: &str, name: &str, action: Sel| {
        let item = NSToolbarItem::initWithItemIdentifier(mtm.alloc(), &NSString::from_str(id));
        item.setLabel(&NSString::from_str(name));
        item.setToolTip(Some(&NSString::from_str(name)));
        item.setImage(sf_symbol_sized(symbol, name, 14.0, 0.0).as_deref());
        item.setBordered(true);
        item.setAutovalidates(false);
        unsafe {
            item.setTarget(Some(c));
            item.setAction(Some(action));
        }
        (id, item)
    };
    let menu_item = |id: &'static str, symbol: &str, name: &str, menu: &NSMenu| {
        let item = NSMenuToolbarItem::initWithItemIdentifier(mtm.alloc(), &NSString::from_str(id));
        item.setLabel(&NSString::from_str(name));
        item.setToolTip(Some(&NSString::from_str(name)));
        item.setImage(sf_symbol_sized(symbol, name, 14.0, 0.0).as_deref());
        item.setShowsIndicator(false);
        item.setAutovalidates(false);
        item.setMenu(menu);
        (id, Retained::into_super(item))
    };
    let view_item = |id: &'static str, name: &str, view: &NSView| {
        let item = NSToolbarItem::initWithItemIdentifier(mtm.alloc(), &NSString::from_str(id));
        item.setLabel(&NSString::from_str(name));
        item.setToolTip(Some(&NSString::from_str(name)));
        item.setView(Some(view));
        (id, item)
    };
    let mut items = vec![
        item(ID_BACK, "chevron.left", "Back", sel!(libraryBack:)),
        item(ID_FORWARD, "chevron.right", "Forward", sel!(libraryForward:)),
    ];
    items.iter().for_each(|(_, i)| i.setNavigational(true));
    items.push((HOME_ID, home_item(mtm)));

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
    items.push(view_item(ID_LAYOUT, "View", &layout));

    let sort = NSMenu::new(mtm);
    for (i, (_, name)) in SORTS.iter().enumerate() {
        c.add_item(&sort, name, sel!(librarySort:)).setTag(i as isize);
    }
    items.push(menu_item(ID_SORT, "arrow.up.arrow.down", "Sort By", &sort));

    let notes_in = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), rect(0.0, 0.0, 150.0, 28.0), false);
    notes_in.setAccessibilityLabel(Some(&NSString::from_str("Show notes from")));
    unsafe {
        notes_in.setTarget(Some(c));
        notes_in.setAction(Some(sel!(libraryNotesIn:)));
    }
    notes_in.widthAnchor().constraintEqualToConstant(150.0).setActive(true);
    items.push(view_item(ID_NOTES_IN, "Show Notes From", &notes_in));

    let export = NSMenu::new(mtm);
    c.add_item(&export, "Export as Word Document…", sel!(libraryExportWord:));
    c.add_item(&export, "Export as Markdown…", sel!(libraryExportMarkdown:));
    items.push(menu_item(ID_EXPORT, "square.and.arrow.up", "Export Notes", &export));

    let add = NSMenu::new(mtm);
    c.add_item(&add, "Add PDFs or Folders…", sel!(libraryAdd:));
    add.addItem(&NSMenuItem::separatorItem(mtm));
    c.add_item(&add, "New Group", sel!(libraryNewCollection:));
    c.add_item(&add, "New Series", sel!(libraryNewSeries:));
    c.add_item(&add, "New Tag", sel!(libraryNewTag:));
    items.push(menu_item(ID_ADD, "plus", "Add", &add));

    let search_item = NSSearchToolbarItem::initWithItemIdentifier(mtm.alloc(), &NSString::from_str(ID_SEARCH));
    search_item.setPreferredWidthForSearchField(220.0);
    let search = search_item.searchField();
    unsafe {
        search.setDelegate(Some(ProtocolObject::from_ref(&**c)));
        search.setTarget(Some(c));
        search.setAction(Some(sel!(librarySearch:)));
    }
    items.push((ID_SEARCH, Retained::into_super(search_item)));
    *c.ivars().toolbar_items.borrow_mut() = items.into_iter().collect();

    // What to read next.
    let strip = NSView::initWithFrame(mtm.alloc(), rect(MARGIN, HEIGHT - 120.0, w - MARGIN * 2.0, CONTINUE_CARD));
    let back = objc2_app_kit::NSBox::initWithFrame(mtm.alloc(), strip.bounds());
    back.setBoxType(objc2_app_kit::NSBoxType::Custom);
    back.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    back.setBorderWidth(0.0);
    back.setCornerRadius(12.0);
    back.setFillColor(&NSColor::labelColor().colorWithAlphaComponent(0.06));
    back.setAutoresizingMask(both);
    strip.addSubview(&back);
    let strip_cover = NSImageView::initWithFrame(mtm.alloc(), rect(10.0, 8.0, 32.0, 44.0));
    strip.addSubview(&strip_cover);
    let strip_kicker = label(mtm, 11.0, 0.0, &NSColor::secondaryLabelColor(), NSRect::ZERO);
    let strip_text = label(mtm, 13.0, 0.3, &NSColor::labelColor(), NSRect::ZERO);
    strip.addSubview(&strip_kicker);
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
        strip.addSubview(b);
    }
    let scope = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &NSArray::from_retained_slice(&["Inside PDFs", "Titles, Authors & Tags"].map(NSString::from_str)),
            NSSegmentSwitchTracking::SelectOne,
            Some(c),
            Some(sel!(libraryScope:)),
            mtm,
        )
    };
    scope.setFrame(rect(0.0, 6.0, 240.0, 28.0));
    strip.addSubview(&scope);
    main.addSubview(&strip);

    // The PDFs.
    let scroll = NSScrollView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, w, HEIGHT));
    scroll.setAutoresizingMask(both);
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setDrawsBackground(false);
    let flow = NSCollectionViewFlowLayout::new(mtm);
    flow.setItemSize(COVER_ITEM);
    flow.setMinimumInteritemSpacing(8.0);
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
                GridKey::Open => c.open_picked(),
                GridKey::Remove => {
                    unsafe { msg_send![&*c, gridRemove: None::<&AnyObject>] }
                }
            }
        }
    }));
    let weak = objc2::rc::Weak::from_retained(c);
    *grid.ivars().previews.borrow_mut() = Some(Box::new(move || weak.load().map_or_else(Vec::new, |c| c.selection())));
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
    let empty_button = button("Add PDFs or Folders…", sel!(libraryFill:));
    empty_button.setBezelColor(Some(&NSColor::controlAccentColor()));
    empty_button.setFrame(rect(115.0, 8.0, 190.0, 30.0));
    empty.addSubview(&empty_button);
    let empty_area = EmptyArea::new(mtm, scroll.frame());
    empty_area.setAutoresizingMask(both);
    empty_area.registerForDraggedTypes(&file_types);
    *empty_area.ivars().on_space.borrow_mut() = Some(on_space());
    empty_area.addSubview(&empty);
    main.addSubview(&empty_area);

    let path = NSPathControl::initWithFrame(mtm.alloc(), rect(0.0, 0.0, w, PATH_BAR));
    path.setPathStyle(NSPathStyle::Standard);
    path.setEditable(false);
    path.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
    path.setHidden(true);
    path.setAccessibilityLabel(Some(&NSString::from_str("Path")));
    unsafe {
        path.setTarget(Some(c));
        path.setAction(Some(sel!(libraryPath:)));
    }
    main.addSubview(&path);

    let split = NSSplitViewController::new(mtm);
    let side_vc = NSViewController::new(mtm);
    side_vc.setView(&side);
    let side_item = NSSplitViewItem::sidebarWithViewController(&side_vc);
    side_item.setAllowsFullHeightLayout(true);
    side_item.setMinimumThickness(SIDE);
    side_item.setMaximumThickness(340.0);
    split.addSplitViewItem(&side_item);
    let main_vc = NSViewController::new(mtm);
    main_vc.setView(&main);
    let main_item = NSSplitViewItem::splitViewItemWithViewController(&main_vc);
    main_item.setMinimumThickness(620.0);
    split.addSplitViewItem(&main_item);
    window.setContentViewController(Some(&split));
    let toolbar = NSToolbar::initWithIdentifier(mtm.alloc(), &NSString::from_str("OxieLibraryToolbar"));
    toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
    toolbar.setAllowsUserCustomization(false);
    toolbar.setDelegate(Some(ProtocolObject::from_ref(&**c)));
    window.setToolbar(Some(&toolbar));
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
        main,
        search,
        layout,
        sort,
        strip,
        strip_back: back,
        strip_cover,
        strip_kicker,
        strip_text,
        path,
        resume,
        open_all,
        list,
        scope,
        notes_in,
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
    fn taking_finished_off_marks_only_what_would_look_finished() {
        let at = |last_page, seen| Some(library::Place { last_page, seen });
        for (place, pages, mark) in [
            (None, 10, None),
            (at(3, Some(4)), 10, None),
            (at(9, Some(9)), 10, Some(Mark::Unfinished)),
            (at(9, None), 10, Some(Mark::Unfinished)),
            // Not looked at yet, or locked.
            (at(9, Some(9)), 0, None),
        ] {
            assert_eq!(unfinished_mark(place, pages), mark);
            assert_ne!(state_of(unfinished_mark(place, pages), place, pages), Progress::Finished);
            assert_eq!(state_of(Some(Mark::Finished), place, pages), Progress::Finished);
        }
        assert_eq!(state_of(Some(Mark::WantToRead), None, 0), Progress::New);
    }

    #[test]
    fn pdfs_dropped_on_a_reading_list_get_its_mark() {
        assert_eq!(Source::WantToRead.mark(), Some(Mark::WantToRead));
        assert_eq!(Source::Finished.mark(), Some(Mark::Finished));
        assert_eq!(Source::Reading.mark(), None);
        assert_eq!(Source::Favorites.mark(), None);
        assert_eq!(toggle_title(false, "Add", "Remove"), "Add");
        assert_eq!(toggle_title(true, "Add", "Remove"), "Remove");
    }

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
