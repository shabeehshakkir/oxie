//! Putting form fields, buttons and links on the page. The picked one shows handles, and can be
//! moved, resized and changed until something else is picked.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::{MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSBezierPath, NSColor, NSView};
use objc2_foundation::{MainThreadMarker, NSObjectProtocol, NSPoint, NSRect, NSSize};
use oxie_core::{
    Control, ControlAction, ControlKind, DocumentCommand, FormFieldKind, PageIndex, PagePoint, PageRect,
    PlacedControl, control_for_blank, label_beside, rects_intersect, resized_control,
};

use crate::shape_tool::OnScreen;
use crate::state::{DocumentTabState, EDIT_SWATCHES};

const HANDLE: f64 = 9.0;
const MARGIN: f64 = 8.0;
/// A drag shorter than this is a click.
const CLICK: f32 = 4.0;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieFieldView"]
    #[ivars = ()]
    pub struct FieldView;

    unsafe impl NSObjectProtocol for FieldView {}

    impl FieldView {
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
            let b = self.bounds();
            let inner = NSRect::new(
                NSPoint::new(MARGIN, MARGIN),
                NSSize::new(b.size.width - MARGIN * 2.0, b.size.height - MARGIN * 2.0),
            );
            let accent = NSColor::controlAccentColor();
            let frame = NSBezierPath::bezierPathWithRect(inner);
            accent.colorWithAlphaComponent(0.14).setFill();
            frame.fill();
            accent.setStroke();
            frame.setLineWidth(1.5);
            frame.stroke();
            let (l, t) = (inner.origin.x, inner.origin.y);
            let (r, b) = (l + inner.size.width, t + inner.size.height);
            for (x, y) in [(l, t), (r, t), (r, b), (l, b)] {
                let at = NSPoint::new(x - HANDLE * 0.5, y - HANDLE * 0.5);
                let knob = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(at, NSSize::new(HANDLE, HANDLE)));
                NSColor::whiteColor().setFill();
                knob.fill();
                knob.setLineWidth(1.5);
                knob.stroke();
            }
        }
    }
);

#[derive(Clone, Copy, PartialEq)]
enum Grab {
    New,
    Move,
    Corner(usize),
}

struct Picked {
    page: PageIndex,
    /// Not known until the page has been read again with a new one on it.
    index: Option<u32>,
    /// As it is in the document, or will be once the edits made so far are applied.
    saved: Control,
    control: Control,
    grab: Option<Grab>,
    /// The box and the pointer when the drag began.
    start: (PageRect, PagePoint),
    /// Placed a moment ago: the next click places another one.
    fresh: bool,
    /// It needs an answer, such as where a link leads.
    ask: bool,
}

#[derive(Default)]
pub struct FieldTool {
    picked: RefCell<Option<Picked>>,
    view: RefCell<Option<Retained<FieldView>>>,
    /// Which of `KINDS` a click places.
    kind: Cell<usize>,
}

/// What can be placed, with its symbol.
pub const KINDS: [(&str, &str, &str); 5] = [
    ("Text", "character.cursor.ibeam", "A box to type in"),
    ("Checkbox", "checkmark.square", "A box to tick"),
    ("Choice", "chevron.up.chevron.down.square", "A list to choose from"),
    ("Button", "button.horizontal", "Goes to a page or website, prints, or clears the form"),
    ("Link", "link", "Makes anything on the page lead somewhere"),
];

fn kind_of(index: usize, st: &DocumentTabState) -> ControlKind {
    match index {
        0 => ControlKind::Text { multiline: false, comb: None },
        1 => ControlKind::CheckBox,
        2 => ControlKind::Choice { options: vec!["First".into(), "Second".into(), "Third".into()] },
        3 => {
            // The first color is meant for highlighting.
            let [r, g, b, _] = st.active_edit_color;
            let is_first = EDIT_SWATCHES[0].rgba[..3] == [r, g, b];
            let [r, g, b, _] = if is_first { EDIT_SWATCHES[2].rgba } else { [r, g, b, 255] };
            ControlKind::Button { title: "Button".into(), color: [r, g, b], action: ControlAction::None }
        }
        _ => ControlKind::Link { action: ControlAction::None },
    }
}

fn page_size(st: &DocumentTabState, page: PageIndex) -> (f32, f32) {
    st.page_sizes.get(page.as_usize()).map_or((f32::MAX, f32::MAX), |s| (s.width_pt, s.height_pt))
}

