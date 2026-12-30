//! The page being designed: select, move, size and type right on it.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSCursor, NSForegroundColorAttributeName, NSStringDrawing, NSDragOperation, NSDraggingDestination,
    NSDraggingInfo, NSEvent, NSEventModifierFlags, NSGraphicsContext, NSImage, NSPasteboard, NSPasteboardTypeFileURL,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSTextDelegate, NSTextView, NSTextViewDelegate,
    NSView,
};
use objc2_core_graphics::CGContext;
use objc2_foundation::{
    MainThreadMarker, NSArray, NSAttributedString, NSDictionary, NSNotification, NSPoint, NSRange, NSRect, NSSize, NSString,
};
use oxie_core::design::{Design, Item, Part, Tone, bounds, snap};
use oxie_core::design_table::{Spot, Table, cells_of};
use oxie_core::ControlAction;

use crate::design_draw::{
    Pictures, attributes, cell_at, cell_box, cell_look, cell_words, draw_ghost, draw_page, fit_texts, rect, title_frame, whole_picture,
};
use crate::design_store;

/// Space around the page when all of it is shown.
const AROUND: f64 = 44.0;
/// How near, on screen, counts as on.
const NEAR: f64 = 6.0;
const MAX_UNDO: usize = 200;

#[derive(Clone, Copy, PartialEq)]
pub enum Changed {
    Selection,
    Design,
    /// The design, by a control that is still being used.
    Along,
}

/// A design being worked on.
pub struct Desk {
    pub design: RefCell<Design>,
    pub page: Cell<usize>,
    /// In the order in which they lie on the page.
    chosen: RefCell<Vec<usize>>,
    /// Changes to a text go to all that look like it.
    pub alike: Cell<bool>,
    /// The cell of the selected table that is being worked on.
    cell: Cell<Option<Spot>>,
    /// Shows it as it will be, without letting it be changed.
    pub preview: Cell<bool>,
    pub pictures: Pictures,
    undo: RefCell<Vec<Design>>,
    redo: RefCell<Vec<Design>>,
    /// What the last step was about, if more of the same belongs to it.
    along: Cell<Option<usize>>,
    told: Box<dyn Fn(Changed)>,
}

impl Desk {
    pub fn new(mut design: Design, folder: PathBuf, told: Box<dyn Fn(Changed)>) -> Self {
        fit_texts(&mut design);
        Self {
            design: RefCell::new(design),
            page: Cell::new(0),
            chosen: RefCell::default(),
            alike: Cell::new(false),
            cell: Cell::new(None),
            preview: Cell::new(false),
            pictures: Pictures::in_folder(folder),
            undo: RefCell::default(),
            redo: RefCell::default(),
            along: Cell::new(None),
            told,
        }
    }

    pub fn folder(&self) -> PathBuf {
        self.pictures.folder.borrow().clone()
    }

    /// Change the design in one step that can be undone.
    pub fn edit(&self, change: impl FnOnce(&mut Design)) {
        let before = self.design.borrow().clone();
        change(&mut self.design.borrow_mut());
        self.finish(before);
    }

    /// Change something that is being dragged along, like a color. All of it is one step.
    pub fn edit_along(&self, what: usize, change: impl FnOnce(&mut Design)) {
        if self.along.get() != Some(what) {
            self.remember(self.design.borrow().clone());
            self.along.set(Some(what));
        }
        change(&mut self.design.borrow_mut());
        (self.told)(Changed::Along);
    }

    pub fn edit_item(&self, change: impl FnOnce(&mut Item)) {
        if let Some(i) = self.selected() {
            let page = self.page.get();
            self.edit(|d| change(&mut d.pages[page].items[i]));
        }
    }

    /// Change how the selected item looks, and also those that look the same if that is wanted.
    pub fn edit_look(&self, change: impl Fn(&mut Item)) {
        let Some(i) = self.selected() else { return };
        let page = self.page.get();
        let mut all = if self.alike.get() { self.design.borrow().alike(page, i) } else { Vec::new() };
        if all.is_empty() {
            all.push((page, i));
        }
        self.edit(|d| all.iter().for_each(|(p, i)| change(&mut d.pages[*p].items[*i])));
    }

    /// Change the place of what is selected, except what is locked.
    fn move_chosen(&self, x: f64, y: f64) {
        let (page, chosen) = (self.page.get(), self.chosen());
        self.edit(|d| {
            for i in chosen {
                let item = &mut d.pages[page].items[i];
                if !item.locked {
                    item.x += x;
                    item.y += y;
                }
            }
        });
    }

    /// The design was changed from `before`.
    fn finish(&self, before: Design) {
        fit_texts(&mut self.design.borrow_mut());
        if *self.design.borrow() == before {
            return;
        }
        self.remember(before);
        self.settle();
    }

    /// A step that can be undone starts at `before`.
    fn remember(&self, before: Design) {
        let mut undo = self.undo.borrow_mut();
        undo.push(before);
        if undo.len() > MAX_UNDO {
            undo.remove(0);
        }
        self.along.set(None);
        self.redo.borrow_mut().clear();
    }

    /// Keep the page and the selection on what is there.
    fn settle(&self) {
        let (pages, items) = {
            let d = self.design.borrow();
            let page = self.page.get().min(d.pages.len() - 1);
            self.page.set(page);
            (d.pages.len(), d.pages[page].items.len())
        };
        debug_assert!(pages > 0);
        self.chosen.borrow_mut().retain(|i| *i < items);
        (self.told)(Changed::Design);
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.borrow().is_empty()
    }

    fn go(&self, from: &RefCell<Vec<Design>>, to: &RefCell<Vec<Design>>) {
        let Some(design) = from.borrow_mut().pop() else { return };
        let now = self.design.replace(design);
        to.borrow_mut().push(now);
        self.along.set(None);
        self.settle();
    }

    pub fn undo(&self) {
        self.go(&self.undo, &self.redo);
    }

    pub fn redo(&self) {
        self.go(&self.redo, &self.undo);
    }

    pub fn chosen(&self) -> Vec<usize> {
        self.chosen.borrow().clone()
    }

    /// The selected item, if there is only one.
    pub fn selected(&self) -> Option<usize> {
        if let [one] = self.chosen.borrow()[..] { Some(one) } else { None }
    }

    /// Select without telling anyone, because more is about to change.
    pub fn put(&self, item: Option<usize>) {
        self.chosen.replace(item.into_iter().collect());
        self.alike.set(false);
        self.cell.set(None);
        self.along.set(None);
    }

    pub fn select(&self, item: Option<usize>) {
        self.choose(item.into_iter().collect());
    }

    pub fn choose(&self, mut items: Vec<usize>) {
        items.sort_unstable();
        items.dedup();
        if self.chosen() != items {
            self.put(None);
            self.chosen.replace(items);
            (self.told)(Changed::Selection);
        }
    }

    /// The cell that is being worked on, if a table is selected.
    pub fn cell(&self) -> Option<Spot> {
        let Some(Item { part: Part::Table(table), .. }) = self.item() else { return None };
        self.cell.get().map(|c| table.within(c))
    }

    pub fn use_cell(&self, cell: Option<Spot>) {
        if self.cell.replace(cell) != cell {
            (self.told)(Changed::Selection);
        }
    }

