//! The window for making a signature: draw it, type it, or take it from a picture.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBezierPath, NSButton, NSColor, NSControlTextEditingDelegate, NSEvent, NSFont,
    NSModalResponseCancel, NSModalResponseOK, NSOpenPanel, NSPanel, NSPopUpButton, NSSegmentSwitchTracking,
    NSSegmentedControl, NSTextAlignment, NSTextField, NSTextFieldDelegate, NSView, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSFullUserName, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
    NSString,
};
use oxie_core::{PageRect, PathSeg, SignatureArt};

use crate::ink::{bezier_path, signature_from_picture, text_outline};

const WIDTH: f64 = 500.0;
const HEIGHT: f64 = 340.0;
const PAD: NSRect = NSRect::new(NSPoint::new(20.0, 104.0), NSSize::new(460.0, 176.0));
const PEN: f32 = 4.2;

/// Handwriting that comes with macOS.
const FONTS: [(&str, &str); 4] = [
    ("Flowing", "SnellRoundhand-Bold"),
    ("Elegant", "SavoyeLetPlain"),
    ("Casual", "BradleyHandITCTT-Bold"),
    ("Neat", "Noteworthy-Light"),
];

#[derive(Default)]
pub struct PadIvars {
    strokes: RefCell<Vec<Vec<(f32, f32)>>>,
    shown: RefCell<Option<SignatureArt>>,
    drawing: Cell<bool>,
    on_change: RefCell<Option<Box<dyn Fn()>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieSignaturePad"]
    #[ivars = PadIvars]
    pub struct SignaturePad;

    unsafe impl NSObjectProtocol for SignaturePad {}

    impl SignaturePad {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn moves_window(&self) -> bool {
            false
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if self.ivars().drawing.get() {
                let at = self.point(event);
                self.ivars().strokes.borrow_mut().push(vec![at]);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if self.ivars().drawing.get() {
                let at = self.point(event);
                if let Some(stroke) = self.ivars().strokes.borrow_mut().last_mut() {
                    stroke.push(at);
                }
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            if let Some(changed) = self.ivars().on_change.borrow().as_ref() {
                changed();
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            let b = self.bounds();
            let card = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 8.0, 8.0);
            // Paper, in dark mode too.
            NSColor::whiteColor().setFill();
            card.fill();
            NSColor::separatorColor().setStroke();
            let inside = NSRect::new(NSPoint::new(0.5, 0.5), NSSize::new(b.size.width - 1.0, b.size.height - 1.0));
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inside, 8.0, 8.0).stroke();
            let line = NSRect::new(NSPoint::new(28.0, b.size.height * 0.76), NSSize::new(b.size.width - 56.0, 1.0));
            NSColor::colorWithWhite_alpha(0.0, 0.18).setFill();
            NSBezierPath::fillRect(line);
            NSColor::colorWithWhite_alpha(0.05, 1.0).setFill();
            let at = |x: f32, y: f32| NSPoint::new(x.into(), y.into());
            if self.ivars().drawing.get() {
                // One stroke at a time, so each keeps its place while drawing.
                for stroke in self.ivars().strokes.borrow().iter() {
                    bezier_path(&SignatureArt::stroke_outline(stroke, PEN), at).fill();
                }
            } else if let Some(art) = self.ivars().shown.borrow().as_ref() {
                let room = PageRect::new(28.0, 20.0, b.size.width as f32 - 56.0, b.size.height as f32 - 40.0);
                bezier_path(&art.placed(art.fit(room)), at).fill();
            }
        }
    }
);

impl SignaturePad {
    fn point(&self, event: &NSEvent) -> (f32, f32) {
        let p = self.convertPoint_fromView(event.locationInWindow(), None);
        let b = self.bounds().size;
        (p.x.clamp(2.0, b.width - 2.0) as f32, p.y.clamp(2.0, b.height - 2.0) as f32)
    }

    fn art(&self) -> Option<SignatureArt> {
        if self.ivars().drawing.get() {
            SignatureArt::from_strokes(&self.ivars().strokes.borrow(), PEN)
        } else {
            self.ivars().shown.borrow().clone()
        }
    }
}

pub struct ControlIvars {
    pad: Retained<SignaturePad>,
    tabs: Retained<NSSegmentedControl>,
    hint: Retained<NSTextField>,
    clear: Retained<NSButton>,
    name: Retained<NSTextField>,
    font: Retained<NSPopUpButton>,
    choose: Retained<NSButton>,
    save: Retained<NSButton>,
    picture: RefCell<Option<SignatureArt>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieSignaturePadHandler"]
    #[ivars = ControlIvars]
    pub struct PadHandler;

