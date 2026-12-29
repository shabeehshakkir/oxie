//! Virtualized Visual Page Organizer grid view with drag-and-drop multi-page reordering,
//! batch rotate/duplicate/delete/extract/crop actions, and interactive visual split dividers.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezelStyle, NSBezierPath, NSBox, NSBoxType, NSButton,
    NSCellImagePosition, NSColor, NSCompositingOperation, NSEvent, NSEventModifierFlags, NSFont,
    NSForegroundColorAttributeName, NSFontAttributeName, NSImage, NSImageView, NSMenu, NSMenuItem,
    NSPopUpButton, NSScrollView, NSSlider, NSStringDrawing, NSTextAlignment, NSTextField, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSDictionary, NSPoint, NSRect, NSSize, NSString,
};
use oxie_core::{DocumentCommand, PageIndex, PageSize, split_groups_from_dividers};

use crate::glass::{apply_capsule_shape, make_glass_surface, sf_symbol_sized, sf_symbol_tinted};
use crate::hud::HUD_BOTTOM_MARGIN;
use crate::state::TabStateRc;

const HEADER_HEIGHT: f64 = 48.0;
/// The floating bar of page tools.
const TOOLS_HEIGHT: f64 = 46.0;
const TOOL_WIDTH: f64 = 42.0;
const TOOL_GAP: f64 = 13.0;
const TOOLS_PAD: f64 = 9.0;
/// Room under the last row so the floating bar never covers it.
const PAD_BOTTOM: f64 = HUD_BOTTOM_MARGIN + TOOLS_HEIGHT + 16.0;
const MIN_SCALE: f64 = 0.7;
const MAX_SCALE: f64 = 1.4;
/// Below this width the size slider makes way for the other controls.
const SLIDER_MIN_WIDTH: f64 = 560.0;
const BASE_CARD_W: f64 = 152.0;
const BASE_CARD_H: f64 = 200.0;
const GAP_X: f64 = 24.0;
const GAP_Y: f64 = 28.0;
const PAD_X: f64 = 28.0;
const PAD_Y: f64 = 24.0;
const LABEL_H: f64 = 24.0;

const KEY_ESCAPE: u16 = 53;
const KEY_DELETE: u16 = 51;
const KEY_FORWARD_DELETE: u16 = 117;
const KEY_A: u16 = 0;
const KEY_Z: u16 = 6;
const KEY_RETURN: u16 = 36;
const KEY_LEFT: u16 = 123;
const KEY_RIGHT: u16 = 124;
const KEY_DOWN: u16 = 125;
const KEY_UP: u16 = 126;

pub struct OrganizerCallbacks {
    pub on_done: Rc<dyn Fn()>,
    pub on_open_page: Rc<dyn Fn(PageIndex)>,
    pub on_command: Rc<dyn Fn(DocumentCommand)>,
    pub on_extract: Rc<dyn Fn(Vec<PageIndex>)>,
    pub on_crop: Rc<dyn Fn(Vec<PageIndex>)>,
    pub on_split: Rc<dyn Fn(Vec<Vec<PageIndex>>)>,
    pub on_insert_blank: Rc<dyn Fn(u32)>,
    pub on_insert_pdf: Rc<dyn Fn()>,
    pub on_insert_images: Rc<dyn Fn()>,
    pub on_undo: Rc<dyn Fn()>,
    pub on_redo: Rc<dyn Fn()>,
}

#[derive(Clone, Copy)]
struct GridMetrics {
    cols: usize,
    card_w: f64,
    card_h: f64,
    start_x: f64,
    total_h: f64,
}

impl GridMetrics {
    fn compute(view_w: f64, page_count: usize, scale: f64) -> Self {
        let card_w = (BASE_CARD_W * scale).clamp(96.0, 260.0);
        let card_h = (BASE_CARD_H * scale).clamp(128.0, 340.0);
        let avail = (view_w - PAD_X * 2.0).max(card_w);
        let cols = (((avail + GAP_X) / (card_w + GAP_X)).floor() as usize).max(1);
        let used_w = cols as f64 * card_w + (cols.saturating_sub(1)) as f64 * GAP_X;
        let start_x = ((view_w - used_w) * 0.5).max(PAD_X);
        let rows = if page_count == 0 {
            0
        } else {
            page_count.div_ceil(cols)
        };
        let total_h = PAD_Y + PAD_BOTTOM
            + rows as f64 * (card_h + LABEL_H)
            + (rows.saturating_sub(1)) as f64 * GAP_Y;
        Self {
            cols,
            card_w,
            card_h,
            start_x,
            total_h: total_h.max(240.0),
        }
    }

    fn card_frame(&self, idx: usize) -> NSRect {
        let row = idx / self.cols;
        let col = idx % self.cols;
        let x = self.start_x + col as f64 * (self.card_w + GAP_X);
        let y = PAD_Y + row as f64 * (self.card_h + LABEL_H + GAP_Y);
        NSRect::new(NSPoint::new(x, y), NSSize::new(self.card_w, self.card_h))
    }

    fn paper_rect(&self, card: NSRect, size: PageSize) -> NSRect {
        let inset = 6.0;
        let max_w = (card.size.width - inset * 2.0).max(20.0);
        let max_h = (card.size.height - inset * 2.0).max(20.0);
        let aspect = if size.height_pt > 0.0 {
            (size.width_pt / size.height_pt) as f64
        } else {
            612.0 / 792.0
        };
        let (pw, ph) = if max_w / max_h > aspect {
            (max_h * aspect, max_h)
        } else {
            (max_w, max_w / aspect)
        };
        let x = card.origin.x + (card.size.width - pw) * 0.5;
        let y = card.origin.y + (card.size.height - ph) * 0.5;
        NSRect::new(NSPoint::new(x, y), NSSize::new(pw, ph))
    }

    fn hit_card(&self, pt: NSPoint, page_count: usize) -> Option<u32> {
        for i in 0..page_count {
            let f = self.card_frame(i);
            let hit = NSRect::new(
                f.origin,
                NSSize::new(f.size.width, f.size.height + LABEL_H),
            );
            if pt.x >= hit.origin.x
                && pt.x <= hit.origin.x + hit.size.width
                && pt.y >= hit.origin.y
                && pt.y <= hit.origin.y + hit.size.height
            {
                return Some(i as u32);
            }
        }
        None
    }

