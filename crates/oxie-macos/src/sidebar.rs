use std::cell::{Cell, RefCell};

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSBezelStyle, NSButton, NSColor,
    NSControlTextEditingDelegate, NSEvent, NSEventType, NSFont, NSImageView, NSMenu, NSMenuDelegate,
    NSMenuItem, NSOutlineView, NSOutlineViewDataSource, NSOutlineViewDelegate, NSScrollView,
    NSSegmentDistribution, NSSegmentStyle, NSSegmentedControl, NSTableColumn, NSTableView, NSTableViewDataSource,
    NSTableViewDelegate, NSTextAlignment, NSTextField, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSIndexSet, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
    NSString,
};
use oxie_core::{HighlightColor, OutlineItem, PageIndex};

use crate::glass::{apply_capsule_shape, color_dot_image, sf_symbol_sized};
use crate::notes::{NoteItem, NoteRef};
use crate::sidebar_footer::{FOOTER_HEIGHT, FooterCallbacks, SidebarFooter};
use crate::sidebar_rows as rows;
use crate::state::TabStateRc;

pub struct OutlineNodeIvars {
    pub title: String,
    pub target_page: Option<PageIndex>,
    pub children: Vec<Retained<OutlineNode>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "OxieOutlineNode"]
    #[ivars = OutlineNodeIvars]
    pub struct OutlineNode;

    unsafe impl NSObjectProtocol for OutlineNode {}
);

impl OutlineNode {
    pub fn from_items(items: &[OutlineItem]) -> Vec<Retained<Self>> {
        items
            .iter()
            .map(|item| {
                let children = Self::from_items(&item.children);
                let this = Self::alloc().set_ivars(OutlineNodeIvars {
                    title: item.title.clone(),
                    target_page: item.target_page,
                    children,
                });
                unsafe { msg_send![super(this), init] }
            })
            .collect()
    }
}

/// How far down the middle of the row of window tabs is. What tops the panels beside the page is
/// on the same line, also without tabs, so that it stays where it is when a second PDF opens.
pub const TAB_ROW: f64 = 66.0;
const SEGMENTED_BOTTOM: f64 = TAB_ROW + 14.0;
/// Largest thumbnail; A4 and Letter pages fill the height.
const THUMB_MAX: NSSize = NSSize::new(148.0, 180.0);
/// Room under a thumbnail for its page number.
const THUMB_BOTTOM: f64 = 28.0;

const TAG_THUMBS: isize = 1;
const TAG_BOOKMARKS: isize = 2;
const TAG_SEARCH: isize = 3;

/// Page organizer actions triggered from the thumbnail sidebar context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageAction {
    RotateCW(PageIndex),
    RotateCCW(PageIndex),
    InsertBlankAfter(PageIndex),
    InsertPdfAfter(PageIndex),
    MoveUp(PageIndex),
    MoveDown(PageIndex),
    Extract(PageIndex),
    Delete(PageIndex),
    ToggleBookmark(PageIndex),
}

impl PageAction {
    /// The action for a page menu item's tag.
    pub fn from_tag(tag: isize, page: PageIndex) -> Option<Self> {
        Some(match tag {
            1 => Self::RotateCW(page),
            2 => Self::RotateCCW(page),
            3 => Self::InsertBlankAfter(page),
            4 => Self::InsertPdfAfter(page),
            5 => Self::MoveUp(page),
            6 => Self::MoveDown(page),
            7 => Self::Extract(page),
            8 => Self::Delete(page),
            9 => Self::ToggleBookmark(page),
            _ => return None,
        })
    }
}

/// What the sidebar asks its window to do.
pub enum SidebarAction {
    Jump(PageIndex),
    JumpToMatch(usize),
    Page(PageAction),
    ShowNote(NoteRef),
    EditNote(NoteRef),
    RecolorNote(NoteRef, HighlightColor),
    RemoveNote(NoteRef),
    CopyText(String),
    ExportNotes,
    /// The search tab was opened by hand.
    Search,
}

pub const TAB_PAGES: isize = 0;
pub const TAB_OUTLINE: isize = 1;
pub const TAB_NOTES: isize = 2;
pub const TAB_SEARCH: isize = 3;

/// A row of the notes tab.
#[derive(Clone, PartialEq)]
enum NoteRow {
    BookmarksHeader,
    Bookmark(PageIndex, String),
    NotesHeader,
    Note(NoteItem, f64),
}

impl NoteRow {
    fn is_header(&self) -> bool {
        matches!(self, Self::BookmarksHeader | Self::NotesHeader)
    }

    /// Whether both rows stand for the same thing, even if its text or colour changed.
    fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bookmark(a, _), Self::Bookmark(b, _)) => a == b,
            (Self::Note(a, _), Self::Note(b, _)) => a.source == b.source,
            _ => false,
        }
    }
}

const MENU_EDIT: isize = 1;
const MENU_COPY: isize = 2;
const MENU_REMOVE: isize = 3;
const MENU_COLOR: isize = 10;

const KEY_RETURN: u16 = 36;
const KEY_DELETE: u16 = 51;
const KEY_ENTER: u16 = 76;
const KEY_FORWARD_DELETE: u16 = 117;

/// Handles a key code, or returns false to leave it to the table.
type KeyHandler = Box<dyn Fn(u16) -> bool>;

pub struct NotesTableIvars {
    on_key: RefCell<Option<KeyHandler>>,
}

define_class!(
    /// A table that offers Return and Delete to its owner first.
    #[unsafe(super(NSTableView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieNotesTable"]
    #[ivars = NotesTableIvars]
    pub struct NotesTable;

    impl NotesTable {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let handled =
                self.ivars().on_key.borrow().as_ref().is_some_and(|f| f(event.keyCode()));
            if !handled {
                unsafe {
                    let _: () = msg_send![super(self), keyDown: event];
                }
            }
        }
    }
);

