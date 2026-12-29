//! Drawing shapes on the page. A new shape stays selected, so that it can still be moved,
//! resized and restyled; clicking elsewhere puts it down.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSBezierPath, NSColor, NSLineJoinStyle, NSView};
use objc2_foundation::{MainThreadMarker, NSObjectProtocol, NSPoint, NSRect, NSSize};
use oxie_core::{DocumentCommand, PageIndex, PagePoint, PageRect, Shape, ShapeFill, ShapeKind, ShapeStyle, evened};

use crate::ink::{bezier_path, ink_color};
use crate::state::DocumentTabState;

const HANDLE: f64 = 9.0;
const MARGIN: f64 = 12.0;

/// Where the page is on screen: a point on it goes to `at + x * right + y * down`.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct OnScreen {
    at: (f64, f64),
    right: (f64, f64),
    down: (f64, f64),
}

impl OnScreen {
    pub fn of(st: &DocumentTabState, page: PageIndex) -> Option<Self> {
        let spot = |x, y| {
            let r = st.page_rect_to_screen(page, PageRect::new(x, y, 0.0, 0.0))?;
            Some((f64::from(r[0]), f64::from(r[1])))
        };
        // Measured over a distance, as positions on screen are rounded.
        const FAR: f32 = 100.0;
        let (at, x, y) = (spot(0.0, 0.0)?, spot(FAR, 0.0)?, spot(0.0, FAR)?);
        let step = |p: (f64, f64)| ((p.0 - at.0) / f64::from(FAR), (p.1 - at.1) / f64::from(FAR));
        Some(Self { at, right: step(x), down: step(y) })
    }

    pub fn point(&self, x: f32, y: f32) -> NSPoint {
        let (x, y) = (f64::from(x), f64::from(y));
        NSPoint::new(
            self.at.0 + x * self.right.0 + y * self.down.0,
            self.at.1 + x * self.right.1 + y * self.down.1,
        )
    }

    pub fn scale(&self) -> f64 {
        self.right.0.hypot(self.right.1)
    }
}

#[derive(Default)]
pub struct ShapeViewIvars {
    shape: Cell<Option<Shape>>,
    place: Cell<OnScreen>,
    selected: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieShapeView"]
    #[ivars = ShapeViewIvars]
    pub struct ShapeView;

    unsafe impl NSObjectProtocol for ShapeView {}

    impl ShapeView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// The page handles the mouse.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            let v = self.ivars();
            let (Some(shape), place, origin) = (v.shape.get(), v.place.get(), self.frame().origin) else {
                return;
            };
            let map = |x: f32, y: f32| {
                let p = place.point(x, y);
                NSPoint::new(p.x - origin.x, p.y - origin.y)
            };
            paint(&shape, place.scale(), &ink_color(shape.color), map);
            if !v.selected.get() {
                return;
            }
            NSColor::controlAccentColor().setStroke();
            for p in shape.handles() {
                let c = map(p.x, p.y);
                let at = NSPoint::new(c.x - HANDLE * 0.5, c.y - HANDLE * 0.5);
                let knob = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(at, NSSize::new(HANDLE, HANDLE)));
                NSColor::whiteColor().setFill();
                knob.fill();
                knob.setLineWidth(1.5);
                knob.stroke();
            }
        }
    }
);

/// Draw a shape the way it will be in the PDF.
pub fn paint(shape: &Shape, scale: f64, color: &NSColor, map: impl Fn(f32, f32) -> NSPoint) {
    let style = shape.style;
    let line = bezier_path(&shape.outline(), &map);
    if style.fill != ShapeFill::None && !style.kind.is_line() {
        color.colorWithAlphaComponent(style.fill.alpha().into()).setFill();
        line.fill();
    }
    color.set();
    line.setLineWidth(f64::from(style.width) * scale);
    line.setLineJoinStyle(if style.kind == ShapeKind::Box { NSLineJoinStyle::Miter } else { NSLineJoinStyle::Round });
    if let Some(dash) = style.dash() {
        let dash = dash.map(|d| f64::from(d) * scale);
        unsafe { line.setLineDash_count_phase(dash.as_ptr(), 2, 0.0) };
    }
    line.stroke();
    bezier_path(&shape.heads(), &map).fill();
}

#[derive(Clone, Copy)]
enum Grab {
    New,
    Move,
    Handle(usize),
}

