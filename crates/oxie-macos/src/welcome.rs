//! The opening screen: the app and its first steps on the left, recent files on the right.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSUserInterfaceItemIdentification,
    NSAccessibility, NSApplication, NSAutoresizingMaskOptions, NSBackingStoreType, NSBezelStyle,
    NSBezierPath, NSBox, NSBoxType, NSButton, NSCellImagePosition, NSColor, NSControlSize,
    NSControlTextEditingDelegate, NSDragOperation, NSDraggingDestination, NSDraggingInfo, NSEvent,
    NSFont, NSImage, NSImageScaling, NSImageView, NSLineBreakMode, NSMenu, NSMenuItem,
    NSPasteboardTypeFileURL, NSScrollView, NSTableColumn, NSTableRowView, NSTableView,
    NSTableViewDataSource, NSTableViewDelegate, NSTableViewSelectionHighlightStyle,
    NSTableViewStyle, NSTextAlignment, NSTextField, NSToolbarItem, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowStyleMask, NSWindowTitleVisibility, NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSDate, NSDateFormatter, NSDateFormatterStyle, NSObject,
    NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};

use crate::glass::{apply_capsule_shape, sf_symbol_sized};
use crate::recent::{self, RecentFile};

const WIDTH: f64 = 780.0;
const HEIGHT: f64 = 480.0;
const LEFT: f64 = 280.0;
const LIST: f64 = WIDTH - LEFT;
const BUTTON_WIDTH: f64 = 184.0;
const ROW_HEIGHT: f64 = 60.0;
/// Space between the list's edge and its rows.
const ROW_INSET: f64 = 10.0;
const DATE_WIDTH: f64 = 92.0;

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn label(
    mtm: MainThreadMarker,
    text: &str,
    (size, weight): (f64, f64),
    color: &NSColor,
    frame: NSRect,
) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    l.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
    l.setTextColor(Some(color));
    l.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    l.setFrame(frame);
    l
}

/// The PDFs being dragged.
fn dragged_pdfs(info: &ProtocolObject<dyn NSDraggingInfo>) -> Vec<PathBuf> {
    let mut files = dragged_files(info);
    files.retain(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")));
    files
}

pub fn dragged_files(info: &ProtocolObject<dyn NSDraggingInfo>) -> Vec<PathBuf> {
    let Some(items) = info.draggingPasteboard().pasteboardItems() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let raw = item.stringForType(unsafe { NSPasteboardTypeFileURL })?;
            Some(PathBuf::from(NSURL::URLWithString(&raw)?.path()?.to_string()))
        })
        .collect()
}

/// The button in the library that leads back here.
pub const HOME_ID: &str = "oxie.home";

pub fn home_item(mtm: MainThreadMarker) -> Retained<NSToolbarItem> {
    let item = NSToolbarItem::initWithItemIdentifier(mtm.alloc(), &NSString::from_str(HOME_ID));
    item.setLabel(&NSString::from_str("Home"));
    item.setToolTip(Some(&NSString::from_str("Back to the welcome screen")));
    item.setImage(sf_symbol_sized("house", "Home", 14.0, 0.0).as_deref());
    item.setBordered(true);
    item.setAutovalidates(false);
    // Without a target it goes to the app.
    unsafe { item.setAction(Some(sel!(goHome:))) };
    item
}

pub struct WelcomeViewIvars {
    on_open: Rc<dyn Fn(PathBuf)>,
    /// Covers the window while a PDF is held over it.
    drop_cover: RefCell<Option<Retained<NSBox>>>,
}

define_class!(
    // The whole window accepts PDFs.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieWelcomeView"]
    #[ivars = WelcomeViewIvars]
    pub struct WelcomeView;

    unsafe impl NSObjectProtocol for WelcomeView {}

    unsafe impl NSDraggingDestination for WelcomeView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if dragged_pdfs(info).is_empty() {
                return NSDragOperation::None;
            }
            self.show_drop(true);
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _info: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.show_drop(false);
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.show_drop(false);
            let files = dragged_pdfs(info);
            let any = !files.is_empty();
            for file in files {
                (self.ivars().on_open)(file);
            }
            any
        }
    }
);

impl WelcomeView {
    fn show_drop(&self, shown: bool) {
        if let Some(cover) = self.ivars().drop_cover.borrow().as_ref() {
            cover.setHidden(!shown);
        }
    }
}

