//! The covers (or rows) that show a library's PDFs.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAccessibility, NSBezierPath, NSCollectionView, NSCollectionViewItem, NSColor,
    NSCompositingOperation, NSDragOperation, NSDraggingInfo, NSEvent, NSEventType, NSFont, NSGraphicsContext, NSFontAttributeName, NSForegroundColorAttributeName,
    NSImage, NSLineBreakMode, NSMenu, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    NSAttributedStringNSExtendedStringDrawing as _, NSStringDrawingOptions, NSTextAlignment, NSView,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSIndexPath, NSObjectProtocol, NSPoint, NSRect, NSSet, NSSize,
    NSString, NSURL,
};

use crate::folder_art;
use crate::quick_look;
use crate::glass::sf_symbol_tinted;
use crate::library::Progress;
use crate::library_scan::FileState;
use crate::tags;

pub const COVER_ITEM: NSSize = NSSize::new(150.0, 246.0);
pub const FOLDER_ITEM: NSSize = NSSize::new(150.0, 144.0);
pub const ROW_HEIGHT: f64 = 56.0;
const TITLE_WEIGHT: f64 = 0.23;
const COVER_AREA: NSSize = NSSize::new(128.0, 168.0);

/// A folder inside the one that is shown.
pub struct Folder {
    pub path: PathBuf,
    pub name: String,
    /// "12 PDFs"
    pub count: String,
    /// The first pages that look out of it.
    pub covers: Vec<Retained<NSImage>>,
}

pub enum Tile {
    Folder(Folder),
    File(Card),
}

pub struct Card {
    pub path: PathBuf,
    pub title: String,
    pub author: String,
    pub place: String,
    pub pages: u32,
    pub progress: Progress,
    pub favorite: bool,
    /// The names and colors of its tags.
    pub tags: Vec<(String, u8)>,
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

const DRAWING: NSStringDrawingOptions = NSStringDrawingOptions::UsesLineFragmentOrigin
    .union(NSStringDrawingOptions::TruncatesLastVisibleLine);

fn text_size(text: &str, room: NSSize, size: f64, weight: f64, lines: u32) -> NSSize {
    let style = Style { size, weight, color: &NSColor::labelColor(), align: NSTextAlignment::Center, lines };
    styled(text, &style).boundingRectWithSize_options_context(room, DRAWING, None).size
}

/// Returns the height the text took.
fn draw_text(text: &str, area: NSRect, style: &Style) -> f64 {
    let string = styled(text, style);
    string.drawWithRect_options_context(area, DRAWING, None);
    string.boundingRectWithSize_options_context(area.size, DRAWING, None).size.height.ceil()
}

fn styled(text: &str, style: &Style) -> Retained<NSAttributedString> {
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
    unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(text), &attributes) }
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

/// Fits the cover in `room`, standing on its lower edge.
fn cover_place(card: &Card, room: NSRect) -> NSRect {
    let size = card.cover.as_ref().map_or(NSSize::new(210.0, 297.0), |c| c.size());
    let scale = (room.size.width / size.width.max(1.0)).min(room.size.height / size.height.max(1.0));
    let (w, h) = ((size.width * scale).round(), (size.height * scale).round());
    rect((room.origin.x + (room.size.width - w) / 2.0).round(), room.origin.y + room.size.height - h, w, h)
}

/// Returns where the cover went.
fn draw_cover(card: &Card, room: NSRect, radius: f64) -> NSRect {
    let area = cover_place(card, room);
    let (w, h) = (area.size.width, area.size.height);
    NSGraphicsContext::saveGraphicsState_class();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(area, radius, radius).addClip();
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
    NSGraphicsContext::restoreGraphicsState_class();
    NSColor::grayColor().colorWithAlphaComponent(0.45).setStroke();
    let edge = rect(area.origin.x + 0.25, area.origin.y + 0.25, w - 0.5, h - 0.5);
    let edge = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(edge, radius, radius);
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
    tile: RefCell<Option<Tile>>,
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
            let (b, selected) = (self.bounds(), self.ivars().selected.get());
            let row = b.size.height == ROW_HEIGHT;
            match self.ivars().tile.borrow().as_ref() {
                Some(Tile::File(card)) if row => draw_row(card, b, selected),
                Some(Tile::File(card)) => draw_tile(card, b, selected),
                Some(Tile::Folder(folder)) if row => draw_folder_row(folder, b, selected),
                Some(Tile::Folder(folder)) => draw_folder_tile(folder, b, selected),
                None => {}
            }
        }
    }
);