/// Shown in place of an empty list.
struct EmptyState {
    view: Retained<NSView>,
    icon: Retained<NSImageView>,
    title: Retained<NSTextField>,
    body: Retained<NSTextField>,
    button: Retained<NSButton>,
}

const EMPTY_HEIGHT: f64 = 150.0;

pub struct SidebarHandlerIvars {
    roots: RefCell<Vec<Retained<OutlineNode>>>,
    state: TabStateRc,
    active_page: Cell<PageIndex>,
    on_action: Box<dyn Fn(SidebarAction)>,
    outline_items: RefCell<Vec<OutlineItem>>,
    note_rows: RefCell<Vec<NoteRow>>,
    /// Row a context menu was opened on.
    menu_row: Cell<isize>,
    /// Set while the lists are changed from code, so selecting a row does not navigate.
    syncing: Cell<bool>,
    /// A page was just chosen in the list of pages, which has it selected already.
    picked: Cell<bool>,
    /// Tab to go back to when the search ends.
    tab_before_search: Cell<Option<isize>>,
    outline_view: RefCell<Option<Retained<NSOutlineView>>>,
    thumbs_view: RefCell<Option<Retained<NSTableView>>>,
    bookmarks_view: RefCell<Option<Retained<NSTableView>>>,
    search_view: RefCell<Option<Retained<NSTableView>>>,
    outline_scroll: RefCell<Option<Retained<NSScrollView>>>,
    thumbs_scroll: RefCell<Option<Retained<NSScrollView>>>,
    bookmarks_scroll: RefCell<Option<Retained<NSScrollView>>>,
    search_scroll: RefCell<Option<Retained<NSScrollView>>>,
    empty: RefCell<Option<EmptyState>>,
    selected_tab: Cell<isize>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieSidebarHandler"]
    #[ivars = SidebarHandlerIvars]
    pub struct SidebarHandler;

    unsafe impl NSObjectProtocol for SidebarHandler {}

    unsafe impl NSControlTextEditingDelegate for SidebarHandler {}

    unsafe impl NSOutlineViewDataSource for SidebarHandler {
        #[unsafe(method(outlineView:numberOfChildrenOfItem:))]
        fn outline_number_of_children(
            &self,
            _ov: &NSOutlineView,
            item: Option<&AnyObject>,
        ) -> isize {
            match item {
                None => self.ivars().roots.borrow().len() as isize,
                Some(obj) => {
                    let node: &OutlineNode =
                        unsafe { &*(obj as *const AnyObject as *const OutlineNode) };
                    node.ivars().children.len() as isize
                }
            }
        }

        #[unsafe(method(outlineView:isItemExpandable:))]
        fn outline_is_expandable(&self, _ov: &NSOutlineView, item: &AnyObject) -> bool {
            let node: &OutlineNode =
                unsafe { &*(item as *const AnyObject as *const OutlineNode) };
            !node.ivars().children.is_empty()
        }

        #[unsafe(method_id(outlineView:child:ofItem:))]
        fn outline_child_of_item(
            &self,
            _ov: &NSOutlineView,
            index: isize,
            item: Option<&AnyObject>,
        ) -> Retained<AnyObject> {
            let node = match item {
                None => self.ivars().roots.borrow()[index as usize].clone(),
                Some(obj) => {
                    let parent: &OutlineNode =
                        unsafe { &*(obj as *const AnyObject as *const OutlineNode) };
                    parent.ivars().children[index as usize].clone()
                }
            };
            unsafe { Retained::cast_unchecked(node) }
        }
    }

    unsafe impl NSOutlineViewDelegate for SidebarHandler {
        #[unsafe(method_id(outlineView:viewForTableColumn:item:))]
        fn outline_view_for_item(
            &self,
            _ov: &NSOutlineView,
            _col: Option<&NSTableColumn>,
            item: &AnyObject,
        ) -> Option<Retained<NSView>> {
            let mtm = MainThreadMarker::from(self);
            let node: &OutlineNode =
                unsafe { &*(item as *const AnyObject as *const OutlineNode) };
            let iv = node.ivars();
            let row = rows::line(mtm, 180.0, &iv.title, None, iv.target_page);
            Some(Retained::into_super(row))
        }

        #[unsafe(method(outlineViewSelectionDidChange:))]
        fn outline_selection_changed(&self, _notif: &NSNotification) {
            if !self.is_click() {
                self.open_outline_row();
            }
        }
    }

    unsafe impl NSTableViewDataSource for SidebarHandler {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn row_count(&self, tv: &NSTableView) -> isize {
            let st = self.ivars().state.borrow();
            match tv.tag() {
                TAG_BOOKMARKS => self.ivars().note_rows.borrow().len() as isize,
                // One row more, for the number of results.
                TAG_SEARCH if st.search_matches.is_empty() => 0,
                TAG_SEARCH => st.search_matches.len() as isize + 1,
                _ => st.page_count() as isize,
            }
        }
    }

    unsafe impl NSTableViewDelegate for SidebarHandler {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for_row(
            &self,
            tv: &NSTableView,
            col: Option<&NSTableColumn>,
            row: isize,
        ) -> Option<Retained<NSView>> {
            let mtm = MainThreadMarker::from(self);
            let w = col.map_or(200.0, |c| c.width());
            match tv.tag() {
                TAG_BOOKMARKS => self.note_cell(mtm, w, row),
                TAG_SEARCH => self.search_cell(mtm, w, row),
                _ => self.thumb_cell(mtm, row),
            }
        }

