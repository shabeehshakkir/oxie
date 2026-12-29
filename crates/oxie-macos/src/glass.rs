//! Runtime macOS 26/27 Liquid Glass helpers with clean fallback on macOS 13-15.

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBitmapImageRep, NSControl, NSColor, NSDeviceRGBColorSpace, NSImage,
    NSImageSymbolConfiguration, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView,
};
use objc2_core_foundation::CGSize;
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString};

pub struct GlassContainer {
    pub outer: Retained<NSView>,
    pub content: Retained<NSView>,
}

/// Create a native macOS 26/27 `NSGlassEffectView` when available at runtime,
/// falling back cleanly to a rounded `NSVisualEffectView` on older macOS versions.
pub fn make_glass_surface(
    mtm: MainThreadMarker,
    frame: NSRect,
    corner_radius: f64,
    interactive: bool,
    tint: Option<&NSColor>,
) -> GlassContainer {
    if let Some(cls) = AnyClass::get(c"NSGlassEffectView") {
        let obj: *mut AnyObject = unsafe { msg_send![cls, alloc] };
        let obj: *mut AnyObject = unsafe { msg_send![obj, initWithFrame: frame] };
        if let Some(glass) = unsafe { Retained::<NSView>::from_raw(obj.cast()) } {
            unsafe {
                let _: () = msg_send![&*glass, setCornerRadius: corner_radius];
                let _: () = msg_send![&*glass, setStyle: 0_isize]; // NSGlassEffectViewStyleRegular
                if let Some(color) = tint {
                    let _: () = msg_send![&*glass, setTintColor: color];
                }
                if interactive {
                    let responds: bool = msg_send![
                        &*glass,
                        respondsToSelector: sel!(setEffectIsInteractive:)
                    ];
                    if responds {
                        let _: () = msg_send![&*glass, setEffectIsInteractive: true];
                    }
                }
            }
            let content = NSView::initWithFrame(
                mtm.alloc(),
                NSRect::new(NSPoint::new(0.0, 0.0), frame.size),
            );
            content.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            unsafe {
                let _: () = msg_send![&*glass, setContentView: &*content];
            }
            return GlassContainer {
                outer: glass,
                content,
            };
        }
    }

    // Fallback for macOS 13-15.
    let outer = NSView::initWithFrame(mtm.alloc(), frame);
    outer.setWantsLayer(true);
    if let Some(layer) = outer.layer() {
        layer.setCornerRadius(corner_radius);
        layer.setShadowColor(Some(&NSColor::blackColor().CGColor()));
        layer.setShadowOpacity(0.18);
        layer.setShadowRadius(14.0);
        layer.setShadowOffset(CGSize::new(0.0, -4.0));
    }

    let vev = NSVisualEffectView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), frame.size),
    );
    vev.setMaterial(NSVisualEffectMaterial::Popover);
    vev.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    vev.setState(NSVisualEffectState::Active);
    vev.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    vev.setWantsLayer(true);
    if let Some(layer) = vev.layer() {
        layer.setCornerRadius(corner_radius);
        layer.setMasksToBounds(true);
        layer.setBorderWidth(1.0);
        layer.setBorderColor(Some(&NSColor::separatorColor().CGColor()));
    }
    outer.addSubview(&vev);
    GlassContainer {
        outer,
        content: Retained::into_super(vev),
    }
}

/// Apply macOS 26+ capsule border shape (`NSControlBorderShapeCapsule`) when supported.
pub fn apply_capsule_shape(button: &NSControl) {
    let responds: bool = unsafe { msg_send![button, respondsToSelector: sel!(setBorderShape:)] };
    if responds {
        // NSControlBorderShapeCapsule == 1
        unsafe {
            let _: () = msg_send![button, setBorderShape: 1_isize];
        }
    }
}

/// Load an Apple SF Symbol configured with an explicit point size and font weight.
pub fn sf_symbol_sized(
    name: &str,
    desc: &str,
    point_size: f64,
    weight: f64,
) -> Option<Retained<NSImage>> {
    let base = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(&NSString::from_str(desc)),
    )?;
    let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(point_size, weight);
    base.imageWithSymbolConfiguration(&cfg).or(Some(base))
}

/// Load an Apple SF Symbol tinted with an explicit hierarchical color.
pub fn sf_symbol_tinted(
    name: &str,
    desc: &str,
    point_size: f64,
    weight: f64,
    color: &NSColor,
) -> Option<Retained<NSImage>> {
    let base = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(&NSString::from_str(desc)),
    )?;
    let size_cfg =
        NSImageSymbolConfiguration::configurationWithPointSize_weight(point_size, weight);
    let color_cfg = NSImageSymbolConfiguration::configurationWithHierarchicalColor(color);
    let combined = size_cfg.configurationByApplyingConfiguration(&color_cfg);
    base.imageWithSymbolConfiguration(&combined).or(Some(base))
}

