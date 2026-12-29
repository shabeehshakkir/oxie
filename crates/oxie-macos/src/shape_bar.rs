//! The strip beneath the Markup tools while drawing shapes: which one, and how it looks.

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSButton, NSCellImagePosition, NSColor, NSView};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use oxie_core::{ShapeFill, ShapeKind, ShapeStyle};

use crate::glass::make_glass_surface;
use crate::highlight_bar::{FORM_SUB_GAP, FORM_SUB_HEIGHT, HL_BAR_FIND_OFFSET, HL_BAR_HEIGHT};
use crate::shape_tool::button_picture;

const STEP: f64 = 31.0;
const GAP: f64 = 13.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Pick {
    Kind(ShapeKind),
    Width(f32),
    Dashed,
    Fill(ShapeFill),
}

/// The buttons in groups, with a line between them.
const GROUPS: [&[(Pick, &str)]; 3] = [
    &[
        (Pick::Kind(ShapeKind::Box), "Box"),
        (Pick::Kind(ShapeKind::RoundBox), "Rounded Box"),
        (Pick::Kind(ShapeKind::Oval), "Oval"),
        (Pick::Kind(ShapeKind::Triangle), "Triangle"),
        (Pick::Kind(ShapeKind::Diamond), "Diamond"),
        (Pick::Kind(ShapeKind::Star), "Star"),
        (Pick::Kind(ShapeKind::Bubble), "Speech Bubble"),
        (Pick::Kind(ShapeKind::Line), "Line"),
        (Pick::Kind(ShapeKind::Arrow), "Arrow"),
        (Pick::Kind(ShapeKind::DoubleArrow), "Double Arrow"),
    ],
    &[
        (Pick::Width(1.0), "Thin Line"),
        (Pick::Width(2.0), "Medium Line"),
        (Pick::Width(4.0), "Thick Line"),
        (Pick::Dashed, "Dashed Line"),
    ],
    &[
        (Pick::Fill(ShapeFill::None), "No Fill"),
        (Pick::Fill(ShapeFill::Light), "See-Through Fill"),
        (Pick::Fill(ShapeFill::Solid), "Solid Fill (covers text, but does not remove it from the file)"),
    ],
];

fn width() -> f64 {
    let buttons: usize = GROUPS.iter().map(|g| g.len()).sum();
    buttons as f64 * STEP + (GROUPS.len() - 1) as f64 * GAP + 20.0
}

/// What a button shows.
fn picture(pick: Pick) -> ShapeStyle {
    let thin = ShapeStyle { width: 1.4, ..ShapeStyle::default() };
    match pick {
        Pick::Kind(kind) => ShapeStyle { kind, ..thin },
        Pick::Width(width) => ShapeStyle { kind: ShapeKind::Line, width: width.max(1.0) * 1.2 + 0.4, ..thin },
        Pick::Dashed => ShapeStyle { kind: ShapeKind::Line, dashed: true, ..thin },
        Pick::Fill(fill) => ShapeStyle { kind: ShapeKind::RoundBox, fill, ..thin },
    }
}

fn is_on(pick: Pick, style: ShapeStyle) -> bool {
    match pick {
        Pick::Kind(kind) => style.kind == kind,
        Pick::Width(width) => (style.width - width).abs() < 0.01,
        Pick::Dashed => style.dashed,
        Pick::Fill(fill) => style.fill == fill,
    }
}

pub struct ShapeBarIvars {
    on_pick: Box<dyn Fn(Pick)>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieShapeBarHandler"]
    #[ivars = ShapeBarIvars]
    pub struct ShapeBarHandler;

    unsafe impl NSObjectProtocol for ShapeBarHandler {}

    impl ShapeBarHandler {
        #[unsafe(method(shapePick:))]
        fn pick(&self, sender: &NSButton) {
            if let Some((pick, _)) = GROUPS.concat().get(sender.tag() as usize) {
                (self.ivars().on_pick)(*pick);
            }
        }
    }
);

pub struct ShapeBar {
    pub view: Retained<NSView>,
    buttons: Vec<(Pick, Retained<NSButton>)>,
    /// Kept alive, as controls do not hold on to their target.
    #[allow(dead_code)]
    handler: Retained<ShapeBarHandler>,
}

impl ShapeBar {
    pub fn new(mtm: MainThreadMarker, on_pick: Box<dyn Fn(Pick)>) -> Self {
        let frame = NSRect::new(NSPoint::new(8.0, 8.0), NSSize::new(width(), FORM_SUB_HEIGHT));
        let glass = make_glass_surface(mtm, frame, FORM_SUB_HEIGHT * 0.5, true, None);
        glass.outer.setHidden(true);
        glass.outer.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        let handler: Retained<ShapeBarHandler> = unsafe {
            let this = mtm.alloc().set_ivars(ShapeBarIvars { on_pick });
            msg_send![super(this), init]
        };
        let mut buttons = Vec::new();
        let mut x = 10.0;
        for (i, group) in GROUPS.iter().enumerate() {
            if i > 0 {
                let line = NSView::initWithFrame(
                    mtm.alloc(),
                    NSRect::new(NSPoint::new(x + GAP * 0.5 - 0.5, 8.0), NSSize::new(1.0, 18.0)),
                );
                line.setWantsLayer(true);
                if let Some(layer) = line.layer() {
                    layer.setBackgroundColor(Some(&NSColor::separatorColor().CGColor()));
                }
                glass.content.addSubview(&line);
                x += GAP;
            }
            for &(pick, title) in *group {
                let title = NSString::from_str(title);
                let b = unsafe {
                    NSButton::buttonWithTitle_target_action(&title, Some(&handler), Some(sel!(shapePick:)), mtm)
                };
                b.setBordered(false);
                b.setImagePosition(NSCellImagePosition::ImageOnly);
                b.setTag(buttons.len() as isize);
                b.setToolTip(Some(&title));
                b.setWantsLayer(true);
                if let Some(layer) = b.layer() {
                    layer.setCornerRadius(7.0);
                }
                b.setFrame(NSRect::new(NSPoint::new(x + 0.5, 4.0), NSSize::new(STEP - 1.0, 26.0)));
                glass.content.addSubview(&b);
                buttons.push((pick, b));
                x += STEP;
            }
        }
        let bar = Self { view: glass.outer, buttons, handler };
        bar.sync(ShapeStyle::default());
        bar
    }

    pub fn sync(&self, style: ShapeStyle) {
        for (pick, button) in &self.buttons {
            let on = is_on(*pick, style);
            let color = if on { NSColor::controlAccentColor() } else { NSColor::labelColor() };
            button.setImage(Some(&button_picture(picture(*pick), &color)));
            if let Some(layer) = button.layer() {
                let back = if on { color.colorWithAlphaComponent(0.15) } else { NSColor::clearColor() };
                layer.setBackgroundColor(Some(&back.CGColor()));
            }
            // Lines have nothing to fill.
            button.setEnabled(!(matches!(pick, Pick::Fill(_)) && style.kind.is_line()));
        }
    }

    pub fn set_visible(&self, visible: bool) {
        crate::motion::set_shown(&self.view, visible);
    }

    pub fn reposition(&self, container_width: f64, container_height: f64, top_margin: f64, find_visible: bool) {
        let offset = if find_visible { HL_BAR_FIND_OFFSET } else { 0.0 };
        let x = ((container_width - width()) * 0.5).max(8.0);
        let y = (container_height - HL_BAR_HEIGHT - top_margin - offset - FORM_SUB_GAP - FORM_SUB_HEIGHT).max(8.0);
        self.view.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(width(), FORM_SUB_HEIGHT)));
    }
}