        #[unsafe(method(tableView:heightOfRow:))]
        fn row_height(&self, tv: &NSTableView, row: isize) -> f64 {
            match tv.tag() {
                TAG_BOOKMARKS => match self.ivars().note_rows.borrow().get(row as usize) {
                    Some(NoteRow::Note(_, height)) => *height,
                    Some(NoteRow::Bookmark(..)) => rows::LINE_ROW_HEIGHT,
                    _ => rows::HEADER_HEIGHT,
                },
                TAG_SEARCH if row == 0 => rows::HEADER_HEIGHT,
                TAG_SEARCH => rows::SEARCH_ROW_HEIGHT,
                _ => self.thumb_size(PageIndex::new(row as u32)).height + THUMB_BOTTOM + 10.0,
            }
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_changed(&self, notif: &NSNotification) {
            let Some(obj) = notif.object() else {
                return;
            };
            let tv: &NSTableView =
                unsafe { &*(Retained::as_ptr(&obj) as *const NSTableView) };
            // A click navigates when it ends (see `rowClicked:`); this is for the keyboard.
            if !self.is_click() {
                self.open_row(tv.tag(), tv.selectedRow());
            }
        }

        #[unsafe(method(tableView:shouldSelectRow:))]
        fn should_select(&self, tv: &NSTableView, row: isize) -> bool {
            match tv.tag() {
                TAG_BOOKMARKS => self.note_row(row).is_some_and(|r| !r.is_header()),
                TAG_SEARCH => row > 0,
                _ => true,
            }
        }
    }

    unsafe impl NSMenuDelegate for SidebarHandler {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            self.fill_menu(menu);
        }
    }

    impl SidebarHandler {
        #[unsafe(method(thumbPageAction:))]
        fn thumb_page_action(&self, sender: &NSMenuItem) {
            let Some(tv) = self.ivars().thumbs_view.borrow().clone() else {
                return;
            };
            let row = tv.clickedRow();
            let page_idx = if row >= 0 {
                PageIndex::new(row as u32)
            } else {
                self.ivars().active_page.get()
            };
            if let Some(action) = PageAction::from_tag(sender.tag(), page_idx) {
                self.act(SidebarAction::Page(action));
            }
        }

        #[unsafe(method(switchSidebarTab:))]
        fn switch_sidebar_tab(&self, sender: &NSSegmentedControl) {
            let tab = sender.selectedSegment();
            self.ivars().tab_before_search.set(None);
            self.set_tab(tab);
            if tab == TAB_SEARCH {
                self.act(SidebarAction::Search);
            }
        }

        /// Clicking a row goes there, also when it is already the selected one.
        #[unsafe(method(rowClicked:))]
        fn row_clicked(&self, sender: &NSTableView) {
            self.open_row(sender.tag(), sender.clickedRow());
        }

        #[unsafe(method(outlineClicked:))]
        fn outline_clicked(&self, sender: &NSOutlineView) {
            if sender.clickedRow() >= 0 {
                self.open_outline_row();
            }
        }

        #[unsafe(method(noteDoubleClicked:))]
        fn note_double_clicked(&self, sender: &NSTableView) {
            if let Some(NoteRow::Note(item, _)) = self.note_row(sender.clickedRow()) {
                self.act(SidebarAction::EditNote(item.source));
            }
        }

        #[unsafe(method(bookmarkThisPage:))]
        fn bookmark_this_page(&self, _sender: Option<&AnyObject>) {
            let page = self.ivars().active_page.get();
            self.act(SidebarAction::Page(PageAction::ToggleBookmark(page)));
        }

        #[unsafe(method(exportNotes:))]
        fn export_notes(&self, _sender: Option<&AnyObject>) {
            self.act(SidebarAction::ExportNotes);
        }

        #[unsafe(method(noteMenuAction:))]
        fn note_menu_action(&self, sender: &NSMenuItem) {
            let Some(row) = self.note_row(self.ivars().menu_row.get()) else {
                return;
            };
            match (sender.tag(), row) {
                (MENU_REMOVE, row) => self.remove_row(row),
                (MENU_EDIT, NoteRow::Note(item, _)) => {
                    self.act(SidebarAction::EditNote(item.source));
                }
                (MENU_COPY, NoteRow::Note(item, _)) => {
                    let text = if item.quote.is_empty() { item.note } else { item.quote };
                    self.act(SidebarAction::CopyText(text));
                }
                (tag, NoteRow::Note(item, _)) if tag >= MENU_COLOR => {
                    let color = HighlightColor::from_u8((tag - MENU_COLOR) as u8);
                    self.act(SidebarAction::RecolorNote(item.source, color));
                }
                _ => {}
            }
        }
    }
);

impl SidebarHandler {
    fn act(&self, action: SidebarAction) {
        (self.ivars().on_action)(action);
    }

    /// Whether the change being handled comes from a mouse click, or from code.
    fn is_click(&self) -> bool {
        let app = NSApplication::sharedApplication(MainThreadMarker::from(self));
        self.ivars().syncing.get()
            || app.currentEvent().is_some_and(|e| {
                matches!(
                    e.r#type(),
                    NSEventType::LeftMouseDown | NSEventType::LeftMouseUp | NSEventType::LeftMouseDragged
                )
            })
    }

    fn note_row(&self, row: isize) -> Option<NoteRow> {
        self.ivars().note_rows.borrow().get(usize::try_from(row).ok()?).cloned()
    }

    fn open_row(&self, tag: isize, row: isize) {
        if row < 0 {
            return;
        }
        match tag {
            TAG_BOOKMARKS => match self.note_row(row) {
                Some(NoteRow::Bookmark(page, _)) => self.act(SidebarAction::Jump(page)),
                Some(NoteRow::Note(item, _)) => self.act(SidebarAction::ShowNote(item.source)),
                _ => {}
            },
            TAG_SEARCH if row > 0 => self.act(SidebarAction::JumpToMatch(row as usize - 1)),
            TAG_SEARCH => {}
            _ => {
                self.ivars().picked.set(true);
                self.act(SidebarAction::Jump(PageIndex::new(row as u32)));
            }
        }
    }

    fn open_outline_row(&self) {
        let Some(ov) = self.ivars().outline_view.borrow().clone() else {
            return;
        };
        let page = ov.itemAtRow(ov.selectedRow()).and_then(|item| {
            let node: &OutlineNode = unsafe { &*(Retained::as_ptr(&item) as *const OutlineNode) };
            node.ivars().target_page
        });
        if let Some(page) = page {
            self.act(SidebarAction::Jump(page));
        }
    }