#[derive(Clone, Copy)]
struct Draft {
    page: PageIndex,
    shape: Shape,
    /// How it was, if it was already on the page.
    before: Option<Shape>,
    grab: Option<Grab>,
    /// The shape and pointer when the drag began.
    start: (Shape, PagePoint),
}

pub enum Change {
    Color([u8; 3]),
    Width(f32),
    Dashed(bool),
    Fill(ShapeFill),
}

#[derive(Default)]
pub struct ShapeTool {
    draft: Cell<Option<Draft>>,
    view: RefCell<Option<Retained<ShapeView>>>,
}

fn page_size(st: &DocumentTabState, page: PageIndex) -> (f32, f32) {
    st.page_sizes.get(page.as_usize()).map_or((f32::MAX, f32::MAX), |s| (s.width_pt, s.height_pt))
}

impl ShapeTool {
    pub fn has_selection(&self) -> bool {
        self.draft.get().is_some()
    }

    pub fn is_dragging(&self) -> bool {
        self.draft.get().is_some_and(|d| d.grab.is_some())
    }

    /// The handle or inside of the selected shape at a point.
    fn grab_at(&self, st: &DocumentTabState, page: PageIndex, at: PagePoint) -> Option<Grab> {
        let d = self.draft.get().filter(|d| d.page == page)?;
        let place = OnScreen::of(st, page)?;
        let p = place.point(at.x, at.y);
        let near = |h: &PagePoint| {
            let h = place.point(h.x, h.y);
            (h.x - p.x).hypot(h.y - p.y) <= HANDLE
        };
        // The last handle wins, so that a short line can still be made longer.
        if let Some(i) = d.shape.handles().iter().rposition(near) {
            return Some(Grab::Handle(i));
        }
        let inside = !d.shape.style.kind.is_line() && d.shape.frame().contains(at);
        (inside || d.shape.is_hit(at)).then_some(Grab::Move)
    }

    /// Whether the pointer is over something to move, instead of a place to draw.
    pub fn would_move(&self, st: &DocumentTabState, page: PageIndex, at: PagePoint) -> bool {
        match self.grab_at(st, page, at) {
            Some(Grab::Handle(_)) => false,
            Some(_) => true,
            None => st.form_layouts.get(&page).is_some_and(|l| l.shapes.iter().any(|s| s.is_hit(at))),
        }
    }

    /// The mouse went down on the page. Gives the view of a shape that was put down by it.
    pub fn press(&self, st: &mut DocumentTabState, page: PageIndex, at: PagePoint) -> Option<Retained<ShapeView>> {
        if let (Some(grab), Some(mut d)) = (self.grab_at(st, page, at), self.draft.get()) {
            d.grab = Some(grab);
            d.start = (d.shape, at);
            self.draft.set(Some(d));
            return None;
        }
        let ghost = self.settle(st);
        let found = st.form_layouts.get_mut(&page).and_then(|layout| {
            let i = layout.shapes.iter().rposition(|s| s.is_hit(at))?;
            Some(layout.shapes.remove(i))
        });
        let (shape, grab) = if let Some(shape) = found {
            st.submit_command(DocumentCommand::LiftShape { page, bounds: shape.bounds() });
            // The bar shows, and changes, the shape that is selected.
            st.shape_style = shape.style;
            let [r, g, b] = shape.color;
            st.active_edit_color = [r, g, b, 255];
            (shape, Grab::Move)
        } else {
            let [r, g, b, _] = st.active_edit_color;
            (Shape { style: st.shape_style, from: at, to: at, color: [r, g, b] }, Grab::New)
        };
        self.draft.set(Some(Draft { page, shape, before: found, grab: Some(grab), start: (shape, at) }));
        ghost
    }

    pub fn drag(&self, st: &DocumentTabState, page: PageIndex, to: PagePoint, even: bool) {
        let Some(mut d) = self.draft.get().filter(|d| d.page == page) else {
            return;
        };
        let (shape, at) = d.start;
        d.shape = match d.grab {
            Some(Grab::New) => {
                let to = if even { evened(at, to, shape.style.kind.is_line()) } else { to };
                Shape { from: at, to, ..shape }
            }
            Some(Grab::Handle(i)) => shape.resized(i, to, even),
            Some(Grab::Move) => shape.moved(to.x - at.x, to.y - at.y, page_size(st, page)),
            None => return,
        };
        self.draft.set(Some(d));
    }