/// The way the Finder shows a selected icon: grey behind it, and the name on the accent colour.
fn draw_selection(behind: NSRect, title: &str, title_area: NSRect, lines: u32) {
    rounded(behind, 8.0, &NSColor::labelColor().colorWithAlphaComponent(0.12));
    let size = text_size(title, title_area.size, 12.0, TITLE_WEIGHT, lines);
    let (w, h) = (size.width.min(title_area.size.width) + 12.0, size.height.min(title_area.size.height) + 4.0);
    let x = title_area.origin.x + (title_area.size.width - w) / 2.0;
    rounded(rect(x, title_area.origin.y - 2.0, w, h), 5.0, &NSColor::controlAccentColor());
}

/// A name with a second line below it, both centred.
fn draw_caption(b: NSRect, y: f64, title: &str, detail: &str, tags: &[(String, u8)], selected: bool, lines: u32) {
    let color = if selected { NSColor::whiteColor() } else { NSColor::labelColor() };
    let centered = |size, weight, color, lines| Style { size, weight, color, align: NSTextAlignment::Center, lines };
    let room = 16.0 * f64::from(lines);
    let area = rect(10.0, y, b.size.width - 20.0, room);
    let used = draw_text(title, area, &centered(12.0, TITLE_WEIGHT, &color, lines)).min(room);
    let area = rect(10.0, y + used + 3.0, b.size.width - 20.0, 15.0);
    // The dots stand before the text, and both are centred together.
    let dots = dots_width(tags);
    let gap = if dots > 0.0 && !detail.is_empty() { 5.0 } else { 0.0 };
    let text = text_size(detail, area.size, 11.0, 0.0, 1).width;
    let left = area.origin.x + ((area.size.width - dots - gap - text) / 2.0).max(0.0);
    draw_dots(tags, left, area.origin.y + 7.0);
    let area = rect(area.origin.x + dots + gap, area.origin.y, area.size.width - dots - gap, 15.0);
    draw_text(detail, area, &centered(11.0, 0.0, &NSColor::secondaryLabelColor(), 1));
}

const DOT: f64 = 9.0;
const DOT_STEP: f64 = 6.0;
/// More dots than this would only crowd.
const MOST_DOTS: usize = 4;

fn dots_width(tags: &[(String, u8)]) -> f64 {
    match tags.len().min(MOST_DOTS) {
        0 => 0.0,
        n => DOT + (n - 1) as f64 * DOT_STEP,
    }
}

/// Dots in the colors of the tags, overlapping as in the Finder.
fn draw_dots(tags: &[(String, u8)], x: f64, middle: f64) {
    for (i, (_, color)) in tags.iter().take(MOST_DOTS).enumerate() {
        let x = x + i as f64 * DOT_STEP;
        if i > 0 {
            let around = rect(x - 1.0, middle - DOT / 2.0 - 1.0, DOT + 2.0, DOT + 2.0);
            rounded(around, DOT / 2.0 + 1.0, &NSColor::windowBackgroundColor());
        }
        rounded(rect(x, middle - DOT / 2.0, DOT, DOT), DOT / 2.0, &tags::color(*color));
    }
}

fn draw_folder_tile(folder: &Folder, b: NSRect, selected: bool) {
    const ICON: f64 = 88.0;
    let icon = rect((b.size.width - ICON) / 2.0, 8.0, ICON, ICON);
    let top = ICON + 18.0;
    if selected {
        let title = rect(10.0, top, b.size.width - 20.0, 16.0);
        draw_selection(rect(icon.origin.x - 6.0, 2.0, ICON + 12.0, ICON + 10.0), &folder.name, title, 1);
    }
    folder_art::draw(&folder.covers, icon);
    draw_caption(b, top, &folder.name, &folder.count, &[], selected, 1);
}

