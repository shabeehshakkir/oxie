//! The strip beneath the Markup tools with the looks of a highlight or underline. It opens when
//! the tool that is already picked is clicked once more.

use std::cell::Cell;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing, NSAutoresizingMaskOptions, NSBezierPath, NSButton, NSCellImagePosition,
    NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSImage, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSAttributedString, NSDictionary, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
    NSString, NSUserDefaults,
};
use oxie_core::{MarkStyle, MarkupKind, NoteKind, PageRect, PathSeg};

use crate::glass::make_glass_surface;
use crate::highlight_bar::{FORM_SUB_GAP, FORM_SUB_HEIGHT, HL_BAR_FIND_OFFSET, HL_BAR_HEIGHT};
use crate::notes::markup_color;

const STEP: f64 = 40.0;
const EDGE: f64 = 10.0;

fn key(kind: MarkupKind) -> Retained<NSString> {
    NSString::from_str(&format!("{}Style", kind.label()))
}

/// The look that new marks of this kind get. It is remembered.
pub fn chosen(kind: MarkupKind) -> MarkStyle {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&key(kind))
        .and_then(|code| MarkStyle::from_code(&code.to_string()))
        .filter(|s| MarkStyle::choices(kind).contains(s))
        .unwrap_or_default()
}

pub fn choose(kind: MarkupKind, style: MarkStyle) {
    unsafe {
        NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&NSString::from_str(style.code())), &key(kind));
    }
}

fn bezier(segs: &[PathSeg]) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    let at = |x: f32, y: f32| NSPoint::new(x.into(), y.into());
    for s in segs {
        match *s {
            PathSeg::Move(x, y) => path.moveToPoint(at(x, y)),
            PathSeg::Line(x, y) => path.lineToPoint(at(x, y)),
            PathSeg::Curve([a, b, c, d, e, g]) => {
                path.curveToPoint_controlPoint1_controlPoint2(at(e, g), at(a, b), at(c, d));
            }
            PathSeg::Close => path.closePath(),
        }
    }
    path
}

/// Two letters marked in this style.
fn picture(kind: MarkupKind, style: MarkStyle, [r, g, b]: [u8; 3]) -> Retained<NSImage> {
    let draw = RcBlock::new(move |_: NSRect| {
        let [r, g, b, _] = markup_color(NoteKind::Markup(kind), [r, g, b]).map(|v| f64::from(v) / 255.0);
        let ink = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0);
        if kind == MarkupKind::Highlight {
            ink.setFill();
            bezier(&style.outline(PageRect::new(4.0, 2.0, 24.0, 16.0))).fill();
        } else {
            ink.setStroke();
            let line = NSBezierPath::bezierPath();
            line.setLineWidth(1.6);
            line.moveToPoint(NSPoint::new(6.0, 18.0));
            if style == MarkStyle::Wavy {
                for i in 0..5 {
                    let x = 6.0 + 4.0 * f64::from(i);
                    line.curveToPoint_controlPoint1_controlPoint2(
                        NSPoint::new(x + 4.0, 18.0),
                        NSPoint::new(x + 1.3, 15.2),
                        NSPoint::new(x + 2.7, 20.8),
                    );
                }
            } else {
                line.lineToPoint(NSPoint::new(26.0, 18.0));
            }
            line.stroke();
        }
        let font = NSFont::systemFontOfSize(12.5);
        // Black where the ink is behind the letters, as it is bright in a dark window too.
        let color = if kind == MarkupKind::Highlight && style != MarkStyle::Low { NSColor::blackColor() } else { NSColor::labelColor() };
        let values: [&AnyObject; 2] = [&font, &color];
        let looks = unsafe {
            NSDictionary::from_slices(&[NSFontAttributeName, NSForegroundColorAttributeName], &values)
        };
        let letters = unsafe {
            NSAttributedString::initWithString_attributes(
                NSAttributedString::alloc(),
                &NSString::from_str("Aa"),
                Some(&looks),
            )
        };
        let size = letters.size();
        letters.drawAtPoint(NSPoint::new((32.0 - size.width) * 0.5, 2.0));
        true.into()
    });
    NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(32.0, 21.0), true, &draw)
}

pub struct MarkBarIvars {
    on_pick: Box<dyn Fn(MarkupKind, MarkStyle)>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieMarkBarHandler"]
    #[ivars = MarkBarIvars]
    pub struct MarkBarHandler;

    unsafe impl NSObjectProtocol for MarkBarHandler {}

    impl MarkBarHandler {
        #[unsafe(method(markPick:))]
        fn pick(&self, sender: &NSButton) {
            if let Some((kind, style)) = all().nth(sender.tag() as usize) {
                (self.ivars().on_pick)(kind, style);
            }
        }
    }
);