define_class!(
    // A row that lights up under the pointer.
    #[unsafe(super(NSTableRowView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieRecentRow"]
    #[ivars = Cell<bool>]
    struct RecentRow;

    unsafe impl NSObjectProtocol for RecentRow {}

    impl RecentRow {
        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            for area in self.trackingAreas().iter() {
                self.removeTrackingArea(&area);
            }
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    self.bounds(),
                    NSTrackingAreaOptions::MouseEnteredAndExited
                        | NSTrackingAreaOptions::ActiveInKeyWindow
                        | NSTrackingAreaOptions::InVisibleRect,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.set_hovered(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.set_hovered(false);
        }

        #[unsafe(method(setSelected:))]
        fn set_selected(&self, selected: bool) {
            let _: () = unsafe { msg_send![super(self), setSelected: selected] };
            self.setNeedsDisplay(true);
        }

        /// The background below already shows the selection.
        #[unsafe(method(drawSelectionInRect:))]
        fn draw_selection(&self, _dirty: NSRect) {}

        #[unsafe(method(drawBackgroundInRect:))]
        fn draw_background(&self, _dirty: NSRect) {
            let color = if self.isSelected() {
                NSColor::controlAccentColor().colorWithAlphaComponent(0.28)
            } else if self.ivars().get() {
                NSColor::labelColor().colorWithAlphaComponent(0.07)
            } else {
                return;
            };
            let b = self.bounds();
            let shape = rect(ROW_INSET, 1.0, b.size.width - ROW_INSET * 2.0, b.size.height - 2.0);
            color.setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(shape, 10.0, 10.0).fill();
        }
    }
);

impl RecentRow {
    fn set_hovered(&self, hovered: bool) {
        self.ivars().set(hovered);
        self.setNeedsDisplay(true);
    }
}

define_class!(
    // Return opens the selected file and Delete takes it off the list.
    #[unsafe(super(NSTableView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieRecentTable"]
    struct RecentTable;

    unsafe impl NSObjectProtocol for RecentTable {}

    impl RecentTable {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            const RETURN: u16 = 36;
            const ENTER: u16 = 76;
            const DELETE: u16 = 51;
            let action = match event.keyCode() {
                RETURN | ENTER => sel!(openRow:),
                DELETE => sel!(removeRow:),
                _ => {
                    let _: () = unsafe { msg_send![super(self), keyDown: event] };
                    return;
                }
            };
            unsafe { self.sendAction_to(Some(action), self.target().as_deref()) };
        }
    }
);

pub struct WelcomeHandlerIvars {
    items: RefCell<Vec<RecentFile>>,
    on_open: Rc<dyn Fn(PathBuf)>,
    table: RefCell<Option<Retained<NSTableView>>>,
    /// Shown in place of the list when there is nothing in it.
    empty: RefCell<Option<Retained<NSView>>>,
    clear: RefCell<Option<Retained<NSButton>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieWelcomeHandler"]
    #[ivars = WelcomeHandlerIvars]
    pub struct OxieWelcomeHandler;

    unsafe impl NSObjectProtocol for OxieWelcomeHandler {}

    unsafe impl NSControlTextEditingDelegate for OxieWelcomeHandler {}

    unsafe impl NSTableViewDataSource for OxieWelcomeHandler {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn row_count(&self, _tv: &NSTableView) -> isize {
            self.ivars().items.borrow().len() as isize
        }
    }

    unsafe impl NSTableViewDelegate for OxieWelcomeHandler {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn row_view(
            &self,
            _tv: &NSTableView,
            _col: Option<&NSTableColumn>,
            row: isize,
        ) -> Option<Retained<NSView>> {
            let items = self.ivars().items.borrow();
            items.get(row as usize).map(|file| recent_cell(self.mtm(), file))
        }

        #[unsafe(method_id(tableView:rowViewForRow:))]
        fn row_background(&self, _tv: &NSTableView, _row: isize) -> Option<Retained<NSTableRowView>> {
            let this = self.mtm().alloc().set_ivars(Cell::new(false));
            let row: Retained<RecentRow> = unsafe { msg_send![super(this), init] };
            Some(row.into_super())
        }
    }

    impl OxieWelcomeHandler {
        #[unsafe(method(openRow:))]
        fn open_row(&self, _sender: Option<&AnyObject>) {
            if let Some(path) = self.chosen() {
                (self.ivars().on_open)(path);
            }
        }

        #[unsafe(method(showRowInFinder:))]
        fn show_row(&self, _sender: Option<&AnyObject>) {
            if let Some(path) = self.chosen() {
                let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
                NSWorkspace::sharedWorkspace()
                    .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
            }
        }

        #[unsafe(method(removeRow:))]
        fn remove_row(&self, _sender: Option<&AnyObject>) {
            if let Some(path) = self.chosen() {
                recent::forget_recent(&path);
                self.reload();
            }
        }

