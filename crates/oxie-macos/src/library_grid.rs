//! The covers (or rows) that show a library's PDFs.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAccessibility, NSBezierPath, NSCollectionView, NSCollectionViewItem, NSColor,
    NSCompositingOperation, NSDragOperation, NSDraggingInfo, NSEvent, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSImage, NSLineBreakMode, NSMenu, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    NSAttributedStringNSExtendedStringDrawing as _, NSStringDrawingOptions, NSTextAlignment, NSView,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSIndexPath, NSObjectProtocol, NSPoint, NSRect, NSSet, NSSize,
    NSString,
};

use crate::glass::sf_symbol_tinted;
use crate::library::Progress;
use crate::library_scan::FileState;

pub const COVER_ITEM: NSSize = NSSize::new(152.0, 240.0);
pub const ROW_HEIGHT: f64 = 58.0;
const COVER_AREA: NSSize = NSSize::new(128.0, 168.0);

pub struct Card {
    pub path: PathBuf,
    pub title: String,
    pub author: String,
    pub place: String,
    pub pages: u32,
    pub progress: Progress,
    pub favorite: bool,
    pub offline: bool,
    pub state: Option<FileState>,
    /// Its place in a series.
    pub number: Option<usize>,
    pub cover: Option<Retained<NSImage>>,
}

impl Card {
    fn status(&self) -> String {
        match (self.state, self.progress) {
            (_, _) if self.offline => "In iCloud".into(),
            (Some(FileState::Locked), _) => "Password needed".into(),
            (Some(FileState::Damaged), _) => "Can’t be read".into(),
            (None, _) => String::new(),
            (_, Progress::Finished) => "Finished".into(),
            (_, Progress::Reading(page)) => format!("Page {page} of {}", self.pages),
            (_, Progress::New) if self.pages == 1 => "1 page".into(),
            (_, Progress::New) => format!("{} pages", self.pages),
        }
    }

    fn fraction(&self) -> Option<f64> {
        match self.progress {
            Progress::Reading(page) => Some(f64::from(page) / f64::from(self.pages.max(1))),
            _ => None,
        }
    }
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w.max(0.0), h.max(0.0)))
}

struct Style<'a> {
    size: f64,
    weight: f64,
    color: &'a NSColor,
    align: NSTextAlignment,
    lines: u32,
}

/// Returns the height the text took.
fn draw_text(text: &str, area: NSRect, style: &Style) -> f64 {
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setAlignment(style.align);
    // Several lines wrap, and the last one is cut short by the drawing option below.
    paragraph.setLineBreakMode(if style.lines > 1 {
        NSLineBreakMode::ByWordWrapping
    } else {
        NSLineBreakMode::ByTruncatingTail
    });
    let font = NSFont::systemFontOfSize_weight(style.size, style.weight);
    let keys = unsafe {
        [NSFontAttributeName, NSForegroundColorAttributeName, NSParagraphStyleAttributeName]
    };
    let values: [&AnyObject; 3] = [&font, style.color, &paragraph];
    let attributes = NSDictionary::from_slices(&keys, &values);
    let string = unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(text), &attributes) };
    let options =
        NSStringDrawingOptions::UsesLineFragmentOrigin | NSStringDrawingOptions::TruncatesLastVisibleLine;
    string.drawWithRect_options_context(area, options, None);
    string.boundingRectWithSize_options_context(area.size, options, None).size.height.ceil()
}

fn rounded(area: NSRect, radius: f64, color: &NSColor) {
    color.setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(area, radius, radius).fill();
}

fn draw_symbol(name: &str, center: NSPoint, size: f64, color: &NSColor) {
    if let Some(image) = sf_symbol_tinted(name, "", size, 0.3, color) {
        let s = image.size();
        draw_image(&image, rect(center.x - s.width / 2.0, center.y - s.height / 2.0, s.width, s.height));
    }
}

fn draw_image(image: &NSImage, area: NSRect) {
    unsafe {
        image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            area,
            NSRect::ZERO,
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        );
    }
}

