//! PDF Studio, the window for making brochures and other designs: first the layouts to choose from, then pages, page and options.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSAutoresizingMaskOptions, NSBackingStoreType, NSBezelStyle,
    NSBezierPath, NSButton, NSColor, NSColorPanel, NSEvent, NSFont, NSGraphicsContext, NSImage, NSMenu, NSMenuItem,
    NSModalResponseOK, NSOpenPanel, NSPopUpButton, NSScrollView, NSSegmentSwitchTracking, NSSegmentedControl, NSStringDrawing,
    NSTextField, NSToolbar, NSToolbarDelegate, NSToolbarDisplayMode, NSToolbarFlexibleSpaceItemIdentifier,
    NSToolbarItem, NSToolbarItemIdentifier, NSTrackingArea, NSTrackingAreaOptions, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectView, NSWindow, NSWindowDelegate, NSWindowStyleMask, NSWindowTabbingMode,
    NSWindowToolbarStyle, NSFontAttributeName, NSForegroundColorAttributeName,
};
use objc2_core_graphics::CGContext;
use objc2_foundation::{
    MainThreadMarker, NSArray, NSDictionary, NSNotification, NSObject, NSPoint, NSRect, NSSize, NSString,
};
use oxie_core::design::{Design, FONTS, PALETTES, Part, Tone, layouts};
use oxie_core::design_check::check;
use oxie_core::design_table::Table;

use crate::design_canvas::{Canvas, Changed, Desk, new_button, text_part};
use crate::design_draw::{Pictures, draw_page, fit_texts, pdf_of, rect};
use crate::design_options::{Asks, Options, WIDTH as OPTIONS};
use crate::design_store;
use crate::glass::sf_symbol_sized;
use crate::saving::{Destination, ask_where_and, tell};

const SIDE: f64 = 188.0;
const CARD: NSSize = NSSize::new(300.0, 264.0);

type Draw = Box<dyn Fn()>;

pub struct CardIvars {
    /// Draws the page in points, from the top left.
    draw: Draw,
    page: NSSize,
    /// The most room for the page.
    room: NSSize,
    title: String,
    about: String,
    chosen: bool,
    hovers: bool,
    hovered: Cell<bool>,
    on_click: Box<dyn Fn()>,
}

define_class!(
    // A small page with its name beneath.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieDesignCard"]
    #[ivars = CardIvars]
    pub struct Card;

    unsafe impl NSObjectProtocol for Card {}

    impl Card {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _e: &NSEvent) {}

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, e: &NSEvent) {
            let p = self.convertPoint_fromView(e.locationInWindow(), None);
            let b = self.bounds().size;
            if p.x >= 0.0 && p.y >= 0.0 && p.x <= b.width && p.y <= b.height {
                (self.ivars().on_click)();
            }
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn pressed(&self) -> bool {
            (self.ivars().on_click)();
            true
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            for area in self.trackingAreas().iter() {
                self.removeTrackingArea(&area);
            }
            let how = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveInKeyWindow
                | NSTrackingAreaOptions::InVisibleRect;
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), self.bounds(), how, Some(self), None)
            };
            self.addTrackingArea(&area);
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _e: &NSEvent) {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            self.paint();
        }
    }
);

impl Card {
    fn new(mtm: MainThreadMarker, frame: NSRect, ivars: CardIvars) -> Retained<Self> {
        let name = NSString::from_str(&ivars.title);
        let this = mtm.alloc().set_ivars(ivars);
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        this.setAccessibilityElement(true);
        // SAFETY: A constant of AppKit.
        this.setAccessibilityRole(Some(unsafe { NSAccessibilityButtonRole }));
        this.setAccessibilityLabel(Some(&name));
        this
    }

    fn paint(&self) {
        let iv = self.ivars();
        let b = self.bounds();
        if iv.hovers && iv.hovered.get() {
            NSColor::labelColor().colorWithAlphaComponent(0.07).setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 12.0, 12.0).fill();
        }
        let top = (b.size.width - iv.room.width) * 0.5;
        let k = (iv.room.width / iv.page.width).min(iv.room.height / iv.page.height);
        let (w, h) = (iv.page.width * k, iv.page.height * k);
        // Those side by side stand in the middle, those beneath each other close together.
        let y = if iv.hovers { top + (iv.room.height - h) * 0.5 } else { top };
        let page = rect((b.size.width - w) * 0.5, y, w, h);
        let Some(context) = NSGraphicsContext::currentContext() else { return };
        NSGraphicsContext::saveGraphicsState_class();
        let cg = context.CGContext();
        CGContext::translate_ctm(Some(&cg), page.origin.x, page.origin.y);
        CGContext::scale_ctm(Some(&cg), k, k);
        (iv.draw)();
        NSGraphicsContext::restoreGraphicsState_class();
        let around = |by: f64| rect(page.origin.x - by, page.origin.y - by, w + by * 2.0, h + by * 2.0);
        let (edge, color) = if iv.chosen { (2.0, NSColor::controlAccentColor()) } else { (0.5, NSColor::separatorColor()) };
        color.setStroke();
        let border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(around(edge), edge, edge);
        border.setLineWidth(edge * 1.5);
        border.stroke();