    fn remove_row(&self, row: NoteRow) {
        match row {
            NoteRow::Bookmark(page, _) => {
                self.act(SidebarAction::Page(PageAction::ToggleBookmark(page)));
            }
            NoteRow::Note(item, _) => self.act(SidebarAction::RemoveNote(item.source)),
            _ => {}
        }
    }

    fn note_key(&self, key: u16) -> bool {
        let Some(row) = self
            .ivars()
            .bookmarks_view
            .borrow()
            .as_ref()
            .and_then(|tv| self.note_row(tv.selectedRow()))
        else {
            return false;
        };
        match (key, row) {
            (KEY_DELETE | KEY_FORWARD_DELETE, row) => self.remove_row(row),
            (KEY_RETURN | KEY_ENTER, NoteRow::Note(item, _)) => {
                self.act(SidebarAction::EditNote(item.source));
            }
            _ => return false,
        }
        true
    }

    fn fill_menu(&self, menu: &NSMenu) {
        let mtm = MainThreadMarker::from(self);
        let iv = self.ivars();
        // The page menu is fixed, except for what its bookmark item will do.
        if let Some(item) = menu.itemWithTag(9) {
            let row = iv.thumbs_view.borrow().as_ref().map_or(-1, |t| t.clickedRow());
            let page = u32::try_from(row).map_or(iv.active_page.get(), PageIndex::new);
            let marked = iv.state.borrow().is_bookmarked(page);
            item.setTitle(&NSString::from_str(if marked { "Remove Bookmark" } else { "Add Bookmark" }));
            return;
        }
        menu.removeAllItems();
        let row = iv.bookmarks_view.borrow().as_ref().map_or(-1, |t| t.clickedRow());
        iv.menu_row.set(row);
        let add = |menu: &NSMenu, title: &str, tag: isize| {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(sel!(noteMenuAction:)),
                    &NSString::from_str(""),
                )
            };
            item.setTag(tag);
            unsafe { item.setTarget(Some(self)) };
            menu.addItem(&item);
            item
        };
        match self.note_row(row) {
            Some(NoteRow::Bookmark(..)) => {
                add(menu, "Remove Bookmark", MENU_REMOVE);
            }
            Some(NoteRow::Note(note, _)) => {
                add(menu, if note.note.is_empty() { "Add Note…" } else { "Edit Note…" }, MENU_EDIT);
                add(menu, "Copy Text", MENU_COPY);
                let colors = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Color"));
                let current = HighlightColor::nearest(note.color);
                for color in HighlightColor::ALL {
                    let item = add(&colors, color.label(), MENU_COLOR + color.to_u8() as isize);
                    let (r, g, b) = color.swatch_rgb();
                    item.setImage(color_dot_image(r, g, b, 14.0).as_deref());
                    item.setState(isize::from(color == current));
                }
                let color_item = NSMenuItem::new(mtm);
                color_item.setTitle(&NSString::from_str("Color"));
                color_item.setSubmenu(Some(&colors));
                menu.addItem(&color_item);
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                add(menu, &format!("Delete {}", note.kind.label()), MENU_REMOVE);
            }
            _ => {}
        }
    }

    fn rebuild_note_rows(&self, w: f64) {
        let mtm = MainThreadMarker::from(self);
        let st = self.ivars().state.borrow();
        let mut list = Vec::new();
        let notes = st.all_notes();
        if !st.bookmarks.is_empty() || !notes.is_empty() {
            list.push(NoteRow::BookmarksHeader);
            list.extend(st.bookmarks.iter().map(|&page| {
                let title = st.page_title(page).unwrap_or_else(|| format!("Page {}", page.0 + 1));
                NoteRow::Bookmark(page, title)
            }));
        }
        if !notes.is_empty() {
            list.push(NoteRow::NotesHeader);
            list.extend(notes.into_iter().map(|n| {
                let h = rows::note_height(mtm, w, &n);
                NoteRow::Note(n, h)
            }));
        }
        *self.ivars().note_rows.borrow_mut() = list;
    }

    fn set_tab(&self, sel: isize) {
        let iv = self.ivars();
        iv.selected_tab.set(sel);
        for (tab, slot) in [
            (TAB_PAGES, &iv.thumbs_scroll),
            (TAB_OUTLINE, &iv.outline_scroll),
            (TAB_NOTES, &iv.bookmarks_scroll),
            (TAB_SEARCH, &iv.search_scroll),
        ] {
            if let Some(v) = slot.borrow().as_ref() {
                crate::motion::set_shown(v, sel == tab);
            }
        }
        // Without chapters of its own, a PDF gets them from the headings on its pages.
        if sel == TAB_OUTLINE
            && let Ok(mut st) = iv.state.try_borrow_mut()
            && st.outline.is_empty()
        {
            st.index_all_pages();
        }
        self.update_empty_state();
    }

    fn update_empty_state(&self) {
        let iv = self.ivars();
        let empty = iv.empty.borrow();
        let Some(empty) = empty.as_ref() else {
            return;
        };
        let st = iv.state.borrow();
        let message = match iv.selected_tab.get() {
            TAB_OUTLINE if iv.roots.borrow().is_empty() => Some((
                "list.bullet.indent",
                "No Outline",
                "This document has no chapters or headings.",
            )),
            TAB_NOTES if iv.note_rows.borrow().is_empty() => Some((
                "bookmark",
                "No Bookmarks or Notes",
                "Select text and press ⇧⌘H to highlight it, or bookmark the page you’re on.",
            )),
            TAB_SEARCH if st.search_matches.is_empty() => Some(if st.search_query.is_empty() {
                ("magnifyingglass", "Search This Document", "Results appear here as you type.")
            } else {
                ("magnifyingglass", "No Results", "Check the spelling or try another word.")
            }),
            _ => None,
        };
        crate::motion::set_shown(&empty.view, message.is_some());
        if let Some((symbol, title, body)) = message {
            empty.icon.setImage(sf_symbol_sized(symbol, title, 26.0, 0.0).as_deref());
            empty.title.setStringValue(&NSString::from_str(title));
            empty.body.setStringValue(&NSString::from_str(body));
            empty.button.setHidden(iv.selected_tab.get() != TAB_NOTES);
        }
    }

    /// Size of a page's thumbnail: the shape of the page itself.
    fn thumb_size(&self, page: PageIndex) -> NSSize {
        let st = self.ivars().state.borrow();
        let (w, h) = st
            .page_sizes
            .get(page.as_usize())
            .map_or((612.0, 792.0), |s| (s.width_pt as f64, s.height_pt as f64));
        let scale = (THUMB_MAX.width / w.max(1.0)).min(THUMB_MAX.height / h.max(1.0));
        NSSize::new((w * scale).round().max(12.0), (h * scale).round().max(12.0))
    }

    fn thumb_cell(&self, mtm: MainThreadMarker, row: isize) -> Option<Retained<NSView>> {
        let page = PageIndex::new(row as u32);
        let is_active = self.ivars().active_page.get() == page;
        let is_bm = self.ivars().state.borrow().is_bookmarked(page);
        let size = self.thumb_size(page);
        let left = (220.0 - size.width) * 0.5;

        let cell = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(220.0, size.height + THUMB_BOTTOM + 10.0)),
        );

        let card = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(left, THUMB_BOTTOM), size),
        );
        card.setWantsLayer(true);
        if let Some(layer) = card.layer() {
            layer.setBackgroundColor(Some(&NSColor::whiteColor().CGColor()));
            layer.setCornerRadius(4.0);
            layer.setMasksToBounds(true);
            if is_active {
                let blue = NSColor::controlAccentColor();
                layer.setBorderWidth(2.5);
                layer.setBorderColor(Some(&blue.CGColor()));
            } else {
                layer.setBorderWidth(1.0);
                layer.setBorderColor(Some(&NSColor::separatorColor().CGColor()));
            }
        }

        let img_view = NSImageView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), size),
        );
        img_view.setImageScaling(objc2_app_kit::NSImageScaling::ScaleProportionallyUpOrDown);
        {
            let st = self.ivars().state.borrow();
            if let Some(img) = st.thumbnails.get(&page) {
                img_view.setImage(Some(img));
            } else {
                st.request_thumbnail(page);
            }
        }
        card.addSubview(&img_view);
        let centred = NSAutoresizingMaskOptions::ViewMinXMargin
            | NSAutoresizingMaskOptions::ViewMaxXMargin;
        card.setAutoresizingMask(centred);
        cell.addSubview(&card);

        if is_bm {
            let dot = NSImageView::initWithFrame(
                mtm.alloc(),
                NSRect::new(
                    NSPoint::new(left + size.width - 20.0, THUMB_BOTTOM + size.height - 20.0),
                    NSSize::new(18.0, 18.0),
                ),
            );
            if let Some(img) = sf_symbol_sized("bookmark.fill", "Bookmarked", 13.0, 0.2) {
                dot.setImage(Some(&img));
            }
            let coral = NSColor::colorWithSRGBRed_green_blue_alpha(0.93, 0.33, 0.20, 1.0);
            dot.setContentTintColor(Some(&coral));
            dot.setAutoresizingMask(centred);
            cell.addSubview(&dot);
        }

        let caption =
            NSTextField::labelWithString(&NSString::from_str(&format!("{}", row + 1)), mtm);
        caption.setFrame(NSRect::new(
            NSPoint::new(0.0, 6.0),
            NSSize::new(220.0, 16.0),
        ));
        caption.setAlignment(NSTextAlignment::Center);
        caption.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        if is_active {
            caption.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.4)));
            let blue = NSColor::controlAccentColor();
            caption.setTextColor(Some(&blue));
        } else {
            caption.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0)));
            caption.setTextColor(Some(&NSColor::secondaryLabelColor()));
        }
        cell.addSubview(&caption);
        Some(cell)
    }

    fn note_cell(&self, mtm: MainThreadMarker, w: f64, row: isize) -> Option<Retained<NSView>> {
        let this: &AnyObject = self;
        let cell = match self.note_row(row)? {
            NoteRow::BookmarksHeader => {
                let marked = {
                    let st = self.ivars().state.borrow();
                    st.is_bookmarked(self.ivars().active_page.get())
                };
                let (symbol, tip) = if marked {
                    ("minus", "Remove this page’s bookmark")
                } else {
                    ("plus", "Bookmark this page")
                };
                rows::header(mtm, w, "Bookmarks", Some((symbol, tip, this, sel!(bookmarkThisPage:))))
            }
            NoteRow::Bookmark(page, title) => {
                rows::line(mtm, w, &title, Some("bookmark.fill"), Some(page))
            }
            NoteRow::NotesHeader => rows::header(
                mtm,
                w,
                "Highlights & Notes",
                Some(("square.and.arrow.up", "Export notes…", this, sel!(exportNotes:))),
            ),
            NoteRow::Note(item, _) => rows::note(mtm, w, &item),
        };
        Some(Retained::into_super(cell))
    }

    fn search_cell(&self, mtm: MainThreadMarker, w: f64, row: isize) -> Option<Retained<NSView>> {
        let st = self.ivars().state.borrow();
        let cell = if row == 0 {
            let title = match st.search_matches.len() {
                1 => "1 Result".to_string(),
                n => format!("{n} Results"),
            };
            rows::header(mtm, w, &title, None)
        } else {
            let m = st.search_matches.get(row as usize - 1)?;
            rows::search_result(mtm, w, &m.snippet, &st.search_query, m.page)
        };
        Some(Retained::into_super(cell))
    }
}

