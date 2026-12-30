//! The page being designed: select, move, size and type right on it.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSCursor, NSDragOperation, NSDraggingDestination,
    NSDraggingInfo, NSEvent, NSEventModifierFlags, NSGraphicsContext, NSImage, NSPasteboard, NSPasteboardTypeFileURL,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSTextDelegate, NSTextView, NSTextViewDelegate,
    NSView,
};
use objc2_core_graphics::CGContext;
use objc2_foundation::{
    MainThreadMarker, NSArray, NSAttributedString, NSNotification, NSPoint, NSRange, NSRect, NSSize, NSString,
};
use oxie_core::design::{Design, Item, Part, TextAlign, Tone, snap};
use oxie_core::ControlAction;

use crate::design_draw::{Pictures, attributes, draw_page, fit_texts, rect, title_frame};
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
}

/// A design being worked on.
pub struct Desk {
    pub design: RefCell<Design>,
    pub page: Cell<usize>,
    pub selected: Cell<Option<usize>>,
    /// Shows it as it will be, without letting it be changed.
    pub preview: Cell<bool>,
    pub pictures: Pictures,
    undo: RefCell<Vec<Design>>,
    redo: RefCell<Vec<Design>>,
    told: Box<dyn Fn(Changed)>,
}

impl Desk {
    pub fn new(mut design: Design, folder: PathBuf, told: Box<dyn Fn(Changed)>) -> Self {
        fit_texts(&mut design);
        Self {
            design: RefCell::new(design),
            page: Cell::new(0),
            selected: Cell::new(None),
            preview: Cell::new(false),
            pictures: Pictures::in_folder(folder),
            undo: RefCell::default(),
            redo: RefCell::default(),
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

    pub fn edit_item(&self, change: impl FnOnce(&mut Item)) {
        if let Some(i) = self.selected.get() {
            let page = self.page.get();
            self.edit(|d| change(&mut d.pages[page].items[i]));
        }
    }

    /// The design was changed from `before`.
    fn finish(&self, before: Design) {
        fit_texts(&mut self.design.borrow_mut());
        if *self.design.borrow() == before {
            return;
        }
        let mut undo = self.undo.borrow_mut();
        undo.push(before);
        if undo.len() > MAX_UNDO {
            undo.remove(0);
        }
        drop(undo);
        self.redo.borrow_mut().clear();
        self.settle();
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
        self.selected.set(self.selected.get().filter(|i| *i < items));
        (self.told)(Changed::Design);
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.borrow().is_empty()
    }

    fn go(&self, from: &RefCell<Vec<Design>>, to: &RefCell<Vec<Design>>) {
        let Some(design) = from.borrow_mut().pop() else { return };
        let now = self.design.replace(design);
        to.borrow_mut().push(now);
        self.settle();
    }

    pub fn undo(&self) {
        self.go(&self.undo, &self.redo);
    }

    pub fn redo(&self) {
        self.go(&self.redo, &self.undo);
    }

    pub fn select(&self, item: Option<usize>) {
        if self.selected.replace(item) != item {
            (self.told)(Changed::Selection);
        }
    }

    pub fn show_page(&self, page: usize) {
        self.page.set(page);
        self.selected.set(None);
        (self.told)(Changed::Selection);
    }

    pub fn item(&self) -> Option<Item> {
        self.design.borrow().pages[self.page.get()].items.get(self.selected.get()?).cloned()
    }

    /// Put `item` on the page and select it.
    pub fn add(&self, item: Item) {
        let page = self.page.get();
        self.selected.set(Some(self.design.borrow().pages[page].items.len()));
        self.edit(|d| d.pages[page].items.push(item));
    }

    /// Put one in the middle of the page.
    pub fn add_part(&self, part: Part, w: f64, h: f64) {
        let (x, y) = {
            let d = self.design.borrow();
            ((d.width - w) * 0.5, (d.height - h) * 0.5)
        };
        self.add(Item { x, y, w, h, part });
    }

    pub fn delete(&self) {
        if let Some(i) = self.selected.take() {
            let page = self.page.get();
            self.edit(|d| drop(d.pages[page].items.remove(i)));
        }
    }

    /// Bring the selected one forward or send it back, by one or all the way.
    pub fn arrange(&self, forward: bool, all: bool) {
        let Some(i) = self.selected.get() else { return };
        let page = self.page.get();
        let last = self.design.borrow().pages[page].items.len() - 1;
        let to = match (forward, all) {
            (true, true) => last,
            (false, true) => 0,
            (true, false) => (i + 1).min(last),
            (false, false) => i.saturating_sub(1),
        };
        self.selected.set(Some(to));
        self.edit(|d| {
            let items = &mut d.pages[page].items;
            let item = items.remove(i);
            items.insert(to, item);
        });
    }

    /// Put a picture into the selected frame, or else on the page.
    pub fn use_picture(&self, image: &NSImage, at: Option<(f64, f64)>) -> bool {
        let Some((name, size)) = design_store::add_picture(&self.folder(), image) else { return false };
        if matches!(self.item(), Some(Item { part: Part::Picture { .. }, .. })) {
            self.edit_item(|i| i.part = Part::Picture { file: Some(name), sample: 0 });
            return true;
        }
        let (width, height) = {
            let d = self.design.borrow();
            (d.width, d.height)
        };
        let k = (width * 0.4 / size.width).min(height * 0.5 / size.height);
        let (w, h) = (size.width * k, size.height * k);
        let (cx, cy) = at.unwrap_or((width * 0.5, height * 0.5));
        self.add(Item { x: cx - w * 0.5, y: cy - h * 0.5, w, h, part: Part::Picture { file: Some(name), sample: 0 } });
        true
    }
}

/// Which edges move: left, right, top, bottom.
type Edges = [bool; 4];

struct Drag {
    from: NSPoint,
    /// The design and the item as they were.
    before: Option<Design>,
    item: Item,
    /// Sizes it, or else moves it.
    edges: Option<Edges>,
    fixed: bool,
}

thread_local! {
    /// What was copied last, and the state of the clipboard then.
    static COPIED: RefCell<Option<(Item, PathBuf, isize)>> = const { RefCell::new(None) };
}

pub struct CanvasIvars {
    desk: RefCell<Option<Rc<Desk>>>,
    /// 1 shows the whole page.
    zoom: Cell<f64>,
    pan: Cell<NSPoint>,
    drag: RefCell<Option<Drag>>,
    lines: Cell<(Option<f64>, Option<f64>)>,
    editor: RefCell<Option<(usize, Retained<NSTextView>)>>,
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
    }

    unsafe impl NSTextViewDelegate for Canvas {
        #[unsafe(method(textView:doCommandBySelector:))]
        fn command(&self, _tv: &NSTextView, command: Sel) -> bool {
            let in_button = matches!(self.typing_in(), Some(Item { part: Part::Button { .. }, .. }));
            let ends = command == sel!(cancelOperation:) || (in_button && command == sel!(insertNewline:));
            if ends {
                self.end_typing();
                self.take_focus();
            }
            ends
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
            let drag = self.ivars().drag.take();
            if let (Some(desk), Some(before)) = (self.desk(), drag.and_then(|d| d.before)) {
                desk.finish(before);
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
            let only_command = e.modifierFlags() & NSEventModifierFlags::DeviceIndependentFlagsMask;
            let is_ours = self.has_focus() && only_command == NSEventModifierFlags::Command && self.may_change();
            let is_d = is_ours && e.charactersIgnoringModifiers().is_some_and(|c| c.to_string() == "d");
            if is_d {
                self.duplicate();
            }
            is_d || unsafe { msg_send![super(self), performKeyEquivalent: e] }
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
    Part::Text { text: text.into(), size: 16.0, heading: false, align: TextAlign::Left, tone }
}

impl Canvas {
    pub fn new(mtm: MainThreadMarker, frame: NSRect, on_replace: Box<dyn Fn()>) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(CanvasIvars {
            desk: RefCell::default(),
            zoom: Cell::new(1.0),
            pan: Cell::new(NSPoint::ZERO),
            drag: RefCell::default(),
            lines: Cell::new((None, None)),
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
        if self.ivars().editor.borrow().is_some() {
            return Vec::new();
        }
        let r = self.on_screen(rect(item.x, item.y, item.w, item.h));
        let (l, t, b) = (r.origin.x, r.origin.y, r.origin.y + r.size.height);
        let (e, m) = (l + r.size.width, (t + b) * 0.5);
        if matches!(item.part, Part::Text { .. }) {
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

    fn paint(&self) {
        NSColor::underPageBackgroundColor().setFill();
        NSBezierPath::fillRect(self.bounds());
        let (Some(desk), Some(context)) = (self.desk(), NSGraphicsContext::currentContext()) else { return };
        let d = desk.design.borrow();
        let page = desk.page.get();
        let (k, o) = self.place();
        let typing = self.ivars().editor.borrow().as_ref().map(|e| e.0);
        NSGraphicsContext::saveGraphicsState_class();
        let cg = context.CGContext();
        CGContext::translate_ctm(Some(&cg), o.x, o.y);
        CGContext::scale_ctm(Some(&cg), k, k);
        draw_page(&d, page, &desk.pictures, typing);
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
        for fold in &d.folds {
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
        let Some(item) = desk.selected.get().and_then(|i| d.pages[page].items.get(i)) else { return };
        let r = self.on_screen(rect(item.x, item.y, item.w, item.h));
        NSColor::controlAccentColor().setStroke();
        let border = NSBezierPath::bezierPathWithRect(rect(
            r.origin.x - 1.0,
            r.origin.y - 1.0,
            r.size.width + 2.0,
            r.size.height + 2.0,
        ));
        border.setLineWidth(1.5);
        border.stroke();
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
        let grab = |item, edges, fixed| Some(Drag { from, before: None, item, edges, fixed });
        let near = |p: NSPoint| (p.x - from.x).abs() <= NEAR + 2.0 && (p.y - from.y).abs() <= NEAR + 2.0;
        if e.clickCount() == 1
            && let Some((_, edges)) = self.handles().into_iter().find(|(p, _)| near(*p))
            && let Some(item) = desk.item()
        {
            self.ivars().drag.replace(grab(item, Some(edges), false));
            return;
        }
        let p = self.on_page(from);
        let hit = desk.design.borrow().item_at(desk.page.get(), p.x, p.y, NEAR / self.place().0);
        let was = desk.selected.get();
        desk.select(hit);
        let Some(item) = desk.item() else { return };
        if e.clickCount() == 2 {
            if item.words().is_some() {
                self.type_in();
            } else if matches!(item.part, Part::Picture { .. }) {
                (self.ivars().on_replace)();
            }
            return;
        }
        // Taking hold of a background is mostly a mistake, unless it was chosen before.
        let fixed = was != hit && desk.design.borrow().is_backdrop(&item);
        self.ivars().drag.replace(grab(item, None, fixed));
    }

    fn pull(&self, e: &NSEvent) {
        let Some(desk) = self.desk() else { return };
        let to = self.convertPoint_fromView(e.locationInWindow(), None);
        let (page, k) = (desk.page.get(), self.place().0);
        let mut held = self.ivars().drag.borrow_mut();
        let Some(drag) = held.as_mut().filter(|d| !d.fixed) else { return };
        let (dx, dy) = (to.x - drag.from.x, to.y - drag.from.y);
        let flags = e.modifierFlags();
        if drag.before.is_none() {
            if dx.hypot(dy) < 3.0 {
                return;
            }
            drag.before = Some(desk.design.borrow().clone());
            if drag.edges.is_none() && flags.contains(NSEventModifierFlags::Option) {
                // Leave one where it was, and move a copy.
                let mut d = desk.design.borrow_mut();
                d.pages[page].items.push(drag.item.clone());
                desk.selected.set(Some(d.pages[page].items.len() - 1));
            }
        }
        let Some(i) = desk.selected.get() else { return };
        let (dx, dy) = (dx / k, dy / k);
        // Command lets go of the lines.
        let reach = if flags.contains(NSEventModifierFlags::Command) { -1.0 } else { NEAR / k };
        let [xs, ys] = desk.design.borrow().guides(page, i);
        let mut item = drag.item.clone();
        let lines = if let Some(edges) = drag.edges {
            size(&mut item, edges, (dx, dy), &xs, &ys, reach)
        } else {
            item.x += dx;
            item.y += dy;
            let x = snap(&xs, &[item.x, item.x + item.w * 0.5, item.x + item.w], reach);
            let y = snap(&ys, &[item.y, item.y + item.h * 0.5, item.y + item.h], reach);
            item.x += x.map_or(0.0, |s| s.0);
            item.y += y.map_or(0.0, |s| s.0);
            (x.map(|s| s.1), y.map(|s| s.1))
        };
        let mut design = desk.design.borrow_mut();
        let is_text = matches!(item.part, Part::Text { .. });
        design.pages[page].items[i] = item;
        if is_text && drag.edges.is_some() {
            fit_texts(&mut design);
        }
        self.ivars().lines.set(lines);
        self.refresh();
    }

    fn key(&self, e: &NSEvent) -> bool {
        let Some(desk) = self.desk().filter(|_| self.may_change()) else { return false };
        let by = if e.modifierFlags().contains(NSEventModifierFlags::Shift) { 10.0 } else { 1.0 };
        let nudge = |x: f64, y: f64| {
            desk.edit_item(|i| {
                i.x += x;
                i.y += y;
            });
        };
        let has = desk.selected.get().is_some();
        match e.keyCode() {
            48 => {
                let count = desk.design.borrow().pages[desk.page.get()].items.len();
                if count > 0 {
                    let back = by > 1.0;
                    let next = desk.selected.get().map_or(if back { count - 1 } else { 0 }, |i| {
                        (i + if back { count - 1 } else { 1 }) % count
                    });
                    desk.select(Some(next));
                }
            }
            _ if !has => return false,
            51 | 117 => desk.delete(),
            53 => desk.select(None),
            36 | 76 => self.type_in(),
            123 => nudge(-by, 0.0),
            124 => nudge(by, 0.0),
            125 => nudge(0.0, by),
            126 => nudge(0.0, -by),
            _ => return false,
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
        if let Some((desk, mut item)) = self.desk().and_then(|d| Some((d.clone(), d.item()?))) {
            item.x += 12.0;
            item.y += 12.0;
            desk.add(item);
        }
    }

    fn copy_item(&self) -> bool {
        let Some((desk, item)) = self.desk().and_then(|d| Some((d.clone(), d.item()?))) else { return false };
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        // SAFETY: A constant of AppKit.
        board.setString_forType(&NSString::from_str(item.words().unwrap_or(" ")), unsafe { NSPasteboardTypeString });
        COPIED.set(Some((item, desk.folder(), board.changeCount())));
        true
    }

    fn paste_item(&self) {
        let Some(desk) = self.desk() else { return };
        let board = NSPasteboard::generalPasteboard();
        let ours = COPIED.with_borrow(|c| c.clone().filter(|c| c.2 == board.changeCount()));
        if let Some((mut item, folder, _)) = ours {
            // A picture of another design has to be copied from there.
            if let Part::Picture { file: Some(file), .. } = &item.part
                && folder != desk.folder()
                && (std::fs::create_dir_all(desk.folder()).is_err()
                    || std::fs::copy(folder.join(file), desk.folder().join(file)).is_err())
            {
                return;
            }
            item.x += 12.0;
            item.y += 12.0;
            // On another page a button that leads there would make little sense, but it is kept.
            desk.add(item);
        } else if let Some(image) = picture_on(&board) {
            desk.use_picture(&image, None);
        } else if let Some(text) = board.stringForType(unsafe { NSPasteboardTypeString }) {
            let w = desk.design.borrow().width * 0.4;
            desk.add_part(text_part(text.to_string().trim(), Tone::Dark), w, 20.0);
        }
    }

    fn editor_view(&self) -> Option<Retained<NSTextView>> {
        self.ivars().editor.borrow().as_ref().map(|e| e.1.clone())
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
        let (Some(i), Some(words)) = (desk.selected.get(), item.words()) else { return };
        let d = desk.design.borrow();
        let k = self.place().0;
        let frame = match item.part {
            Part::Button { .. } => title_frame(&d, &item),
            _ => rect(item.x, item.y, item.w, item.h),
        };
        let look = attributes(&d, &item, k);
        let frame = self.on_screen(frame);
        let tv = NSTextView::initWithFrame(self.mtm().alloc(), frame);
        tv.setDrawsBackground(false);
        tv.setRichText(false);
        tv.setAllowsUndo(true);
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
        let ink = match item.part {
            Part::Button { tone, .. } => d.ink_on(tone),
            Part::Text { tone, .. } => d.color(tone),
            _ => [0; 3],
        };
        unsafe { tv.setTypingAttributes(&look) };
        tv.setInsertionPointColor(Some(&crate::design_draw::rgb(ink)));
        tv.setSelectedRange(NSRange::new(0, text.length()));
        tv.setDelegate(Some(ProtocolObject::from_ref(self)));
        drop(d);
        self.addSubview(&tv);
        self.ivars().editor.replace(Some((i, tv.clone())));
        if let Some(w) = self.window() {
            w.makeFirstResponder(Some(&tv));
        }
        self.refresh();
    }

    /// Keep what was typed.
    pub fn end_typing(&self) {
        // Taken first, because removing the view ends it again.
        let Some((i, tv)) = self.ivars().editor.take() else { return };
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
                    Part::Button { title, .. } => *title = typed.split_whitespace().collect::<Vec<_>>().join(" "),
                    _ => {}
                }
            });
        }
        self.refresh();
    }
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
        let mut item = Item { x: 10.0, y: 10.0, w: 50.0, h: 40.0, part: Part::Shape { tone: Tone::Main, round: false } };
        let on = size(&mut item, [false, true, false, false], (38.0, 9.0), &[100.0], &[], 4.0);
        assert_eq!((item.x, item.w, item.h, on), (10.0, 90.0, 40.0, (Some(100.0), None)));
        size(&mut item, [true, false, true, false], (500.0, -5.0), &[], &[], 4.0);
        assert_eq!((item.x + item.w, item.y, item.h), (100.0, 5.0, 45.0));
        assert!(item.w > 0.0);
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
