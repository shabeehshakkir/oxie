//! Drawing filled outlines on screen, and turning text and pictures into them.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::{NonNull, null};

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSBezierPath, NSBitmapImageRep, NSColor, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage, NSRectFill,
    NSWindingRule,
};
use objc2_core_foundation::{CFAttributedString, CFDictionary, CFRange, CFRetained, CFString, CFType, CGPoint};
use objc2_core_graphics::{CGPath, CGPathElement, CGPathElementType};
use objc2_core_text::{CTFont, CTLine, CTRun, kCTFontAttributeName};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use oxie_core::{InkLayer, PageRect, PathSeg, SignatureArt};

pub fn bezier_path(segs: &[PathSeg], map: impl Fn(f32, f32) -> NSPoint) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    path.setWindingRule(NSWindingRule::NonZero);
    for seg in segs {
        match *seg {
            PathSeg::Move(x, y) => path.moveToPoint(map(x, y)),
            PathSeg::Line(x, y) => path.lineToPoint(map(x, y)),
            PathSeg::Curve([a, b, c, d, e, f]) => {
                path.curveToPoint_controlPoint1_controlPoint2(map(e, f), map(a, b), map(c, d));
            }
            PathSeg::Close => path.closePath(),
        }
    }
    path
}

pub fn ink_color([r, g, b]: [u8; 3]) -> Retained<NSColor> {
    let part = |v: u8| f64::from(v) / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(part(r), part(g), part(b), 1.0)
}

pub fn fill_layers(layers: &[InkLayer], map: impl Fn(f32, f32) -> NSPoint) {
    for layer in layers {
        ink_color(layer.color).setFill();
        bezier_path(&layer.segs, &map).fill();
    }
}

/// A picture of the signature that follows the text color of the menu it is shown in.
pub fn menu_image(art: &SignatureArt, max: NSSize) -> Retained<NSImage> {
    let fit = art.fit(PageRect::new(0.0, 0.0, max.width as f32, max.height as f32));
    let segs = art.placed(PageRect::new(0.0, 0.0, fit.width, fit.height));
    let draw = RcBlock::new(move |_: NSRect| {
        NSColor::blackColor().setFill();
        bezier_path(&segs, |x, y| NSPoint::new(x.into(), y.into())).fill();
        true.into()
    });
    let size = NSSize::new(fit.width.into(), fit.height.into());
    let image = NSImage::imageWithSize_flipped_drawingHandler(size, true, &draw);
    image.setTemplate(true);
    image
}

/// The outlines of a line of text with its baseline at zero, and how wide it is.
pub fn text_outline(text: &str, font: &str, size: f32) -> (Vec<PathSeg>, f32) {
    let font = unsafe { CTFont::with_name(&CFString::from_str(font), size.into(), null()) };
    let value: &CFType = &font;
    let attributes = CFDictionary::<CFString, CFType>::from_slices(&[unsafe { kCTFontAttributeName }], &[value]);
    let string =
        unsafe { CFAttributedString::new(None, Some(&CFString::from_str(text)), Some(attributes.as_opaque())) };
    let Some(string) = string else {
        return (Vec::new(), 0.0);
    };
    let line = unsafe { CTLine::with_attributed_string(&string) };
    let width = unsafe { line.typographic_bounds(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
    let runs = unsafe { line.glyph_runs() };
    // SAFETY: The array holds the line's runs.
    let runs = unsafe { CFRetained::cast_unchecked::<objc2_core_foundation::CFArray<CTRun>>(runs) };
    let mut segs = Vec::new();
    for run in runs.iter() {
        let count = unsafe { run.glyph_count() }.max(0) as usize;
        let mut glyphs = vec![0_u16; count];
        let mut places = vec![CGPoint::new(0.0, 0.0); count];
        let all = CFRange { location: 0, length: 0 };
        if count == 0 {
            continue;
        }
        unsafe {
            run.glyphs(all, NonNull::new_unchecked(glyphs.as_mut_ptr()));
            run.positions(all, NonNull::new_unchecked(places.as_mut_ptr()));
        }
        // Letters the font lacks come in another one.
        let used = unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(run.attributes()) }
            .get(unsafe { kCTFontAttributeName })
            .and_then(|f| f.downcast::<CTFont>().ok());
        let used = used.as_ref().unwrap_or(&font);
        for (glyph, at) in glyphs.into_iter().zip(places) {
            if let Some(path) = unsafe { used.path_for_glyph(glyph, null()) } {
                append_path(&path, at, &mut segs);
            }
        }
    }
    (segs, width as f32)
}

struct Collect<'a> {
    at: CGPoint,
    last: CGPoint,
    segs: &'a mut Vec<PathSeg>,
}