    /// The mouse came up. A click that drew nothing leaves nothing.
    pub fn release(&self) {
        if let Some(mut d) = self.draft.take() {
            let empty = matches!(d.grab, Some(Grab::New)) && d.shape.is_tiny();
            d.grab = None;
            if empty {
                self.remove_view();
            } else {
                self.draft.set(Some(d));
            }
        }
    }

    pub fn restyle(&self, change: &Change) {
        if let Some(mut d) = self.draft.get() {
            match *change {
                Change::Color(color) => d.shape.color = color,
                Change::Width(width) => d.shape.style.width = width,
                Change::Dashed(dashed) => d.shape.style.dashed = dashed,
                Change::Fill(fill) => d.shape.style.fill = fill,
            }
            self.draft.set(Some(d));
        }
    }

    pub fn nudge(&self, st: &DocumentTabState, dx: f32, dy: f32) {
        if let Some(mut d) = self.draft.get() {
            d.shape = d.shape.moved(dx, dy, page_size(st, d.page));
            self.draft.set(Some(d));
        }
    }

    /// Put the selected shape on the page. Its view stays until the page shows it.
    pub fn settle(&self, st: &mut DocumentTabState) -> Option<Retained<ShapeView>> {
        let d = self.draft.take()?;
        let view = self.view.take();
        if d.before == Some(d.shape) {
            // Nothing changed, so leave no edit behind.
            st.submit_undo();
        } else if d.before.is_some() || !d.shape.is_tiny() {
            st.submit_command(DocumentCommand::PutShape { page: d.page, shape: d.shape, lifted: d.before.is_some() });
        }
        if let Some(v) = &view {
            v.ivars().selected.set(false);
            v.setNeedsDisplay(true);
        }
        view
    }

    /// Delete the selected shape.
    pub fn delete(&self) {
        self.draft.set(None);
        self.remove_view();
    }

    fn remove_view(&self) {
        if let Some(view) = self.view.take() {
            view.removeFromSuperview();
        }
    }

    /// Show the selected shape where it is on screen now.
    pub fn track(&self, st: &DocumentTabState, page_view: &NSView, mtm: MainThreadMarker) {
        let Some(d) = self.draft.get() else {
            return;
        };
        let view = self
            .view
            .borrow_mut()
            .get_or_insert_with(|| {
                let this = mtm.alloc().set_ivars(ShapeViewIvars::default());
                let view: Retained<ShapeView> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
                page_view.addSubview(&view);
                view
            })
            .clone();
        let place = OnScreen::of(st, d.page).filter(|_| st.shows_page(d.page));
        view.setHidden(place.is_none());
        let Some(place) = place else {
            return;
        };
        let b = d.shape.bounds();
        let (p, q) = (place.point(b.x, b.y), place.point(b.right(), b.bottom()));
        let frame = NSRect::new(
            NSPoint::new(p.x.min(q.x) - MARGIN, p.y.min(q.y) - MARGIN),
            NSSize::new((p.x - q.x).abs() + MARGIN * 2.0, (p.y - q.y).abs() + MARGIN * 2.0),
        );
        let v = view.ivars();
        let selected = !matches!(d.grab, Some(Grab::New));
        if view.frame() != frame || v.shape.get() != Some(d.shape) || v.place.get() != place || v.selected.get() != selected {
            view.setFrame(frame);
            v.shape.set(Some(d.shape));
            v.place.set(place);
            v.selected.set(selected);
            view.setNeedsDisplay(true);
        }
    }
}

/// A small picture of a shape or style, for a button.
pub fn button_picture(style: ShapeStyle, color: &NSColor) -> Retained<objc2_app_kit::NSImage> {
    let color = objc2::Message::retain(color);
    let draw = block2::RcBlock::new(move |_: NSRect| {
        let (from, to) = match style.kind {
            ShapeKind::Line if style.width > 1.5 || style.dashed => ((2.0, 9.0), (20.0, 9.0)),
            ShapeKind::Line | ShapeKind::Arrow | ShapeKind::DoubleArrow => ((4.0, 15.0), (18.0, 3.0)),
            ShapeKind::Box | ShapeKind::RoundBox | ShapeKind::Oval => ((2.5, 3.5), (19.5, 14.5)),
            _ => ((3.5, 2.0), (18.5, 16.0)),
        };
        let shape =
            Shape { style, from: PagePoint::new(from.0, from.1), to: PagePoint::new(to.0, to.1), color: [0; 3] };
        paint(&shape, 1.0, &color, |x, y| NSPoint::new(x.into(), y.into()));
        true.into()
    });
    objc2_app_kit::NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(22.0, 18.0), true, &draw)
}