    /// Hit-test the vertical gutter immediately after page `i` (for visual split dividers).
    fn hit_gutter(&self, pt: NSPoint, page_count: usize) -> Option<u32> {
        for i in 0..page_count.saturating_sub(1) {
            let f = self.card_frame(i);
            let gx = f.origin.x + f.size.width;
            if pt.x >= gx - 2.0
                && pt.x <= gx + GAP_X + 2.0
                && pt.y >= f.origin.y
                && pt.y <= f.origin.y + f.size.height
            {
                return Some(i as u32);
            }
        }
        None
    }

    fn drop_slot_at(&self, pt: NSPoint, page_count: usize) -> u32 {
        if page_count == 0 {
            return 0;
        }
        let row_stride = self.card_h + LABEL_H + GAP_Y;
        let row = (((pt.y - PAD_Y) / row_stride).floor() as isize).max(0) as usize;
        let max_row = (page_count - 1) / self.cols;
        let clamped_row = row.min(max_row);
        let row_start = clamped_row * self.cols;
        let row_end = (row_start + self.cols).min(page_count);
        for i in row_start..row_end {
            let f = self.card_frame(i);
            let mid = f.origin.x + f.size.width * 0.5;
            if pt.x < mid {
                return i as u32;
            }
        }
        row_end as u32
    }

    fn insertion_bar_frame(&self, slot: u32, page_count: usize) -> NSRect {
        let s = (slot as usize).min(page_count);
        if page_count == 0 {
            return NSRect::new(NSPoint::new(self.start_x, PAD_Y), NSSize::new(4.0, self.card_h));
        }
        if s == page_count {
            let f = self.card_frame(page_count - 1);
            return NSRect::new(
                NSPoint::new(f.origin.x + f.size.width + GAP_X * 0.5 - 2.0, f.origin.y),
                NSSize::new(4.0, f.size.height),
            );
        }
        let f = self.card_frame(s);
        let x = f.origin.x - GAP_X * 0.5 - 2.0;
        NSRect::new(NSPoint::new(x, f.origin.y), NSSize::new(4.0, f.size.height))
    }
}

pub type OrganizerSyncCallback = Rc<dyn Fn(&OrganizerState)>;

pub struct OrganizerState {
    pub state: TabStateRc,
    pub selected: BTreeSet<u32>,
    pub anchor: Option<u32>,
    pub dividers: BTreeSet<u32>,
    pub split_mode: bool,
    pub card_scale: f64,
    pub drag_start_pt: Option<NSPoint>,
    pub drag_active: bool,
    pub drag_cur_pt: NSPoint,
    pub drag_drop_slot: Option<u32>,
    pub drag_source_page: Option<u32>,
    pub context_page: Option<u32>,
    pub callbacks: OrganizerCallbacks,
    pub on_ui_sync: RefCell<Option<OrganizerSyncCallback>>,
}

impl OrganizerState {
    fn selected_pages(&self) -> Vec<PageIndex> {
        let total = self.state.borrow().page_count();
        self.selected
            .iter()
            .copied()
            .filter(|&i| i < total)
            .map(PageIndex::new)
            .collect()
    }

    fn clamp_selection(&mut self) {
        let total = self.state.borrow().page_count();
        self.selected.retain(|&i| i < total);
        self.dividers.retain(|&d| d + 1 < total);
        if self.anchor.is_some_and(|a| a >= total) {
            self.anchor = None;
        }
    }

    fn set_scale(&mut self, scale: f64) {
        self.card_scale = scale.clamp(MIN_SCALE, MAX_SCALE);
        self.notify_sync();
    }

    fn leave_split_mode(&mut self) {
        self.split_mode = false;
        self.dividers.clear();
        self.notify_sync();
    }

    fn notify_sync(&self) {
        let cb = self.on_ui_sync.borrow().clone();
        if let Some(cb) = cb {
            cb(self);
        }
    }
}

pub struct GridViewIvars {
    pub org: Rc<RefCell<OrganizerState>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieOrganizerGridView"]
    #[ivars = GridViewIvars]
    pub struct OxieOrganizerGridView;