        #[unsafe(method(clearClicked:))]
        fn clear_clicked(&self, _sender: Option<&AnyObject>) {
            recent::clear_recent();
            self.reload();
        }
    }
);

impl OxieWelcomeHandler {
    /// The clicked file, or the one selected with the keyboard.
    fn chosen(&self) -> Option<PathBuf> {
        let table = self.ivars().table.borrow().clone()?;
        let row = if table.clickedRow() >= 0 { table.clickedRow() } else { table.selectedRow() };
        let items = self.ivars().items.borrow();
        Some(items.get(usize::try_from(row).ok()?)?.path.clone())
    }

    fn reload(&self) {
        let iv = self.ivars();
        *iv.items.borrow_mut() = recent::load_recent();
        let empty = iv.items.borrow().is_empty();
        let table = iv.table.borrow().clone();
        if let Some(table) = table {
            unsafe { table.deselectAll(None) };
            table.reloadData();
        }
        if let Some(view) = iv.empty.borrow().as_ref() {
            view.setHidden(!empty);
        }
        if let Some(button) = iv.clear.borrow().as_ref() {
            button.setHidden(empty);
        }
    }
}

/// "Today", "Yesterday" or a short date.
fn day(seconds: u64) -> String {
    let formatter = NSDateFormatter::new();
    formatter.setDateStyle(NSDateFormatterStyle::MediumStyle);
    formatter.setTimeStyle(NSDateFormatterStyle::NoStyle);
    formatter.setDoesRelativeDateFormatting(true);
    formatter.stringFromDate(&NSDate::dateWithTimeIntervalSince1970(seconds as f64)).to_string()
}

fn recent_cell(mtm: MainThreadMarker, file: &RecentFile) -> Retained<NSView> {
    let cell = NSView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, LIST, ROW_HEIGHT));
    let path = NSString::from_str(&file.path.to_string_lossy());

    // The first page as it last looked in Oxie. The file itself is not read here.
    let cover = recent::cover_path(&file.path).and_then(|p| {
        NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&p.to_string_lossy()))
    });
    let (room_w, room_h) = (36.0, 44.0);
    let slot = rect(ROW_INSET + 10.0, (ROW_HEIGHT - room_h) / 2.0, room_w, room_h);
    let picture = NSImageView::initWithFrame(mtm.alloc(), slot);
    picture.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    if let Some(cover) = cover {
        let size = cover.size();
        let scale = (room_w / size.width.max(1.0)).min(room_h / size.height.max(1.0));
        let (w, h) = (size.width * scale, size.height * scale);
        picture.setFrame(rect(
            slot.origin.x + (room_w - w) / 2.0,
            slot.origin.y + (room_h - h) / 2.0,
            w,
            h,
        ));
        picture.setImage(Some(&cover));
        picture.setWantsLayer(true);
        if let Some(layer) = picture.layer() {
            layer.setCornerRadius(3.0);
            layer.setMasksToBounds(true);
            layer.setBorderWidth(0.5);
            layer.setBorderColor(Some(&NSColor::grayColor().colorWithAlphaComponent(0.5).CGColor()));
        }
    } else {
        picture.setImage(Some(&NSWorkspace::sharedWorkspace().iconForFile(&path)));
    }
    cell.addSubview(&picture);

    let x = slot.origin.x + room_w + 12.0;
    let right = LIST - ROW_INSET - 12.0;
    let name = file.path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let title = label(
        mtm,
        &name,
        (13.0, 0.23),
        &NSColor::labelColor(),
        rect(x, 30.0, right - x - DATE_WIDTH - 8.0, 18.0),
    );
    cell.addSubview(&title);

    let folder = recent::display_parent(&file.path);
    let folder = match folder.rsplit('/').next() {
        Some("~") => "Home",
        Some(last) if !last.is_empty() => last,
        _ => folder.as_str(),
    };
    let place = label(
        mtm,
        folder,
        (11.0, 0.0),
        &NSColor::secondaryLabelColor(),
        rect(x, 13.0, right - x - DATE_WIDTH - 8.0, 15.0),
    );
    cell.addSubview(&place);

    if let Some(opened) = file.opened {
        let date = label(
            mtm,
            &day(opened),
            (11.0, 0.0),
            &NSColor::secondaryLabelColor(),
            rect(right - DATE_WIDTH, (ROW_HEIGHT - 15.0) / 2.0, DATE_WIDTH, 15.0),
        );
        date.setAlignment(NSTextAlignment::Right);
        cell.addSubview(&date);
    }
    cell.setToolTip(Some(&path));
    cell
}

