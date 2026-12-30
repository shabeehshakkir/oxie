//! A small look at where a link leads, shown while the pointer rests on it.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2_app_kit::{NSImage, NSImageScaling, NSImageView, NSPopover, NSPopoverBehavior, NSView, NSViewController};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSRectEdge, NSSize};
use oxie_core::preview::Spot;

/// How long the pointer has to rest on a link, in milliseconds.
pub const REST_MS: u64 = 350;
const EDGE: f64 = 6.0;

#[derive(Default)]
pub struct HoverPreview {
    spot: Cell<Option<Spot>>,
    /// Counts the links the pointer came to, so that a late answer for one is dropped.
    visit: Cell<u64>,
    popover: RefCell<Option<Retained<NSPopover>>>,
}

impl HoverPreview {
    /// The pointer is on `spot` now. Returns the number of the visit if it just got there.
    pub fn point_at(&self, spot: Option<Spot>) -> Option<u64> {
        if self.spot.get() == spot {
            return None;
        }
        self.close();
        self.spot.set(spot);
        spot.map(|_| self.visit.get())
    }

    /// The link of a visit, if the pointer is still there.
    pub fn visited(&self, visit: u64) -> Option<Spot> {
        self.spot.get().filter(|_| self.visit.get() == visit)
    }

    pub fn close(&self) {
        self.spot.set(None);
        self.visit.set(self.visit.get() + 1);
        if let Some(popover) = self.popover.take() {
            popover.close();
        }
    }

    /// Show `image`, `size` points large, at the link that is at `anchor` in `view`.
    pub fn show(&self, mtm: MainThreadMarker, view: &NSView, anchor: NSRect, image: &NSImage, size: NSSize) {
        image.setSize(size);
        let picture = NSImageView::imageViewWithImage(image, mtm);
        picture.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        picture.setFrame(NSRect::new(NSPoint::new(EDGE, EDGE), size));
        let whole = NSSize::new(size.width + EDGE * 2.0, size.height + EDGE * 2.0);
        let holder = NSView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::ZERO, whole));
        picture.setWantsLayer(true);
        if let Some(layer) = picture.layer() {
            layer.setCornerRadius(6.0);
            layer.setMasksToBounds(true);
        }
        holder.addSubview(&picture);
        let controller = NSViewController::new(mtm);
        controller.setView(&holder);
        let popover = NSPopover::new(mtm);
        popover.setBehavior(NSPopoverBehavior::ApplicationDefined);
        popover.setContentViewController(Some(&controller));
        popover.setContentSize(whole);
        popover.showRelativeToRect_ofView_preferredEdge(anchor, view, NSRectEdge::MinY);
        if let Some(window) = holder.window() {
            window.setIgnoresMouseEvents(true);
        }
        if let Some(before) = self.popover.replace(Some(popover)) {
            before.close();
        }
    }
}