/// `r` moved so that it is on the page as far as it fits.
fn on_page(st: &DocumentTabState, page: PageIndex, r: PageRect) -> PageRect {
    let (w, h) = page_size(st, page);
    PageRect::new(r.x.clamp(0.0, (w - r.width).max(0.0)), r.y.clamp(0.0, (h - r.height).max(0.0)), r.width, r.height)
}

fn control_at(st: &DocumentTabState, page: PageIndex, at: PagePoint) -> Option<&PlacedControl> {
    let hit = st.form_layouts.get(&page)?.controls.iter().filter(|c| c.control.rect.contains(at));
    // The smallest, as a link can cover a whole picture.
    hit.min_by(|a, b| {
        let area = |c: &PlacedControl| c.control.rect.width * c.control.rect.height;
        area(a).total_cmp(&area(b))
    })
}

/// Real fields for all blanks that were found on a page.
pub fn fields_for_blanks(st: &DocumentTabState, page: PageIndex) -> Vec<Control> {
    let Some(layout) = st.form_layouts.get(&page) else { return Vec::new() };
    let text = st.search_index.page_text(page);
    let taken = |r: PageRect| layout.controls.iter().any(|c| rects_intersect(c.control.rect, r));
    let blanks = layout.fields.iter().filter(|f| layout.is_fillable(f, true) && !taken(f.rect));
    blanks.filter_map(|f| control_for_blank(f, text)).collect()
}

impl FieldTool {
    pub fn kind(&self) -> usize {
        self.kind.get()
    }

    pub fn choose_kind(&self, kind: usize) {
        self.kind.set(kind);
    }

    pub fn is_dragging(&self) -> bool {
        self.picked.borrow().as_ref().is_some_and(|p| p.grab.is_some())
    }

    pub fn has_selection(&self) -> bool {
        self.picked.borrow().is_some()
    }

    fn grab_at(&self, st: &DocumentTabState, page: PageIndex, at: PagePoint) -> Option<Grab> {
        let picked = self.picked.borrow();
        let p = picked.as_ref().filter(|p| p.page == page && p.index.is_some())?;
        let place = OnScreen::of(st, page)?;
        let (r, here) = (p.control.rect, place.point(at.x, at.y));
        let corners = [(r.x, r.y), (r.right(), r.y), (r.right(), r.bottom()), (r.x, r.bottom())];
        let near = corners.iter().rposition(|c| {
            let c = place.point(c.0, c.1);
            (c.x - here.x).hypot(c.y - here.y) <= HANDLE
        });
        // A small one has to leave room for moving it.
        let small = f64::from(r.width.min(r.height)) * place.scale() < HANDLE * 3.0;
        if small && r.contains(at) {
            return Some(Grab::Move);
        }
        near.map(Grab::Corner).or_else(|| r.contains(at).then_some(Grab::Move))
    }

    /// Whether the pointer is over something to move, instead of a place for a new one.
    pub fn would_move(&self, st: &DocumentTabState, page: PageIndex, at: PagePoint) -> bool {
        match self.grab_at(st, page, at) {
            Some(grab) => grab == Grab::Move,
            None => control_at(st, page, at).is_some(),
        }
    }

    pub fn press(&self, st: &mut DocumentTabState, page: PageIndex, at: PagePoint) {
        if let Some(grab) = self.grab_at(st, page, at) {
            if let Some(p) = self.picked.borrow_mut().as_mut() {
                p.grab = Some(grab);
                p.start = (p.control.rect, at);
                p.fresh = false;
            }
            return;
        }
        let was_picked = self.picked.borrow().as_ref().is_some_and(|p| !p.fresh);
        self.settle(st);
        let picked = if let Some(found) = control_at(st, page, at) {
            Picked {
                page,
                index: Some(found.annot_index),
                saved: found.control.clone(),
                control: found.control.clone(),
                grab: Some(Grab::Move),
                start: (found.control.rect, at),
                fresh: false,
                ask: false,
            }
        } else {
            let rect = PageRect::new(at.x, at.y, 0.0, 0.0);
            let control = Control { kind: kind_of(self.kind.get(), st), rect, name: String::new(), required: false };
            // A click next to the picked one only puts it down; a drag still draws.
            let (saved, start) = (control.clone(), (rect, at));
            Picked { page, index: None, saved, control, grab: Some(Grab::New), start, fresh: !was_picked, ask: false }
        };
        self.picked.replace(Some(picked));
    }