/// Fits the cover in `room`, standing on its lower edge. Returns where it went.
fn draw_cover(card: &Card, room: NSRect) -> NSRect {
    let size = card.cover.as_ref().map_or(NSSize::new(210.0, 297.0), |c| c.size());
    let scale = (room.size.width / size.width.max(1.0)).min(room.size.height / size.height.max(1.0));
    let (w, h) = ((size.width * scale).round(), (size.height * scale).round());
    let area = rect(
        (room.origin.x + (room.size.width - w) / 2.0).round(),
        room.origin.y + room.size.height - h,
        w,
        h,
    );
    if let Some(cover) = &card.cover {
        draw_image(cover, area);
    } else {
        NSColor::quaternaryLabelColor().setFill();
        NSBezierPath::fillRect(area);
        let symbol = match card.state {
            _ if card.offline => "icloud",
            Some(FileState::Locked) => "lock.fill",
            Some(FileState::Damaged) => "exclamationmark.triangle",
            _ => "doc.text",
        };
        let middle = NSPoint::new(area.origin.x + w / 2.0, area.origin.y + h / 2.0);
        draw_symbol(symbol, middle, (h * 0.2).min(26.0), &NSColor::secondaryLabelColor());
    }
    NSColor::grayColor().colorWithAlphaComponent(0.45).setStroke();
    let edge = NSBezierPath::bezierPathWithRect(rect(area.origin.x + 0.25, area.origin.y + 0.25, w - 0.5, h - 0.5));
    edge.setLineWidth(0.5);
    edge.stroke();
    area
}

fn draw_bar(area: NSRect, fraction: f64) {
    let r = area.size.height / 2.0;
    rounded(area, r, &NSColor::grayColor().colorWithAlphaComponent(0.35));
    let done = rect(area.origin.x, area.origin.y, (area.size.width * fraction).max(area.size.height), area.size.height);
    rounded(done, r, &NSColor::controlAccentColor());
}

#[derive(Default)]
pub struct CellIvars {
    card: RefCell<Option<Card>>,
    selected: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieLibraryCell"]
    #[ivars = CellIvars]
    pub struct LibraryCell;

    unsafe impl NSObjectProtocol for LibraryCell {}

    impl LibraryCell {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            if let Some(card) = self.ivars().card.borrow().as_ref() {
                let b = self.bounds();
                // Rows are wide and low, covers are narrow and tall.
                if b.size.width > b.size.height * 2.0 {
                    draw_row(card, b, self.ivars().selected.get());
                } else {
                    draw_tile(card, b, self.ivars().selected.get());
                }
            }
        }
    }
);

fn draw_tile(card: &Card, b: NSRect, selected: bool) {
    if selected {
        rounded(b, 10.0, &NSColor::controlAccentColor().colorWithAlphaComponent(0.25));
    }
    let room = rect((b.size.width - COVER_AREA.width) / 2.0, 8.0, COVER_AREA.width, COVER_AREA.height);
    let cover = draw_cover(card, room);
    let (left, top) = (cover.origin.x, cover.origin.y);
    let (right, bottom) = (left + cover.size.width, top + cover.size.height);
    if let Some(fraction) = card.fraction() {
        let bar = rect(left + 6.0, bottom - 10.0, cover.size.width - 12.0, 4.0);
        rounded(rect(left, bottom - 16.0, cover.size.width, 16.0), 0.0, &NSColor::blackColor().colorWithAlphaComponent(0.45));
        draw_bar(bar, fraction);
    }
    let badge = |x: f64, y: f64, symbol: &str, color: &NSColor| {
        rounded(rect(x - 10.0, y - 10.0, 20.0, 20.0), 10.0, color);
        draw_symbol(symbol, NSPoint::new(x, y), 10.0, &NSColor::whiteColor());
    };
    if card.progress == Progress::Finished {
        badge(right - 13.0, bottom - 13.0, "checkmark", &NSColor::systemGreenColor());
    }
    if card.favorite {
        badge(right - 13.0, top + 13.0, "star.fill", &NSColor::systemOrangeColor());
    }
    if let Some(number) = card.number {
        rounded(rect(left + 4.0, top + 4.0, 24.0, 18.0), 9.0, &NSColor::blackColor().colorWithAlphaComponent(0.65));
        let style = Style { size: 11.0, weight: 0.4, color: &NSColor::whiteColor(), align: NSTextAlignment::Center, lines: 1 };
        draw_text(&number.to_string(), rect(left + 4.0, top + 6.0, 24.0, 14.0), &style);
    }
    let text = |s: &str, y: f64, h: f64, size: f64, weight: f64, color: &NSColor, lines: u32| {
        let style = Style { size, weight, color, align: NSTextAlignment::Center, lines };
        draw_text(s, rect(6.0, y, b.size.width - 12.0, h), &style)
    };
    let used = text(&card.title, 182.0, 32.0, 12.0, 0.23, &NSColor::labelColor(), 2);
    text(&card.status(), 184.0 + used.min(32.0), 15.0, 11.0, 0.0, &NSColor::secondaryLabelColor(), 1);
}