        let words = |text: &str, y: f64, size: f64, weight: f64, color: &NSColor| {
            let font = NSFont::systemFontOfSize_weight(size, weight);
            // SAFETY: Constants of AppKit, with values of the right types.
            unsafe {
                let keys = [NSFontAttributeName, NSForegroundColorAttributeName];
                let look = NSDictionary::from_slices(&keys, &[&*font as &AnyObject, color as &AnyObject]);
                let text = NSString::from_str(text);
                let wide = text.sizeWithAttributes(Some(&look)).width.min(b.size.width);
                text.drawInRect_withAttributes(rect((b.size.width - wide) * 0.5, y, wide + 1.0, size + 5.0), Some(&look));
            }
        };
        if iv.hovers {
            let y = top + iv.room.height + 12.0;
            words(&iv.title, y, 13.5, 0.4, &NSColor::labelColor());
            words(&iv.about, y + 19.0, 12.0, 0.0, &NSColor::secondaryLabelColor());
        } else {
            let (weight, color) = if iv.chosen { (0.3, NSColor::labelColor()) } else { (0.0, NSColor::secondaryLabelColor()) };
            words(&iv.title, page.origin.y + h + 7.0, 11.5, weight, &color);
        }
    }
}

define_class!(
    // Counts from the top.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieDesignList"]
    struct List;

    impl List {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

struct Views {
    window: Retained<NSWindow>,
    side: Retained<NSVisualEffectView>,
    pages: Retained<NSScrollView>,
    canvas: Retained<Canvas>,
    panel: Retained<NSVisualEffectView>,
    options: Retained<Options>,
    /// The layouts and the designs so far.
    chooser: Retained<NSScrollView>,
    choosing: Retained<NSToolbar>,
    working: Retained<NSToolbar>,
}

pub struct DesignerIvars {
    views: OnceCell<Views>,
    desk: RefCell<Option<Rc<Desk>>>,
    /// The panel has to be made again.
    stale: Cell<bool>,
    /// The design was changed since it was kept.
    unsaved: Cell<bool>,
    /// The page or design whose menu was opened.
    menu_for: RefCell<Vec<PathBuf>>,
    on_open: Box<dyn Fn(PathBuf)>,
}

thread_local! {
    static OPEN: RefCell<Option<Retained<Designer>>> = const { RefCell::new(None) };
}

fn current() -> Option<Retained<Designer>> {
    OPEN.with_borrow(Clone::clone)
}

/// Show what can be made. `on_open` opens a PDF that was exported.
pub fn show(mtm: MainThreadMarker, on_open: Box<dyn Fn(PathBuf)>) {
    let c = current().unwrap_or_else(|| {
        let c = Designer::new(mtm, on_open);
        OPEN.set(Some(c.clone()));
        c
    });
    c.choose();
    c.views().window.makeKeyAndOrderFront(None);
}

/// Whether commands are meant for a design and not for a PDF.
pub fn is_focused() -> bool {
    current().is_some_and(|c| c.views().window.isKeyWindow())
}

/// Keep what is still being typed.
pub fn settle() {
    if let Some(c) = current() {
        c.settle();
    }
}

const ID_ADD: &str = "design.add";
const ID_UNDO: &str = "design.undo";
const ID_LAYOUTS: &str = "design.layouts";
const ID_PREVIEW: &str = "design.preview";
const ID_EXPORT: &str = "design.export";

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieDesigner"]
    #[ivars = DesignerIvars]
    pub struct Designer;

    unsafe impl NSObjectProtocol for Designer {}

    unsafe impl NSWindowDelegate for Designer {
        #[unsafe(method(windowDidResize:))]
        fn resized(&self, _n: &NSNotification) {
            if self.ivars().desk.borrow().is_none() {
                self.lay_out_chooser();
            }
        }

        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _n: &NSNotification) {
            self.settle();
            self.tidy();
            // Nothing would listen to it any more.
            if NSColorPanel::sharedColorPanelExists(self.mtm()) {
                NSColorPanel::sharedColorPanel(self.mtm()).orderOut(None);
            }
            // Nothing of it stays in memory.
            dispatch2::DispatchQueue::main().exec_async(|| drop(OPEN.take()));
        }
    }

    unsafe impl NSToolbarDelegate for Designer {
        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn toolbar_item(&self, _t: &NSToolbar, id: &NSToolbarItemIdentifier, _new: bool) -> Option<Retained<NSToolbarItem>> {
            self.make_item(id)
        }

        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn default_items(&self, t: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            items_of(t)
        }

        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed_items(&self, t: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            items_of(t)
        }
    }

    impl Designer {
        #[unsafe(method(designAdd:))]
        fn add(&self, sender: &NSSegmentedControl) {
            self.add_part(sender.selectedSegment());
        }

        #[unsafe(method(designUndo:))]
        fn undo(&self, _s: Option<&AnyObject>) {
            self.settle();
            if let Some(desk) = self.desk().filter(|d| !d.preview.get()) {
                desk.undo();
            }
        }

        #[unsafe(method(designLayouts:))]
        fn layouts(&self, _s: Option<&AnyObject>) {
            self.settle();
            self.tidy();
            self.choose();
        }

        #[unsafe(method(designPreview:))]
        fn preview(&self, sender: &NSButton) {
            self.settle();
            if let Some(desk) = self.desk() {
                let on = !desk.preview.get();
                desk.preview.set(on);
                desk.put(None);
                sender.setTitle(&NSString::from_str(if on { "Edit" } else { "Preview" }));
                self.lay_out();
                self.refresh();
            }
        }

        #[unsafe(method(designExport:))]
        fn export(&self, _s: Option<&AnyObject>) {
            self.export_pdf();
        }

        /// Designs are always kept, so saving means making the PDF.
        #[unsafe(method(saveDocument:))]
        fn save(&self, _s: Option<&AnyObject>) {
            self.export_pdf();
        }

        #[unsafe(method(designRefresh))]
        fn refresh_soon(&self) {
            self.ivars().stale.set(false);
            self.refresh();
        }

        #[unsafe(method(designKeep))]
        fn keep_now(&self) {
            self.keep();
        }

        #[unsafe(method(designAddPage:))]
        fn add_page(&self, _s: Option<&AnyObject>) {
            self.settle();
            if let Some(desk) = self.desk() {
                desk.page.set(desk.design.borrow().pages.len());
                desk.put(None);
                desk.edit(Design::add_page);
            }
        }

        #[unsafe(method(designPage:))]
        fn page_command(&self, sender: &NSMenuItem) {
            // Four commands for each page.
            let (page, what) = (sender.tag() as usize / 4, sender.tag() % 4);
            self.settle();
            let Some(desk) = self.desk() else { return };
            desk.put(None);
            desk.page.set(match what {
                0 => page + 1,
                1 => page - 1,
                2 => page + 1,
                _ => page.saturating_sub(1),
            });
            desk.edit(|d| match what {
                0 => d.duplicate_page(page),
                1 => d.swap_pages(page, page - 1),
                2 => d.swap_pages(page, page + 1),
                _ => d.remove_page(page),
            });
        }

        #[unsafe(method(designTrash:))]
        fn trash(&self, sender: &NSMenuItem) {
            let folder = self.ivars().menu_for.borrow().get(sender.tag() as usize).cloned();
            if folder.is_some_and(|f| design_store::discard(&f)) {
                self.fill_chooser();
            }
        }
    }
);

