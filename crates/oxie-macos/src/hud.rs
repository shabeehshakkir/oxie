use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSButton, NSColor, NSFont, NSView};
use objc2_foundation::{
    MainThreadMarker, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use crate::glass::{make_glass_surface, sf_symbol_sized};

pub const HUD_WIDTH: f64 = 404.0;
pub const HUD_HEIGHT: f64 = 40.0;
pub const HUD_BOTTOM_MARGIN: f64 = 22.0;

pub struct HudTargetIvars {
    on_prev: Box<dyn Fn()>,
    on_next: Box<dyn Fn()>,
    on_goto: Box<dyn Fn()>,
    on_zoom_out: Box<dyn Fn()>,
    on_zoom_in: Box<dyn Fn()>,
    on_fit_width: Box<dyn Fn()>,
    on_fit_page: Box<dyn Fn()>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieHudTarget"]
    #[ivars = HudTargetIvars]
    pub struct OxieHudTarget;

    unsafe impl NSObjectProtocol for OxieHudTarget {}

    impl OxieHudTarget {
        #[unsafe(method(hudPrev:))]
        fn prev(&self, _sender: Option<&NSButton>) {
            (self.ivars().on_prev)();
        }
        #[unsafe(method(hudNext:))]
        fn next(&self, _sender: Option<&NSButton>) {
            (self.ivars().on_next)();
        }
        #[unsafe(method(hudGoto:))]
        fn goto(&self, _sender: Option<&NSButton>) {
            (self.ivars().on_goto)();
        }
        #[unsafe(method(hudZoomOut:))]
        fn zoom_out(&self, _sender: Option<&NSButton>) {
            (self.ivars().on_zoom_out)();
        }
        #[unsafe(method(hudZoomIn:))]
        fn zoom_in(&self, _sender: Option<&NSButton>) {
            (self.ivars().on_zoom_in)();
        }
        #[unsafe(method(hudFitWidth:))]
        fn fit_width(&self, _sender: Option<&NSButton>) {
            (self.ivars().on_fit_width)();
        }
        #[unsafe(method(hudFitPage:))]
        fn fit_page(&self, _sender: Option<&NSButton>) {
            (self.ivars().on_fit_page)();
        }
    }
);

pub struct HudCallbacks {
    pub on_prev: Box<dyn Fn()>,
    pub on_next: Box<dyn Fn()>,
    pub on_goto: Box<dyn Fn()>,
    pub on_zoom_out: Box<dyn Fn()>,
    pub on_zoom_in: Box<dyn Fn()>,
    pub on_fit_width: Box<dyn Fn()>,
    pub on_fit_page: Box<dyn Fn()>,
}

pub struct FloatingHud {
    pub view: Retained<NSView>,
    page_btn: Retained<NSButton>,
    zoom_btn: Retained<NSButton>,
    zoom_out_btn: Retained<NSButton>,
    zoom_in_btn: Retained<NSButton>,
    /// Retained alive because AppKit holds weak references to control targets.
    #[allow(dead_code)]
    target: Retained<OxieHudTarget>,
}

impl FloatingHud {
    pub fn new(mtm: MainThreadMarker, container_width: f64, cb: HudCallbacks) -> Self {
        let x = ((container_width - HUD_WIDTH) * 0.5).max(8.0);
        let frame = NSRect::new(
            NSPoint::new(x, HUD_BOTTOM_MARGIN),
            NSSize::new(HUD_WIDTH, HUD_HEIGHT),
        );
        let glass = make_glass_surface(mtm, frame, HUD_HEIGHT * 0.5, true, None);
        glass.outer.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );

        let target: Retained<OxieHudTarget> = unsafe {
            let this = mtm.alloc().set_ivars(HudTargetIvars {
                on_prev: cb.on_prev,
                on_next: cb.on_next,
                on_goto: cb.on_goto,
                on_zoom_out: cb.on_zoom_out,
                on_zoom_in: cb.on_zoom_in,
                on_fit_width: cb.on_fit_width,
                on_fit_page: cb.on_fit_page,
            });
            msg_send![super(this), init]
        };

        let make_icon_btn = |symbol: &str, tip: &str, bx: f64, bw: f64, action| {
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(""),
                    Some(&target),
                    Some(action),
                    mtm,
                )
            };
            b.setBordered(false);
            if let Some(img) = sf_symbol_sized(symbol, tip, 13.5, 0.15) {
                b.setImage(Some(&img));
            }
            b.setToolTip(Some(&NSString::from_str(tip)));
            b.setContentTintColor(Some(&NSColor::labelColor()));
            b.setFrame(NSRect::new(NSPoint::new(bx, 7.0), NSSize::new(bw, 26.0)));
            glass.content.addSubview(&b);
            b
        };

        let add_divider = |dx: f64| {
            let div = NSView::initWithFrame(
                mtm.alloc(),
                NSRect::new(NSPoint::new(dx, 11.0), NSSize::new(1.0, 18.0)),
            );
            div.setWantsLayer(true);
            if let Some(layer) = div.layer() {
                layer.setBackgroundColor(Some(&NSColor::separatorColor().CGColor()));
            }
            glass.content.addSubview(&div);
        };

        make_icon_btn("chevron.up", "Previous Page", 14.0, 26.0, sel!(hudPrev:));

        let page_btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("1 / 1"),
                Some(&target),
                Some(sel!(hudGoto:)),
                mtm,
            )
        };
        page_btn.setBordered(false);
        page_btn.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(12.5, 0.25)));
        page_btn.setToolTip(Some(&NSString::from_str("Go to Page")));
        page_btn.setFrame(NSRect::new(NSPoint::new(42.0, 7.0), NSSize::new(86.0, 26.0)));
        glass.content.addSubview(&page_btn);

        make_icon_btn("chevron.down", "Next Page", 130.0, 26.0, sel!(hudNext:));
        add_divider(164.0);

        let zoom_out_btn = make_icon_btn("minus", "Zoom Out", 174.0, 26.0, sel!(hudZoomOut:));

        let zoom_btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("100%"),
                Some(&target),
                Some(sel!(hudFitWidth:)),
                mtm,
            )
        };
        zoom_btn.setBordered(false);
        zoom_btn.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(12.5, 0.25)));
        zoom_btn.setToolTip(Some(&NSString::from_str("Fit Width")));
        zoom_btn.setFrame(NSRect::new(NSPoint::new(202.0, 7.0), NSSize::new(58.0, 26.0)));
        glass.content.addSubview(&zoom_btn);

        let zoom_in_btn = make_icon_btn("plus", "Zoom In", 262.0, 26.0, sel!(hudZoomIn:));
        add_divider(298.0);

        make_icon_btn(
            "arrow.left.and.right",
            "Fit Width",
            310.0,
            34.0,
            sel!(hudFitWidth:),
        );
        make_icon_btn(
            "arrow.up.left.and.arrow.down.right",
            "Fit Page",
            352.0,
            34.0,
            sel!(hudFitPage:),
        );

        Self {
            view: glass.outer,
            page_btn,
            zoom_btn,
            zoom_out_btn,
            zoom_in_btn,
            target,
        }
    }

    /// Grey out the zoom buttons at their limits.
    pub fn set_zoom_steps(&self, can_zoom_out: bool, can_zoom_in: bool) {
        self.zoom_out_btn.setEnabled(can_zoom_out);
        self.zoom_in_btn.setEnabled(can_zoom_in);
    }

    pub fn update(&self, active_page: u32, total_pages: u32, zoom_pct: i32) {
        self.page_btn
            .setTitle(&NSString::from_str(&format!("{active_page} / {total_pages}")));
        self.zoom_btn
            .setTitle(&NSString::from_str(&format!("{zoom_pct}%")));
    }
}