fn draw_row(card: &Card, b: NSRect, selected: bool) {
    if selected {
        rounded(b, 8.0, &NSColor::controlAccentColor().colorWithAlphaComponent(0.25));
    }
    let (w, h) = (b.size.width, b.size.height);
    let mut x = 10.0;
    let secondary = NSColor::secondaryLabelColor();
    let primary = NSColor::labelColor();
    if let Some(number) = card.number {
        let style = Style { size: 12.0, weight: 0.23, color: &secondary, align: NSTextAlignment::Right, lines: 1 };
        draw_text(&number.to_string(), rect(x - 4.0, h / 2.0 - 8.0, 24.0, 16.0), &style);
        x += 30.0;
    }
    draw_cover(card, rect(x, 7.0, 34.0, h - 14.0));
    x += 46.0;
    let end = w - 12.0;
    let status = 116.0;
    let room = end - status - 26.0 - x;
    let plain = |size, weight, color| Style { size, weight, color, align: NSTextAlignment::Left, lines: 1 };
    draw_text(&card.title, rect(x, 11.0, room, 18.0), &plain(13.0, 0.23, &primary));
    let detail = if card.author.is_empty() { card.place.clone() } else { format!("{}  ·  {}", card.author, card.place) };
    draw_text(&detail, rect(x, 31.0, room, 15.0), &plain(11.0, 0.0, &secondary));
    if card.favorite {
        draw_symbol("star.fill", NSPoint::new(end - status - 13.0, h / 2.0), 11.0, &NSColor::systemOrangeColor());
    }
    let bar = card.fraction();
    let y = if bar.is_some() { h / 2.0 - 15.0 } else { h / 2.0 - 8.0 };
    let style = Style { align: NSTextAlignment::Right, ..plain(11.0, 0.0, &secondary) };
    draw_text(&card.status(), rect(end - status, y, status, 15.0), &style);
    if let Some(fraction) = bar {
        draw_bar(rect(end - status, h / 2.0 + 6.0, status, 4.0), fraction);
    }
}

impl LibraryCell {
    fn set_card(&self, card: Card) {
        let label = format!("{}, {}", card.title, card.status());
        self.setAccessibilityElement(true);
        self.setAccessibilityLabel(Some(&NSString::from_str(&label)));
        self.setToolTip(Some(&NSString::from_str(&format!("{}\n{}", card.title, card.path.display()))));
        *self.ivars().card.borrow_mut() = Some(card);
        self.setNeedsDisplay(true);
    }
}

define_class!(
    #[unsafe(super(NSCollectionViewItem))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieLibraryItem"]
    pub struct LibraryItem;

    unsafe impl NSObjectProtocol for LibraryItem {}

    impl LibraryItem {
        #[unsafe(method(loadView))]
        fn load_view(&self) {
            let this = self.mtm().alloc().set_ivars(CellIvars::default());
            let cell: Retained<LibraryCell> =
                unsafe { msg_send![super(this), initWithFrame: NSRect::new(NSPoint::ZERO, COVER_ITEM)] };
            self.setView(&cell);
        }

        #[unsafe(method(setSelected:))]
        fn set_selected(&self, selected: bool) {
            let _: () = unsafe { msg_send![super(self), setSelected: selected] };
            if let Some(cell) = self.cell() {
                cell.ivars().selected.set(selected);
                cell.setNeedsDisplay(true);
            }
        }
    }
);

impl LibraryItem {
    fn cell(&self) -> Option<Retained<LibraryCell>> {
        self.view().downcast().ok()
    }

    pub fn show(&self, card: Card) {
        if let Some(cell) = self.cell() {
            cell.ivars().selected.set(self.isSelected());
            cell.set_card(card);
        }
    }
}