    impl OxieOrganizerGridView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty_rect: NSRect) {
            let org = self.ivars().org.borrow();
            let st = org.state.borrow();
            let total = st.page_count() as usize;
            let bounds = self.bounds();
            let metrics = GridMetrics::compute(bounds.size.width, total, org.card_scale);

            NSColor::windowBackgroundColor().setFill();
            NSBezierPath::fillRect(dirty_rect);

            let font = NSFont::systemFontOfSize_weight(11.5, 0.23);
            let badge_font = NSFont::systemFontOfSize_weight(10.5, 0.4);
            let accent = NSColor::controlAccentColor();
            let bookmark =
                sf_symbol_tinted("bookmark.fill", "Bookmarked", 13.0, 0.0, &NSColor::systemOrangeColor());
            let scissors = sf_symbol_tinted("scissors", "Split Here", 9.5, 0.4, &NSColor::whiteColor());

            for i in 0..total {
                let card = metrics.card_frame(i);
                let full_card = NSRect::new(
                    card.origin,
                    NSSize::new(card.size.width, card.size.height + LABEL_H),
                );
                if full_card.origin.y + full_card.size.height < dirty_rect.origin.y
                    || full_card.origin.y > dirty_rect.origin.y + dirty_rect.size.height
                {
                    continue;
                }

                let page_idx = PageIndex::new(i as u32);
                let sz = st
                    .page_sizes
                    .get(i)
                    .copied()
                    .unwrap_or(PageSize::new(612.0, 792.0));
                let paper = metrics.paper_rect(card, sz);
                let is_selected = org.selected.contains(&(i as u32));
                let is_dragged = org.drag_active && is_selected;

                NSColor::whiteColor().setFill();
                NSBezierPath::fillRect(paper);

                let alpha = if is_dragged { 0.42 } else { 1.0 };
                if let Some(img) = st.thumbnails.get(&page_idx) {
                    draw_image(img, paper, alpha);
                } else {
                    st.request_thumbnail(page_idx);
                    NSColor::quaternaryLabelColor()
                        .colorWithAlphaComponent(0.12)
                        .setFill();
                    NSBezierPath::fillRect(paper);
                }

                if is_selected {
                    // A ring just outside the page, so nothing on it is covered.
                    let ring = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        outset(paper, 3.5),
                        5.0,
                        5.0,
                    );
                    accent.setStroke();
                    ring.setLineWidth(3.0);
                    ring.stroke();
                } else {
                    NSColor::separatorColor().setStroke();
                    let edge = NSBezierPath::bezierPathWithRect(outset(paper, 0.25));
                    edge.setLineWidth(0.5);
                    edge.stroke();
                }

                if st.is_bookmarked(page_idx)
                    && let Some(mark) = &bookmark
                {
                    let size = mark.size();
                    let at = NSPoint::new(
                        paper.origin.x + paper.size.width - size.width - 6.0,
                        paper.origin.y,
                    );
                    draw_image(mark, NSRect::new(at, size), 1.0);
                }

                let label = format!("{}", i + 1);
                let label_y = card.origin.y + card.size.height + 5.0;
                let label_color = if is_selected {
                    let w = label.len() as f64 * 7.0 + 13.0;
                    let pill = NSRect::new(
                        NSPoint::new(card.origin.x + (card.size.width - w) * 0.5, label_y - 1.0),
                        NSSize::new(w, 17.0),
                    );
                    accent.setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pill, 8.5, 8.5).fill();
                    NSColor::whiteColor()
                } else {
                    NSColor::secondaryLabelColor()
                };
                let label_rect = NSRect::new(
                    NSPoint::new(card.origin.x, label_y),
                    NSSize::new(card.size.width, 18.0),
                );
                draw_label(&label, label_rect, &font, &label_color);

                // Visual split divider in the gutter after page `i`.
                if i + 1 < total {
                    let has_div = org.dividers.contains(&(i as u32));
                    if has_div || org.split_mode {
                        let gx = card.origin.x + card.size.width + GAP_X * 0.5;
                        let line = NSBezierPath::bezierPath();
                        line.moveToPoint(NSPoint::new(gx, card.origin.y + 4.0));
                        line.lineToPoint(NSPoint::new(gx, card.origin.y + card.size.height - 4.0));
                        if has_div {
                            NSColor::systemOrangeColor().setStroke();
                            line.setLineWidth(3.0);
                            line.stroke();
                            let pill = NSRect::new(
                                NSPoint::new(gx - 9.0, card.origin.y + card.size.height * 0.5 - 9.0),
                                NSSize::new(18.0, 18.0),
                            );
                            NSColor::systemOrangeColor().setFill();
                            NSBezierPath::bezierPathWithOvalInRect(pill).fill();
                            if let Some(img) = &scissors {
                                let size = img.size();
                                let at = NSPoint::new(
                                    pill.origin.x + (pill.size.width - size.width) * 0.5,
                                    pill.origin.y + (pill.size.height - size.height) * 0.5,
                                );
                                draw_image(img, NSRect::new(at, size), 1.0);
                            }
                        } else {
                            NSColor::tertiaryLabelColor()
                                .colorWithAlphaComponent(0.35)
                                .setStroke();
                            line.setLineWidth(1.5);
                            let dash = [4.0_f64, 4.0_f64];
                            unsafe { line.setLineDash_count_phase(dash.as_ptr(), 2, 0.0) };
                            line.stroke();
                        }
                    }
                }
            }

            // Glowing insertion bar + count badge during drag-and-drop reorder.
            if org.drag_active
                && let Some(slot) = org.drag_drop_slot
            {
                let bar = metrics.insertion_bar_frame(slot, total);
                NSColor::controlAccentColor().setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bar, 2.0, 2.0).fill();

                let count = org.selected.len().max(1);
                let text = if count == 1 {
                    "Move 1 page".to_string()
                } else {
                    format!("Move {count} pages")
                };
                let badge = NSRect::new(
                    NSPoint::new(org.drag_cur_pt.x + 14.0, org.drag_cur_pt.y - 12.0),
                    NSSize::new(112.0, 22.0),
                );
                NSColor::controlAccentColor().setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(badge, 11.0, 11.0).fill();
                let text_rect = NSRect::new(
                    NSPoint::new(badge.origin.x, badge.origin.y + 3.0),
                    NSSize::new(badge.size.width, 16.0),
                );
                draw_label(&text, text_rect, &badge_font, &NSColor::whiteColor());
            }
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, event: &NSEvent) {
            let mut org = self.ivars().org.borrow_mut();
            let scale = org.card_scale * (1.0 + event.magnification());
            org.set_scale(scale);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let _ = self.window().map(|w| w.makeFirstResponder(Some(self)));
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let mods = event.modifierFlags();
            let cmd = mods.contains(NSEventModifierFlags::Command);
            let shift = mods.contains(NSEventModifierFlags::Shift);
            let click_count = event.clickCount();

            let (open_page, total, split_mode) = {
                let mut org = self.ivars().org.borrow_mut();
                let total = org.state.borrow().page_count() as usize;
                let metrics = GridMetrics::compute(self.bounds().size.width, total, org.card_scale);

                if org.split_mode
                    && let Some(after) = metrics.hit_gutter(pt, total)
                {
                    if !org.dividers.remove(&after) {
                        org.dividers.insert(after);
                    }
                    org.notify_sync();
                    self.setNeedsDisplay(true);
                    return;
                }

                if let Some(hit) = metrics.hit_card(pt, total) {
                    if click_count >= 2 {
                        (Some(PageIndex::new(hit)), total, org.split_mode)
                    } else {
                        if shift && let Some(anchor) = org.anchor {
                            let lo = anchor.min(hit);
                            let hi = anchor.max(hit);
                            if !cmd {
                                org.selected.clear();
                            }
                            for idx in lo..=hi {
                                org.selected.insert(idx);
                            }
                        } else if cmd {
                            if !org.selected.remove(&hit) {
                                org.selected.insert(hit);
                            }
                            org.anchor = Some(hit);
                        } else if !org.selected.contains(&hit) {
                            org.selected.clear();
                            org.selected.insert(hit);
                            org.anchor = Some(hit);
                        } else {
                            org.anchor = Some(hit);
                        }
                        org.drag_start_pt = Some(pt);
                        org.drag_cur_pt = pt;
                        org.drag_active = false;
                        org.drag_source_page = Some(hit);
                        org.drag_drop_slot = Some(metrics.drop_slot_at(pt, total));
                        org.notify_sync();
                        self.setNeedsDisplay(true);
                        (None, total, org.split_mode)
                    }
                } else {
                    if !cmd && !shift {
                        org.selected.clear();
                        org.notify_sync();
                        self.setNeedsDisplay(true);
                    }
                    org.drag_start_pt = None;
                    org.drag_active = false;
                    (None, total, org.split_mode)
                }
            };
            let _ = (total, split_mode);

            if let Some(page) = open_page {
                let cb = self.ivars().org.borrow().callbacks.on_open_page.clone();
                cb(page);
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            // Lets a page be carried to a row that is out of sight.
            if self.ivars().org.borrow().drag_active {
                self.autoscroll(event);
            }
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let mut org = self.ivars().org.borrow_mut();
            let Some(start) = org.drag_start_pt else {
                return;
            };
            let dist = (pt.x - start.x).hypot(pt.y - start.y);
            if !org.drag_active && dist >= 6.0 && !org.selected.is_empty() {
                org.drag_active = true;
            }
            if org.drag_active {
                let total = org.state.borrow().page_count() as usize;
                let metrics = GridMetrics::compute(self.bounds().size.width, total, org.card_scale);
                org.drag_cur_pt = pt;
                org.drag_drop_slot = Some(metrics.drop_slot_at(pt, total));
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let move_cmd = {
                let mut org = self.ivars().org.borrow_mut();
                let was_dragging = org.drag_active;
                let slot = org.drag_drop_slot;
                let src_page = org.drag_source_page;
                org.drag_start_pt = None;
                org.drag_active = false;
                org.drag_drop_slot = None;
                org.drag_source_page = None;

                if was_dragging
                    && let Some(drop_slot) = slot
                {
                    let pages = org.selected_pages();
                    let total = org.state.borrow().page_count();
                    let cmd = oxie_core::compute_move_pages_dest(total, &pages, drop_slot)
                        .map(|_| DocumentCommand::MovePages { pages: pages.clone(), drop_slot });
                    if cmd.is_some() {
                        // Keep the same pages selected at their new place.
                        let before = pages.iter().filter(|p| p.0 < drop_slot).count() as u32;
                        let first = drop_slot - before;
                        org.selected = (first..first + pages.len() as u32).collect();
                        org.anchor = Some(first);
                        org.notify_sync();
                    }
                    self.setNeedsDisplay(true);
                    cmd
                } else {
                    let mods = event.modifierFlags();
                    if let Some(p) = src_page
                        && !mods.contains(NSEventModifierFlags::Command)
                        && !mods.contains(NSEventModifierFlags::Shift)
                    {
                        let total = org.state.borrow().page_count() as usize;
                        let metrics =
                            GridMetrics::compute(self.bounds().size.width, total, org.card_scale);
                        if metrics.hit_card(pt, total) == Some(p) {
                            org.selected.clear();
                            org.selected.insert(p);
                            org.anchor = Some(p);
                            org.notify_sync();
                        }
                    }
                    self.setNeedsDisplay(true);
                    None
                }
            };

            if let Some(cmd) = move_cmd {
                let cb = self.ivars().org.borrow().callbacks.on_command.clone();
                cb(cmd);
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let hit = {
                let mut org = self.ivars().org.borrow_mut();
                let total = org.state.borrow().page_count() as usize;
                let metrics = GridMetrics::compute(self.bounds().size.width, total, org.card_scale);
                let hit = metrics.hit_card(pt, total);
                if let Some(p) = hit {
                    if !org.selected.contains(&p) {
                        org.selected.clear();
                        org.selected.insert(p);
                        org.anchor = Some(p);
                    }
                    org.context_page = Some(p);
                    org.notify_sync();
                    self.setNeedsDisplay(true);
                }
                hit
            };
            let Some(page) = hit else {
                return;
            };
            let mtm = MainThreadMarker::from(self);
            let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Page"));
            let add = |title: &str, tag: isize| {
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(title),
                        Some(sel!(ctxAction:)),
                        &NSString::from_str(""),
                    )
                };
                item.setTag(tag);
                unsafe { item.setTarget(Some(self)) };
                menu.addItem(&item);
            };
            add("Open Page", 1);
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            add("Rotate Clockwise", 2);
            add("Rotate Counter-Clockwise", 3);
            add("Duplicate", 4);
            add("Extract to New PDF...", 5);
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            add("Crop Margins...", 6);
            add("Reset Crop", 7);
            let has_div = self.ivars().org.borrow().dividers.contains(&page);
            add(
                if has_div {
                    "Remove Split After Page"
                } else {
                    "Split After Page"
                },
                8,
            );
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            add("Delete", 9);
            NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
        }

        #[unsafe(method(ctxAction:))]
        fn ctx_action(&self, sender: &NSMenuItem) {
            let tag = sender.tag();
            let (pages, ctx_page) = {
                let org = self.ivars().org.borrow();
                (org.selected_pages(), org.context_page)
            };
            if pages.is_empty() {
                return;
            }
            let cbs = self.ivars().org.borrow();
            match tag {
                1 => {
                    if let Some(p) = ctx_page {
                        let f = cbs.callbacks.on_open_page.clone();
                        drop(cbs);
                        f(PageIndex::new(p));
                    }
                }
                2 => {
                    let f = cbs.callbacks.on_command.clone();
                    drop(cbs);
                    f(DocumentCommand::RotatePages {
                        pages,
                        quarter_turns_cw: 1,
                    });
                }
                3 => {
                    let f = cbs.callbacks.on_command.clone();
                    drop(cbs);
                    f(DocumentCommand::RotatePages {
                        pages,
                        quarter_turns_cw: -1,
                    });
                }
                4 => {
                    let f = cbs.callbacks.on_command.clone();
                    drop(cbs);
                    f(DocumentCommand::DuplicatePages { pages });
                }
                5 => {
                    let f = cbs.callbacks.on_extract.clone();
                    drop(cbs);
                    f(pages);
                }
                6 => {
                    let f = cbs.callbacks.on_crop.clone();
                    drop(cbs);
                    f(pages);
                }
                7 => {
                    let f = cbs.callbacks.on_command.clone();
                    drop(cbs);
                    f(DocumentCommand::ResetCropPages { pages });
                }
                8 => {
                    drop(cbs);
                    if let Some(p) = ctx_page {
                        let mut org = self.ivars().org.borrow_mut();
                        if !org.dividers.remove(&p) {
                            org.dividers.insert(p);
                        }
                        org.split_mode = !org.dividers.is_empty();
                        org.notify_sync();
                        self.setNeedsDisplay(true);
                    }
                }
                9 => {
                    let f = cbs.callbacks.on_command.clone();
                    drop(cbs);
                    f(DocumentCommand::DeletePages { pages });
                }
                _ => {}
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let code = event.keyCode();
            let mods = event.modifierFlags();
            let cmd = mods.contains(NSEventModifierFlags::Command);
            let shift = mods.contains(NSEventModifierFlags::Shift);

            match code {
                KEY_ESCAPE if self.ivars().org.borrow().split_mode => {
                    self.ivars().org.borrow_mut().leave_split_mode();
                    self.setNeedsDisplay(true);
                }
                KEY_RETURN => {
                    let (page, f) = {
                        let org = self.ivars().org.borrow();
                        (org.selected.first().copied(), org.callbacks.on_open_page.clone())
                    };
                    if let Some(page) = page {
                        f(PageIndex::new(page));
                    }
                }
                KEY_LEFT | KEY_RIGHT | KEY_UP | KEY_DOWN => {
                    let frame = {
                        let mut org = self.ivars().org.borrow_mut();
                        let total = org.state.borrow().page_count();
                        if total == 0 {
                            return;
                        }
                        let metrics = GridMetrics::compute(
                            self.bounds().size.width,
                            total as usize,
                            org.card_scale,
                        );
                        let cols = metrics.cols as u32;
                        let from = org.anchor.unwrap_or(0);
                        let to = match code {
                            KEY_LEFT => from.saturating_sub(1),
                            KEY_RIGHT => from + 1,
                            KEY_UP => from.checked_sub(cols).unwrap_or(from),
                            _ if from + cols < total => from + cols,
                            _ => from,
                        }
                        .min(total - 1);
                        if !shift {
                            org.selected.clear();
                        }
                        org.selected.insert(to);
                        org.anchor = Some(to);
                        org.notify_sync();
                        metrics.card_frame(to as usize)
                    };
                    // Leave room for the number and the floating bar below.
                    self.scrollRectToVisible(NSRect::new(
                        NSPoint::new(frame.origin.x, frame.origin.y - PAD_Y),
                        NSSize::new(frame.size.width, frame.size.height + PAD_Y + LABEL_H + PAD_BOTTOM),
                    ));
                    self.setNeedsDisplay(true);
                }
                KEY_ESCAPE => {
                    let f = self.ivars().org.borrow().callbacks.on_done.clone();
                    f();
                }
                KEY_DELETE | KEY_FORWARD_DELETE => {
                    let pages = self.ivars().org.borrow().selected_pages();
                    if !pages.is_empty() {
                        let f = self.ivars().org.borrow().callbacks.on_command.clone();
                        f(DocumentCommand::DeletePages { pages });
                    }
                }
                KEY_A if cmd => {
                    let mut org = self.ivars().org.borrow_mut();
                    let total = org.state.borrow().page_count();
                    org.selected = (0..total).collect();
                    org.notify_sync();
                    self.setNeedsDisplay(true);
                }
                KEY_Z if cmd => {
                    let f = if shift {
                        self.ivars().org.borrow().callbacks.on_redo.clone()
                    } else {
                        self.ivars().org.borrow().callbacks.on_undo.clone()
                    };
                    f();
                }
                _ => {}
            }
        }
    }
);