fn draw_tile(card: &Card, b: NSRect, selected: bool) {
    let room = rect((b.size.width - COVER_AREA.width) / 2.0, 8.0, COVER_AREA.width, COVER_AREA.height);
    let top = 190.0;
    if selected {
        let cover = cover_place(card, room);
        let behind = rect(
            cover.origin.x - 6.0,
            cover.origin.y - 6.0,
            cover.size.width + 12.0,
            cover.size.height + 12.0,
        );
        draw_selection(behind, &card.title, rect(10.0, top, b.size.width - 20.0, 32.0), 2);
    }
    let cover = draw_cover(card, room, 4.0);
    let (left, top_edge) = (cover.origin.x, cover.origin.y);
    let right = left + cover.size.width;
    if let Some(fraction) = card.fraction() {
        draw_bar(rect(left, top_edge + cover.size.height + 5.0, cover.size.width, 3.0), fraction);
    }
    if card.favorite {
        let at = NSPoint::new(right - 13.0, top_edge + 13.0);
        rounded(rect(at.x - 9.0, at.y - 9.0, 18.0, 18.0), 9.0, &NSColor::systemOrangeColor());
        draw_symbol("star.fill", at, 9.0, &NSColor::whiteColor());
    }
    if let Some(number) = card.number {
        rounded(rect(left + 5.0, top_edge + 5.0, 24.0, 18.0), 9.0, &NSColor::blackColor().colorWithAlphaComponent(0.65));
        let style = Style { size: 11.0, weight: 0.4, color: &NSColor::whiteColor(), align: NSTextAlignment::Center, lines: 1 };
        draw_text(&number.to_string(), rect(left + 5.0, top_edge + 7.0, 24.0, 14.0), &style);
    }
    draw_caption(b, top, &card.title, &card.status(), &card.tags, selected, 2);
}

/// What rows have in common: the selection, or a line below that starts where the text does.
fn draw_row_back(b: NSRect, text_from: f64, selected: bool) {
    if selected {
        rounded(b, 8.0, &NSColor::controlAccentColor().colorWithAlphaComponent(0.25));
    } else {
        NSColor::separatorColor().setFill();
        let line = rect(text_from, b.size.height - 0.5, b.size.width - text_from - 8.0, 0.5);
        NSBezierPath::fillRect(line);
    }
}

fn draw_folder_row(folder: &Folder, b: NSRect, selected: bool) {
    let (w, h) = (b.size.width, b.size.height);
    draw_row_back(b, 56.0, selected);
    folder_art::draw(&folder.covers, rect(8.0, (h - 38.0) / 2.0, 38.0, 38.0));
    let style = |size, weight, color, align| Style { size, weight, color, align, lines: 1 };
    let (primary, secondary) = (NSColor::labelColor(), NSColor::secondaryLabelColor());
    let area = rect(56.0, h / 2.0 - 9.0, w - 220.0, 18.0);
    draw_text(&folder.name, area, &style(13.0, TITLE_WEIGHT, &primary, NSTextAlignment::Left));
    let area = rect(w - 150.0, h / 2.0 - 8.0, 116.0, 15.0);
    draw_text(&folder.count, area, &style(11.0, 0.0, &secondary, NSTextAlignment::Right));
    draw_symbol("chevron.right", NSPoint::new(w - 18.0, h / 2.0), 10.0, &NSColor::tertiaryLabelColor());
}