pub struct SidebarComponents {
    pub view: Retained<NSView>,
    #[allow(dead_code)]
    pub handler: Retained<SidebarHandler>,
    pub thumbs_table: Retained<NSTableView>,
    pub bookmarks_table: Retained<NSTableView>,
    pub search_table: Retained<NSTableView>,
    pub outline_view: Retained<NSOutlineView>,
    segmented: Retained<NSSegmentedControl>,
    pub footer: SidebarFooter,
}

impl SidebarComponents {
    pub fn set_active_page(&self, page: PageIndex) {
        let iv = self.handler.ivars();
        let old = iv.active_page.replace(page);
        let picked = iv.picked.take();
        // The arrow keys go on from the selected row, so it has to be the page being read.
        if !picked && (old != page || self.thumbs_table.selectedRow() < 0) {
            self.select_page(page);
        }
        if old == page {
            return;
        }
        let column = NSIndexSet::indexSetWithIndex(0);
        for p in [old, page] {
            if (p.0 as isize) < self.thumbs_table.numberOfRows() {
                self.thumbs_table.reloadDataForRowIndexes_columnIndexes(
                    &NSIndexSet::indexSetWithIndex(p.as_usize()),
                    &column,
                );
            }
        }
        // Keep the page being read in sight.
        self.thumbs_table.scrollRowToVisible(page.0 as isize);
        if !iv.note_rows.borrow().is_empty() {
            self.bookmarks_table
                .reloadDataForRowIndexes_columnIndexes(&NSIndexSet::indexSetWithIndex(0), &column);
        }
    }