fn append_path(path: &CGPath, at: CGPoint, segs: &mut Vec<PathSeg>) {
    unsafe extern "C-unwind" fn add(info: *mut c_void, element: NonNull<CGPathElement>) {
        // SAFETY: `info` is the `Collect` below, and the element has as many points as its type says.
        let (c, element) = unsafe { (&mut *info.cast::<Collect>(), element.as_ref()) };
        let p = |i: usize| unsafe { *element.points.as_ptr().add(i) };
        let flat = |c: &Collect, p: CGPoint| ((c.at.x + p.x) as f32, -(c.at.y + p.y) as f32);
        match element.r#type {
            CGPathElementType::MoveToPoint => {
                let (x, y) = flat(c, p(0));
                c.last = p(0);
                c.segs.push(PathSeg::Move(x, y));
            }
            CGPathElementType::AddLineToPoint => {
                let (x, y) = flat(c, p(0));
                c.last = p(0);
                c.segs.push(PathSeg::Line(x, y));
            }
            CGPathElementType::AddQuadCurveToPoint => {
                let (from, bend, to) = (c.last, p(0), p(1));
                let toward = |a: CGPoint| CGPoint::new(a.x + (bend.x - a.x) * 2.0 / 3.0, a.y + (bend.y - a.y) * 2.0 / 3.0);
                let (a, b, d) = (flat(c, toward(from)), flat(c, toward(to)), flat(c, to));
                c.last = to;
                c.segs.push(PathSeg::Curve([a.0, a.1, b.0, b.1, d.0, d.1]));
            }
            CGPathElementType::AddCurveToPoint => {
                let (a, b, d) = (flat(c, p(0)), flat(c, p(1)), flat(c, p(2)));
                c.last = p(2);
                c.segs.push(PathSeg::Curve([a.0, a.1, b.0, b.1, d.0, d.1]));
            }
            _ => c.segs.push(PathSeg::Close),
        }
    }
    let mut collect = Collect { at, last: CGPoint::new(0.0, 0.0), segs };
    unsafe { CGPath::apply(Some(path), (&raw mut collect).cast(), Some(add)) };
}

/// Trace the signature in a photo or scan.
pub fn signature_from_picture(file: &Path) -> Option<SignatureArt> {
    const LONGEST: f64 = 1400.0;
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&file.to_string_lossy()))?;
    let size = image.size();
    if size.width < 1.0 || size.height < 1.0 {
        return None;
    }
    let k = LONGEST / size.width.max(size.height);
    let (w, h) = ((size.width * k).round().max(1.0), (size.height * k).round().max(1.0));
    let (columns, rows) = (w as usize, h as usize);
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            columns as isize,
            rows as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (columns * 4) as isize,
            32,
        )
    }?;
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    let whole = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h));
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    // Paper behind a picture that is see-through.
    NSColor::whiteColor().setFill();
    NSRectFill(whole);
    image.drawInRect(whole);
    context.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();
    let data = rep.bitmapData();
    if data.is_null() {
        return None;
    }
    // SAFETY: The bitmap was made with these dimensions, four bytes to a pixel.
    let px = unsafe { std::slice::from_raw_parts(data, columns * rows * 4) };
    let gray: Vec<u8> = px
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| ((u32::from(p[0]) * 299 + u32::from(p[1]) * 587 + u32::from(p[2]) * 114) / 1000) as u8)
        .collect();
    SignatureArt::from_picture(&gray, columns, rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_app_kit::NSBitmapImageFileType;
    use objc2_foundation::NSDictionary;

    #[test]
    fn a_signature_comes_back_from_a_picture_the_right_way_up() {
        // An L: tall on the left, with its foot at the bottom.
        let (w, h) = (300_usize, 200_usize);
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(), w as isize, h as isize, 8, 4, true, false,
                NSDeviceRGBColorSpace, (w * 4) as isize, 32,
            )
        }
        .unwrap();
        let px = unsafe { std::slice::from_raw_parts_mut(rep.bitmapData(), w * h * 4) };
        for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % w, i / w);
            let ink = (60..72).contains(&x) && (40..160).contains(&y) || (60..240).contains(&x) && (148..160).contains(&y);
            *p = if ink { [20, 20, 60, 255] } else { [240, 238, 230, 255] };
        }
        let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) };
        let file = std::env::temp_dir().join(format!("oxie-ink-{}.png", std::process::id()));
        std::fs::write(&file, png.unwrap().to_vec()).unwrap();
        let art = signature_from_picture(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        assert!((art.aspect() - 1.5).abs() < 0.1, "{}", art.aspect());
        // Only the foot reaches the right side, so nothing there is near the top.
        let highest_right = art
            .placed(PageRect::new(0.0, 0.0, 1.0, 1.0))
            .iter()
            .filter_map(|s| match *s {
                PathSeg::Move(x, y) | PathSeg::Line(x, y) | PathSeg::Curve([.., x, y]) if x > 0.5 => Some(y),
                _ => None,
            })
            .fold(1.0_f32, f32::min);
        assert!(highest_right > 0.8, "{highest_right}");
    }
}
