//! A signature being put on the page: drag it to move it, drag a corner to resize it.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBezierPath, NSButton, NSColor, NSControlSize, NSCursor, NSEvent, NSEventModifierFlags, NSEventPhase, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSImage, NSImageSymbolConfiguration, NSStringDrawing, NSTrackingArea,
    NSTrackingAreaOptions, NSView,
};
use objc2::AnyThread;
use objc2_foundation::{
    MainThreadMarker, NSArray, NSDictionary, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use oxie_core::{InkLayer, PageIndex, PagePoint, PageRect, SignatureArt, turned, turned_bounds};

use crate::ink::fill_layers;
use crate::pdf_view::OxiePdfView;

const BUTTONS_WIDTH: f64 = 176.0;
const BUTTONS_HEIGHT: f64 = 32.0;
/// The page controls float over the bottom of the page.
const CONTROLS_HEIGHT: f64 = 66.0;
const HANDLE: f64 = 9.0;
const SMALLEST: f32 = 14.0;
/// How far outside a corner dragging turns the box.
const TURN_ZONE: f64 = 22.0;

#[derive(Clone)]
pub enum Purpose {
    /// Ink on the page.
    Mark {
        art: Arc<SignatureArt>,
        color: [u8; 3],
        /// Where it was, if it was already on the page.
        lifted_from: Option<(PageIndex, PageRect, f32, [u8; 3])>,
    },
    /// The visible part of a certificate signature. Its layers fill `size`.
    Certify { layers: Vec<InkLayer>, size: (f32, f32) },
}

impl Purpose {
    /// The drawing with both sides going from 0 to 1.
    fn unit_layers(&self) -> Vec<InkLayer> {
        match self {
            Self::Mark { art, color, .. } => {
                vec![InkLayer { color: *color, segs: art.placed(PageRect::new(0.0, 0.0, 1.0, 1.0)) }]
            }
            Self::Certify { layers, size } => scaled(layers, PageRect::new(0.0, 0.0, 1.0, 1.0), *size),
        }
    }
}

/// `layers`, which fill `size`, made to fill `rect`.
pub fn scaled(layers: &[InkLayer], rect: PageRect, size: (f32, f32)) -> Vec<InkLayer> {
    let (kx, ky) = (rect.width / size.0, rect.height / size.1);
    layers
        .iter()
        .map(|l| InkLayer {
            color: l.color,
            segs: l.segs.iter().map(|s| s.map(|x, y| (rect.x + x * kx, rect.y + y * ky))).collect(),
        })
        .collect()
}

pub struct Placement {
    pub page: PageIndex,
    /// The box when straight, and how far it is turned clockwise about its middle.
    pub rect: PageRect,
    pub degrees: f32,
    pub purpose: Purpose,
    pub view: Retained<PlacementView>,
}

#[derive(Clone, Copy, PartialEq)]
enum Hold {
    Move,
    /// The corner of the straight box that stays put.
    Resize(PagePoint),
    Turn,
}

#[derive(Clone, Copy)]
struct Grab {
    hold: Hold,
    rect: PageRect,
    degrees: f32,
    at: PagePoint,
}

/// Turns end up straight, or at 45°, when they come close.
pub fn snapped(degrees: f32, coarse: bool) -> f32 {
    let d = (degrees + 180.0).rem_euclid(360.0) - 180.0;
    if coarse {
        return (d / 15.0).round() * 15.0;
    }
    let near = (d / 45.0).round() * 45.0;
    if (d - near).abs() < 3.0 { near } else { d }
}

/// Move `rect` so that, turned, it is on the page.
pub fn kept_on_page(rect: PageRect, degrees: f32, page: (f32, f32)) -> PageRect {
    let b = turned_bounds(rect, degrees);
    let x = b.x.clamp(0.0, (page.0 - b.width).max(0.0));
    let y = b.y.clamp(0.0, (page.1 - b.height).max(0.0));
    PageRect::new(rect.x + x - b.x, rect.y + y - b.y, rect.width, rect.height)
}

/// The angle after the pointer went from `grab.at` to `to` around the middle.
fn swung(grab: Grab, to: PagePoint, coarse: bool) -> f32 {
    let (cx, cy) = (grab.rect.x + grab.rect.width * 0.5, grab.rect.y + grab.rect.height * 0.5);
    let angle = |p: PagePoint| (p.y - cy).atan2(p.x - cx).to_degrees();
    snapped(grab.degrees + angle(to) - angle(grab.at), coarse)
}

/// Where the box is after the pointer went to `to`.
fn dragged(grab: Grab, to: PagePoint, page: (f32, f32)) -> PageRect {
    let r = grab.rect;
    let Hold::Resize(fixed) = grab.hold else {
        let moved = PageRect::new(to.x - (grab.at.x - r.x), to.y - (grab.at.y - r.y), r.width, r.height);
        return kept_on_page(moved, grab.degrees, page);
    };
    // Measured along the sides of the box.
    let (x, y) = turned(r, -grab.degrees, (to.x, to.y));
    let to = PagePoint::new(x, y);
    let aspect = r.width / r.height;
    let (left, up) = (fixed.x > r.x + r.width * 0.5, fixed.y > r.y + r.height * 0.5);
    let room = if grab.degrees == 0.0 {
        (if left { fixed.x } else { page.0 - fixed.x }, if up { fixed.y } else { page.1 - fixed.y })
    } else {
        page
    };
    let wanted = if left { fixed.x - to.x } else { to.x - fixed.x }
        .max(if up { fixed.y - to.y } else { to.y - fixed.y } * aspect);
    let width = wanted.min(room.0).min(room.1 * aspect).max(SMALLEST);
    let height = width / aspect;
    let straight = PageRect::new(
        if left { fixed.x - width } else { fixed.x },
        if up { fixed.y - height } else { fixed.y },
        width,
        height,
    );
    // A box turns about its own middle, so find where that went.
    let middle = (straight.x + width * 0.5, straight.y + height * 0.5);
    let (cx, cy) = turned(r, grab.degrees, middle);
    PageRect::new(cx - width * 0.5, cy - height * 0.5, width, height)
}

pub struct PlacementIvars {
    owner: Cell<*const OxiePdfView>,
    layers: RefCell<Vec<InkLayer>>,
    /// The signature's box within this view.
    frame: Cell<NSRect>,
    /// Quarter turns the document is shown at.
    turns: Cell<u8>,
    degrees: Cell<f32>,
    /// The buttons are above the box, as there is no room below.
    buttons_above: Cell<bool>,
    /// Turning, by dragging or with two fingers.
    turning: Cell<bool>,
    /// The angle of a two-finger turn before it snaps.
    loose: Cell<f32>,
    grab: Cell<Option<Grab>>,
    /// Placed, and only shown until the page is redrawn.
    settled: Cell<bool>,
    buttons: RefCell<Vec<Retained<NSButton>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxiePlacementView"]
    #[ivars = PlacementIvars]
    pub struct PlacementView;

    unsafe impl NSObjectProtocol for PlacementView {}

    impl PlacementView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            !self.ivars().settled.get()
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            let hit: *mut NSView = unsafe { msg_send![super(self), hitTest: point] };
            let own: *const NSView = &**self;
            if self.ivars().settled.get() || (std::ptr::eq(hit, own) && !self.is_near(point)) {
                // The margins belong to the page behind.
                return std::ptr::null_mut();
            }
            hit
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.show_cursor(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            NSCursor::arrowCursor().set();
        }

        #[unsafe(method(cursorUpdate:))]
        fn cursor_update(&self, event: &NSEvent) {
            self.show_cursor(event);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let zone = self.zone(self.convertPoint_fromView(event.locationInWindow(), None));
            let Some(owner) = self.owner() else {
                return;
            };
            let grab = owner.placement_box().zip(owner.page_point(event)).map(|((rect, degrees), (_, at))| {
                let hold = match zone {
                    Some(Zone::Corner) => {
                        // The corner farthest away stays where it is.
                        let (x, y) = turned(rect, -degrees, (at.x, at.y));
                        Hold::Resize(PagePoint::new(
                            if x > rect.x + rect.width * 0.5 { rect.x } else { rect.right() },
                            if y > rect.y + rect.height * 0.5 { rect.y } else { rect.bottom() },
                        ))
                    }
                    Some(Zone::Turn) => Hold::Turn,
                    _ => Hold::Move,
                };
                Grab { hold, rect, degrees, at }
            });
            if grab.is_some_and(|g| g.hold == Hold::Move) {
                NSCursor::closedHandCursor().set();
            }
            self.ivars().grab.set(grab);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let (Some(grab), Some(owner)) = (self.ivars().grab.get(), self.owner()) else {
                return;
            };
            let Some((page, to)) = owner.page_point(event) else {
                return;
            };
            if grab.hold == Hold::Turn {
                self.ivars().turning.set(true);
                let coarse = event.modifierFlags().contains(NSEventModifierFlags::Shift);
                owner.turn_placement(swung(grab, to, coarse));
            } else {
                owner.move_placement(page, grab.hold != Hold::Move, |size| dragged(grab, to, size));
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.ivars().grab.set(None);
            self.end_turning();
            if event.clickCount() == 2 && let Some(owner) = self.owner() {
                owner.accept_placement();
            }
        }

        /// Two fingers turning on the trackpad.
        #[unsafe(method(rotateWithEvent:))]
        fn rotate(&self, event: &NSEvent) {
            self.rotate_by(event);
        }

        /// Two fingers pinching on the trackpad.
        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, event: &NSEvent) {
            if let Some(owner) = self.owner() {
                owner.scale_placement((1.0 + event.magnification() as f32).max(0.2));
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let Some(owner) = self.owner() else {
                return;
            };
            let far = event.modifierFlags().contains(NSEventModifierFlags::Shift);
            let step = if far { 10.0 } else { 1.0 };
            let by = match event.keyCode() {
                36 | 76 => return owner.accept_placement(),
                51 | 117 => return owner.discard_placement(true),
                53 => return owner.discard_placement(false),
                123 => (-step, 0.0),
                124 => (step, 0.0),
                125 => (0.0, step),
                126 => (0.0, -step),
                _ => {
                    let _: () = unsafe { msg_send![super(self), keyDown: event] };
                    return;
                }
            };
            owner.nudge_placement(by.0, by.1);
        }

        #[unsafe(method(placementAccept:))]
        fn accept(&self, _sender: Option<&AnyObject>) {
            if let Some(owner) = self.owner() {
                owner.accept_placement();
            }
        }

        #[unsafe(method(placementDiscard:))]
        fn discard(&self, _sender: Option<&AnyObject>) {
            if let Some(owner) = self.owner() {
                owner.discard_placement(true);
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            let f = self.ivars().frame.get();
            let turns = self.ivars().turns.get();
            let map = |u: f32, v: f32| {
                let (u, v) = match turns % 4 {
                    0 => (u, v),
                    1 => (1.0 - v, u),
                    2 => (1.0 - u, 1.0 - v),
                    _ => (v, 1.0 - u),
                };
                self.turned(f.origin.x + f64::from(u) * f.size.width, f.origin.y + f64::from(v) * f.size.height)
            };
            fill_layers(&self.ivars().layers.borrow(), map);
            if self.ivars().settled.get() {
                return;
            }
            // A solid backing, so that the page does not show through the buttons.
            let b = self.bounds().size;
            let y = if self.ivars().buttons_above.get() { 1.0 } else { b.height - BUTTONS_HEIGHT - 3.0 };
            let pill = NSRect::new(
                NSPoint::new((b.width - BUTTONS_WIDTH) * 0.5 - 5.0, y),
                NSSize::new(BUTTONS_WIDTH + 10.0, BUTTONS_HEIGHT),
            );
            let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pill, 9.0, 9.0);
            NSColor::windowBackgroundColor().setFill();
            pill.fill();
            NSColor::separatorColor().setStroke();
            pill.stroke();
            let accent = NSColor::controlAccentColor();
            accent.setStroke();
            let corners = self.corners();
            let border = NSBezierPath::bezierPath();
            border.moveToPoint(corners[0]);
            for c in &corners[1..] {
                border.lineToPoint(*c);
            }
            border.closePath();
            border.setLineWidth(1.0);
            border.stroke();
            for c in corners {
                let at = NSPoint::new(c.x - HANDLE * 0.5, c.y - HANDLE * 0.5);
                let knob = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(at, NSSize::new(HANDLE, HANDLE)));
                NSColor::whiteColor().setFill();
                knob.fill();
                knob.setLineWidth(1.5);
                knob.stroke();
            }
            if self.ivars().turning.get() {
                self.draw_angle();
            }
        }
    }
);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Zone {
    Inside,
    Corner,
    Turn,
}