    fn select_page(&self, page: PageIndex) {
        if (page.0 as isize) < self.thumbs_table.numberOfRows() {
            let syncing = &self.handler.ivars().syncing;
            let was = syncing.replace(true);
            self.thumbs_table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(page.as_usize()), false);
            syncing.set(was);
        }
    }

    /// Reloading forgets the selected row, and the arrow keys would start at the first page.
    pub fn reload_pages(&self) {
        let selected = self.thumbs_table.selectedRow();
        self.thumbs_table.reloadData();
        let page = if selected < 0 { self.handler.ivars().active_page.get() } else { PageIndex::new(selected as u32) };
        self.select_page(page);
    }

    pub fn reload_outline(&self) {
        let iv = self.handler.ivars();
        let (items, _auto) = iv.state.borrow().effective_outline();
        // Reloading collapses the chapters someone opened, so only do it for real changes.
        if *iv.outline_items.borrow() == items {
            return;
        }
        *iv.roots.borrow_mut() = OutlineNode::from_items(&items);
        *iv.outline_items.borrow_mut() = items;
        self.outline_view.reloadData();
        self.outline_view.sizeLastColumnToFit();
        if iv.roots.borrow().len() == 1 {
            // A lone entry is the document's title; its chapters are what matters.
            let title = self.outline_view.itemAtRow(0);
            unsafe { self.outline_view.expandItem(title.as_deref()) };
        }
        self.handler.update_empty_state();
    }

    pub fn reload_bookmarks(&self) {
        let iv = self.handler.ivars();
        let selected = self.handler.note_row(self.bookmarks_table.selectedRow());
        self.bookmarks_table.sizeLastColumnToFit();
        let w = self.bookmarks_table.tableColumns().firstObject().map_or(200.0, |c| c.width());
        let before = iv.note_rows.borrow().clone();
        self.handler.rebuild_note_rows(w);
        if before != *iv.note_rows.borrow() {
            iv.syncing.set(true);
            self.bookmarks_table.reloadData();
            let row = selected
                .and_then(|s| iv.note_rows.borrow().iter().position(|r| r.is_same(&s)));
            select_row(&self.bookmarks_table, row);
            iv.syncing.set(false);
        }
        self.handler.update_empty_state();
    }

    pub fn reload_search(&self) {
        let iv = self.handler.ivars();
        iv.syncing.set(true);
        self.search_table.sizeLastColumnToFit();
        self.search_table.reloadData();
        iv.syncing.set(false);
        self.sync_active_match();
        self.handler.update_empty_state();
    }

    /// Select the match being shown.
    pub fn sync_active_match(&self) {
        let iv = self.handler.ivars();
        let row = iv.state.borrow().active_match.map(|i| i + 1);
        if row.map_or(-1, |r| r as isize) != self.search_table.selectedRow() {
            iv.syncing.set(true);
            select_row(&self.search_table, row);
            iv.syncing.set(false);
        }
    }

    pub fn show_tab(&self, tab: isize) {
        self.segmented.setSelectedSegment(tab);
        self.handler.set_tab(tab);
    }

    /// Show the results while a search runs.
    pub fn begin_search(&self) {
        let iv = self.handler.ivars();
        let tab = iv.selected_tab.get();
        if tab != TAB_SEARCH {
            iv.tab_before_search.set(Some(tab));
            self.show_tab(TAB_SEARCH);
        }
    }

    /// Go back to where the sidebar was before the search.
    pub fn end_search(&self) {
        let iv = self.handler.ivars();
        if let Some(tab) = iv.tab_before_search.take()
            && iv.selected_tab.get() == TAB_SEARCH
        {
            self.show_tab(tab);
        }
    }

    pub fn lay_out(&self) {
        let sz = self.view.bounds().size;
        let w = sz.width.max(120.0);
        let h = sz.height.max(160.0);
        self.segmented.setFrame(NSRect::new(
            NSPoint::new(14.0, (h - SEGMENTED_BOTTOM).max(8.0)),
            NSSize::new((w - 28.0).max(40.0), 28.0),
        ));
        let content_h = (h - SEGMENTED_BOTTOM - 8.0 - FOOTER_HEIGHT).max(40.0);
        let content_frame = NSRect::new(NSPoint::new(0.0, FOOTER_HEIGHT), NSSize::new(w, content_h));
        let iv = self.handler.ivars();
        for slot in [
            &iv.thumbs_scroll,
            &iv.bookmarks_scroll,
            &iv.search_scroll,
            &iv.outline_scroll,
        ] {
            if let Some(scroll) = slot.borrow().as_ref() {
                scroll.setFrame(content_frame);
            }
        }
        if let Some(empty) = iv.empty.borrow().as_ref() {
            empty.view.setFrame(empty_frame(w, content_h));
        }
    }
}