pub struct WelcomeWindow {
    pub window: Retained<NSWindow>,
    handler: Retained<OxieWelcomeHandler>,
}

impl WelcomeWindow {
    pub fn new(mtm: MainThreadMarker, on_open: Rc<dyn Fn(PathBuf)>) -> Self {
        let frame = rect(0.0, 0.0, WIDTH, HEIGHT);
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                frame,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str("Oxie"));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        unsafe { window.setReleasedWhenClosed(false) };

        let handler: Retained<OxieWelcomeHandler> = unsafe {
            let this = mtm.alloc().set_ivars(WelcomeHandlerIvars {
                items: RefCell::new(Vec::new()),
                on_open: Rc::clone(&on_open),
                table: RefCell::new(None),
                empty: RefCell::new(None),
                clear: RefCell::new(None),
            });
            msg_send![super(this), init]
        };
        let root: Retained<WelcomeView> = unsafe {
            let this = mtm.alloc().set_ivars(WelcomeViewIvars {
                on_open,
                drop_cover: RefCell::new(None),
            });
            msg_send![super(this), initWithFrame: frame]
        };
        root.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
        root.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );

        add_start_side(mtm, &root);
        let table = add_recent_side(mtm, &root, &handler);
        let cover = drop_cover(mtm);
        root.addSubview(&cover);
        *root.ivars().drop_cover.borrow_mut() = Some(cover);

        window.setContentView(Some(&root));
        window.setInitialFirstResponder(Some(&table));
        handler.reload();
        window.center();
        Self { window, handler }
    }

    pub fn reload_recent(&self) {
        self.handler.reload();
    }

    pub fn show(&self) {
        self.reload_recent();
        self.window.makeKeyAndOrderFront(None);
    }

    pub fn hide(&self) {
        self.window.orderOut(None);
    }
}

/// The app's icon and name, and the ways to begin.
fn add_start_side(mtm: MainThreadMarker, root: &NSView) {
    let icon_size = 112.0;
    let icon = NSImageView::initWithFrame(
        mtm.alloc(),
        rect((LEFT - icon_size) / 2.0, 262.0, icon_size, icon_size),
    );
    icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    icon.setImage(NSApplication::sharedApplication(mtm).applicationIconImage().as_deref());
    root.addSubview(&icon);

    let centered = |text: &str, font: (f64, f64), color: &NSColor, y: f64, h: f64| {
        let l = label(mtm, text, font, color, rect(12.0, y, LEFT - 24.0, h));
        l.setAlignment(NSTextAlignment::Center);
        root.addSubview(&l);
        l
    };
    centered("Oxie", (28.0, 0.4), &NSColor::labelColor(), 218.0, 36.0);
    centered("Read, mark up and edit PDFs", (12.5, 0.0), &NSColor::secondaryLabelColor(), 198.0, 17.0);

    // Without a target these go to the app, like the menu commands they match.
    let button = |title: &str, symbol: &str, action: Sel, y: f64| {
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(title), None, Some(action), mtm)
        };
        b.setBezelStyle(NSBezelStyle::Push);
        b.setControlSize(NSControlSize::Large);
        apply_capsule_shape(&b);
        // One below the other at the edge, whatever the length of the words.
        b.setImage(sf_symbol_sized(symbol, "", 14.0, 0.23).as_deref());
        b.setImagePosition(NSCellImagePosition::ImageLeading);
        b.setImageHugsTitle(false);
        b.setFrame(rect((LEFT - BUTTON_WIDTH) / 2.0, y, BUTTON_WIDTH, 32.0));
        root.addSubview(&b);
        b
    };
    let open = button("Open PDF…", "doc.text", sel!(openDocument:), 140.0);
    open.setBezelColor(Some(&NSColor::controlAccentColor()));
    button("Open Library", "books.vertical", sel!(showLibrary:), 102.0);
    let hint = centered("Or drop a PDF anywhere here", (11.0, 0.0), &NSColor::tertiaryLabelColor(), 70.0, 15.0);
    hint.setIdentifier(Some(&NSString::from_str(crate::updates::HINT_ID)));
}