/// Render an anti-aliased 2x Retina color swatch dot image (`template = false`).
pub fn color_dot_image(r: f64, g: f64, b: f64, pt_size: f64) -> Option<Retained<NSImage>> {
    let px = (pt_size * 2.0).round().max(8.0) as usize;
    let mut rgba = vec![0u8; px * px * 4];
    let center = (px as f64 - 1.0) * 0.5;
    let outer_r = px as f64 * 0.44;
    let inner_r = outer_r - 1.5;

    for y in 0..px {
        for x in 0..px {
            let dx = x as f64 - center;
            let dy = y as f64 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let outer_cov = (outer_r + 0.5 - dist).clamp(0.0, 1.0);
            if outer_cov <= 0.0 {
                continue;
            }
            let inner_cov = (inner_r + 0.5 - dist).clamp(0.0, 1.0);
            let border_cov = (outer_cov - inner_cov).max(0.0);

            // Premultiplied-friendly composite: fill color inside, subtle dark border ring outside.
            let border_a = border_cov * 0.22;
            let fill_a = inner_cov;
            let out_a = (fill_a + border_a).clamp(0.0, 1.0);
            if out_a <= 0.0 {
                continue;
            }
            let rf = (r * fill_a) / out_a;
            let gf = (g * fill_a) / out_a;
            let bf = (b * fill_a) / out_a;

            let i = (y * px + x) * 4;
            rgba[i] = (rf * 255.0).round() as u8;
            rgba[i + 1] = (gf * 255.0).round() as u8;
            rgba[i + 2] = (bf * 255.0).round() as u8;
            rgba[i + 3] = (out_a * 255.0).round() as u8;
        }
    }

    rgba_to_nsimage(&rgba, px, pt_size)
}

/// Render an Apple-style circular color swatch (`template = false`) with an outer selection halo ring.
pub fn color_swatch_image(
    r: f64,
    g: f64,
    b: f64,
    pt_size: f64,
    selected: bool,
) -> Option<Retained<NSImage>> {
    let px = (pt_size * 2.0).round().max(16.0) as usize;
    let mut rgba = vec![0u8; px * px * 4];
    let center = (px as f64 - 1.0) * 0.5;
    let fill_r = px as f64 * if selected { 0.30 } else { 0.34 };
    let border_outer_r = fill_r + 1.5;
    let ring_inner_r = px as f64 * 0.39;
    let ring_outer_r = px as f64 * 0.46;

    for y in 0..px {
        for x in 0..px {
            let dx = x as f64 - center;
            let dy = y as f64 - center;
            let dist = (dx * dx + dy * dy).sqrt();

            let (mut rf, mut gf, mut bf, mut af) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);

            // Inner dot + subtle dark edge.
            let outer_cov = (border_outer_r + 0.5 - dist).clamp(0.0, 1.0);
            if outer_cov > 0.0 {
                let inner_cov = (fill_r + 0.5 - dist).clamp(0.0, 1.0);
                let border_cov = (outer_cov - inner_cov).max(0.0);
                let border_a = border_cov * if selected { 0.14 } else { 0.22 };
                let fill_a = inner_cov;
                let out_a = (fill_a + border_a).clamp(0.0, 1.0);
                if out_a > 0.0 {
                    rf = (r * fill_a) / out_a;
                    gf = (g * fill_a) / out_a;
                    bf = (b * fill_a) / out_a;
                    af = out_a;
                }
            }

            // Selection halo ring tinted in the swatch color.
            if selected {
                let ro = (ring_outer_r + 0.5 - dist).clamp(0.0, 1.0);
                let ri = (dist - (ring_inner_r - 0.5)).clamp(0.0, 1.0);
                let ring_cov = (ro * ri).clamp(0.0, 1.0);
                let ring_a = ring_cov * 0.95;
                if ring_a > af {
                    rf = r;
                    gf = g;
                    bf = b;
                    af = ring_a;
                }
            }

            if af > 0.0 {
                let i = (y * px + x) * 4;
                rgba[i] = (rf * 255.0).round() as u8;
                rgba[i + 1] = (gf * 255.0).round() as u8;
                rgba[i + 2] = (bf * 255.0).round() as u8;
                rgba[i + 3] = (af * 255.0).round() as u8;
            }
        }
    }

    rgba_to_nsimage(&rgba, px, pt_size)
}

/// Render a round swatch: `paper` all over, or `paper` and `ink` in halves, with a
/// selection `ring` around it.
pub fn theme_swatch_image(
    paper: [f32; 3],
    ink: Option<[f32; 3]>,
    ring: Option<[f32; 3]>,
    pt_size: f64,
) -> Option<Retained<NSImage>> {
    let px = (pt_size * 2.0).round() as usize;
    let center = (px as f32 - 1.0) * 0.5;
    let (dot, ring_in, ring_out) = (center - 5.0, center - 3.0, center + 0.0);
    let mut rgba = vec![0u8; px * px * 4];
    for (i, out) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (dx, dy) = ((i % px) as f32 - center, (i / px) as f32 - center);
        let dist = dx.hypot(dy);
        let inside = |radius: f32| (radius + 0.5 - dist).clamp(0.0, 1.0);
        let fill = ink.filter(|_| dx > 0.0).unwrap_or(paper);
        // A thin grey edge keeps white visible on light and black on dark backgrounds.
        let edge = 0.45 * (1.0 - inside(dot - 1.0));
        let (color, alpha) = if dist <= dot + 0.5 {
            (fill.map(|c| c * (1.0 - edge) + 0.5 * edge), inside(dot))
        } else {
            let a = inside(ring_out) * (1.0 - inside(ring_in));
            ring.map_or(([0.0; 3], 0.0), |c| (c, a))
        };
        for (o, c) in out.iter_mut().zip(color) {
            // Bitmap data is premultiplied.
            *o = (c * alpha * 255.0).round() as u8;
        }
        out[3] = (alpha * 255.0).round() as u8;
    }
    rgba_to_nsimage(&rgba, px, pt_size)
}

fn rgba_to_nsimage(rgba: &[u8], px: usize, pt_size: f64) -> Option<Retained<NSImage>> {
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px as isize,
            px as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (px * 4) as isize,
            32,
        )
    }?;
    let dst_ptr = rep.bitmapData();
    if dst_ptr.is_null() {
        return None;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(rgba.as_ptr(), dst_ptr, rgba.len());
    }

    let img = NSImage::initWithSize(NSImage::alloc(), NSSize::new(pt_size, pt_size));
    img.addRepresentation(&rep);
    img.setTemplate(false);
    Some(img)
}