    pub fn drag(&self, st: &DocumentTabState, page: PageIndex, to: PagePoint, even: bool) {
        let mut picked = self.picked.borrow_mut();
        let Some(p) = picked.as_mut().filter(|p| p.page == page) else { return };
        let (rect, at) = p.start;
        let (w, h) = page_size(st, page);
        let to = PagePoint::new(to.x.clamp(0.0, w), to.y.clamp(0.0, h));
        p.control.rect = match p.grab {
            Some(Grab::New) => {
                let (mut dx, mut dy) = (to.x - at.x, to.y - at.y);
                if even || matches!(p.control.kind, ControlKind::CheckBox) {
                    let side = dx.abs().max(dy.abs());
                    (dx, dy) = (side.copysign(dx), side.copysign(dy));
                }
                PageRect::new(at.x.min(at.x + dx), at.y.min(at.y + dy), dx.abs(), dy.abs())
            }
            Some(Grab::Move) => {
                // A hand that is not quite still does not move it.
                if (to.x - at.x).hypot(to.y - at.y) < 2.0 && p.control.rect == rect {
                    return;
                }
                on_page(st, page, PageRect { x: rect.x + to.x - at.x, y: rect.y + to.y - at.y, ..rect })
            }
            Some(Grab::Corner(i)) => {
                resized_control(rect, i, (to.x, to.y), even || matches!(p.control.kind, ControlKind::CheckBox))
            }
            None => return,
        };
    }

    pub fn release(&self, st: &mut DocumentTabState) {
        let Some(mut p) = self.picked.take() else { return };
        let Some(grab) = p.grab.take() else {
            self.picked.replace(Some(p));
            return;
        };
        if grab != Grab::New {
            submit(st, &mut p);
            self.picked.replace(Some(p));
            return;
        }
        let r = p.control.rect;
        if r.width.max(r.height) < CLICK {
            if !p.fresh {
                self.remove_view();
                return;
            }
            p.control.rect = click_rect(st, p.page, p.start.1, &p.control.kind);
        } else {
            p.control.rect = PageRect::new(r.x, r.y, r.width.max(10.0), r.height.max(10.0));
        }
        if p.control.kind.is_field() && !matches!(p.control.kind, ControlKind::Button { .. }) {
            let text = st.search_index.page_text(p.page);
            p.control.name = text.and_then(|t| label_beside(t, p.control.rect)).unwrap_or_default();
        }
        p.saved = p.control.clone();
        p.fresh = true;
        p.ask = matches!(
            p.control.kind,
            ControlKind::Button { .. } | ControlKind::Link { .. } | ControlKind::Choice { .. }
        );
        st.submit_command(DocumentCommand::PutControls {
            page: p.page,
            controls: vec![p.control.clone()],
            framed: true,
        });
        self.picked.replace(Some(p));
    }

    pub fn nudge(&self, st: &DocumentTabState, dx: f32, dy: f32) {
        if let Some(p) = self.picked.borrow_mut().as_mut().filter(|p| p.index.is_some()) {
            let r = p.control.rect;
            p.control.rect = on_page(st, p.page, PageRect { x: r.x + dx, y: r.y + dy, ..r });
        }
    }

    /// What the picked one is, and where, if it can be changed now.
    pub fn picked(&self) -> Option<(PageIndex, Control)> {
        let picked = self.picked.borrow();
        let p = picked.as_ref().filter(|p| p.index.is_some() && p.grab.is_none())?;
        Some((p.page, p.control.clone()))
    }

    /// Change the picked one. The box stays where it is now.
    pub fn change(&self, st: &mut DocumentTabState, to: Control) {
        if let Some(p) = self.picked.borrow_mut().as_mut().filter(|p| p.index.is_some()) {
            p.control = Control { rect: p.control.rect, ..to };
            submit(st, p);
        }
    }

    /// Give a picked button this color.
    pub fn recolor(&self, st: &mut DocumentTabState, to: [u8; 3]) {
        if let Some((_, mut control)) = self.picked()
            && let ControlKind::Button { color, .. } = &mut control.kind
        {
            *color = to;
            self.change(st, control);
        }
    }

    pub fn delete(&self, st: &mut DocumentTabState) {
        if let Some(Picked { page, index: Some(annot_index), .. }) = self.picked.take() {
            st.submit_command(DocumentCommand::RemoveControl { page, annot_index });
        }
        st.picked_control = None;
        self.remove_view();
    }

    /// Put the picked one down where it is now.
    pub fn settle(&self, st: &mut DocumentTabState) {
        if let Some(mut p) = self.picked.take()
            && p.grab.is_none_or(|g| g != Grab::New)
        {
            submit(st, &mut p);
        }
        st.picked_control = None;
        self.remove_view();
    }