fn outset(r: NSRect, by: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(r.origin.x - by, r.origin.y - by),
        NSSize::new(r.size.width + by * 2.0, r.size.height + by * 2.0),
    )
}

/// The grid counts down from the top, so images must be told to stay upright.
fn draw_image(image: &NSImage, rect: NSRect, alpha: f64) {
    unsafe {
        image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            rect,
            NSRect::ZERO,
            NSCompositingOperation::SourceOver,
            alpha,
            true,
            None,
        );
    }
}

fn draw_label(text: &str, rect: NSRect, font: &NSFont, color: &NSColor) {
    let para = unsafe {
        let p: Retained<AnyObject> = msg_send![
            objc2::runtime::AnyClass::get(c"NSMutableParagraphStyle").unwrap(),
            new
        ];
        let _: () = msg_send![&*p, setAlignment: NSTextAlignment::Center];
        p
    };
    let s = NSString::from_str(text);
    let keys = [
        unsafe { NSFontAttributeName },
        unsafe { NSForegroundColorAttributeName },
        &*NSString::from_str("NSParagraphStyle"),
    ];
    let vals: [&AnyObject; 3] = [
        font,
        color,
        &para,
    ];
    let attrs: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &vals);
    unsafe { s.drawInRect_withAttributes(rect, Some(&attrs)) };
}