fn empty_frame(w: f64, content_h: f64) -> NSRect {
    let y = FOOTER_HEIGHT + ((content_h - EMPTY_HEIGHT) * 0.55).max(0.0);
    NSRect::new(NSPoint::new(18.0, y), NSSize::new((w - 36.0).max(40.0), EMPTY_HEIGHT))
}

fn select_row(table: &NSTableView, row: Option<usize>) {
    match row {
        Some(row) => {
            table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
            table.scrollRowToVisible(row as isize);
        }
        None => unsafe { table.deselectAll(None) },
    }
}

fn build_empty_state(
    mtm: MainThreadMarker,
    handler: &SidebarHandler,
    frame: NSRect,
) -> EmptyState {
    let w = frame.size.width;
    let at = |y: f64, h: f64| NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, h));
    let view = NSView::initWithFrame(mtm.alloc(), frame);
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable
            | NSAutoresizingMaskOptions::ViewMinYMargin
            | NSAutoresizingMaskOptions::ViewMaxYMargin,
    );
    let icon = NSImageView::initWithFrame(mtm.alloc(), at(112.0, 34.0));
    icon.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
    let title = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    title.setFrame(at(86.0, 18.0));
    title.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, 0.3)));
    title.setTextColor(Some(&NSColor::secondaryLabelColor()));
    let body = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
    body.setSelectable(false);
    body.setFrame(at(34.0, 48.0));
    body.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    body.setTextColor(Some(&NSColor::secondaryLabelColor()));
    let button = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str("Bookmark This Page"),
            Some(handler),
            Some(sel!(bookmarkThisPage:)),
            mtm,
        )
    };
    button.setBezelStyle(NSBezelStyle::Push);
    let bw = 150.0_f64.min(w);
    button.setFrame(NSRect::new(NSPoint::new((w - bw) * 0.5, 0.0), NSSize::new(bw, 26.0)));
    button.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxXMargin,
    );
    for l in [&title, &body] {
        l.setAlignment(NSTextAlignment::Center);
        l.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        view.addSubview(l);
    }
    icon.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    view.addSubview(&icon);
    view.addSubview(&button);
    view.setHidden(true);
    EmptyState { view, icon, title, body, button }
}