    fn remove_view(&self) {
        if let Some(view) = self.view.take() {
            view.removeFromSuperview();
        }
    }

    /// Follow what became of the picked one in the document. Gives whether to ask about it now.
    fn sync(&self, st: &DocumentTabState) -> bool {
        let mut slot = self.picked.borrow_mut();
        let Some(p) = slot.as_mut() else { return false };
        if p.grab.is_some() || p.control != p.saved || !st.layout_is_current(p.page) {
            return false;
        }
        let same_kind = |c: &&PlacedControl| c.control.kind.label() == p.control.kind.label();
        let placed = st.form_layouts.get(&p.page).into_iter().flat_map(|l| &l.controls).filter(same_kind);
        let found = match p.index {
            Some(i) => placed.into_iter().find(|c| c.annot_index == i),
            None => placed.filter(|c| c.control.rect.is_close_to(p.control.rect, 0.6)).max_by_key(|c| c.annot_index),
        };
        let Some(found) = found.cloned() else {
            *slot = None;
            drop(slot);
            self.remove_view();
            return false;
        };
        p.index = Some(found.annot_index);
        p.saved = found.control.clone();
        p.control = found.control;
        std::mem::take(&mut p.ask)
    }

    /// Show the picked one where it is on screen now. Gives whether to ask about it.
    pub fn track(&self, st: &mut DocumentTabState, page_view: &NSView, mtm: MainThreadMarker) -> bool {
        let ask = self.sync(st);
        let picked = self.picked.borrow();
        st.picked_control = picked.as_ref().and_then(|p| Some((p.page, p.index?)));
        let Some(p) = picked.as_ref() else { return false };
        let r = p.control.rect;
        let empty = p.grab == Some(Grab::New) && r.width.max(r.height) < CLICK;
        let place = OnScreen::of(st, p.page).filter(|_| st.shows_page(p.page) && !empty);
        let view = self
            .view
            .borrow_mut()
            .get_or_insert_with(|| {
                let this = mtm.alloc().set_ivars(());
                let view: Retained<FieldView> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
                page_view.addSubview(&view);
                view
            })
            .clone();
        view.setHidden(place.is_none());
        if let Some(place) = place {
            let (a, b) = (place.point(r.x, r.y), place.point(r.right(), r.bottom()));
            let frame = NSRect::new(
                NSPoint::new(a.x.min(b.x) - MARGIN, a.y.min(b.y) - MARGIN),
                NSSize::new((a.x - b.x).abs() + MARGIN * 2.0, (a.y - b.y).abs() + MARGIN * 2.0),
            );
            if view.frame() != frame {
                view.setFrame(frame);
                view.setNeedsDisplay(true);
            }
        }
        ask
    }

    /// Where the picked one is in the page view.
    pub fn frame(&self) -> Option<NSRect> {
        let f = self.view.borrow().as_ref().filter(|v| !v.isHidden())?.frame();
        Some(NSRect::new(
            NSPoint::new(f.origin.x + MARGIN, f.origin.y + MARGIN),
            NSSize::new(f.size.width - MARGIN * 2.0, f.size.height - MARGIN * 2.0),
        ))
    }
}

fn submit(st: &mut DocumentTabState, p: &mut Picked) {
    let Some(annot_index) = p.index.filter(|_| p.control != p.saved) else { return };
    let before = std::mem::replace(&mut p.saved, p.control.clone());
    st.submit_command(DocumentCommand::ChangeControl { page: p.page, annot_index, before, after: p.control.clone() });
}

/// Where a click puts a new one: exactly on a blank if there is one, or else beside the pointer.
fn click_rect(st: &DocumentTabState, page: PageIndex, at: PagePoint, kind: &ControlKind) -> PageRect {
    let layout = st.form_layouts.get(&page);
    let blank = layout.and_then(|l| l.hit_test(at, true)).filter(|f| {
        !f.is_acro()
            && match kind {
                ControlKind::CheckBox => f.kind.is_checkbox_like(),
                ControlKind::Text { .. } | ControlKind::Choice { .. } => {
                    f.kind.is_text_editable() && !matches!(f.kind, FormFieldKind::CombField { .. })
                }
                _ => false,
            }
    });
    if let Some(blank) = blank {
        return blank.rect;
    }
    let (w, h) = kind.usual_size();
    let x = if matches!(kind, ControlKind::CheckBox) { at.x - w * 0.5 } else { at.x };
    on_page(st, page, PageRect::new(x, at.y - h * 0.5, w, h))
}