fn middle(r: NSRect) -> NSPoint {
    NSPoint::new(r.origin.x + r.size.width * 0.5, r.origin.y + r.size.height * 0.5)
}

fn turn_about(c: NSPoint, degrees: f32, p: NSPoint) -> NSPoint {
    let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
    let (dx, dy) = (p.x - c.x, p.y - c.y);
    NSPoint::new(c.x + dx * cos - dy * sin, c.y + dx * sin + dy * cos)
}

/// A curved arrow, as macOS has no such cursor of its own.
fn turn_cursor() -> Retained<NSCursor> {
    thread_local! {
        static CURSOR: Option<Retained<NSCursor>> = make_turn_cursor();
    }
    CURSOR.with(Clone::clone).unwrap_or_else(NSCursor::crosshairCursor)
}

fn make_turn_cursor() -> Option<Retained<NSCursor>> {
    let symbol = |size: f64, weight: f64, color: &NSColor| {
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("arrow.clockwise"),
            Some(&NSString::from_str("Turn")),
        )?;
        let look = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, weight).configurationByApplyingConfiguration(
            &NSImageSymbolConfiguration::configurationWithPaletteColors(&NSArray::from_slice(&[color])),
        );
        image.imageWithSymbolConfiguration(&look)
    };
    // White beneath, so that it can be seen on dark pages too.
    let below = symbol(15.0, 0.62, &NSColor::whiteColor())?;
    let above = symbol(15.0, 0.23, &NSColor::blackColor())?;
    let size = NSSize::new(24.0, 24.0);
    let draw = RcBlock::new(move |r: NSRect| {
        for image in [&below, &above] {
            let s = image.size();
            let at = NSPoint::new((r.size.width - s.width) * 0.5, (r.size.height - s.height) * 0.5);
            image.drawInRect(NSRect::new(at, s));
        }
        true.into()
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw);
    Some(NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &image, NSPoint::new(12.0, 12.0)))
}