pub struct OrganizerBarIvars {
    pub org: Rc<RefCell<OrganizerState>>,
    pub grid: Retained<OxieOrganizerGridView>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieOrganizerBar"]
    #[ivars = OrganizerBarIvars]
    pub struct OxieOrganizerBar;

    impl OxieOrganizerBar {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            NSColor::windowBackgroundColor().setFill();
            // Not the dirty area: that can reach past this view, over the pages.
            NSBezierPath::fillRect(self.bounds());
        }

        #[unsafe(method(orgSelectMenu:))]
        fn select_menu(&self, sender: &NSMenuItem) {
            let mut org = self.ivars().org.borrow_mut();
            let total = org.state.borrow().page_count();
            org.selected.clear();
            match sender.tag() {
                1 => {
                    org.selected.extend(0..total);
                }
                2 => {
                    org.selected.extend((0..total).filter(|i| i % 2 == 0)); // Odd 1-based pages
                }
                3 => {
                    org.selected.extend((0..total).filter(|i| i % 2 == 1)); // Even 1-based pages
                }
                _ => {}
            }
            org.notify_sync();
            self.ivars().grid.setNeedsDisplay(true);
        }

        #[unsafe(method(orgRotateLeft:))]
        fn rotate_left(&self, _sender: Option<&NSButton>) {
            let pages = self.ivars().org.borrow().selected_pages();
            if !pages.is_empty() {
                let f = self.ivars().org.borrow().callbacks.on_command.clone();
                f(DocumentCommand::RotatePages {
                    pages,
                    quarter_turns_cw: -1,
                });
            }
        }

