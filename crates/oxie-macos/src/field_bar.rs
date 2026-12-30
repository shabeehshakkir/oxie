//! The strip beneath the Edit tools while putting fields, buttons and links on a page.

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSButton, NSCellImagePosition, NSColor, NSFont, NSView};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use crate::field_tool::KINDS;
use crate::glass::{make_glass_surface, sf_symbol_sized};
use crate::highlight_bar::{FORM_SUB_GAP, FORM_SUB_HEIGHT, HL_BAR_FIND_OFFSET, HL_BAR_HEIGHT};

const GAP: f64 = 13.0;

#[derive(Clone, Copy, PartialEq)]
pub enum FieldPick {
    Kind(usize),
    /// Make fields of the blanks on the page.
    Blanks,
    Options,
}

pub struct FieldBarIvars {
    on_pick: Box<dyn Fn(FieldPick)>,
}

fn pick_for(tag: isize) -> FieldPick {
    match tag as usize {
        i if i < KINDS.len() => FieldPick::Kind(i),
        i if i == KINDS.len() => FieldPick::Blanks,
        _ => FieldPick::Options,
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieFieldBarHandler"]
    #[ivars = FieldBarIvars]
    pub struct FieldBarHandler;

    unsafe impl NSObjectProtocol for FieldBarHandler {}

    impl FieldBarHandler {
        #[unsafe(method(fieldPick:))]
        fn pick(&self, sender: &NSButton) {
            (self.ivars().on_pick)(pick_for(sender.tag()));
        }
    }
);

pub struct FieldBar {
    pub view: Retained<NSView>,
    kinds: Vec<Retained<NSButton>>,
    options: Retained<NSButton>,
    width: f64,
    /// Kept alive, as controls do not hold on to their target.
    #[allow(dead_code)]
    handler: Retained<FieldBarHandler>,
}

impl FieldBar {
    pub fn new(mtm: MainThreadMarker, on_pick: Box<dyn Fn(FieldPick)>) -> Self {
        let handler: Retained<FieldBarHandler> = unsafe {
            let this = mtm.alloc().set_ivars(FieldBarIvars { on_pick });
            msg_send![super(this), init]
        };
        let mut x = 8.0;
        let mut make = |tag: usize, title: &str, symbol: &str, tip: &str| {
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(title),
                    Some(&handler),
                    Some(sel!(fieldPick:)),
                    mtm,
                )
            };
            b.setBordered(false);
            b.setTag(tag as isize);
            b.setToolTip(Some(&NSString::from_str(tip)));
            b.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, 0.25)));
            b.setImage(sf_symbol_sized(symbol, title, 12.0, 0.2).as_deref());
            b.setImagePosition(NSCellImagePosition::ImageLeading);
            b.setImageHugsTitle(true);
            b.setWantsLayer(true);
            if let Some(layer) = b.layer() {
                layer.setCornerRadius(12.0);
            }
            b.sizeToFit();
            let w = b.frame().size.width.ceil() + 16.0;
            b.setFrame(NSRect::new(NSPoint::new(x, 5.0), NSSize::new(w, 24.0)));
            x += w + 2.0;
            if tag + 1 == KINDS.len() {
                x += GAP;
            }
            b
        };
        let kinds: Vec<_> = KINDS.iter().enumerate().map(|(i, (title, symbol, tip))| make(i, title, symbol, tip)).collect();
        let blanks = make(KINDS.len(), "Fill Blanks", "wand.and.stars", "Make the lines and boxes on this page fillable");
        let options = make(KINDS.len() + 1, "Options", "slider.horizontal.3", "Name, choices and actions (Return)");
        let width = x + 6.0;

        let frame = NSRect::new(NSPoint::new(8.0, 8.0), NSSize::new(width, FORM_SUB_HEIGHT));
        let glass = make_glass_surface(mtm, frame, FORM_SUB_HEIGHT * 0.5, true, None);
        glass.outer.setHidden(true);
        glass.outer.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        for b in kinds.iter().chain([&blanks, &options]) {
            glass.content.addSubview(b);
        }
        let line = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(blanks.frame().origin.x - GAP * 0.5 - 1.5, 8.0), NSSize::new(1.0, 18.0)),
        );
        line.setWantsLayer(true);
        if let Some(layer) = line.layer() {
            layer.setBackgroundColor(Some(&NSColor::separatorColor().CGColor()));
        }
        glass.content.addSubview(&line);
        blanks.setContentTintColor(Some(&NSColor::labelColor()));

        let bar = Self { view: glass.outer, kinds, options, width, handler };
        bar.sync(0, false);
        bar
    }

    pub fn sync(&self, kind: usize, has_selection: bool) {
        for (i, button) in self.kinds.iter().enumerate() {
            let (back, ink) = if i == kind {
                (NSColor::controlAccentColor(), NSColor::whiteColor())
            } else {
                (NSColor::clearColor(), NSColor::labelColor())
            };
            if let Some(layer) = button.layer() {
                layer.setBackgroundColor(Some(&back.CGColor()));
            }
            button.setContentTintColor(Some(&ink));
        }
        self.options.setEnabled(has_selection);
        let ink = if has_selection { NSColor::labelColor() } else { NSColor::tertiaryLabelColor() };
        self.options.setContentTintColor(Some(&ink));
    }

    pub fn set_visible(&self, visible: bool) {
        crate::motion::set_shown(&self.view, visible);
    }

    pub fn reposition(&self, container_width: f64, container_height: f64, top_margin: f64, find_visible: bool) {
        let offset = if find_visible { HL_BAR_FIND_OFFSET } else { 0.0 };
        let x = ((container_width - self.width) * 0.5).max(8.0);
        let y = (container_height - HL_BAR_HEIGHT - top_margin - offset - FORM_SUB_GAP - FORM_SUB_HEIGHT).max(8.0);
        self.view.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(self.width, FORM_SUB_HEIGHT)));
    }
}