impl PlacementView {
    pub fn new(mtm: MainThreadMarker, owner: &OxiePdfView, purpose: &Purpose, turns: u8) -> Retained<Self> {
        let nowhere = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
        let this = mtm.alloc().set_ivars(PlacementIvars {
            owner: Cell::new(owner),
            layers: RefCell::new(purpose.unit_layers()),
            frame: Cell::new(nowhere),
            turns: Cell::new(turns),
            degrees: Cell::new(0.0),
            buttons_above: Cell::new(false),
            turning: Cell::new(false),
            loose: Cell::new(0.0),
            grab: Cell::new(None),
            settled: Cell::new(false),
            buttons: RefCell::new(Vec::new()),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: nowhere] };
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::CursorUpdate
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), nowhere, options, Some(&view), None)
        };
        view.addTrackingArea(&area);
        let titles = match purpose {
            Purpose::Mark { .. } => ["Delete", "Done"],
            Purpose::Certify { .. } => ["Cancel", "Sign…"],
        };
        for (title, action) in titles.into_iter().zip([sel!(placementDiscard:), sel!(placementAccept:)]) {
            let title = NSString::from_str(title);
            let button = unsafe { NSButton::buttonWithTitle_target_action(&title, Some(&view), Some(action), mtm) };
            button.setControlSize(NSControlSize::Regular);
            view.addSubview(&button);
            view.ivars().buttons.borrow_mut().push(button);
        }
        if let Some(accept) = view.ivars().buttons.borrow().last() {
            accept.setBezelColor(Some(&NSColor::controlAccentColor()));
        }
        view
    }

    fn owner(&self) -> Option<&OxiePdfView> {
        // SAFETY: The page view owns this view, so it outlives it.
        unsafe { self.ivars().owner.get().as_ref() }
    }

    /// Whether `point`, in the page view, is on the signature's box or its handles.
    fn is_near(&self, point: NSPoint) -> bool {
        let superview = unsafe { self.superview() };
        self.zone(self.convertPoint_fromView(point, superview.as_deref())).is_some()
    }

    fn zone(&self, p: NSPoint) -> Option<Zone> {
        let f = self.ivars().frame.get();
        // Straighten the point instead of the box.
        let q = turn_about(middle(f), -self.ivars().degrees.get(), p);
        let (dx, dy) = ((q.x - (f.origin.x + f.size.width * 0.5)).abs(), (q.y - (f.origin.y + f.size.height * 0.5)).abs());
        let (ox, oy) = (dx - f.size.width * 0.5, dy - f.size.height * 0.5);
        if ox.hypot(oy) <= HANDLE {
            Some(Zone::Corner)
        } else if ox <= 0.0 && oy <= 0.0 {
            Some(Zone::Inside)
        } else if ox > -HANDLE && oy > -HANDLE && ox.hypot(oy) <= TURN_ZONE {
            Some(Zone::Turn)
        } else {
            None
        }
    }

    fn show_cursor(&self, event: &NSEvent) {
        let p = self.convertPoint_fromView(event.locationInWindow(), None);
        match self.zone(p) {
            Some(Zone::Corner) => NSCursor::crosshairCursor().set(),
            Some(Zone::Turn) => turn_cursor().set(),
            Some(Zone::Inside) => NSCursor::openHandCursor().set(),
            None => NSCursor::arrowCursor().set(),
        }
    }

    fn turned(&self, x: f64, y: f64) -> NSPoint {
        turn_about(middle(self.ivars().frame.get()), self.ivars().degrees.get(), NSPoint::new(x, y))
    }

    fn corners(&self) -> [NSPoint; 4] {
        let f = self.ivars().frame.get();
        let (x, y, r, b) = (f.origin.x, f.origin.y, f.origin.x + f.size.width, f.origin.y + f.size.height);
        [self.turned(x, y), self.turned(r, y), self.turned(r, b), self.turned(x, b)]
    }

    /// Follow two fingers turning on the trackpad, here or on the page around.
    pub fn rotate_by(&self, event: &NSEvent) {
        let (Some(owner), v) = (self.owner(), self.ivars()) else {
            return;
        };
        let phase = event.phase();
        if !v.turning.get() {
            v.loose.set(v.degrees.get());
            v.turning.set(true);
        }
        // The trackpad counts the other way round.
        v.loose.set(v.loose.get() - event.rotation());
        owner.turn_placement(snapped(v.loose.get(), false));
        if phase.contains(NSEventPhase::Ended) || phase.contains(NSEventPhase::Cancelled) {
            self.end_turning();
        }
    }

    fn end_turning(&self) {
        if self.ivars().turning.replace(false) {
            self.setNeedsDisplay(true);
        }
    }

    /// The angle, in the middle of the box, while turning.
    fn draw_angle(&self) {
        let text = NSString::from_str(&format!("{:.0}°", self.ivars().degrees.get()));
        let font = NSFont::systemFontOfSize(11.0);
        let color = NSColor::labelColor();
        let attributes = NSDictionary::<NSString, AnyObject>::from_slices(
            &[unsafe { NSFontAttributeName }, unsafe { NSForegroundColorAttributeName }],
            &[&*font as &AnyObject, &*color as &AnyObject],
        );
        let size = unsafe { text.sizeWithAttributes(Some(&attributes)) };
        let c = middle(self.ivars().frame.get());
        let back = NSRect::new(
            NSPoint::new(c.x - size.width * 0.5 - 6.0, c.y - size.height * 0.5 - 2.0),
            NSSize::new(size.width + 12.0, size.height + 4.0),
        );
        NSColor::windowBackgroundColor().setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(back, 6.0, 6.0).fill();
        let at = NSPoint::new(c.x - size.width * 0.5, c.y - size.height * 0.5);
        unsafe { text.drawAtPoint_withAttributes(at, Some(&attributes)) };
    }

    pub fn show(&self, purpose: &Purpose) {
        *self.ivars().layers.borrow_mut() = purpose.unit_layers();
        self.setNeedsDisplay(true);
    }

    /// Put the signature's box at `on_screen`, turned, with the buttons beneath it.
    pub fn follow(&self, on_screen: NSRect, degrees: f32) {
        let straight = PageRect::new(0.0, 0.0, on_screen.size.width as f32, on_screen.size.height as f32);
        let bounds = turned_bounds(straight, degrees);
        let (w, h) = (f64::from(bounds.width), f64::from(bounds.height));
        let c = middle(on_screen);
        let width = (w + TURN_ZONE * 2.0).max(BUTTONS_WIDTH + 12.0);
        let height = h + TURN_ZONE * 2.0 + BUTTONS_HEIGHT;
        let room = unsafe { self.superview() }.map_or(f64::MAX, |v| v.bounds().size.height - CONTROLS_HEIGHT);
        let above = c.y + h * 0.5 + TURN_ZONE + BUTTONS_HEIGHT > room;
        let top = if above { TURN_ZONE + BUTTONS_HEIGHT } else { TURN_ZONE };
        let frame = NSRect::new(NSPoint::new(c.x - width * 0.5, c.y - h * 0.5 - top), NSSize::new(width, height));
        if self.frame() == frame && self.ivars().degrees.get() == degrees {
            return;
        }
        self.setFrame(frame);
        self.ivars().degrees.set(degrees);
        self.ivars().buttons_above.set(above);
        let at = NSPoint::new((width - on_screen.size.width) * 0.5, top + (h - on_screen.size.height) * 0.5);
        self.ivars().frame.set(NSRect::new(at, on_screen.size));
        for (i, button) in self.ivars().buttons.borrow().iter().enumerate() {
            let x = (width - BUTTONS_WIDTH) * 0.5 + i as f64 * BUTTONS_WIDTH * 0.5;
            let at = NSPoint::new(x, if above { 3.0 } else { height - BUTTONS_HEIGHT - 1.0 });
            button.setFrame(NSRect::new(at, NSSize::new(BUTTONS_WIDTH * 0.5, 28.0)));
        }
        self.setNeedsDisplay(true);
    }

    /// Keep only the ink, until the page shows it.
    pub fn settle(&self) {
        self.ivars().settled.set(true);
        for button in self.ivars().buttons.borrow().iter() {
            button.setHidden(true);
        }
        self.setNeedsDisplay(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_keeps_the_shape_and_stays_on_the_page() {
        let rect = PageRect::new(100.0, 100.0, 80.0, 20.0);
        let page = (600.0, 800.0);
        let at = PagePoint::new(110.0, 105.0);
        let moved = dragged(Grab { hold: Hold::Move, rect, degrees: 0.0, at }, PagePoint::new(1000.0, 205.0), page);
        assert_eq!((moved.x, moved.y, moved.width), (520.0, 200.0, 80.0));

        // From the bottom right corner, the top left one stays.
        let grab = Grab { hold: Hold::Resize(PagePoint::new(100.0, 100.0)), rect, degrees: 0.0, at: PagePoint::new(180.0, 120.0) };
        let grown = dragged(grab, PagePoint::new(260.0, 120.0), page);
        assert_eq!((grown.x, grown.y, grown.width, grown.height), (100.0, 100.0, 160.0, 40.0));
        assert_eq!(dragged(grab, PagePoint::new(0.0, 0.0), page).width, SMALLEST);
        assert!(dragged(grab, PagePoint::new(5000.0, 120.0), page).right() <= 600.0);

        // From the top left corner, the bottom right one stays.
        let grab = Grab { hold: Hold::Resize(PagePoint::new(180.0, 120.0)), rect, degrees: 0.0, at: PagePoint::new(100.0, 100.0) };
        let grown = dragged(grab, PagePoint::new(20.0, 100.0), page);
        assert_eq!((grown.right(), grown.bottom(), grown.width), (180.0, 120.0, 160.0));
    }

    #[test]
    fn turning_follows_the_pointer_and_settles_when_straight() {
        let rect = PageRect::new(100.0, 100.0, 80.0, 20.0);
        let page = (600.0, 800.0);
        let grab = Grab { hold: Hold::Turn, rect, degrees: 0.0, at: PagePoint::new(180.0, 110.0) };
        // From the right of the middle to straight below it: a quarter turn clockwise.
        assert_eq!(swung(grab, PagePoint::new(140.0, 300.0), false), 90.0);
        assert_eq!(swung(grab, PagePoint::new(240.0, 111.0), false), 0.0);
        assert_eq!(swung(grab, PagePoint::new(240.0, 140.0), true), 15.0);
        assert_eq!((snapped(350.0, false), snapped(181.0, false), snapped(20.0, false)), (-10.0, -180.0, 20.0));

        // Resizing a turned box leaves the opposite corner where it is on the page.
        let fixed = PagePoint::new(rect.x, rect.y);
        let before = turned(rect, 30.0, (fixed.x, fixed.y));
        let at = turned(rect, 30.0, (rect.right(), rect.bottom()));
        let grab = Grab { hold: Hold::Resize(fixed), rect, degrees: 30.0, at: PagePoint::new(at.0, at.1) };
        let to = turned(rect, 30.0, (rect.right() + 40.0, rect.bottom() + 10.0));
        let r = dragged(grab, PagePoint::new(to.0, to.1), page);
        let after = turned(r, 30.0, (r.x, r.y));
        assert!((r.width - 120.0).abs() < 0.01, "{r:?}");
        assert!((before.0 - after.0).abs() < 0.01 && (before.1 - after.1).abs() < 0.01);

        let kept = turned_bounds(kept_on_page(PageRect::new(-30.0, 0.0, 80.0, 20.0), 90.0, page), 90.0);
        assert!(kept.x >= -0.01 && kept.y >= -0.01);
    }
}