fn draw_row(card: &Card, b: NSRect, selected: bool) {
    draw_row_back(b, if card.number.is_some() { 86.0 } else { 56.0 }, selected);
    let (w, h) = (b.size.width, b.size.height);
    let mut x = 10.0;
    let secondary = NSColor::secondaryLabelColor();
    let primary = NSColor::labelColor();
    if let Some(number) = card.number {
        let style = Style { size: 12.0, weight: 0.23, color: &secondary, align: NSTextAlignment::Right, lines: 1 };
        draw_text(&number.to_string(), rect(x - 4.0, h / 2.0 - 8.0, 24.0, 16.0), &style);
        x += 30.0;
    }
    draw_cover(card, rect(x, 7.0, 34.0, h - 14.0), 2.0);
    x += 46.0;
    let end = w - 12.0;
    let status = 116.0;
    let dots = dots_width(&card.tags);
    let star = if card.favorite { 26.0 } else { 0.0 };
    draw_dots(&card.tags, end - status - star - dots - 6.0, h / 2.0);
    let gap = if dots > 0.0 { 12.0 } else { 0.0 };
    let room = end - status - 26.0 - dots - gap - x;
    let plain = |size, weight, color| Style { size, weight, color, align: NSTextAlignment::Left, lines: 1 };
    draw_text(&card.title, rect(x, 10.0, room, 18.0), &plain(13.0, 0.23, &primary));
    let detail = if card.author.is_empty() { card.place.clone() } else { format!("{}  ·  {}", card.author, card.place) };
    draw_text(&detail, rect(x, 30.0, room, 15.0), &plain(11.0, 0.0, &secondary));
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
    fn set_tile(&self, tile: Tile) {
        let (title, detail, path) = match &tile {
            Tile::File(card) => {
                let tags = card.tags.iter().map(|t| format!(", tagged {}", t.0)).collect::<String>();
                (&card.title, card.status() + &tags, &card.path)
            }
            Tile::Folder(folder) => (&folder.name, format!("Folder, {}", folder.count), &folder.path),
        };
        let label = format!("{title}, {detail}");
        self.setAccessibilityElement(true);
        self.setAccessibilityLabel(Some(&NSString::from_str(&label)));
        let mut tip = format!("{title}\n{}", path.display());
        if let Tile::File(Card { tags, .. }) = &tile
            && !tags.is_empty()
        {
            let names: Vec<&str> = tags.iter().map(|t| t.0.as_str()).collect();
            tip.push_str(&format!("\nTags: {}", names.join(", ")));
        }
        self.setToolTip(Some(&NSString::from_str(&tip)));
        *self.ivars().tile.borrow_mut() = Some(tile);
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

    pub fn show(&self, tile: Tile) {
        if let Some(cell) = self.cell() {
            cell.ivars().selected.set(self.isSelected());
            cell.set_tile(tile);
        }
    }
}

pub enum GridKey {
    Open,
    Remove,
}

type OnKey = Box<dyn Fn(GridKey)>;
type Previews = Box<dyn Fn() -> Vec<PathBuf>>;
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
    /// The files that Quick Look shows.
    pub previews: RefCell<Option<Previews>>,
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
            const SPACE: u16 = 49;
            match event.keyCode() {
                SPACE => quick_look::toggle(),
                RETURN | ENTER => self.send_key(GridKey::Open),
                DELETE => self.send_key(GridKey::Remove),
                _ => {
                    let _: () = unsafe { msg_send![super(self), keyDown: event] };
                    quick_look::reload();
                }
            }
        }

        #[unsafe(method(acceptsPreviewPanelControl:))]
        fn accepts_preview(&self, _panel: Option<&AnyObject>) -> bool {
            true
        }

        #[unsafe(method(beginPreviewPanelControl:))]
        fn begin_preview(&self, panel: &AnyObject) {
            quick_look::connect(panel, Some(self));
        }

        #[unsafe(method(endPreviewPanelControl:))]
        fn end_preview(&self, panel: &AnyObject) {
            quick_look::connect(panel, None);
        }

        #[unsafe(method(numberOfPreviewItemsInPreviewPanel:))]
        fn preview_count(&self, _panel: &AnyObject) -> isize {
            self.previews().len() as isize
        }

        #[unsafe(method_id(previewPanel:previewItemAtIndex:))]
        fn preview_item(&self, _panel: &AnyObject, at: isize) -> Option<Retained<NSURL>> {
            let files = self.previews();
            let path = files.get(at as usize).map(|f| f.to_string_lossy().into_owned());
            path.map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p)))
        }

        // The arrow keys go on to the next file while the preview is open.
        #[unsafe(method(previewPanel:handleEvent:))]
        fn preview_event(&self, _panel: &AnyObject, event: &NSEvent) -> bool {
            let key = event.r#type() == NSEventType::KeyDown;
            if key {
                self.keyDown(event);
            }
            key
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

    fn previews(&self) -> Vec<PathBuf> {
        self.ivars().previews.borrow().as_ref().map_or_else(Vec::new, |f| f())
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
