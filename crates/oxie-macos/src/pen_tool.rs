//! Drawing freehand. The line is shown just as it will be in the PDF.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSBezierPath, NSEvent, NSLineCapStyle, NSLineJoinStyle, NSView};
use objc2_foundation::{MainThreadMarker, NSObjectProtocol, NSPoint, NSRect, NSSize};
use oxie_core::{DocumentCommand, PageIndex, PagePoint, smooth_stroke, stroke_curve};

use crate::ink::{bezier_path, ink_color};
use crate::shape_tool::OnScreen;
use crate::state::DocumentTabState;

const PEN: f32 = 2.2;
/// The last points, whose part of the line still changes, and the room around them.
const TAIL: usize = 4;
const TAIL_ROOM: f64 = 44.0;

#[derive(Default)]
pub struct PenViewIvars {
    raw: RefCell<Vec<PagePoint>>,
    pixel: Cell<f32>,
    color: Cell<[u8; 3]>,
    place: Cell<OnScreen>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxiePenView"]
    #[ivars = PenViewIvars]
    pub struct PenView;

    unsafe impl NSObjectProtocol for PenView {}

    impl PenView {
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
            let place = v.place.get();
            let line: Retained<NSBezierPath> =
                bezier_path(&stroke_curve(&smooth_stroke(&v.raw.borrow(), v.pixel.get())), |x, y| place.point(x, y));
            ink_color(v.color.get()).setStroke();
            line.setLineWidth(f64::from(PEN) * place.scale());
            line.setLineCapStyle(NSLineCapStyle::Round);
            line.setLineJoinStyle(NSLineJoinStyle::Round);
            line.stroke();
        }
    }
);

#[derive(Default)]
pub struct PenTool {
    stroke: RefCell<Option<(PageIndex, Retained<PenView>)>>,
}

impl PenTool {
    pub fn is_drawing(&self) -> bool {
        self.stroke.borrow().is_some()
    }

    pub fn press(&self, st: &DocumentTabState, page_view: &NSView, page: PageIndex, at: PagePoint) {
        self.cancel();
        let Some(place) = OnScreen::of(st, page) else {
            return;
        };
        let [r, g, b, _] = st.active_edit_color;
        let ivars = PenViewIvars {
            raw: RefCell::new(vec![at]),
            pixel: Cell::new((1.0 / place.scale().max(0.01)) as f32),
            color: Cell::new([r, g, b]),
            place: Cell::new(place),
        };
        let this = MainThreadMarker::from(page_view).alloc().set_ivars(ivars);
        let view: Retained<PenView> = unsafe { msg_send![super(this), initWithFrame: page_view.bounds()] };
        page_view.addSubview(&view);
        self.stroke.replace(Some((page, view)));
        // Quick movements need every point, not only one per frame.
        NSEvent::setMouseCoalescingEnabled(false);
    }

    pub fn drag(&self, st: &DocumentTabState, page: PageIndex, to: PagePoint) {
        let stroke = self.stroke.borrow();
        let Some((_, view)) = stroke.as_ref().filter(|(p, _)| *p == page) else {
            return;
        };
        let v = view.ivars();
        let mut raw = v.raw.borrow_mut();
        if raw.last().is_some_and(|p| (to.x - p.x).hypot(to.y - p.y) < v.pixel.get() * 0.5) {
            return;
        }
        raw.push(to);
        let place = v.place.get();
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for p in raw.iter().rev().take(TAIL + 1) {
            let p = place.point(p.x, p.y);
            (x0, y0, x1, y1) = (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y));
        }
        drop(raw);
        let room = TAIL_ROOM + f64::from(PEN) * place.scale();
        view.setNeedsDisplayInRect(NSRect::new(
            NSPoint::new(x0 - room, y0 - room),
            NSSize::new(x1 - x0 + room * 2.0, y1 - y0 + room * 2.0),
        ));
        drop(stroke);
        self.track(st);
    }

    /// Put the line on the page. Its view stays until the page shows it.
    pub fn release(&self, st: &mut DocumentTabState) -> Option<Retained<NSView>> {
        let (page, view) = self.stroke.take()?;
        NSEvent::setMouseCoalescingEnabled(true);
        let v = view.ivars();
        let points = smooth_stroke(&v.raw.borrow(), v.pixel.get());
        if points.len() < 2 {
            view.removeFromSuperview();
            return None;
        }
        let [r, g, b] = v.color.get();
        st.submit_command(DocumentCommand::AddInk {
            page,
            strokes: vec![points],
            color: [r, g, b, 255],
            stroke_width_pt: PEN,
        });
        Some(Retained::into_super(view))
    }

    pub fn cancel(&self) {
        if let Some((_, view)) = self.stroke.take() {
            NSEvent::setMouseCoalescingEnabled(true);
            view.removeFromSuperview();
        }
    }

    /// Keep the line on its page if that moves while drawing.
    pub fn track(&self, st: &DocumentTabState) {
        if let Some((page, view)) = self.stroke.borrow().as_ref()
            && let Some(place) = OnScreen::of(st, *page)
            && place != view.ivars().place.replace(place)
        {
            view.setNeedsDisplay(true);
        }
    }
}