fn add_recent_side(
    mtm: MainThreadMarker,
    root: &NSView,
    handler: &Retained<OxieWelcomeHandler>,
) -> Retained<RecentTable> {
    let side = NSVisualEffectView::initWithFrame(mtm.alloc(), rect(LEFT, 0.0, LIST, HEIGHT));
    side.setMaterial(NSVisualEffectMaterial::Sidebar);
    side.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    side.setState(NSVisualEffectState::FollowsWindowActiveState);
    root.addSubview(&side);

    let header = label(
        mtm,
        "Recent",
        (15.0, 0.4),
        &NSColor::labelColor(),
        rect(ROW_INSET + 10.0, HEIGHT - 42.0, 200.0, 20.0),
    );
    side.addSubview(&header);

    let clear = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str("Clear"),
            Some(handler),
            Some(sel!(clearClicked:)),
            mtm,
        )
    };
    clear.setBezelStyle(NSBezelStyle::AccessoryBarAction);
    clear.setToolTip(Some(&NSString::from_str("Empty this list. Your files are not deleted.")));
    clear.setFrame(rect(LIST - ROW_INSET - 62.0, HEIGHT - 43.0, 54.0, 22.0));
    side.addSubview(&clear);

    let list = rect(0.0, 0.0, LIST, HEIGHT - 52.0);
    let scroll = NSScrollView::initWithFrame(mtm.alloc(), list);
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setDrawsBackground(false);
    let table: Retained<RecentTable> = unsafe {
        let this = mtm.alloc().set_ivars(());
        msg_send![super(this), initWithFrame: list]
    };
    table.setHeaderView(None);
    table.setStyle(NSTableViewStyle::Plain);
    table.setSelectionHighlightStyle(NSTableViewSelectionHighlightStyle::Regular);
    table.setBackgroundColor(&NSColor::clearColor());
    table.setRowHeight(ROW_HEIGHT);
    table.setIntercellSpacing(NSSize::new(0.0, 0.0));
    table.setAccessibilityLabel(Some(&NSString::from_str("Recent PDFs")));
    let column = NSTableColumn::initWithIdentifier(mtm.alloc(), &NSString::from_str("recent"));
    column.setWidth(LIST);
    table.addTableColumn(&column);

    let menu = NSMenu::new(mtm);
    let add = |title: &str, action: Sel| {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(""),
            )
        };
        unsafe { item.setTarget(Some(handler)) };
        menu.addItem(&item);
    };
    add("Open", sel!(openRow:));
    add("Show in Finder", sel!(showRowInFinder:));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Remove from Recent", sel!(removeRow:));
    unsafe {
        table.setMenu(Some(&menu));
        table.setTarget(Some(handler));
        table.setAction(Some(sel!(openRow:)));
        table.setDataSource(Some(ProtocolObject::from_ref(&**handler)));
        table.setDelegate(Some(ProtocolObject::from_ref(&**handler)));
    }
    scroll.setDocumentView(Some(&table));
    side.addSubview(&scroll);

    let empty = NSView::initWithFrame(mtm.alloc(), rect(0.0, 170.0, LIST, 110.0));
    let symbol = NSImageView::initWithFrame(mtm.alloc(), rect(0.0, 58.0, LIST, 44.0));
    symbol.setImage(sf_symbol_sized("clock", "", 32.0, 0.0).as_deref());
    symbol.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
    empty.addSubview(&symbol);
    for (text, font, color, y) in [
        ("No Recent PDFs", (14.0, 0.3), NSColor::secondaryLabelColor(), 30.0),
        ("PDFs you open will show up here.", (12.0, 0.0), NSColor::tertiaryLabelColor(), 10.0),
    ] {
        let l = label(mtm, text, font, &color, rect(0.0, y, LIST, 18.0));
        l.setAlignment(NSTextAlignment::Center);
        empty.addSubview(&l);
    }
    side.addSubview(&empty);

    let iv = handler.ivars();
    *iv.table.borrow_mut() = Some(Retained::into_super(table.clone()));
    *iv.empty.borrow_mut() = Some(empty);
    *iv.clear.borrow_mut() = Some(clear);
    table
}

fn drop_cover(mtm: MainThreadMarker) -> Retained<NSBox> {
    let cover = NSBox::initWithFrame(mtm.alloc(), rect(10.0, 10.0, WIDTH - 20.0, HEIGHT - 20.0));
    cover.setBoxType(NSBoxType::Custom);
    cover.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    cover.setCornerRadius(16.0);
    cover.setBorderWidth(3.0);
    cover.setBorderColor(&NSColor::controlAccentColor());
    cover.setFillColor(&NSColor::windowBackgroundColor().colorWithAlphaComponent(0.92));
    let text = label(
        mtm,
        "Drop to Open",
        (22.0, 0.4),
        &NSColor::controlAccentColor(),
        rect(0.0, HEIGHT / 2.0 - 26.0, WIDTH - 20.0, 30.0),
    );
    text.setAlignment(NSTextAlignment::Center);
    if let Some(content) = cover.contentView() {
        content.addSubview(&text);
    }
    cover.setHidden(true);
    cover
}