        #[unsafe(method(orgRotateRight:))]
        fn rotate_right(&self, _sender: Option<&NSButton>) {
            let pages = self.ivars().org.borrow().selected_pages();
            if !pages.is_empty() {
                let f = self.ivars().org.borrow().callbacks.on_command.clone();
                f(DocumentCommand::RotatePages {
                    pages,
                    quarter_turns_cw: 1,
                });
            }
        }

        #[unsafe(method(orgDuplicate:))]
        fn duplicate(&self, _sender: Option<&NSButton>) {
            let pages = self.ivars().org.borrow().selected_pages();
            if !pages.is_empty() {
                let f = self.ivars().org.borrow().callbacks.on_command.clone();
                f(DocumentCommand::DuplicatePages { pages });
            }
        }

        #[unsafe(method(orgInsertMenu:))]
        fn insert_menu(&self, sender: &NSButton) {
            let mtm = MainThreadMarker::from(self);
            let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Insert"));
            for (title, symbol, action) in [
                ("Blank Page", "doc", sel!(orgInsertBlank:)),
                ("Pages from PDF...", "doc.on.doc", sel!(orgInsertPdf:)),
                ("Images...", "photo", sel!(orgInsertImages:)),
            ] {
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(title),
                        Some(action),
                        &NSString::from_str(""),
                    )
                };
                item.setImage(sf_symbol_sized(symbol, title, 13.0, 0.0).as_deref());
                unsafe { item.setTarget(Some(self)) };
                menu.addItem(&item);
            }
            menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0.0, 0.0), Some(sender));
        }

        #[unsafe(method(orgInsertBlank:))]
        fn insert_blank(&self, _sender: Option<&AnyObject>) {
            let at = {
                let org = self.ivars().org.borrow();
                org.selected
                    .iter()
                    .next_back()
                    .map_or_else(|| org.state.borrow().page_count(), |p| p + 1)
            };
            let f = self.ivars().org.borrow().callbacks.on_insert_blank.clone();
            f(at);
        }

        #[unsafe(method(orgInsertPdf:))]
        fn insert_pdf(&self, _sender: Option<&AnyObject>) {
            let f = self.ivars().org.borrow().callbacks.on_insert_pdf.clone();
            f();
        }

        #[unsafe(method(orgInsertImages:))]
        fn insert_images(&self, _sender: Option<&AnyObject>) {
            let f = self.ivars().org.borrow().callbacks.on_insert_images.clone();
            f();
        }

        #[unsafe(method(orgExtract:))]
        fn extract(&self, _sender: Option<&NSButton>) {
            let pages = self.ivars().org.borrow().selected_pages();
            if !pages.is_empty() {
                let f = self.ivars().org.borrow().callbacks.on_extract.clone();
                f(pages);
            }
        }

        #[unsafe(method(orgCrop:))]
        fn crop(&self, _sender: Option<&NSButton>) {
            let org = self.ivars().org.borrow();
            let pages = org.selected_pages();
            let f = org.callbacks.on_crop.clone();
            drop(org);
            f(pages);
        }

        #[unsafe(method(orgToggleSplit:))]
        fn toggle_split(&self, _sender: Option<&NSButton>) {
            let mut org = self.ivars().org.borrow_mut();
            if org.split_mode {
                org.leave_split_mode();
            } else {
                org.split_mode = true;
                org.notify_sync();
            }
            self.ivars().grid.setNeedsDisplay(true);
        }

        #[unsafe(method(orgRunSplit:))]
        fn run_split(&self, _sender: Option<&NSButton>) {
            let (groups, cb) = {
                let org = self.ivars().org.borrow();
                let total = org.state.borrow().page_count();
                let divs: Vec<u32> = org.dividers.iter().copied().collect();
                (
                    split_groups_from_dividers(total, &divs),
                    org.callbacks.on_split.clone(),
                )
            };
            if groups.len() >= 2 {
                cb(groups);
            }
        }

        #[unsafe(method(orgDelete:))]
        fn delete_pages(&self, _sender: Option<&NSButton>) {
            let pages = self.ivars().org.borrow().selected_pages();
            if !pages.is_empty() {
                let f = self.ivars().org.borrow().callbacks.on_command.clone();
                f(DocumentCommand::DeletePages { pages });
            }
        }

        #[unsafe(method(orgResize:))]
        fn resize_cards(&self, sender: &NSSlider) {
            self.ivars().org.borrow_mut().set_scale(sender.doubleValue());
            self.ivars().grid.setNeedsDisplay(true);
        }

        #[unsafe(method(orgDone:))]
        fn done(&self, _sender: Option<&NSButton>) {
            let f = self.ivars().org.borrow().callbacks.on_done.clone();
            f();
        }
    }
);

#[derive(Clone, Copy)]
enum PageTool {
    RotateLeft,
    RotateRight,
    Insert,
    Duplicate,
    Extract,
    Crop,
    Split,
    Delete,
}

impl PageTool {
    fn action(self) -> Sel {
        match self {
            Self::RotateLeft => sel!(orgRotateLeft:),
            Self::RotateRight => sel!(orgRotateRight:),
            Self::Insert => sel!(orgInsertMenu:),
            Self::Duplicate => sel!(orgDuplicate:),
            Self::Extract => sel!(orgExtract:),
            Self::Crop => sel!(orgCrop:),
            Self::Split => sel!(orgToggleSplit:),
            Self::Delete => sel!(orgDelete:),
        }
    }
}

const TOOL_GROUPS: [&[(PageTool, &str, &str)]; 4] = [
    &[
        (PageTool::RotateLeft, "rotate.left", "Rotate Left"),
        (PageTool::RotateRight, "rotate.right", "Rotate Right"),
    ],
    &[
        (PageTool::Insert, "doc.badge.plus", "Insert Pages"),
        (PageTool::Duplicate, "plus.square.on.square", "Duplicate"),
        (PageTool::Extract, "square.and.arrow.up", "Extract to New PDF"),
    ],
    &[
        (PageTool::Crop, "crop", "Crop Margins"),
        (PageTool::Split, "scissors", "Split into Several PDFs"),
    ],
    &[(PageTool::Delete, "trash", "Delete")],
];