fn width(kind: MarkupKind) -> f64 {
    MarkStyle::choices(kind).len() as f64 * STEP + EDGE * 2.0
}

fn all() -> impl Iterator<Item = (MarkupKind, MarkStyle)> {
    [MarkupKind::Highlight, MarkupKind::Underline]
        .into_iter()
        .flat_map(|kind| MarkStyle::choices(kind).iter().map(move |s| (kind, *s)))
}

pub struct MarkBar {
    pub view: Retained<NSView>,
    buttons: Vec<(MarkupKind, MarkStyle, Retained<NSButton>)>,
    kind: Cell<MarkupKind>,
    /// Whether it was asked for.
    pub open: Cell<bool>,
    /// What the buttons show now.
    shown: Cell<Option<(MarkupKind, MarkStyle, [u8; 3])>>,
    /// Kept alive, as controls do not hold on to their target.
    #[allow(dead_code)]
    handler: Retained<MarkBarHandler>,
}

impl MarkBar {
    pub fn new(mtm: MainThreadMarker, on_pick: Box<dyn Fn(MarkupKind, MarkStyle)>) -> Self {
        let frame = NSRect::new(NSPoint::new(8.0, 8.0), NSSize::new(200.0, FORM_SUB_HEIGHT));
        let glass = make_glass_surface(mtm, frame, FORM_SUB_HEIGHT * 0.5, true, None);
        glass.outer.setHidden(true);
        glass.outer.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        let handler: Retained<MarkBarHandler> = unsafe {
            let this = mtm.alloc().set_ivars(MarkBarIvars { on_pick });
            msg_send![super(this), init]
        };
        let buttons = all()
            .enumerate()
            .map(|(i, (kind, style))| {
                let title = NSString::from_str(&match (kind, style) {
                    (MarkupKind::Underline, MarkStyle::Plain) => "Straight Underline".to_string(),
                    _ => format!("{} {}", style.label(), kind.label()),
                });
                let b = unsafe {
                    NSButton::buttonWithTitle_target_action(&title, Some(&handler), Some(sel!(markPick:)), mtm)
                };
                b.setBordered(false);
                b.setImagePosition(NSCellImagePosition::ImageOnly);
                b.setTag(i as isize);
                b.setToolTip(Some(&title));
                b.setWantsLayer(true);
                if let Some(layer) = b.layer() {
                    layer.setCornerRadius(7.0);
                }
                let place = MarkStyle::choices(kind).iter().position(|s| *s == style).unwrap_or(0);
                b.setFrame(NSRect::new(
                    NSPoint::new(EDGE + place as f64 * STEP + 1.0, 4.0),
                    NSSize::new(STEP - 2.0, 26.0),
                ));
                glass.content.addSubview(&b);
                (kind, style, b)
            })
            .collect();
        Self {
            view: glass.outer,
            buttons,
            kind: Cell::new(MarkupKind::Highlight),
            open: Cell::new(false),
            shown: Cell::new(None),
            handler,
        }
    }

    /// Show the looks for one kind of mark in the color it will have.
    pub fn sync(&self, kind: MarkupKind, color: [u8; 3]) {
        let now = chosen(kind);
        if self.shown.replace(Some((kind, now, color))) == Some((kind, now, color)) {
            return;
        }
        self.kind.set(kind);
        // As wide as its buttons, around the same middle.
        let mut frame = self.view.frame();
        frame.origin.x += (frame.size.width - width(kind)) * 0.5;
        frame.size.width = width(kind);
        self.view.setFrame(frame);
        for (k, style, button) in &self.buttons {
            button.setHidden(*k != kind);
            if *k == kind {
                button.setImage(Some(&picture(kind, *style, color)));
                if let Some(layer) = button.layer() {
                    let accent = NSColor::controlAccentColor().colorWithAlphaComponent(0.22);
                    let back = if *style == now { accent } else { NSColor::clearColor() };
                    layer.setBackgroundColor(Some(&back.CGColor()));
                }
            }
        }
    }

    pub fn set_visible(&self, visible: bool) {
        crate::motion::set_shown(&self.view, visible);
    }

    pub fn reposition(&self, container_width: f64, container_height: f64, top_margin: f64, find_visible: bool) {
        let width = width(self.kind.get());
        let offset = if find_visible { HL_BAR_FIND_OFFSET } else { 0.0 };
        let x = ((container_width - width) * 0.5).max(8.0);
        let y = (container_height - HL_BAR_HEIGHT - top_margin - offset - FORM_SUB_GAP - FORM_SUB_HEIGHT).max(8.0);
        self.view.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(width, FORM_SUB_HEIGHT)));
    }
}