    pub fn edit_table(&self, change: impl FnOnce(&mut Table)) {
        self.edit_item(|item| {
            if let Part::Table(table) = &mut item.part {
                change(table);
            }
        });
    }

    /// The cell after the one that is being worked on, or before it.
    fn next_cell(&self, back: bool) -> Option<Spot> {
        let (Some(Item { part: Part::Table(table), .. }), Some((r, c))) = (self.item(), self.cell()) else { return None };
        let wide = table.columns();
        let at = r * wide + c;
        let next = if back { at.checked_sub(1)? } else { at + 1 };
        (next < table.rows.len() * wide).then_some((next / wide, next % wide))
    }

    /// Go to an item, wherever it is.
    pub fn go_to(&self, (page, item): (usize, usize)) {
        self.page.set(page);
        self.put(Some(item));
        (self.told)(Changed::Selection);
    }

    pub fn show_page(&self, page: usize) {
        self.page.set(page);
        self.put(None);
        (self.told)(Changed::Selection);
    }

    pub fn item(&self) -> Option<Item> {
        self.design.borrow().pages[self.page.get()].items.get(self.selected()?).cloned()
    }

    /// Copies of what is selected.
    fn chosen_items(&self) -> Vec<Item> {
        let d = self.design.borrow();
        let items = &d.pages[self.page.get()].items;
        self.chosen.borrow().iter().filter_map(|i| items.get(*i).cloned()).collect()
    }

    /// Put `item` on the page and select it.
    pub fn add(&self, item: Item) {
        self.add_all(vec![item]);
    }

    fn add_all(&self, items: Vec<Item>) {
        let page = self.page.get();
        let start = self.design.borrow().pages[page].items.len();
        self.put(None);
        self.chosen.replace((start..start + items.len()).collect());
        self.edit(|d| drop(d.add_items(page, items)));
    }

    /// Put one in the middle of the page.
    pub fn add_part(&self, part: Part, w: f64, h: f64) {
        let (x, y) = {
            let d = self.design.borrow();
            ((d.width - w) * 0.5, (d.height - h) * 0.5)
        };
        self.add(Item::new(x, y, w, h, part));
    }

    /// Put a table on the page, as wide as most text is.
    pub fn add_table(&self, table: Table) {
        let (width, height) = {
            let d = self.design.borrow();
            (d.width, d.height)
        };
        // On a folded sheet it is for one panel.
        let folded = !self.design.borrow().folds.is_empty();
        let w = if folded { width * 0.25 } else { width * 0.78 };
        self.add(Item::new((width - w) * 0.5, height * 0.2, w, 1.0, Part::Table(table)));
    }

    /// Remove what is selected, except what is locked.
    pub fn delete(&self) {
        if let Some((r, c)) = self.cell() {
            // Only what is in it.
            return self.edit_table(|t| t.rows[r][c].clear());
        }
        let (page, chosen) = (self.page.get(), self.chosen());
        self.put(None);
        self.edit(|d| {
            let items = &mut d.pages[page].items;
            for i in chosen.into_iter().rev() {
                if !items[i].locked {
                    items.remove(i);
                }
            }
        });
    }

    /// Bring what is selected forward or send it back, by one or all the way.
    pub fn arrange(&self, forward: bool, all: bool) {
        let (page, chosen) = (self.page.get(), self.chosen());
        let Some(&first) = chosen.first() else { return };
        let rest = self.design.borrow().pages[page].items.len() - chosen.len();
        let to = match (forward, all) {
            (true, true) => rest,
            (false, true) => 0,
            (true, false) => (first + 1).min(rest),
            (false, false) => first.saturating_sub(1),
        };
        self.chosen.replace((to..to + chosen.len()).collect());
        self.edit(|d| {
            let items = &mut d.pages[page].items;
            let mut moved: Vec<_> = chosen.into_iter().rev().map(|i| items.remove(i)).collect();
            moved.reverse();
            items.splice(to..to, moved);
        });
    }

    pub fn group(&self, together: bool) {
        let (page, chosen) = (self.page.get(), self.chosen());
        if !chosen.is_empty() {
            self.edit(|d| d.group(page, &chosen, together));
        }
    }

    /// Put a picture into the selected frame, or else on the page.
    pub fn use_picture(&self, image: &NSImage, at: Option<(f64, f64)>) -> bool {
        let Some((name, size)) = design_store::add_picture(&self.folder(), image) else { return false };
        if matches!(self.item(), Some(Item { part: Part::Picture { .. }, .. })) {
            self.edit_item(|i| i.part = Part::picture(Some(name), 0));
            return true;
        }
        let (width, height) = {
            let d = self.design.borrow();
            (d.width, d.height)
        };
        let k = (width * 0.4 / size.width).min(height * 0.5 / size.height);
        let (w, h) = (size.width * k, size.height * k);
        let (cx, cy) = at.unwrap_or((width * 0.5, height * 0.5));
        self.add(Item::new(cx - w * 0.5, cy - h * 0.5, w, h, Part::picture(Some(name), 0)));
        true
    }
}

/// Which edges move: left, right, top, bottom.
type Edges = [bool; 4];

struct Drag {
    from: NSPoint,
    /// The design as it was, once something has moved.
    before: Option<Design>,
    what: Held,
}

/// What is dragged, with the items as they were.
enum Held {
    /// Without a drag, only what was clicked is selected in the end.
    /// The cell is one of a table that was selected before.
    Items(Vec<(usize, Item)>, Vec<usize>, Option<Spot>),
    /// The line after a column.
    Border(Item, usize),
    Edges(Item, Edges),
    /// A picture within its frame.
    Inside(Item),
    /// Nothing: this selects what is in the area, which ends here on the page.
    Area(NSPoint),
}

thread_local! {
    /// What was copied last, and the state of the clipboard then.
    static COPIED: RefCell<Option<(Vec<Item>, PathBuf, isize)>> = const { RefCell::new(None) };
}

pub struct CanvasIvars {
    desk: RefCell<Option<Rc<Desk>>>,
    /// 1 shows the whole page.
    zoom: Cell<f64>,
    pan: Cell<NSPoint>,
    drag: RefCell<Option<Drag>>,
    lines: Cell<(Option<f64>, Option<f64>)>,
    /// The picture that is being moved within its frame.
    inside: Cell<Option<usize>>,
    editor: RefCell<Option<(usize, Spot, Retained<NSTextView>)>>,
    on_replace: Box<dyn Fn()>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieDesignCanvas"]
    #[ivars = CanvasIvars]
    pub struct Canvas;

    unsafe impl NSObjectProtocol for Canvas {}

    unsafe impl NSTextDelegate for Canvas {
        #[unsafe(method(textDidEndEditing:))]
        fn ended(&self, _n: &NSNotification) {
            self.end_typing();
        }

        #[unsafe(method(textDidChange:))]
        fn typed(&self, _n: &NSNotification) {
            self.fit_editor();
        }
    }

    unsafe impl NSTextViewDelegate for Canvas {
        #[unsafe(method(textView:doCommandBySelector:))]
        fn command(&self, _tv: &NSTextView, command: Sel) -> bool {
            let part = self.typing_in().map(|i| i.part);
            let in_button = matches!(part, Some(Part::Button { .. }));
            let left = matches!(part, Some(Part::Table(_))) && self.leave_cell(command);
            let ends = !left && (command == sel!(cancelOperation:) || (in_button && command == sel!(insertNewline:)));
            if ends {
                self.end_typing();
                self.take_focus();
            }
            left || ends
        }
    }