    unsafe impl NSObjectProtocol for PadHandler {}
    unsafe impl NSControlTextEditingDelegate for PadHandler {}
    unsafe impl NSTextFieldDelegate for PadHandler {}

    impl PadHandler {
        #[unsafe(method(controlTextDidChange:))]
        fn typed(&self, _n: &NSNotification) {
            self.refresh();
        }

        #[unsafe(method(padChanged:))]
        fn changed(&self, _sender: Option<&AnyObject>) {
            self.refresh();
            if self.ivars().tabs.selectedSegment() == 1
                && let Some(window) = self.ivars().name.window()
            {
                window.makeFirstResponder(Some(&self.ivars().name));
            }
        }

        #[unsafe(method(padClear:))]
        fn clear(&self, _sender: Option<&AnyObject>) {
            self.ivars().pad.ivars().strokes.borrow_mut().clear();
            self.refresh();
        }

        #[unsafe(method(padChoose:))]
        fn choose(&self, _sender: Option<&AnyObject>) {
            let panel = NSOpenPanel::openPanel(self.mtm());
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(
                &["png", "jpg", "jpeg", "heic", "tiff", "gif", "bmp"].map(NSString::from_str),
            )));
            if panel.runModal() != NSModalResponseOK {
                return;
            }
            let file = panel.URL().and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()));
            let art = file.and_then(|f| signature_from_picture(&f));
            self.ivars().hint.setStringValue(&NSString::from_str(if art.is_some() {
                "The paper is left out. Only the ink is kept."
            } else {
                "No signature was found. Try a sharper picture with dark ink."
            }));
            *self.ivars().picture.borrow_mut() = art;
            self.refresh();
        }

        #[unsafe(method(padSave:))]
        fn save(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm()).stopModalWithCode(NSModalResponseOK);
        }

        #[unsafe(method(padCancel:))]
        fn cancel(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm()).stopModalWithCode(NSModalResponseCancel);
        }
    }
);

impl PadHandler {
    /// Show the controls and the preview for the chosen way of signing.
    fn refresh(&self) {
        let v = self.ivars();
        let way = v.tabs.selectedSegment();
        v.pad.ivars().drawing.set(way == 0);
        v.clear.setHidden(way != 0);
        v.name.setHidden(way != 1);
        v.font.setHidden(way != 1);
        v.choose.setHidden(way != 2);
        v.hint.setHidden(way == 1);
        match way {
            0 => v.hint.setStringValue(&NSString::from_str("Sign with the mouse or trackpad.")),
            1 => {
                let font = FONTS[v.font.indexOfSelectedItem().clamp(0, 3) as usize].1;
                let (segs, _) = text_outline(v.name.stringValue().to_string().trim(), font, 60.0);
                *v.pad.ivars().shown.borrow_mut() = SignatureArt::new(&segs);
            }
            _ => {
                if v.picture.borrow().is_none() && !v.hint.stringValue().to_string().starts_with("No signature") {
                    v.hint.setStringValue(&NSString::from_str("A photo of your signature on white paper works well."));
                }
                v.pad.ivars().shown.borrow_mut().clone_from(&v.picture.borrow());
            }
        }
        v.save.setEnabled(v.pad.art().is_some());
        v.pad.setNeedsDisplay(true);
    }
}