pub fn build_sidebar(
    mtm: MainThreadMarker,
    state: TabStateRc,
    on_action: Box<dyn Fn(SidebarAction)>,
    footer_callbacks: FooterCallbacks,
) -> SidebarComponents {
    let win_h = 820.0;
    let width = 232.0;

    let root = NSView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, win_h)),
    );
    root.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );

    let handler: Retained<SidebarHandler> = unsafe {
        let this = mtm.alloc().set_ivars(SidebarHandlerIvars {
            roots: RefCell::default(),
            state: state.clone(),
            active_page: Cell::new(PageIndex::new(0)),
            on_action,
            outline_items: RefCell::default(),
            note_rows: RefCell::new(Vec::new()),
            menu_row: Cell::new(-1),
            syncing: Cell::new(false),
            picked: Cell::new(false),
            tab_before_search: Cell::new(None),
            outline_view: RefCell::new(None),
            thumbs_view: RefCell::new(None),
            bookmarks_view: RefCell::new(None),
            search_view: RefCell::new(None),
            outline_scroll: RefCell::new(None),
            thumbs_scroll: RefCell::new(None),
            bookmarks_scroll: RefCell::new(None),
            search_scroll: RefCell::new(None),
            empty: RefCell::new(None),
            selected_tab: Cell::new(0),
        });
        msg_send![super(this), init]
    };

    let seg_labels = NSArray::from_retained_slice(&[
        NSString::from_str(""),
        NSString::from_str(""),
        NSString::from_str(""),
        NSString::from_str(""),
    ]);
    let seg = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &seg_labels,
            objc2_app_kit::NSSegmentSwitchTracking::SelectOne,
            Some(&handler),
            Some(sel!(switchSidebarTab:)),
            mtm,
        )
    };
    seg.setSegmentStyle(NSSegmentStyle::Automatic);
    // Every tab gets the same width, whatever the width of its symbol.
    seg.setSegmentDistribution(NSSegmentDistribution::FillEqually);
    apply_capsule_shape(&seg);
    for (i, (sym, tip)) in [
        ("square.grid.2x2", "Pages"),
        ("list.bullet.indent", "Outline"),
        ("bookmark", "Bookmarks & Notes"),
        ("magnifyingglass", "Search"),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(img) = sf_symbol_sized(sym, tip, 12.5, 0.1) {
            seg.setImage_forSegment(Some(&img), i as isize);
        }
        seg.setToolTip_forSegment(Some(&NSString::from_str(tip)), i as isize);
    }
    seg.setSelectedSegment(0);
    seg.setFrame(NSRect::new(
        NSPoint::new(14.0, win_h - SEGMENTED_BOTTOM),
        NSSize::new(width - 28.0, 28.0),
    ));
    seg.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
    );
    root.addSubview(&seg);

    let content_frame = NSRect::new(
        NSPoint::new(0.0, FOOTER_HEIGHT),
        NSSize::new(width, win_h - SEGMENTED_BOTTOM - 8.0 - FOOTER_HEIGHT),
    );

    let make_table = |tag: isize, id: &str, hidden: bool| {
        let scroll = NSScrollView::initWithFrame(mtm.alloc(), content_frame);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(false);
        scroll.setHidden(hidden);
        scroll.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let tv: Retained<NSTableView> = if tag == TAG_BOOKMARKS {
            let this = mtm.alloc::<NotesTable>().set_ivars(NotesTableIvars {
                on_key: RefCell::new(None),
            });
            let table: Retained<NotesTable> =
                unsafe { msg_send![super(this), initWithFrame: content_frame] };
            let weak = Weak::from_retained(&handler);
            *table.ivars().on_key.borrow_mut() =
                Some(Box::new(move |key| weak.load().is_some_and(|h| h.note_key(key))));
            Retained::into_super(table)
        } else {
            NSTableView::initWithFrame(mtm.alloc(), content_frame)
        };
        tv.setHeaderView(None);
        tv.setBackgroundColor(&NSColor::clearColor());
        tv.setTag(tag);
        if tag == TAG_THUMBS {
            tv.setSelectionHighlightStyle(objc2_app_kit::NSTableViewSelectionHighlightStyle::None);
            // The default inset style pushes the thumbnails off centre.
            tv.setStyle(objc2_app_kit::NSTableViewStyle::Plain);
        } else {
            tv.setStyle(objc2_app_kit::NSTableViewStyle::SourceList);
        }
        let col = NSTableColumn::initWithIdentifier(mtm.alloc(), &NSString::from_str(id));
        col.setWidth(width - 12.0);
        tv.addTableColumn(&col);
        unsafe {
            tv.setDataSource(Some(ProtocolObject::from_ref(&*handler)));
            tv.setDelegate(Some(ProtocolObject::from_ref(&*handler)));
            tv.setTarget(Some(&handler));
            tv.setAction(Some(sel!(rowClicked:)));
        }
        scroll.setDocumentView(Some(&tv));
        root.addSubview(&scroll);
        (scroll, tv)
    };

    let (thumbs_scroll, thumbs_table) = make_table(TAG_THUMBS, "thumb", false);
    let org_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Page"));
    let add_org = |title: &str, tag: isize| {
        let mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(sel!(thumbPageAction:)),
                &NSString::from_str(""),
            )
        };
        mi.setTag(tag);
        unsafe { mi.setTarget(Some(&handler)) };
        org_menu.addItem(&mi);
    };
    add_org("Rotate Page Clockwise", 1);
    add_org("Rotate Page Counter-Clockwise", 2);
    org_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_org("Insert Blank Page After", 3);
    add_org("Insert PDF Pages After…", 4);
    add_org("Move Page Up", 5);
    add_org("Move Page Down", 6);
    add_org("Extract Page to New PDF…", 7);
    org_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_org("Add Bookmark", 9);
    org_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_org("Delete Page", 8);
    org_menu.setDelegate(Some(ProtocolObject::from_ref(&*handler)));
    unsafe { thumbs_table.setMenu(Some(&org_menu)) };

    let (bookmarks_scroll, bookmarks_table) = make_table(TAG_BOOKMARKS, "bookmark", true);
    let note_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Note"));
    note_menu.setDelegate(Some(ProtocolObject::from_ref(&*handler)));
    unsafe {
        bookmarks_table.setMenu(Some(&note_menu));
        bookmarks_table.setDoubleAction(Some(sel!(noteDoubleClicked:)));
    }
    let (search_scroll, search_table) = make_table(TAG_SEARCH, "search", true);

    let outline_scroll = NSScrollView::initWithFrame(mtm.alloc(), content_frame);
    outline_scroll.setHasVerticalScroller(true);
    outline_scroll.setAutohidesScrollers(true);
    outline_scroll.setDrawsBackground(false);
    outline_scroll.setHidden(true);
    outline_scroll.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    let outline_view = NSOutlineView::initWithFrame(mtm.alloc(), content_frame);
    outline_view.setHeaderView(None);
    outline_view.setBackgroundColor(&NSColor::clearColor());
    outline_view.setStyle(objc2_app_kit::NSTableViewStyle::SourceList);
    outline_view.setRowHeight(rows::LINE_ROW_HEIGHT);
    let ocol = NSTableColumn::initWithIdentifier(mtm.alloc(), &NSString::from_str("title"));
    ocol.setWidth(width - 12.0);
    outline_view.addTableColumn(&ocol);
    unsafe { outline_view.setOutlineTableColumn(Some(&ocol)) };
    unsafe {
        outline_view.setDataSource(Some(ProtocolObject::from_ref(&*handler)));
        outline_view.setDelegate(Some(ProtocolObject::from_ref(&*handler)));
        outline_view.setTarget(Some(&handler));
        outline_view.setAction(Some(sel!(outlineClicked:)));
    }
    outline_scroll.setDocumentView(Some(&outline_view));
    root.addSubview(&outline_scroll);

    let empty = build_empty_state(mtm, &handler, empty_frame(width, content_frame.size.height));
    root.addSubview(&empty.view);

    let footer = SidebarFooter::new(mtm, width, state.clone(), footer_callbacks);
    root.addSubview(&footer.view);

    *handler.ivars().outline_view.borrow_mut() = Some(outline_view.clone());
    *handler.ivars().thumbs_view.borrow_mut() = Some(thumbs_table.clone());
    *handler.ivars().bookmarks_view.borrow_mut() = Some(bookmarks_table.clone());
    *handler.ivars().search_view.borrow_mut() = Some(search_table.clone());
    *handler.ivars().outline_scroll.borrow_mut() = Some(outline_scroll);
    *handler.ivars().thumbs_scroll.borrow_mut() = Some(thumbs_scroll);
    *handler.ivars().bookmarks_scroll.borrow_mut() = Some(bookmarks_scroll);
    *handler.ivars().search_scroll.borrow_mut() = Some(search_scroll);
    *handler.ivars().empty.borrow_mut() = Some(empty);

    let sidebar = SidebarComponents {
        view: root,
        handler,
        thumbs_table,
        bookmarks_table,
        search_table,
        outline_view,
        segmented: seg,
        footer,
    };
    sidebar.reload_outline();
    sidebar
}