pub enum GridKey {
    Open,
    Remove,
}

type OnKey = Box<dyn Fn(GridKey)>;
type MakeMenu = Box<dyn Fn() -> Option<Retained<NSMenu>>>;

/// Files are over empty space, or dropped there if the flag is set. Says whether it takes them.
pub type OnSpace = Box<dyn Fn(&ProtocolObject<dyn NSDraggingInfo>, bool) -> bool>;

fn over_space(on_space: &RefCell<Option<OnSpace>>, info: &ProtocolObject<dyn NSDraggingInfo>, drop: bool) -> bool {
    on_space.borrow().as_ref().is_some_and(|f| f(info, drop))
}

fn space_operation(info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
    if info.draggingSource().is_some() { NSDragOperation::Move } else { NSDragOperation::Link }
}

#[derive(Default)]
pub struct GridIvars {
    pub on_key: RefCell<Option<OnKey>>,
    pub menu: RefCell<Option<MakeMenu>>,
    pub on_space: RefCell<Option<OnSpace>>,
    in_space: Cell<bool>,
}

define_class!(
    // Adds opening by double click and Return, and a menu for the selection.
    #[unsafe(super(NSCollectionView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieLibraryGrid"]
    #[ivars = GridIvars]
    pub struct LibraryGrid;

    unsafe impl NSObjectProtocol for LibraryGrid {}

    impl LibraryGrid {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let _: () = unsafe { msg_send![super(self), mouseDown: event] };
            if event.clickCount() == 2 && self.index_at(event).is_some() {
                self.send_key(GridKey::Open);
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            const RETURN: u16 = 36;
            const ENTER: u16 = 76;
            const DELETE: u16 = 51;
            match event.keyCode() {
                RETURN | ENTER => self.send_key(GridKey::Open),
                DELETE => self.send_key(GridKey::Remove),
                _ => {
                    let _: () = unsafe { msg_send![super(self), keyDown: event] };
                }
            }
        }

        // A collection view only takes drops next to its items.
        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let own: NSDragOperation = unsafe { msg_send![super(self), draggingUpdated: info] };
            let space = own.is_empty() && over_space(&self.ivars().on_space, info, false);
            self.ivars().in_space.set(space);
            if space { space_operation(info) } else { own }
        }

        #[unsafe(method(prepareForDragOperation:))]
        fn prepare_drop(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.ivars().in_space.get() || unsafe { msg_send![super(self), prepareForDragOperation: info] }
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drop(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            if self.ivars().in_space.replace(false) {
                over_space(&self.ivars().on_space, info, true)
            } else {
                unsafe { msg_send![super(self), performDragOperation: info] }
            }
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            self.context_menu(event)
        }
    }
);

#[derive(Default)]
pub struct EmptyIvars {
    pub on_space: RefCell<Option<OnSpace>>,
}

define_class!(
    /// Covers the grid while it has no items.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieLibraryEmpty"]
    #[ivars = EmptyIvars]
    pub struct EmptyArea;

    unsafe impl NSObjectProtocol for EmptyArea {}

    impl EmptyArea {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if over_space(&self.ivars().on_space, info, false) {
                space_operation(info)
            } else {
                NSDragOperation::None
            }
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drop(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            over_space(&self.ivars().on_space, info, true)
        }
    }
);

impl EmptyArea {
    pub fn new(mtm: objc2_foundation::MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(EmptyIvars::default());
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

impl LibraryGrid {
    pub fn new(mtm: objc2_foundation::MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(GridIvars::default());
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn index_at(&self, event: &NSEvent) -> Option<Retained<NSIndexPath>> {
        self.indexPathForItemAtPoint(self.convertPoint_fromView(event.locationInWindow(), None))
    }

    fn send_key(&self, key: GridKey) {
        if let Some(f) = self.ivars().on_key.borrow().as_ref() {
            f(key);
        }
    }

    fn context_menu(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
        let at = self.index_at(event)?;
        if !self.selectionIndexPaths().containsObject(&at) {
            self.setSelectionIndexPaths(&NSSet::from_retained_slice(&[at]));
        }
        self.ivars().menu.borrow().as_ref()?()
    }
}