    unsafe impl NSDraggingDestination for Canvas {
        #[unsafe(method(draggingEntered:))]
        fn drag_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let ok = self.may_change() && NSImage::canInitWithPasteboard(&info.draggingPasteboard());
            if ok { NSDragOperation::Copy } else { NSDragOperation::None }
        }

        #[unsafe(method(performDragOperation:))]
        fn dropped(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.drop_picture(&info.draggingPasteboard(), info.draggingLocation())
        }
    }

    impl Canvas {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // The text field would stay behind.
            if self.frame().size != size {
                self.end_typing();
            }
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            self.paint();
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            for (p, edges) in self.handles() {
                // The newer cursors need macOS 15.
                #[allow(deprecated)]
                let cursor = if edges[2] || edges[3] { NSCursor::crosshairCursor() } else { NSCursor::resizeLeftRightCursor() };
                self.addCursorRect_cursor(rect(p.x - NEAR, p.y - NEAR, NEAR * 2.0, NEAR * 2.0), &cursor);
            }
            for (_, line) in self.borders() {
                #[allow(deprecated)]
                self.addCursorRect_cursor(line, &NSCursor::resizeLeftRightCursor());
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            self.press(e);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            self.pull(e);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _e: &NSEvent) {
            self.ivars().lines.set((None, None));
            if let (Some(desk), Some(drag)) = (self.desk(), self.ivars().drag.take()) {
                match (drag.before, drag.what) {
                    (Some(before), _) => desk.finish(before),
                    (None, Held::Items(_, clicked, cell)) => {
                        desk.choose(clicked);
                        desk.use_cell(cell);
                    }
                    _ => {}
                }
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            if !self.key(e) {
                let _: () = unsafe { msg_send![super(self), keyDown: e] };
            }
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn key_equivalent(&self, e: &NSEvent) -> bool {
            let flags = e.modifierFlags() & NSEventModifierFlags::DeviceIndependentFlagsMask;
            let shift = flags.contains(NSEventModifierFlags::Shift);
            let is_ours = self.has_focus()
                && self.may_change()
                && (flags - NSEventModifierFlags::Shift) == NSEventModifierFlags::Command;
            let key = e.charactersIgnoringModifiers().map(|c| c.to_string().to_lowercase()).unwrap_or_default();
            match (key.as_str(), self.desk()) {
                ("d", _) if is_ours && !shift => self.duplicate(),
                ("g", Some(desk)) if is_ours => desk.group(!shift),
                _ => return unsafe { msg_send![super(self), performKeyEquivalent: e] },
            }
            true
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, e: &NSEvent) {
            let p = self.convertPoint_fromView(e.locationInWindow(), None);
            self.zoom_by(1.0 + e.magnification(), p);
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll(&self, e: &NSEvent) {
            let pan = self.ivars().pan.get();
            self.move_to(NSPoint::new(pan.x + e.scrollingDeltaX(), pan.y + e.scrollingDeltaY()));
        }

        #[unsafe(method(zoomIn:))]
        fn zoom_in(&self, _s: Option<&AnyObject>) {
            self.zoom_by(1.25, self.middle());
        }

        #[unsafe(method(zoomOut:))]
        fn zoom_out(&self, _s: Option<&AnyObject>) {
            self.zoom_by(0.8, self.middle());
        }

        #[unsafe(method(actualSize:))]
        fn zoom_reset(&self, _s: Option<&AnyObject>) {
            self.zoom_by(0.0, self.middle());
        }

        #[unsafe(method(undoEdit:))]
        fn undo(&self, _s: Option<&AnyObject>) {
            if let Some(um) = self.editor_view().and_then(|tv| tv.undoManager()) {
                if um.canUndo() {
                    um.undo();
                }
            } else if let Some(desk) = self.desk().filter(|_| self.may_change()) {
                desk.undo();
            }
        }

        #[unsafe(method(redoEdit:))]
        fn redo(&self, _s: Option<&AnyObject>) {
            if let Some(um) = self.editor_view().and_then(|tv| tv.undoManager()) {
                if um.canRedo() {
                    um.redo();
                }
            } else if let Some(desk) = self.desk().filter(|_| self.may_change()) {
                desk.redo();
            }
        }

        #[unsafe(method(copySelection:))]
        fn copy(&self, _s: Option<&AnyObject>) {
            match self.editor_view() {
                Some(tv) => unsafe { tv.copy(None) },
                None => drop(self.copy_item()),
            }
        }

        #[unsafe(method(selectAllText:))]
        fn select_all(&self, _s: Option<&AnyObject>) {
            if let Some(tv) = self.editor_view() {
                unsafe { tv.selectAll(None) };
            } else if let Some(desk) = self.desk().filter(|_| self.may_change()) {
                let count = desk.design.borrow().pages[desk.page.get()].items.len();
                desk.choose((0..count).collect());
            }
        }

        #[unsafe(method(cut:))]
        fn cut(&self, _s: Option<&AnyObject>) {
            if self.may_change() && self.copy_item()
                && let Some(desk) = self.desk()
            {
                desk.delete();
            }
        }

        #[unsafe(method(paste:))]
        fn paste(&self, _s: Option<&AnyObject>) {
            if self.may_change() {
                self.paste_item();
            }
        }
    }
);

/// The picture on a clipboard: a file that was copied or dragged, or the picture itself.
pub fn picture_on(board: &NSPasteboard) -> Option<Retained<NSImage>> {
    NSImage::initWithPasteboard(NSImage::alloc(), board)
}

pub fn text_part(text: &str, tone: Tone) -> Part {
    Part::text(text, 16.0, false, tone)
}

impl Canvas {
    pub fn new(mtm: MainThreadMarker, frame: NSRect, on_replace: Box<dyn Fn()>) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(CanvasIvars {
            desk: RefCell::default(),
            zoom: Cell::new(1.0),
            pan: Cell::new(NSPoint::ZERO),
            drag: RefCell::default(),
            lines: Cell::new((None, None)),
            inside: Cell::new(None),
            editor: RefCell::default(),
            on_replace,
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        // SAFETY: Constants of AppKit.
        let kinds = unsafe { [NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeTIFF] };
        this.registerForDraggedTypes(&NSArray::from_slice(&kinds));
        this
    }

    pub fn show(&self, desk: Rc<Desk>) {
        self.end_typing();
        self.ivars().desk.replace(Some(desk));
        self.fit();
    }

    /// Show the whole page.
    pub fn fit(&self) {
        self.ivars().zoom.set(1.0);
        self.ivars().pan.set(NSPoint::ZERO);
        self.refresh();
    }

    pub fn refresh(&self) {
        // Selecting something else ends moving a picture in its frame.
        if self.ivars().inside.get().is_some() && self.desk().and_then(|d| d.selected()) != self.ivars().inside.get() {
            self.ivars().inside.set(None);
        }
        self.setNeedsDisplay(true);
        if let Some(w) = self.window() {
            w.invalidateCursorRectsForView(self);
        }
    }

    fn desk(&self) -> Option<Rc<Desk>> {
        self.ivars().desk.borrow().clone()
    }

    fn may_change(&self) -> bool {
        self.desk().is_some_and(|d| !d.preview.get())
    }

    pub fn take_focus(&self) {
        if let Some(w) = self.window() {
            w.makeFirstResponder(Some(self));
        }
    }

    fn has_focus(&self) -> bool {
        let first = self.window().and_then(|w| w.firstResponder());
        first.is_some_and(|f| std::ptr::addr_eq(Retained::as_ptr(&f), std::ptr::from_ref(self)))
    }

    /// The scale of the page and where its corner is.
    fn place(&self) -> (f64, NSPoint) {
        let Some(desk) = self.desk() else { return (1.0, NSPoint::ZERO) };
        let d = desk.design.borrow();
        let room = self.bounds().size;
        let fit = ((room.width - AROUND * 2.0) / d.width).min((room.height - AROUND * 2.0) / d.height).max(0.05);
        let k = fit * self.ivars().zoom.get();
        let pan = self.ivars().pan.get();
        (k, NSPoint::new((room.width - d.width * k) * 0.5 + pan.x, (room.height - d.height * k) * 0.5 + pan.y))
    }

    fn middle(&self) -> NSPoint {
        let b = self.bounds().size;
        NSPoint::new(b.width * 0.5, b.height * 0.5)
    }

    fn on_page(&self, p: NSPoint) -> NSPoint {
        let (k, o) = self.place();
        NSPoint::new((p.x - o.x) / k, (p.y - o.y) / k)
    }

    fn on_screen(&self, r: NSRect) -> NSRect {
        let (k, o) = self.place();
        rect(o.x + r.origin.x * k, o.y + r.origin.y * k, r.size.width * k, r.size.height * k)
    }

    /// Zoom around a point that stays where it is.
    fn zoom_by(&self, by: f64, p: NSPoint) {
        self.end_typing();
        let under = self.on_page(p);
        let zoom = (self.ivars().zoom.get() * by).clamp(1.0, 12.0);
        self.ivars().zoom.set(zoom);
        let (k, o) = self.place();
        let pan = self.ivars().pan.get();
        self.move_to(NSPoint::new(pan.x + p.x - o.x - under.x * k, pan.y + p.y - o.y - under.y * k));
    }

    /// Move the page, as far as there is something to see.
    fn move_to(&self, pan: NSPoint) {
        let Some(desk) = self.desk() else { return };
        let k = self.place().0;
        let room = self.bounds().size;
        let (w, h) = (desk.design.borrow().width * k, desk.design.borrow().height * k);
        let far = |page: f64, room: f64| ((page - room) * 0.5 + AROUND).max(0.0);
        let (fx, fy) = (far(w, room.width), far(h, room.height));
        let pan = NSPoint::new(pan.x.clamp(-fx, fx), pan.y.clamp(-fy, fy));
        if pan != self.ivars().pan.get() {
            self.end_typing();
        }
        self.ivars().pan.set(pan);
        self.refresh();
    }

    /// Where the selected item can be taken hold of, and what that moves.
    fn handles(&self) -> Vec<(NSPoint, Edges)> {
        let Some(item) = self.desk().filter(|d| !d.preview.get()).and_then(|d| d.item()) else { return Vec::new() };
        if self.ivars().editor.borrow().is_some() || self.ivars().inside.get().is_some() || item.locked {
            return Vec::new();
        }
        let r = self.on_screen(rect(item.x, item.y, item.w, item.h));
        let (l, t, b) = (r.origin.x, r.origin.y, r.origin.y + r.size.height);
        let (e, m) = (l + r.size.width, (t + b) * 0.5);
        if item.has_own_height() {
            // It is as tall as its words.
            return vec![
                (NSPoint::new(l, m), [true, false, false, false]),
                (NSPoint::new(e, m), [false, true, false, false]),
            ];
        }
        vec![
            (NSPoint::new(l, t), [true, false, true, false]),
            (NSPoint::new(e, t), [false, true, true, false]),
            (NSPoint::new(l, b), [true, false, false, true]),
            (NSPoint::new(e, b), [false, true, false, true]),
        ]
    }

    /// The lines between the columns of the selected table, where they can be taken hold of.
    fn borders(&self) -> Vec<(usize, NSRect)> {
        let Some(item) = self.desk().filter(|d| !d.preview.get()).and_then(|d| d.item()) else { return Vec::new() };
        let Part::Table(table) = &item.part else { return Vec::new() };
        if item.locked || self.ivars().editor.borrow().is_some() {
            return Vec::new();
        }
        let r = self.on_screen(rect(item.x, item.y, item.w, item.h));
        let borders = table.borders();
        let inner = borders[1..table.columns()].iter().enumerate();
        inner.map(|(i, b)| (i, rect(r.origin.x + b * r.size.width - 4.0, r.origin.y, 8.0, r.size.height))).collect()
    }

    /// Make room for all that is being typed.
    fn fit_editor(&self) {
        let Some((desk, tv)) = self.desk().zip(self.editor_view()) else { return };
        let Some((i, spot)) = self.ivars().editor.borrow().as_ref().map(|e| (e.0, e.1)) else { return };
        let Some(d) = self.with_typed(&desk) else { return };
        let item = &d.pages[desk.page.get()].items[i];
        let place = match &item.part {
            Part::Table(table) => cell_words(table, cell_box(&d, item, table, spot)),
            _ => rect(item.x, item.y, item.w, item.h),
        };
        tv.setFrame(self.on_screen(place));
        self.refresh();
    }

    /// The design with what is being typed, which can make a text or a row of a table taller.
    fn with_typed(&self, desk: &Desk) -> Option<Design> {
        let editor = self.ivars().editor.borrow();
        let (i, (row, column), tv) = editor.as_ref()?;
        let mut design = desk.design.borrow().clone();
        let typed = tv.string().to_string();
        match &mut design.pages[desk.page.get()].items.get_mut(*i)?.part {
            Part::Table(table) => table.rows[*row][*column] = typed,
            Part::Text { text, .. } => *text = typed,
            _ => return None,
        }
        fit_texts(&mut design);
        Some(design)
    }

    fn paint(&self) {
        NSColor::underPageBackgroundColor().setFill();
        NSBezierPath::fillRect(self.bounds());
        let (Some(desk), Some(context)) = (self.desk(), NSGraphicsContext::currentContext()) else { return };
        let page = desk.page.get();
        let (k, o) = self.place();
        let typing = self.ivars().editor.borrow().as_ref().map(|e| (e.0, e.1));
        let with_typed = self.with_typed(&desk);
        let kept = desk.design.borrow();
        let d = with_typed.as_ref().unwrap_or(&kept);
        NSGraphicsContext::saveGraphicsState_class();
        let cg = context.CGContext();
        CGContext::translate_ctm(Some(&cg), o.x, o.y);
        CGContext::scale_ctm(Some(&cg), k, k);
        draw_page(d, page, &desk.pictures, typing);
        if let Some(item) = self.ivars().inside.get().and_then(|i| d.pages[page].items.get(i)) {
            draw_ghost(d, item, &desk.pictures);
        }
        NSGraphicsContext::restoreGraphicsState_class();
        if desk.preview.get() {
            return;
        }
        let stroke = |x1: f64, y1: f64, x2: f64, y2: f64, dashed: bool| {
            let path = NSBezierPath::bezierPath();
            path.moveToPoint(NSPoint::new(x1, y1));
            path.lineToPoint(NSPoint::new(x2, y2));
            path.setLineWidth(1.0);
            if dashed {
                // SAFETY: The pattern has as many parts as is said.
                unsafe { path.setLineDash_count_phase([4.0, 3.0].as_ptr(), 2, 0.0) };
            }
            path.stroke();
        };
        let (right, bottom) = (o.x + d.width * k, o.y + d.height * k);
        NSColor::systemGrayColor().setStroke();
        for fold in d.folds_on(page) {
            let x = (o.x + fold * k).round() + 0.5;
            stroke(x, o.y - 10.0, x, bottom + 10.0, true);
        }
        let (across, down) = self.ivars().lines.get();
        NSColor::systemPinkColor().setStroke();
        if let Some(x) = across {
            stroke(o.x + x * k, o.y, o.x + x * k, bottom, false);
        }
        if let Some(y) = down {
            stroke(o.x, o.y + y * k, right, o.y + y * k, false);
        }
        let is_empty = |i: &&Item| matches!(i.part, Part::Contents { .. }) && d.contents(page).is_empty();
        for item in d.pages[page].items.iter().filter(is_empty) {
            let text = NSString::from_str("Headings of the other pages show up here");
            let r = self.on_screen(rect(item.x, item.y, item.w, item.h));
            let look = NSDictionary::from_slices(
                // SAFETY: A constant of AppKit.
                &[unsafe { NSForegroundColorAttributeName }],
                &[&*NSColor::systemGrayColor() as &AnyObject],
            );
            // SAFETY: The color is what this attribute has to be.
            unsafe { text.drawInRect_withAttributes(r, Some(&look)) };
        }
        NSColor::controlAccentColor().setStroke();
        if let Some(Drag { from, what: Held::Area(to), .. }) = &*self.ivars().drag.borrow() {
            let area = self.on_screen(area(self.on_page(*from), *to));
            NSColor::controlAccentColor().colorWithAlphaComponent(0.12).setFill();
            NSBezierPath::fillRect(area);
            NSBezierPath::bezierPathWithRect(area).stroke();
        }
        for item in desk.chosen.borrow().iter().filter_map(|i| d.pages[page].items.get(*i)) {
            let r = self.on_screen(rect(item.x, item.y, item.w, item.h));
            let border = NSBezierPath::bezierPathWithRect(rect(
                r.origin.x - 1.0,
                r.origin.y - 1.0,
                r.size.width + 2.0,
                r.size.height + 2.0,
            ));
            border.setLineWidth(1.5);
            border.stroke();
        }
        if let (Some(i), Some(cell)) = (desk.selected(), desk.cell())
            && let Some(item) = d.pages[page].items.get(i)
            && let Part::Table(table) = &item.part
        {
            let r = self.on_screen(cell_box(d, item, table, cell));
            let border = NSBezierPath::bezierPathWithRect(r);
            border.setLineWidth(2.5);
            border.stroke();
        }
        for (p, _) in self.handles() {
            let dot = NSBezierPath::bezierPathWithOvalInRect(rect(p.x - 4.5, p.y - 4.5, 9.0, 9.0));
            NSColor::whiteColor().setFill();
            dot.fill();
            dot.setLineWidth(1.5);
            dot.stroke();
        }
    }

    fn press(&self, e: &NSEvent) {
        self.end_typing();
        self.take_focus();
        let Some(desk) = self.desk().filter(|_| self.may_change()) else { return };
        let from = self.convertPoint_fromView(e.locationInWindow(), None);
        let grab = |what| drop(self.ivars().drag.replace(Some(Drag { from, before: None, what })));
        let near = |p: NSPoint| (p.x - from.x).abs() <= NEAR + 2.0 && (p.y - from.y).abs() <= NEAR + 2.0;
        if e.clickCount() == 1
            && let Some((_, edges)) = self.handles().into_iter().find(|(p, _)| near(*p))
            && let Some(item) = desk.item()
        {
            return grab(Held::Edges(item, edges));
        }
        let over = |r: &NSRect| {
            from.x >= r.origin.x
                && from.x <= r.origin.x + r.size.width
                && from.y >= r.origin.y
                && from.y <= r.origin.y + r.size.height
        };
        if e.clickCount() == 1
            && let Some((column, _)) = self.borders().into_iter().find(|b| over(&b.1))
            && let Some(item) = desk.item()
        {
            return grab(Held::Border(item, column));
        }
        let p = self.on_page(from);
        let page = desk.page.get();
        let hit = desk.design.borrow().item_at(page, p.x, p.y, NEAR / self.place().0);
        if self.ivars().inside.get().is_some() {
            if let Some(item) = desk.item().filter(|_| hit == self.ivars().inside.get()) {
                return grab(Held::Inside(item));
            }
            self.ivars().inside.set(None);
        }
        let Some(hit) = hit else {
            desk.select(None);
            return grab(Held::Area(p));
        };
        let was = desk.chosen();
        let cell = {
            let d = desk.design.borrow();
            let item = &d.pages[page].items[hit];
            if let Part::Table(table) = &item.part { Some(cell_at(&d, item, table, p.x, p.y)) } else { None }
        };
        let unit = desk.design.borrow().group_of(page, hit);
        if e.modifierFlags().contains(NSEventModifierFlags::Shift) {
            let (mut all, had) = (was.clone(), was.contains(&hit));
            all.retain(|i| !unit.contains(i));
            if !had {
                all.extend(unit);
            }
            return desk.choose(all);
        }
        if e.clickCount() == 2 {
            // This one, also if it is in a group.
            desk.select(Some(hit));
            desk.use_cell(cell);
            self.open_item();
            return;
        }
        let had = was.contains(&hit);
        if !had {
            desk.choose(unit.clone());
        }
        let items: Vec<_> = {
            let d = desk.design.borrow();
            let items = &d.pages[page].items;
            // Taking hold of a background is mostly a mistake, unless it was chosen before.
            if items[hit].locked || (!had && d.is_backdrop(&items[hit])) {
                return grab(Held::Area(p));
            }
            desk.chosen().into_iter().filter(|i| !items[*i].locked).map(|i| (i, items[i].clone())).collect()
        };
        grab(Held::Items(items, unit, cell.filter(|_| was == [hit])));
    }

    /// Type in the selected item, or move its picture within the frame.
    fn open_item(&self) {
        let Some((desk, item)) = self.desk().and_then(|d| Some((d.clone(), d.item()?))) else { return };
        match &item.part {
            Part::Picture { file: Some(_), .. } => {
                self.ivars().inside.set(desk.selected());
                self.refresh();
            }
            Part::Picture { .. } => (self.ivars().on_replace)(),
            _ => self.type_in(),
        }
    }

    fn pull(&self, e: &NSEvent) {
        let Some(desk) = self.desk() else { return };
        let to = self.convertPoint_fromView(e.locationInWindow(), None);
        let (page, k) = (desk.page.get(), self.place().0);
        let mut held = self.ivars().drag.borrow_mut();
        let Some(drag) = held.as_mut() else { return };
        let (dx, dy) = (to.x - drag.from.x, to.y - drag.from.y);
        let flags = e.modifierFlags();
        if let Held::Area(end) = &mut drag.what {
            *end = self.on_page(to);
            let r = area(self.on_page(drag.from), *end);
            // Telling others makes the canvas look at this again.
            drop(held);
            self.choose_in(&desk, r);
            self.refresh();
            return;
        }
        if drag.before.is_none() {
            if dx.hypot(dy) < 3.0 {
                return;
            }
            drag.before = Some(desk.design.borrow().clone());
            if let Held::Items(items, ..) = &mut drag.what
                && flags.contains(NSEventModifierFlags::Option)
            {
                // Leave those where they were, and move copies.
                let copies = items.iter().map(|i| i.1.clone()).collect();
                let places = desk.design.borrow_mut().add_items(page, copies);
                desk.chosen.replace(places.clone());
                let d = desk.design.borrow();
                *items = places.into_iter().map(|i| (i, d.pages[page].items[i].clone())).collect();
            }
        }
        let (dx, dy) = (dx / k, dy / k);
        // Command lets go of the lines.
        let reach = if flags.contains(NSEventModifierFlags::Command) { -1.0 } else { NEAR / k };
        let [xs, ys] = desk.design.borrow().guides(page, &desk.chosen.borrow());
        let mut design = desk.design.borrow_mut();
        let lines = match &drag.what {
            Held::Edges(item, edges) => {
                let (Some(i), mut item) = (desk.selected(), item.clone()) else { return };
                let lines = size(&mut item, *edges, (dx, dy), &xs, &ys, reach);
                let own_height = item.has_own_height();
                design.pages[page].items[i] = item;
                if own_height {
                    fit_texts(&mut design);
                }
                lines
            }
            Held::Border(item, column) => {
                let Some(i) = desk.selected() else { return };
                if let (Part::Table(was), Part::Table(table)) = (&item.part, &mut design.pages[page].items[i].part) {
                    table.clone_from(was);
                    table.move_border(*column, dx / item.w);
                }
                fit_texts(&mut design);
                (None, None)
            }
            Held::Items(items, ..) => {
                let Some([l, t, r, b]) = bounds(items.iter().map(|i| &i.1)) else { return };
                let (l, t, r, b) = (l + dx, t + dy, r + dx, b + dy);
                let x = snap(&xs, &[l, (l + r) * 0.5, r], reach);
                let y = snap(&ys, &[t, (t + b) * 0.5, b], reach);
                for (i, item) in items {
                    let moved = &mut design.pages[page].items[*i];
                    moved.x = item.x + dx + x.map_or(0.0, |s| s.0);
                    moved.y = item.y + dy + y.map_or(0.0, |s| s.0);
                }
                (x.map(|s| s.1), y.map(|s| s.1))
            }
            Held::Inside(item) => {
                let (Some(i), Some(all)) = (desk.selected(), whole_picture(item, &desk.pictures)) else { return };
                if let (Part::Picture { focus: was, .. }, Part::Picture { focus, .. }) =
                    (&item.part, &mut design.pages[page].items[i].part)
                {
                    // Only as far as there is more of it.
                    let moved = |was: f64, by: f64, room: f64| {
                        if room < -0.01 { (was + by / room).clamp(0.0, 1.0) } else { was }
                    };
                    *focus = [moved(was[0], dx, item.w - all.size.width), moved(was[1], dy, item.h - all.size.height)];
                }
                (None, None)
            }
            Held::Area(_) => return,
        };
        drop(design);
        self.ivars().lines.set(lines);
        self.refresh();
    }

    /// Select what touches an area, but not what lies behind it all.
    fn choose_in(&self, desk: &Rc<Desk>, r: NSRect) {
        let page = desk.page.get();
        let mut chosen = Vec::new();
        {
            let d = desk.design.borrow();
            for (i, item) in d.pages[page].items.iter().enumerate() {
                let touches = item.x < r.origin.x + r.size.width
                    && item.x + item.w > r.origin.x
                    && item.y < r.origin.y + r.size.height
                    && item.y + item.h > r.origin.y;
                if touches && !item.locked && !d.is_backdrop(item) {
                    chosen.extend(d.group_of(page, i));
                }
            }
        }
        desk.choose(chosen);
    }

    fn key(&self, e: &NSEvent) -> bool {
        let Some(desk) = self.desk().filter(|_| self.may_change()) else { return false };
        let by = if e.modifierFlags().contains(NSEventModifierFlags::Shift) { 10.0 } else { 1.0 };
        let nudge = |x: f64, y: f64| desk.move_chosen(x, y);
        let has = !desk.chosen.borrow().is_empty();
        if desk.cell().is_some() {
            return self.key_in_table(&desk, e);
        }
        match e.keyCode() {
            48 => {
                let count = desk.design.borrow().pages[desk.page.get()].items.len();
                if count > 0 {
                    let back = by > 1.0;
                    let next = desk.chosen().last().copied().map_or(if back { count - 1 } else { 0 }, |i| {
                        (i + if back { count - 1 } else { 1 }) % count
                    });
                    desk.select(Some(next));
                }
            }
            _ if !has => return false,
            51 | 117 => desk.delete(),
            53 | 36 | 76 if self.ivars().inside.take().is_some() => self.refresh(),
            53 => desk.select(None),
            36 | 76 => self.open_item(),
            123 => nudge(-by, 0.0),
            124 => nudge(by, 0.0),
            125 => nudge(0.0, by),
            126 => nudge(0.0, -by),
            _ => return false,
        }
        true
    }

    /// A key while a cell is selected, but not typed in.
    fn key_in_table(&self, desk: &Rc<Desk>, e: &NSEvent) -> bool {
        let Some((r, c)) = desk.cell() else { return false };
        let flags = e.modifierFlags();
        match e.keyCode() {
            48 => {
                if let Some(next) = desk.next_cell(flags.contains(NSEventModifierFlags::Shift)) {
                    desk.use_cell(Some(next));
                }
            }
            51 | 117 => desk.delete(),
            53 => desk.use_cell(None),
            36 | 76 => self.type_in(),
            123 => desk.use_cell(Some((r, c.saturating_sub(1)))),
            124 => self.go_to_cell(desk, (r, c + 1)),
            125 => self.go_to_cell(desk, (r + 1, c)),
            126 => desk.use_cell(Some((r.saturating_sub(1), c))),
            _ => {
                let types = !flags.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control)
                    && e.characters().is_some_and(|t| {
                        // Function keys have characters of their own.
                        t.to_string().chars().next().is_some_and(|c| !c.is_control() && !('\u{f700}'..='\u{f8ff}').contains(&c))
                    });
                if !types {
                    return false;
                }
                // It takes the place of what was there, which is selected.
                self.type_in();
                if let Some(tv) = self.editor_view() {
                    tv.keyDown(e);
                }
            }
        }
        true
    }

    fn go_to_cell(&self, desk: &Rc<Desk>, cell: Spot) {
        if let Some(Item { part: Part::Table(table), .. }) = desk.item() {
            desk.use_cell(Some(table.within(cell)));
        }
    }

    /// Tab and Return go on in another cell.
    fn leave_cell(&self, command: Sel) -> bool {
        let Some(desk) = self.desk() else { return false };
        if command == sel!(insertTab:) || command == sel!(insertBacktab:) {
            let back = command == sel!(insertBacktab:);
            self.end_typing();
            match desk.next_cell(back) {
                Some(next) => desk.use_cell(Some(next)),
                // After the last cell comes another row.
                None if !back => {
                    let row = desk.cell().map_or(0, |c| c.0);
                    desk.edit_table(|t| t.add_row(row));
                    self.go_to_cell(&desk, (row + 1, 0));
                }
                None => return true,
            }
            self.type_in();
        } else if command == sel!(insertNewline:) {
            self.end_typing();
            let Some((row, column)) = desk.cell() else { return true };
            self.go_to_cell(&desk, (row + 1, column));
            if desk.cell() != Some((row, column)) {
                self.type_in();
            }
        } else {
            return false;
        }
        true
    }

    fn drop_picture(&self, board: &NSPasteboard, at: NSPoint) -> bool {
        let (Some(desk), Some(image)) = (self.desk(), picture_on(board)) else { return false };
        self.end_typing();
        let at = self.on_page(self.convertPoint_fromView(at, None));
        let under = desk.design.borrow().item_at(desk.page.get(), at.x, at.y, 0.0);
        let page = desk.page.get();
        let is_picture =
            under.filter(|i| matches!(desk.design.borrow().pages[page].items[*i].part, Part::Picture { .. }));
        desk.select(is_picture);
        self.take_focus();
        desk.use_picture(&image, Some((at.x, at.y)))
    }

    fn duplicate(&self) {
        if let Some(desk) = self.desk() {
            desk.add_all(set_off(desk.chosen_items()));
        }
    }

    fn copy_item(&self) -> bool {
        let Some(desk) = self.desk() else { return false };
        let items = desk.chosen_items();
        if items.is_empty() {
            return false;
        }
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        let cell = desk.cell();
        let words = |item: &Item| match (&item.part, cell) {
            (Part::Table(t), Some((r, c))) => Some(t.rows[r][c].clone()),
            (Part::Table(t), None) => Some(t.text()),
            _ => item.words().map(String::from),
        };
        let words = items.iter().filter_map(words).collect::<Vec<_>>().join("\n");
        let words = if words.is_empty() { " " } else { &words };
        // SAFETY: A constant of AppKit.
        board.setString_forType(&NSString::from_str(words), unsafe { NSPasteboardTypeString });
        // Of a cell only the words were copied.
        COPIED.set(cell.is_none().then(|| (items, desk.folder(), board.changeCount())));
        true
    }

    fn paste_item(&self) {
        let Some(desk) = self.desk() else { return };
        let board = NSPasteboard::generalPasteboard();
        // SAFETY: A constant of AppKit.
        let text = board.stringForType(unsafe { NSPasteboardTypeString }).map(|t| t.to_string());
        if let (Some(cell), Some(text)) = (desk.cell(), &text) {
            let cells = cells_of(text).unwrap_or_else(|| vec![vec![text.trim().to_string()]]);
            return desk.edit_table(|t| t.fill(cell, &cells));
        }
        let ours = COPIED.with_borrow(|c| c.clone().filter(|c| c.2 == board.changeCount()));
        if let Some((items, folder, _)) = ours {
            for item in &items {
                // A picture of another design has to be copied from there.
                if let Part::Picture { file: Some(file), .. } = &item.part
                    && folder != desk.folder()
                    && (std::fs::create_dir_all(desk.folder()).is_err()
                        || std::fs::copy(folder.join(file), desk.folder().join(file)).is_err())
                {
                    return;
                }
            }
            // On another page a button that leads there would make little sense, but it is kept.
            desk.add_all(set_off(items));
        } else if let Some(cells) = text.as_deref().and_then(cells_of) {
            // Before pictures, as spreadsheets copy one of the cells as well.
            desk.add_table(Table::new(cells));
        } else if let Some(image) = picture_on(&board) {
            desk.use_picture(&image, None);
        } else if let Some(text) = text {
            let w = desk.design.borrow().width * 0.4;
            desk.add_part(text_part(text.trim(), Tone::Dark), w, 20.0);
        }
    }

    fn editor_view(&self) -> Option<Retained<NSTextView>> {
        self.ivars().editor.borrow().as_ref().map(|e| e.2.clone())
    }

    fn typing_in(&self) -> Option<Item> {
        let i = self.ivars().editor.borrow().as_ref()?.0;
        let desk = self.desk()?;
        let d = desk.design.borrow();
        d.pages[desk.page.get()].items.get(i).cloned()
    }

    /// Type in the selected text or button, right where it is.
    pub fn type_in(&self) {
        self.end_typing();
        let Some((desk, item)) = self.desk().and_then(|d| Some((d.clone(), d.item()?))) else { return };
        let Some(i) = desk.selected() else { return };
        let spot = desk.cell().unwrap_or((0, 0));
        if matches!(item.part, Part::Table(_)) {
            desk.use_cell(Some(spot));
        }
        let d = desk.design.borrow();
        let k = self.place().0;
        let (words, frame, look) = match &item.part {
            Part::Table(t) => {
                let place = cell_words(t, cell_box(&d, &item, t, spot));
                (t.rows[spot.0][spot.1].as_str(), place, cell_look(&d, t, spot, k))
            }
            Part::Button { title, .. } => (title.as_str(), title_frame(&d, &item), attributes(&d, &item, k)),
            Part::Text { text, .. } => {
                (text.as_str(), rect(item.x, item.y, item.w, item.h), attributes(&d, &item, k))
            }
            _ => return,
        };
        let frame = self.on_screen(frame);
        let tv = NSTextView::initWithFrame(self.mtm().alloc(), frame);
        tv.setDrawsBackground(false);
        tv.setRichText(false);
        tv.setAllowsUndo(true);
        tv.setContinuousSpellCheckingEnabled(true);
        tv.setTextContainerInset(NSSize::ZERO);
        tv.setVerticallyResizable(true);
        tv.setHorizontallyResizable(false);
        tv.setMaxSize(NSSize::new(frame.size.width, 1.0e6));
        if let Some(container) = unsafe { tv.textContainer() } {
            container.setLineFragmentPadding(0.0);
        }
        // SAFETY: The attributes are of the types that they should be.
        let text = unsafe {
            NSAttributedString::initWithString_attributes(
                NSAttributedString::alloc(),
                &NSString::from_str(words),
                Some(&look),
            )
        };
        if let Some(storage) = unsafe { tv.textStorage() } {
            storage.setAttributedString(&text);
        }
        let ink = match &item.part {
            Part::Table(t) if t.header && spot.0 == 0 => d.ink_on(t.tone),
            Part::Table(_) => d.color(Tone::Dark),
            Part::Button { tone, .. } => d.ink_on(*tone),
            Part::Text { tone, .. } => d.color(*tone),
            _ => [0; 3],
        };
        unsafe { tv.setTypingAttributes(&look) };
        tv.setInsertionPointColor(Some(&crate::design_draw::rgb(ink)));
        tv.setSelectedRange(NSRange::new(0, text.length()));
        tv.setDelegate(Some(ProtocolObject::from_ref(self)));
        drop(d);
        self.addSubview(&tv);
        self.ivars().editor.replace(Some((i, spot, tv.clone())));
        if let Some(w) = self.window() {
            w.makeFirstResponder(Some(&tv));
        }
        self.refresh();
    }

    /// Keep what was typed.
    pub fn end_typing(&self) {
        // Taken first, because removing the view ends it again.
        let Some((i, (row, column), tv)) = self.ivars().editor.take() else { return };
        let typed = tv.string().to_string();
        tv.setDelegate(None);
        let had_focus = tv.window().and_then(|w| w.firstResponder()).is_some_and(|f| {
            std::ptr::addr_eq(Retained::as_ptr(&f), Retained::as_ptr(&tv))
        });
        tv.removeFromSuperview();
        if had_focus {
            self.take_focus();
        }
        if let Some(desk) = self.desk() {
            let page = desk.page.get();
            desk.edit(|d| {
                let items = &mut d.pages[page].items;
                match &mut items[i].part {
                    // A text without words could not be seen or found again.
                    Part::Text { .. } if typed.trim().is_empty() => drop(items.remove(i)),
                    Part::Text { text, .. } => *text = typed,
                    Part::Table(t) => match cells_of(&typed) {
                        Some(cells) => t.fill((row, column), &cells),
                        None => t.rows[row][column] = typed.trim().to_string(),
                    },
                    Part::Button { title, .. } => *title = typed.split_whitespace().collect::<Vec<_>>().join(" "),
                    _ => {}
                }
            });
        }
        self.refresh();
    }
}

/// Copies go a little beside what they are copies of.
fn set_off(mut items: Vec<Item>) -> Vec<Item> {
    for item in &mut items {
        item.x += 12.0;
        item.y += 12.0;
        item.locked = false;
    }
    items
}

fn area(a: NSPoint, b: NSPoint) -> NSRect {
    rect(a.x.min(b.x), a.y.min(b.y), (a.x - b.x).abs(), (a.y - b.y).abs())
}

/// Move some edges of an item. Gives the lines that they are on now.
fn size(
    item: &mut Item,
    [left, right, top, bottom]: Edges,
    (dx, dy): (f64, f64),
    xs: &[f64],
    ys: &[f64],
    reach: f64,
) -> (Option<f64>, Option<f64>) {
    let along = |start: &mut f64, length: &mut f64, first: bool, last: bool, by: f64, lines: &[f64], least: f64| {
        if !first && !last {
            return None;
        }
        let end = *start + *length;
        let edge = if first { *start } else { end } + by;
        let line = snap(lines, &[edge], reach);
        let edge = line.map_or(edge, |l| l.1);
        if first {
            *start = edge.min(end - least);
            *length = end - *start;
        } else {
            *length = (edge - *start).max(least);
        }
        line.map(|l| l.1)
    };
    let least = if matches!(item.part, Part::Shape { .. }) { 0.5 } else { 12.0 };
    (
        along(&mut item.x, &mut item.w, left, right, dx, xs, least),
        along(&mut item.y, &mut item.h, top, bottom, dy, ys, least),
    )
}

/// What a new button does until that is chosen.
pub fn new_button() -> Part {
    Part::Button { title: "Button".into(), tone: Tone::Accent, action: ControlAction::None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_move_alone_and_never_cross() {
        let mut item = Item::new(10.0, 10.0, 50.0, 40.0, Part::Shape { tone: Tone::Main, round: false });
        let on = size(&mut item, [false, true, false, false], (38.0, 9.0), &[100.0], &[], 4.0);
        assert_eq!((item.x, item.w, item.h, on), (10.0, 90.0, 40.0, (Some(100.0), None)));
        size(&mut item, [true, false, true, false], (500.0, -5.0), &[], &[], 4.0);
        assert_eq!((item.x + item.w, item.y, item.h), (100.0, 5.0, 45.0));
        assert!(item.w > 0.0);
    }

    #[test]
    fn several_items_move_through_the_pile_and_go_together() {
        let d = oxie_core::design::layouts(false).remove(5).0;
        let desk = Desk::new(d, PathBuf::new(), Box::new(|_| {}));
        for name in ["a", "b", "c", "d"] {
            desk.add_part(text_part(name, Tone::Dark), 50.0, 5.0);
        }
        let names = || {
            let d = desk.design.borrow();
            d.pages[0].items.iter().filter_map(|i| i.words()).collect::<String>()
        };
        desk.choose(vec![2, 0]);
        desk.arrange(true, true);
        assert_eq!((names(), desk.chosen()), ("bdac".into(), vec![2, 3]));
        desk.arrange(false, false);
        assert_eq!((names(), desk.chosen()), ("bacd".into(), vec![1, 2]));
        desk.group(true);
        assert_eq!(desk.design.borrow().group_of(0, 1), [1, 2]);
        desk.design.borrow_mut().pages[0].items[2].locked = true;
        desk.delete();
        assert_eq!((names(), desk.chosen()), ("bcd".into(), vec![]));
        // One step for a change that goes on, and all texts that look the same.
        desk.select(Some(0));
        desk.edit_along(1, |d| d.pages[0].items[0].opacity = 0.5);
        desk.edit_along(1, |d| d.pages[0].items[0].opacity = 0.4);
        desk.undo();
        assert_eq!(desk.design.borrow().pages[0].items[0].opacity, 1.0);
        desk.alike.set(true);
        desk.edit_look(|i| *i.tone_mut().unwrap() = Tone::Main);
        assert_eq!(desk.design.borrow().alike(0, 0).len(), 3);
    }

    #[test]
    fn cells_are_worked_on_one_after_the_other() {
        let d = oxie_core::design::layouts(false).remove(5).0;
        let desk = Desk::new(d, PathBuf::new(), Box::new(|_| {}));
        desk.add_table(Table::empty(2, 2));
        assert_eq!((desk.cell(), desk.next_cell(false)), (None, None));
        desk.use_cell(Some((0, 1)));
        assert_eq!((desk.next_cell(false), desk.next_cell(true)), (Some((1, 0)), Some((0, 0))));
        desk.edit_table(|t| t.rows[0][1] = "x".into());
        desk.delete();
        assert!(matches!(desk.item().unwrap().part, Part::Table(t) if t.rows[0][1].is_empty()));
        desk.use_cell(Some((1, 1)));
        assert_eq!(desk.next_cell(false), None);
        desk.edit_table(|t| t.remove_row(1));
        assert_eq!(desk.cell(), Some((0, 1)), "a row that is there");
        desk.use_cell(None);
        desk.delete();
        assert!(desk.design.borrow().pages[0].items.is_empty());
    }

    #[test]
    fn steps_can_be_undone_and_done_again() {
        let d = oxie_core::design::layouts(false).remove(5).0;
        let desk = Desk::new(d, PathBuf::new(), Box::new(|_| {}));
        desk.add_part(text_part("One", Tone::Dark), 100.0, 5.0);
        let tall = desk.item().unwrap().h;
        assert!(tall > 14.0, "as tall as its words: {tall}");
        desk.edit_item(|i| i.x += 5.0);
        desk.edit_item(|_| {});
        desk.undo();
        desk.undo();
        assert!(!desk.can_undo() && desk.item().is_none());
        desk.redo();
        assert_eq!(desk.design.borrow().pages[0].items.len(), 1);
    }
}