/// Ask for a signature. `None` if the user changes their mind.
pub fn ask_for_signature(mtm: MainThreadMarker) -> Option<Arc<SignatureArt>> {
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, HEIGHT)),
        NSWindowStyleMask::Titled,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setTitle(&NSString::from_str("New Signature"));
    let content = panel.contentView()?;
    let rect = |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
    let label = |text: &str| NSTextField::labelWithString(&NSString::from_str(text), mtm);
    let button = |text: &str| unsafe {
        NSButton::buttonWithTitle_target_action(&NSString::from_str(text), None, None, mtm)
    };

    let labels = NSArray::from_retained_slice(&["Draw", "Type", "Picture"].map(NSString::from_str));
    let tabs = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &labels,
            NSSegmentSwitchTracking::SelectOne,
            None,
            Some(sel!(padChanged:)),
            mtm,
        )
    };
    tabs.setSelectedSegment(0);
    tabs.setFrame(rect((WIDTH - 260.0) * 0.5, 296.0, 260.0, 26.0));
    let pad: Retained<SignaturePad> = unsafe {
        let this = mtm.alloc().set_ivars(PadIvars::default());
        msg_send![super(this), initWithFrame: PAD]
    };
    let hint = label("");
    hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
    hint.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    hint.setFrame(rect(20.0, 72.0, 330.0, 18.0));
    let clear = button("Clear");
    clear.setFrame(rect(396.0, 64.0, 90.0, 30.0));
    let name = NSTextField::initWithFrame(mtm.alloc(), rect(20.0, 68.0, 310.0, 24.0));
    name.setStringValue(&NSFullUserName());
    name.setPlaceholderString(Some(&NSString::from_str("Your name")));
    name.setAlignment(NSTextAlignment::Left);
    let font = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), rect(340.0, 66.0, 142.0, 26.0), false);
    for (title, _) in FONTS {
        font.addItemWithTitle(&NSString::from_str(title));
    }
    let choose = button("Choose Picture…");
    choose.setFrame(rect(346.0, 64.0, 140.0, 30.0));
    let save = button("Save");
    save.setKeyEquivalent(&NSString::from_str("\r"));
    save.setFrame(rect(396.0, 14.0, 90.0, 32.0));
    let cancel = button("Cancel");
    cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
    cancel.setFrame(rect(304.0, 14.0, 90.0, 32.0));

    let views: [&NSView; 9] = [&tabs, &pad, &hint, &clear, &name, &font, &choose, &save, &cancel];
    for view in views {
        content.addSubview(view);
    }
    let handler: Retained<PadHandler> = unsafe {
        let this = mtm.alloc().set_ivars(ControlIvars {
            pad: pad.clone(),
            tabs: tabs.clone(),
            hint,
            clear: clear.clone(),
            name: name.clone(),
            font: font.clone(),
            choose: choose.clone(),
            save: save.clone(),
            picture: RefCell::new(None),
        });
        msg_send![super(this), init]
    };
    unsafe {
        tabs.setTarget(Some(&handler));
        font.setTarget(Some(&handler));
        font.setAction(Some(sel!(padChanged:)));
        name.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*handler)));
        for (b, action) in
            [(&clear, sel!(padClear:)), (&choose, sel!(padChoose:)), (&save, sel!(padSave:)), (&cancel, sel!(padCancel:))]
        {
            b.setTarget(Some(&handler));
            b.setAction(Some(action));
        }
    }
    let changed = objc2::rc::Weak::from_retained(&handler);
    *pad.ivars().on_change.borrow_mut() = Some(Box::new(move || {
        if let Some(handler) = changed.load() {
            handler.refresh();
        }
    }));
    handler.refresh();
    panel.recalculateKeyViewLoop();
    panel.center();
    let answer = NSApplication::sharedApplication(mtm).runModalForWindow(&panel);
    let art = pad.art();
    panel.orderOut(None);
    if answer == NSModalResponseOK { art.map(Arc::new) } else { None }
}

/// A line of plain text, such as the date, that can be placed like a signature.
pub fn plain_text_art(text: &str) -> Option<Arc<SignatureArt>> {
    let (segs, _): (Vec<PathSeg>, f32) = text_outline(text, "Helvetica", 40.0);
    SignatureArt::new(&segs).map(Arc::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_handwriting_font_is_installed_and_gives_a_signature() {
        let mut shapes = Vec::new();
        for (title, font) in FONTS {
            let art = SignatureArt::new(&text_outline("Ann Example", font, 60.0).0).unwrap();
            assert!(art.aspect() > 2.0, "{title}");
            shapes.push(art.encode());
        }
        // A missing font would be replaced by the same one each time.
        shapes.sort();
        shapes.dedup();
        assert_eq!(shapes.len(), FONTS.len());
        assert!(plain_text_art("29 Dec 2026").is_some());
        assert!(plain_text_art("  ").is_none());
    }
}