fn text_button(
    mtm: MainThreadMarker,
    target: &OxieOrganizerBar,
    title: &str,
    action: Sel,
) -> Retained<NSButton> {
    let b = unsafe {
        NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(target), Some(action), mtm)
    };
    b.setBezelStyle(NSBezelStyle::Push);
    apply_capsule_shape(&b);
    b
}

pub struct PageOrganizerView {
    pub view: Retained<NSView>,
    bar: Retained<OxieOrganizerBar>,
    scroll: Retained<NSScrollView>,
    pub grid: Retained<OxieOrganizerGridView>,
    org: Rc<RefCell<OrganizerState>>,
    /// The size slider and the pictures either side of it.
    size_views: Vec<Retained<NSView>>,
    top_chrome: Cell<f64>,
}

impl PageOrganizerView {
    pub fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        state: TabStateRc,
        callbacks: OrganizerCallbacks,
    ) -> Self {
        let view = NSView::initWithFrame(mtm.alloc(), frame);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        view.setHidden(true);

        let org = Rc::new(RefCell::new(OrganizerState {
            state,
            selected: BTreeSet::new(),
            anchor: None,
            dividers: BTreeSet::new(),
            split_mode: false,
            card_scale: 1.0,
            drag_start_pt: None,
            drag_active: false,
            drag_cur_pt: NSPoint::new(0.0, 0.0),
            drag_drop_slot: None,
            drag_source_page: None,
            context_page: None,
            callbacks,
            on_ui_sync: RefCell::new(None),
        }));

        let grid_init_h = frame.size.height.max(240.0);
        let grid_ivars = GridViewIvars { org: org.clone() };
        let grid: Retained<OxieOrganizerGridView> = unsafe {
            msg_send![
                super(OxieOrganizerGridView::alloc(mtm).set_ivars(grid_ivars)),
                initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(frame.size.width, grid_init_h))
            ]
        };
        grid.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);

        let scroll_h = (frame.size.height - HEADER_HEIGHT).max(100.0);
        let scroll = NSScrollView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(frame.size.width, scroll_h)),
        );
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(&grid));
        scroll.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        view.addSubview(&scroll);

        let bar_ivars = OrganizerBarIvars { org: org.clone(), grid: grid.clone() };
        let bar: Retained<OxieOrganizerBar> = unsafe {
            msg_send![
                super(OxieOrganizerBar::alloc(mtm).set_ivars(bar_ivars)),
                initWithFrame: NSRect::new(
                    NSPoint::new(0.0, frame.size.height - HEADER_HEIGHT),
                    NSSize::new(frame.size.width, HEADER_HEIGHT),
                )
            ]
        };
        bar.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        view.addSubview(&bar);

        let count_label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        count_label.setFont(Some(&NSFont::systemFontOfSize_weight(15.0, 0.3)));
        count_label.setFrame(NSRect::new(NSPoint::new(20.0, 14.0), NSSize::new(190.0, 20.0)));
        bar.addSubview(&count_label);

        // Laid out from the right edge inwards.
        let mut right = frame.size.width - 16.0;
        let mut place = |v: &NSView, w: f64, h: f64, gap: f64| {
            right -= w;
            v.setFrame(NSRect::new(
                NSPoint::new(right, (HEADER_HEIGHT - h) * 0.5),
                NSSize::new(w, h),
            ));
            v.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            bar.addSubview(v);
            right -= gap;
        };

        let done = text_button(mtm, &bar, "Done", sel!(orgDone:));
        done.setBezelColor(Some(&NSColor::controlAccentColor()));
        done.setToolTip(Some(&NSString::from_str("Back to the Document (Esc)")));
        place(&done, 64.0, 28.0, 10.0);

        let select = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), NSRect::ZERO, true);
        apply_capsule_shape(&select);
        for (tag, title) in ["Select", "All Pages", "Odd Pages", "Even Pages", "None"].iter().enumerate() {
            select.addItemWithTitle(&NSString::from_str(title));
            if tag > 0
                && let Some(item) = select.lastItem()
            {
                item.setTag(tag as isize);
                unsafe {
                    item.setTarget(Some(&bar));
                    item.setAction(Some(sel!(orgSelectMenu:)));
                }
            }
        }
        place(&select, 84.0, 28.0, 18.0);

        let slider = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(
                1.0,
                MIN_SCALE,
                MAX_SCALE,
                Some(&bar),
                Some(sel!(orgResize:)),
                mtm,
            )
        };
        slider.setToolTip(Some(&NSString::from_str("Page Size")));
        let picture = |points: f64| {
            let v = NSImageView::new(mtm);
            v.setImage(sf_symbol_sized("photo", "Page Size", points, 0.0).as_deref());
            v.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            v
        };
        let (small, large) = (picture(9.5), picture(14.0));
        place(&large, 20.0, 20.0, 5.0);
        place(&slider, 96.0, 20.0, 5.0);
        place(&small, 14.0, 20.0, 0.0);
        let size_views: Vec<Retained<NSView>> = vec![
            Retained::into_super(Retained::into_super(large)),
            Retained::into_super(Retained::into_super(slider.clone())),
            Retained::into_super(Retained::into_super(small)),
        ];

        let floating = |width: f64| {
            let at = NSPoint::new((frame.size.width - width) * 0.5, HUD_BOTTOM_MARGIN);
            let glass = make_glass_surface(
                mtm,
                NSRect::new(at, NSSize::new(width, TOOLS_HEIGHT)),
                TOOLS_HEIGHT * 0.5,
                true,
                None,
            );
            glass.outer.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewMinXMargin
                    | NSAutoresizingMaskOptions::ViewMaxXMargin
                    | NSAutoresizingMaskOptions::ViewMaxYMargin,
            );
            // Keeps the icons clear when white pages pass beneath the glass.
            let backing = NSBox::initWithFrame(
                mtm.alloc(),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, TOOLS_HEIGHT)),
            );
            backing.setBoxType(NSBoxType::Custom);
            backing.setBorderWidth(0.0);
            backing.setCornerRadius(TOOLS_HEIGHT * 0.5);
            backing.setFillColor(&NSColor::windowBackgroundColor().colorWithAlphaComponent(0.65));
            glass.content.addSubview(&backing);
            view.addSubview(&glass.outer);
            glass
        };

        let buttons: usize = TOOL_GROUPS.iter().map(|g| g.len()).sum();
        let tools = floating(
            buttons as f64 * TOOL_WIDTH + (TOOL_GROUPS.len() - 1) as f64 * TOOL_GAP + TOOLS_PAD * 2.0,
        );
        let mut tool_btns = Vec::new();
        let mut x = TOOLS_PAD;
        for (i, group) in TOOL_GROUPS.iter().enumerate() {
            if i > 0 {
                let line = NSBox::initWithFrame(
                    mtm.alloc(),
                    NSRect::new(
                        NSPoint::new(x + TOOL_GAP * 0.5 - 0.5, (TOOLS_HEIGHT - 20.0) * 0.5),
                        NSSize::new(1.0, 20.0),
                    ),
                );
                line.setBoxType(NSBoxType::Separator);
                tools.content.addSubview(&line);
                x += TOOL_GAP;
            }
            for &(tool, symbol, tip) in *group {
                let title = NSString::from_str(tip);
                let b = unsafe {
                    NSButton::buttonWithTitle_target_action(&title, Some(&bar), Some(tool.action()), mtm)
                };
                b.setBordered(false);
                b.setImagePosition(NSCellImagePosition::ImageOnly);
                b.setImage(sf_symbol_sized(symbol, tip, 16.0, 0.0).as_deref());
                b.setContentTintColor(Some(&NSColor::labelColor()));
                b.setRefusesFirstResponder(true);
                b.setToolTip(Some(&title));
                b.setFrame(NSRect::new(NSPoint::new(x, 5.0), NSSize::new(TOOL_WIDTH, TOOLS_HEIGHT - 10.0)));
                tools.content.addSubview(&b);
                tool_btns.push((tool, b));
                x += TOOL_WIDTH;
            }
        }

        let split = floating(392.0);
        split.outer.setHidden(true);
        let split_label = NSTextField::labelWithString(&NSString::from_str("Click between pages to split"), mtm);
        split_label.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        split_label.setFrame(NSRect::new(NSPoint::new(18.0, 14.0), NSSize::new(182.0, 18.0)));
        split.content.addSubview(&split_label);
        let split_cancel = text_button(mtm, &bar, "Cancel", sel!(orgToggleSplit:));
        split_cancel.setFrame(NSRect::new(NSPoint::new(204.0, 9.0), NSSize::new(72.0, 28.0)));
        split.content.addSubview(&split_cancel);
        let split_run = text_button(mtm, &bar, "Split", sel!(orgRunSplit:));
        split_run.setBezelColor(Some(&NSColor::controlAccentColor()));
        split_run.setFrame(NSRect::new(NSPoint::new(282.0, 9.0), NSSize::new(100.0, 28.0)));
        split.content.addSubview(&split_run);

        let sync_grid = grid.clone();
        let sync_scroll = scroll.clone();
        *org.borrow().on_ui_sync.borrow_mut() = Some(Rc::new(move |o: &OrganizerState| {
            let total = o.state.borrow().page_count();
            let sel_n = o.selected.len();
            let text = match (sel_n, total) {
                (0, 1) => "1 Page".to_string(),
                (0, _) => format!("{total} Pages"),
                _ => format!("{sel_n} of {total} Selected"),
            };
            count_label.setStringValue(&NSString::from_str(&text));
            for (tool, button) in &tool_btns {
                button.setEnabled(match tool {
                    PageTool::Insert | PageTool::Crop => true,
                    PageTool::Split => total > 1,
                    // A document must keep at least one page.
                    PageTool::Delete => sel_n > 0 && sel_n < total as usize,
                    _ => sel_n > 0,
                });
            }
            tools.outer.setHidden(o.split_mode);
            split.outer.setHidden(!o.split_mode);
            let parts = o.dividers.len() + 1;
            split_run.setEnabled(parts > 1);
            split_run.setTitle(&NSString::from_str(&if parts > 1 {
                format!("Split into {parts}")
            } else {
                "Split".to_string()
            }));
            slider.setDoubleValue(o.card_scale);
            let w = sync_scroll.contentSize().width.max(320.0);
            let h = sync_scroll.contentSize().height.max(240.0);
            let m = GridMetrics::compute(w, total as usize, o.card_scale);
            sync_grid.setFrameSize(NSSize::new(w, m.total_h.max(h)));
        }));

        Self { view, bar, scroll, grid, org, size_views, top_chrome: Cell::new(54.0) }
    }

    pub fn set_top_chrome(&self, top_chrome: f64) {
        self.top_chrome.set(top_chrome);
        let b = self.view.bounds();
        let grid_h = (b.size.height - top_chrome - HEADER_HEIGHT).max(40.0);
        // The header reaches up behind the toolbar and hides the document there.
        self.bar.setFrame(NSRect::new(
            NSPoint::new(0.0, grid_h),
            NSSize::new(b.size.width, (b.size.height - grid_h).max(HEADER_HEIGHT)),
        ));
        self.scroll
            .setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(b.size.width, grid_h)));
        for v in &self.size_views {
            v.setHidden(b.size.width < SLIDER_MIN_WIDTH);
        }
        self.reload();
    }

    pub fn prepare_open(&self) {
        {
            let mut o = self.org.borrow_mut();
            let active = o.state.borrow().active_page().0;
            o.clamp_selection();
            if o.selected.is_empty() {
                o.selected.insert(active);
                o.anchor = Some(active);
            }
        }
        self.set_top_chrome(self.top_chrome.get());
        self.reload();
    }

    pub fn reload(&self) {
        let (total, scale) = {
            let mut o = self.org.borrow_mut();
            o.clamp_selection();
            let total = o.state.borrow().page_count();
            o.notify_sync();
            (total, o.card_scale)
        };
        let w = self.scroll.contentSize().width.max(320.0);
        let h = self.scroll.contentSize().height.max(240.0);
        let m = GridMetrics::compute(w, total as usize, scale);
        self.grid.setFrameSize(NSSize::new(w, m.total_h.max(h)));
        self.grid.setNeedsDisplay(true);
    }

    pub fn is_open(&self) -> bool {
        !self.view.isHidden()
    }
}