fn items_of(toolbar: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
    if toolbar.identifier().to_string() != "design.working" {
        return NSArray::new();
    }
    // SAFETY: A constant of AppKit.
    let space = unsafe { NSToolbarFlexibleSpaceItemIdentifier };
    let [add, undo, layouts, preview, export] =
        [ID_ADD, ID_UNDO, ID_LAYOUTS, ID_PREVIEW, ID_EXPORT].map(NSString::from_str);
    NSArray::from_slice(&[space, &add, space, &undo, &layouts, &preview, &export])
}

impl Designer {
    fn new(mtm: MainThreadMarker, on_open: Box<dyn Fn(PathBuf)>) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(DesignerIvars {
            views: OnceCell::new(),
            desk: RefCell::default(),
            stale: Cell::new(false),
            unsaved: Cell::new(false),
            menu_for: RefCell::default(),
            on_open,
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let views = this.build();
        assert!(this.ivars().views.set(views).is_ok());
        // Only now, as setting it up resizes it.
        this.views().window.setDelegate(Some(ProtocolObject::from_ref(&*this)));
        this
    }

    fn views(&self) -> &Views {
        self.ivars().views.get().expect("made with the designer")
    }

    fn desk(&self) -> Option<Rc<Desk>> {
        self.ivars().desk.borrow().clone()
    }

    fn settle(&self) {
        let v = self.views();
        v.canvas.end_typing();
        // A name or an address that is still being typed counts as well.
        v.window.makeFirstResponder(None);
        self.keep();
    }

    /// Nothing can be undone after this.
    fn tidy(&self) {
        if let Some(desk) = self.desk() {
            design_store::tidy(&desk.folder(), &desk.design.borrow());
        }
    }

    fn build(&self) -> Views {
        use NSAutoresizingMaskOptions as Mask;
        let mtm = self.mtm();
        let room = objc2_app_kit::NSScreen::mainScreen(mtm).map_or(NSSize::new(1280.0, 800.0), |s| s.visibleFrame().size);
        let (w, h) = ((room.width * 0.84).clamp(980.0, 1400.0), (room.height * 0.88).clamp(640.0, 960.0));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                rect(0.0, 0.0, w, h),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        window.setTabbingMode(NSWindowTabbingMode::Disallowed);
        window.setMinSize(NSSize::new(940.0, 660.0));
        unsafe { window.setReleasedWhenClosed(false) };
        let root = window.contentView().expect("a window has a content view");

        let backed = |frame: NSRect, mask: Mask| {
            let v = NSVisualEffectView::initWithFrame(mtm.alloc(), frame);
            v.setMaterial(NSVisualEffectMaterial::Sidebar);
            v.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            v.setAutoresizingMask(mask);
            root.addSubview(&v);
            v
        };
        let scroll = |frame: NSRect, parent: &NSView| {
            let s = NSScrollView::initWithFrame(mtm.alloc(), frame);
            s.setHasVerticalScroller(true);
            s.setAutohidesScrollers(true);
            s.setDrawsBackground(false);
            s.setAutoresizingMask(Mask::ViewWidthSizable | Mask::ViewHeightSizable);
            parent.addSubview(&s);
            s
        };
        let side = backed(rect(0.0, 0.0, SIDE, h), Mask::ViewHeightSizable);
        let pages = scroll(rect(0.0, 0.0, SIDE, h), &side);
        let panel = backed(rect(w - OPTIONS, 0.0, OPTIONS, h), Mask::ViewMinXMargin | Mask::ViewHeightSizable);
        let options = Options::new(mtm, rect(0.0, 0.0, OPTIONS, h));
        scroll(rect(0.0, 0.0, OPTIONS, h), &panel).setDocumentView(Some(&options));

        // SAFETY: These views live only as long as the designer, which is on the main thread.
        let this = std::ptr::from_ref(self);
        let canvas = Canvas::new(
            mtm,
            rect(SIDE, 0.0, w - SIDE - OPTIONS, h),
            Box::new(move || unsafe { &*this }.choose_picture()),
        );
        canvas.setAutoresizingMask(Mask::ViewWidthSizable | Mask::ViewHeightSizable);
        root.addSubview(&canvas);
        let chooser = scroll(rect(0.0, 0.0, w, h), &root);

        let toolbar = |id: &str| {
            let t = NSToolbar::initWithIdentifier(mtm.alloc(), &NSString::from_str(id));
            t.setDelegate(Some(ProtocolObject::from_ref(self)));
            t.setDisplayMode(NSToolbarDisplayMode::IconOnly);
            t.setAllowsUserCustomization(false);
            t.setCenteredItemIdentifiers(&objc2_foundation::NSSet::from_retained_slice(&[NSString::from_str(ID_ADD)]));
            t
        };
        let (choosing, working) = (toolbar("design.choosing"), toolbar("design.working"));
        window.setToolbar(Some(&choosing));
        window.center();
        Views { window, side, pages, canvas, panel, options, chooser, choosing, working }
    }

    fn make_item(&self, id: &NSToolbarItemIdentifier) -> Option<Retained<NSToolbarItem>> {
        let mtm = self.mtm();
        let item = NSToolbarItem::initWithItemIdentifier(mtm.alloc(), id);
        let button = |title: &str, action: Sel| {
            // SAFETY: The designer has these actions, and outlives its toolbar.
            let b = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(self), Some(action), mtm) };
            b.setBezelStyle(NSBezelStyle::Toolbar);
            b
        };
        let name = match id.to_string().as_str() {
            ID_ADD => {
                let parts = [
                    ("Text", "character.textbox"),
                    ("Picture", "photo"),
                    ("Shape", "square.on.circle"),
                    ("Table", "tablecells"),
                    ("Button", "button.horizontal"),
                    ("QR Code", "qrcode"),
                ];
                let labels: Vec<_> = parts.iter().map(|p| NSString::from_str(p.0)).collect();
                // SAFETY: The designer has this action, and outlives its toolbar.
                let s = unsafe {
                    NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                        &NSArray::from_retained_slice(&labels),
                        NSSegmentSwitchTracking::Momentary,
                        Some(self),
                        Some(sel!(designAdd:)),
                        mtm,
                    )
                };
                for (i, (name, symbol)) in parts.iter().enumerate() {
                    s.setImage_forSegment(sf_symbol_sized(symbol, name, 13.0, 0.0).as_deref(), i as isize);
                    s.setToolTip_forSegment(Some(&NSString::from_str(&format!("Add {}", if *name == "QR Code" { "QR code".into() } else { name.to_lowercase() }))), i as isize);
                }
                item.setView(Some(&s));
                "Add"
            }
            ID_UNDO => {
                item.setImage(sf_symbol_sized("arrow.uturn.backward", "Undo", 14.0, 0.0).as_deref());
                item.setBordered(true);
                item.setAutovalidates(false);
                item.setEnabled(false);
                // SAFETY: As above.
                unsafe {
                    item.setTarget(Some(self));
                    item.setAction(Some(sel!(designUndo:)));
                }
                "Undo"
            }
            ID_LAYOUTS => {
                item.setView(Some(&button("Layouts", sel!(designLayouts:))));
                "Layouts and your designs"
            }
            ID_PREVIEW => {
                item.setView(Some(&button("Preview", sel!(designPreview:))));
                "Show it without lines and tools"
            }
            ID_EXPORT => {
                item.setTitle(&NSString::from_str("Export PDF"));
                item.setBordered(true);
                item.setAutovalidates(false);
                // SAFETY: As above. The style is new in macOS 26, where 1 is the prominent one.
                unsafe {
                    item.setTarget(Some(self));
                    item.setAction(Some(sel!(designExport:)));
                    let can: bool = msg_send![&item, respondsToSelector: sel!(setStyle:)];
                    if can {
                        let _: () = msg_send![&item, setStyle: 1_isize];
                    }
                }
                "Export as a PDF (⌘S)"
            }
            _ => return None,
        };
        item.setLabel(&NSString::from_str(name));
        item.setToolTip(Some(&NSString::from_str(name)));
        Some(item)
    }

    /// Show the layouts and the designs so far.
    fn choose(&self) {
        self.settle();
        self.ivars().desk.replace(None);
        let v = self.views();
        v.window.setTitle(&NSString::from_str("PDF Studio"));
        v.window.setSubtitle(&NSString::from_str("Choose a layout"));
        v.window.setToolbar(Some(&v.choosing));
        self.fill_chooser();
        self.lay_out();
    }

    fn fill_chooser(&self) {
        let mtm = self.mtm();
        let list: Retained<List> = unsafe { msg_send![mtm.alloc::<List>(), initWithFrame: NSRect::ZERO] };
        let heading = |text: &str| {
            let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
            l.setFont(Some(&NSFont::systemFontOfSize_weight(20.0, 0.4)));
            list.addSubview(&l);
        };
        let this = std::ptr::from_ref(self);
        let card = |design: Design, about: String, folder: Option<PathBuf>| {
            let mut design = design;
            fit_texts(&mut design);
            let page = NSSize::new(design.width, design.height);
            let title = if folder.is_some() { design.title.clone() } else { design.layout.clone() };
            let pictures = Pictures::in_folder(folder.clone().unwrap_or_default());
            let design = Rc::new(design);
            let shown = design.clone();
            let card = Card::new(mtm, NSRect::new(NSPoint::ZERO, CARD), CardIvars {
                draw: Box::new(move || draw_page(&shown, 0, &pictures, None)),
                page,
                room: NSSize::new(CARD.width - 28.0, CARD.height - 68.0),
                title,
                about,
                chosen: false,
                hovers: true,
                hovered: Cell::new(false),
                on_click: Box::new(move || {
                    // SAFETY: The card is in the window of the designer.
                    let this = unsafe { &*this };
                    if let Some(folder) = folder.clone().or_else(design_store::new_folder) {
                        this.open((*design).clone(), folder);
                    }
                }),
            });
            list.addSubview(&card);
            card
        };
        let kept = design_store::all();
        if !kept.is_empty() {
            heading("Your Designs");
        }
        let mut folders = Vec::new();
        for k in kept {
            folders.push(k.folder.clone());
            let about = k.design.layout.clone();
            let card = card(k.design, about, Some(k.folder));
            let menu = NSMenu::new(mtm);
            let item = command(mtm, "Move to Trash", sel!(designTrash:), folders.len() as isize - 1, self);
            menu.addItem(&item);
            // SAFETY: The menu is of the right type.
            unsafe { card.setMenu(Some(&menu)) };
        }
        self.ivars().menu_for.replace(folders);
        heading("Layouts");
        // Letter paper is 612 points wide, A4 is narrower.
        let letter = objc2_app_kit::NSPrintInfo::sharedPrintInfo().paperSize().width > 600.0;
        for (design, about) in layouts(letter) {
            card(design, about.into(), None);
        }
        self.views().chooser.setDocumentView(Some(&list));
        self.lay_out_chooser();
        list.scrollPoint(NSPoint::ZERO);
    }

    /// Cards in rows, under their headings.
    fn lay_out_chooser(&self) {
        let v = self.views();
        let Some(list) = v.chooser.documentView() else { return };
        let room = v.chooser.contentSize();
        let gap = 16.0;
        let columns = (((room.width - 60.0) / (CARD.width + gap)) as usize).clamp(1, 4);
        let left = (room.width - columns as f64 * (CARD.width + gap) + gap) * 0.5;
        let (mut y, mut column) = (26.0, 0);
        for part in list.subviews().iter() {
            if part.downcast_ref::<Card>().is_some() {
                part.setFrameOrigin(NSPoint::new(left + column as f64 * (CARD.width + gap), y));
                column += 1;
                if column == columns {
                    (column, y) = (0, y + CARD.height + gap);
                }
            } else {
                if column > 0 {
                    (column, y) = (0, y + CARD.height + gap);
                }
                part.setFrame(rect(left + 14.0, y, 400.0, 26.0));
                y += 36.0;
            }
        }
        if column > 0 {
            y += CARD.height + gap;
        }
        list.setFrameSize(NSSize::new(room.width, y.max(room.height)));
    }

    fn open(&self, design: Design, folder: PathBuf) {
        let this = std::ptr::from_ref(self);
        // SAFETY: The desk is only used by views of the designer.
        let told = Box::new(move |changed| unsafe { &*this }.changed(changed));
        let desk = Rc::new(Desk::new(design, folder, told));
        self.ivars().desk.replace(Some(desk.clone()));
        let v = self.views();
        v.window.setToolbar(Some(&v.working));
        self.lay_out();
        v.canvas.show(desk);
        self.refresh();
        v.canvas.take_focus();
    }

    /// Show the views that belong to what is being done.
    fn lay_out(&self) {
        let v = self.views();
        let desk = self.desk();
        let (working, preview) = (desk.is_some(), desk.is_some_and(|d| d.preview.get()));
        let size = v.window.contentView().map_or(NSSize::ZERO, |c| c.bounds().size);
        v.chooser.setHidden(working);
        v.canvas.setHidden(!working);
        v.side.setHidden(!working);
        v.panel.setHidden(!working || preview);
        let (left, right) = (SIDE, if preview { 0.0 } else { OPTIONS });
        v.canvas.setFrame(rect(left, 0.0, size.width - left - right, size.height));
        v.chooser.setFrame(rect(0.0, 0.0, size.width, size.height));
    }

    fn changed(&self, changed: Changed) {
        self.views().canvas.refresh();
        if changed != Changed::Selection {
            self.save_soon();
        }
        if changed == Changed::Along {
            // Making the panel again would take the control away.
            if let Some(desk) = self.desk() {
                self.show_pages(&desk);
            }
            return;
        }
        // The control that led to this may be about to be replaced.
        if !self.ivars().stale.replace(true) {
            let none: Option<&AnyObject> = None;
            // SAFETY: The designer has this method, and is kept until it has run.
            let _: () = unsafe { msg_send![self, performSelector: sel!(designRefresh), withObject: none, afterDelay: 0.0_f64] };
        }
    }

    /// Keep the design once nothing changes for a moment.
    fn save_soon(&self) {
        self.ivars().unsaved.set(true);
        let none: Option<&AnyObject> = None;
        // SAFETY: The designer has this method, and is kept until it has run.
        unsafe {
            let _: () = msg_send![
                objc2::class!(NSObject),
                cancelPreviousPerformRequestsWithTarget: self,
                selector: sel!(designKeep),
                object: none
            ];
            let _: () = msg_send![self, performSelector: sel!(designKeep), withObject: none, afterDelay: 0.3_f64];
        }
    }

    fn keep(&self) {
        let Some(desk) = self.desk().filter(|_| self.ivars().unsaved.take()) else { return };
        let design = desk.design.borrow();
        if !design_store::save(&desk.folder(), &design) {
            tracing::warn!("Could not keep the design");
        }
        // What is chosen here is there for the next design as well.
        let before = design_store::brand();
        let mut brand = before.clone();
        if design.palette >= PALETTES.len() {
            brand.colors = design.own.colors;
        }
        if design.fonts >= FONTS.len() {
            brand.fonts.clone_from(&design.own.fonts);
        }
        if brand != before {
            design_store::save_brand(&brand);
        }
    }

    fn refresh(&self) {
        let Some(desk) = self.desk() else { return };
        let v = self.views();
        {
            let d = desk.design.borrow();
            let mm = |points: f64| (points * 25.4 / 72.0).round();
            v.window.setTitle(&NSString::from_str(&d.title));
            v.window.setSubtitle(&NSString::from_str(&format!("{} · {} × {} mm", d.layout, mm(d.width), mm(d.height))));
        }
        let this = std::ptr::from_ref(self);
        // SAFETY: The panel is in the window of the designer.
        v.options.show(&desk, &Asks { replace_picture: Rc::new(move || unsafe { &*this }.choose_picture()) });
        self.show_pages(&desk);
        v.canvas.refresh();
        for item in v.working.items().iter() {
            match item.itemIdentifier().to_string().as_str() {
                ID_UNDO => item.setEnabled(desk.can_undo() && !desk.preview.get()),
                ID_PREVIEW => {
                    if let Some(b) = item.view().and_then(|v| v.downcast::<NSButton>().ok()) {
                        b.setTitle(&NSString::from_str(if desk.preview.get() { "Edit" } else { "Preview" }));
                    }
                }
                ID_ADD => {
                    if let Some(s) = item.view().and_then(|v| v.downcast::<NSSegmentedControl>().ok()) {
                        s.setEnabled(!desk.preview.get());
                    }
                }
                _ => {}
            }
        }
    }

    fn show_pages(&self, desk: &Rc<Desk>) {
        let mtm = self.mtm();
        let list: Retained<List> = unsafe { msg_send![mtm.alloc::<List>(), initWithFrame: NSRect::ZERO] };
        let d = desk.design.borrow();
        let wide = SIDE - 24.0;
        let room = NSSize::new(wide - 12.0, 200.0);
        let tall = (room.width * d.height / d.width).min(room.height);
        let mut y = 12.0;
        let count = d.pages.len();
        for (i, page) in d.pages.iter().enumerate() {
            let (shown, clicked) = (desk.clone(), desk.clone());
            let canvas = self.views().canvas.clone();
            let card = Card::new(mtm, rect(12.0, y, wide, tall + 34.0), CardIvars {
                draw: Box::new(move || {
                    let d = shown.design.borrow();
                    if i < d.pages.len() {
                        draw_page(&d, i, &shown.pictures, None);
                    }
                }),
                page: NSSize::new(d.width, d.height),
                room,
                title: page.name.clone(),
                about: String::new(),
                chosen: i == desk.page.get(),
                hovers: false,
                hovered: Cell::new(false),
                on_click: Box::new(move || {
                    canvas.end_typing();
                    clicked.show_page(i);
                    canvas.take_focus();
                }),
            });
            // A folded sheet has two sides, and that is that.
            if d.folds.is_empty() {
                let menu = NSMenu::new(mtm);
                let commands = [
                    ("Duplicate", true),
                    ("Move Up", i > 0),
                    ("Move Down", i + 1 < count),
                    ("Delete", count > 1),
                ];
                for (what, (title, _)) in commands.iter().enumerate().filter(|(_, c)| c.1) {
                    menu.addItem(&command(mtm, title, sel!(designPage:), (i * 4 + what) as isize, self));
                }
                // SAFETY: The menu is of the right type.
                unsafe { card.setMenu(Some(&menu)) };
            }
            list.addSubview(&card);
            y += tall + 40.0;
        }
        if d.folds.is_empty() {
            // SAFETY: The designer has this action, and holds the button.
            let add = unsafe {
                NSButton::buttonWithTitle_target_action(&NSString::from_str("Add Page"), Some(self), Some(sel!(designAddPage:)), mtm)
            };
            add.setBezelStyle(NSBezelStyle::Push);
            add.setFrame(rect(14.0, y + 2.0, wide - 4.0, 28.0));
            list.addSubview(&add);
            y += 40.0;
        }
        let scroll = &self.views().pages;
        let at = scroll.documentVisibleRect().origin;
        list.setFrameSize(NSSize::new(SIDE, y.max(scroll.contentSize().height)));
        scroll.setDocumentView(Some(&list));
        list.scrollPoint(at);
    }

    fn add_part(&self, which: isize) {
        self.settle();
        let Some(desk) = self.desk() else { return };
        let v = self.views();
        v.canvas.take_focus();
        let wide = desk.design.borrow().width;
        match which {
            0 => {
                desk.add_part(text_part("New text", Tone::Dark), (wide * 0.35).max(120.0), 20.0);
                v.canvas.type_in();
            }
            1 => {
                // A new one, not another for the selected frame.
                desk.select(None);
                self.choose_picture();
            }
            2 => desk.add_part(Part::Shape { tone: Tone::Accent, round: false }, 140.0, 90.0),
            3 => {
                desk.add_table(Table::empty(4, 3));
                v.canvas.type_in();
            }
            4 => desk.add_part(new_button(), 130.0, 31.0),
            // 2.5 cm is easy to scan.
            5 => desk.add_part(Part::Code { address: String::new() }, 71.0, 71.0),
            _ => {}
        }
    }

    /// Ask for a picture, for the selected frame if there is one.
    fn choose_picture(&self) {
        let Some(desk) = self.desk() else { return };
        let window = &self.views().window;
        if window.attachedSheet().is_some() {
            return;
        }
        let panel = NSOpenPanel::openPanel(self.mtm());
        panel.setCanChooseDirectories(false);
        let kinds = ["png", "jpg", "jpeg", "heic", "tiff", "tif", "webp", "bmp", "gif"].map(NSString::from_str);
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&kinds)));
        let (chosen, over) = (panel.clone(), window.clone());
        let answered = block2::RcBlock::new(move |answer| {
            if answer != NSModalResponseOK {
                return;
            }
            chosen.orderOut(None);
            let image = chosen.URL().and_then(|url| NSImage::initWithContentsOfURL(NSImage::alloc(), &url));
            if !image.is_some_and(|image| desk.use_picture(&image, None)) {
                tell(&over, "The picture could not be opened", "Try a PNG or JPEG file.");
            }
        });
        panel.beginSheetModalForWindow_completionHandler(window, &answered);
    }

    fn export_pdf(&self) {
        self.settle();
        let Some(desk) = self.desk() else { return };
        let window = self.views().window.clone();
        let name = format!("{}.pdf", desk.design.borrow().title.replace(['/', ':'], "-"));
        let this = std::ptr::from_ref(self);
        let mtm = self.mtm();
        let more = NSView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, 420.0, 48.0));
        let label = NSTextField::labelWithString(&NSString::from_str("Made for:"), mtm);
        label.setFrame(rect(30.0, 15.0, 66.0, 17.0));
        let purpose = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), rect(96.0, 10.0, 296.0, 26.0), false);
        for title in ["Screen and Email", "Print Shop, with Bleed and Crop Marks"] {
            purpose.addItemWithTitle(&NSString::from_str(title));
        }
        let count: usize =
            check(&desk.design.borrow(), |file| desk.pictures.pixels(file)).iter().map(|f| f.places.len()).sum();
        if count > 0 {
            let title = format!("{count} {} to look at first, under Before You Export", if count == 1 { "thing" } else { "things" });
            let note = NSTextField::labelWithString(&NSString::from_str(&title), mtm);
            note.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            note.setTextColor(Some(&NSColor::secondaryLabelColor()));
            note.setFrame(rect(98.0, 8.0, 310.0, 15.0));
            more.addSubview(&note);
            // Above the note.
            more.setFrameSize(NSSize::new(420.0, 66.0));
            label.setFrameOrigin(NSPoint::new(30.0, 34.0));
            purpose.setFrameOrigin(NSPoint::new(96.0, 29.0));
        }
        more.addSubview(&label);
        more.addSubview(&purpose);
        ask_where_and(&window.clone(), &Destination::pdf(&name), Some(&more), move |path| {
            let Some(path) = path else { return };
            let bytes = pdf_of(&desk.design.borrow(), &desk.pictures, purpose.indexOfSelectedItem() == 1);
            let written = match bytes {
                Some(bytes) => write_whole(&path, &bytes).map_err(|e| e.to_string()),
                None => Err("The PDF could not be made.".to_string()),
            };
            match written {
                // SAFETY: The sheet was on the window of the designer, which is still open.
                Ok(()) => (unsafe { &*this }.ivars().on_open)(path),
                Err(e) => tell(&window, "The PDF Was Not Saved", &e),
            }
        });
    }
}

/// Write next to the file first, so that an older one stays whole if this fails.
fn write_whole(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    let part = path.with_file_name(name);
    let written = std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

fn command(mtm: MainThreadMarker, title: &str, action: Sel, tag: isize, target: &Designer) -> Retained<NSMenuItem> {
    let none = NSString::from_str("");
    // SAFETY: The designer has these actions.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), &NSString::from_str(title), Some(action), &none)
    };
    unsafe { item.setTarget(Some(target)) };
    item.setTag(tag);
    item
}
