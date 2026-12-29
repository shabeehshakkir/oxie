//! A saved signature in the signature menu, shown as ink on a small card.

use std::cell::Cell;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSBezierPath, NSColor, NSCompositingOperation, NSEvent, NSImage,
    NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use oxie_core::{PageRect, SignatureArt};

use crate::ink::bezier_path;
use crate::signing::SigningHandler;

const SIZE: NSSize = NSSize::new(236.0, 56.0);
const CARD: NSRect = NSRect::new(NSPoint::new(12.0, 3.0), NSSize::new(186.0, 50.0));
const REMOVE: NSRect = NSRect::new(NSPoint::new(206.0, 19.0), NSSize::new(18.0, 18.0));

pub struct RowIvars {
    art: Arc<SignatureArt>,
    index: usize,
    handler: Retained<SigningHandler>,
    hovered: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieSignatureRow"]
    #[ivars = RowIvars]
    pub struct SignatureRow;

    unsafe impl NSObjectProtocol for SignatureRow {}

    impl SignatureRow {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            self.choose(p.x > CARD.origin.x + CARD.size.width + 2.0);
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn press(&self) -> bool {
            self.choose(false);
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            let v = self.ivars();
            // Paper, so that the ink looks as it will on the page.
            let card = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(CARD, 7.0, 7.0);
            NSColor::whiteColor().setFill();
            card.fill();
            let chosen = v.hovered.get() || self.enclosingMenuItem().is_some_and(|i| i.isHighlighted());
            if chosen {
                NSColor::controlAccentColor().setStroke();
                card.setLineWidth(2.0);
            } else {
                NSColor::separatorColor().setStroke();
            }
            card.stroke();
            let room = PageRect::new(
                CARD.origin.x as f32 + 10.0,
                CARD.origin.y as f32 + 6.0,
                CARD.size.width as f32 - 20.0,
                CARD.size.height as f32 - 12.0,
            );
            NSColor::colorWithWhite_alpha(0.05, 1.0).setFill();
            bezier_path(&v.art.placed(v.art.fit(room)), |x, y| NSPoint::new(x.into(), y.into())).fill();
            if chosen && let Some(cross) = remove_image() {
                unsafe {
                    cross.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
                        REMOVE,
                        NSRect::ZERO,
                        NSCompositingOperation::SourceOver,
                        0.55,
                        true,
                        None,
                    );
                }
            }
        }
    }
);

fn remove_image() -> Option<Retained<NSImage>> {
    let name = NSString::from_str("xmark.circle.fill");
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, None)?;
    let gray = objc2_app_kit::NSImageSymbolConfiguration::configurationWithHierarchicalColor(&NSColor::labelColor());
    image.imageWithSymbolConfiguration(&gray)
}

impl SignatureRow {
    pub fn new(handler: &SigningHandler, art: Arc<SignatureArt>, index: usize) -> Retained<Self> {
        let mtm = handler.mtm();
        let handler: Retained<SigningHandler> = objc2::Message::retain(handler);
        let this = mtm.alloc().set_ivars(RowIvars { art, index, handler, hovered: Cell::new(false) });
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), SIZE);
        let row: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        let options = NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), frame, options, Some(&row), None)
        };
        row.addTrackingArea(&area);
        row.setToolTip(Some(&NSString::from_str("Click to place. The cross removes it from this list.")));
        row.setAccessibilityElement(true);
        row.setAccessibilityRole(Some(unsafe { NSAccessibilityButtonRole }));
        row.setAccessibilityLabel(Some(&NSString::from_str(&format!("Signature {}", index + 1))));
        row
    }

    fn choose(&self, remove: bool) {
        let v = self.ivars();
        if let Some(menu) = self.enclosingMenuItem().and_then(|i| unsafe { i.menu() }) {
            menu.cancelTracking();
        }
        v.handler.choose(v.index);
        v.handler.soon(if remove { sel!(signForget:) } else { sel!(signPick:) });
    }
}
