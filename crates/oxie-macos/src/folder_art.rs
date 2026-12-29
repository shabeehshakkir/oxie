//! Oxie's folder: a blue one with the first pages of what is in it looking out at the top.
//! All of it is drawn for views that count from the top down.

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAffineTransformNSAppKitAdditions as _, NSBezierPath, NSColor, NSCompositingOperation, NSGradient,
    NSGraphicsContext, NSImage,
};
use objc2_foundation::{NSAffineTransform, NSPoint, NSRect, NSSize};

/// The size everything below is measured in.
const SIZE: NSSize = NSSize::new(88.0, 74.0);

fn at(x: f64, y: f64) -> NSPoint {
    NSPoint::new(x, y)
}

fn rgb(r: f64, g: f64, b: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r / 255.0, g / 255.0, b / 255.0, 1.0)
}

fn fill(path: &NSBezierPath, top: &NSColor, bottom: &NSColor) {
    let gradient = NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), top, bottom);
    if let Some(gradient) = gradient {
        gradient.drawInBezierPath_angle(path, 90.0);
    }
}

fn round(area: NSRect, radius: f64) -> Retained<NSBezierPath> {
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(area, radius, radius)
}

/// The back, with its tab at the top left.
fn back() -> Retained<NSBezierPath> {
    let p = NSBezierPath::bezierPath();
    p.moveToPoint(at(0.0, 60.0));
    p.lineToPoint(at(0.0, 9.0));
    p.curveToPoint_controlPoint1_controlPoint2(at(9.0, 0.0), at(0.0, 3.0), at(3.0, 0.0));
    p.lineToPoint(at(25.0, 0.0));
    p.curveToPoint_controlPoint1_controlPoint2(at(40.0, 8.0), at(33.0, 0.0), at(32.0, 8.0));
    p.lineToPoint(at(79.0, 8.0));
    p.curveToPoint_controlPoint1_controlPoint2(at(88.0, 17.0), at(85.0, 8.0), at(88.0, 11.0));
    p.lineToPoint(at(88.0, 60.0));
    p.closePath();
    p
}

/// One page, leaning by `lean` degrees around its middle.
fn page(cover: &NSImage, middle: f64, top: f64, lean: f64) {
    const WIDTH: f64 = 38.0;
    let size = cover.size();
    // Long pages end inside the folder, and wide ones stand on its front.
    let height = (WIDTH * size.height / size.width.max(1.0)).clamp(12.0, 52.0);
    let y = top.max(38.0 - height);
    NSGraphicsContext::saveGraphicsState_class();
    let turn = NSAffineTransform::transform();
    turn.translateXBy_yBy(middle, y + height / 2.0);
    turn.rotateByDegrees(lean);
    turn.concat();
    let area = NSRect::new(at(-WIDTH / 2.0, -height / 2.0), NSSize::new(WIDTH, height));
    let sheet = round(area, 2.0);
    NSColor::whiteColor().setFill();
    sheet.fill();
    sheet.addClip();
    // The top of the page, as much as there is room for.
    let part = (size.width * height / WIDTH).min(size.height);
    let from = NSRect::new(at(0.0, size.height - part), NSSize::new(size.width, part));
    unsafe {
        cover.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            area,
            from,
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        );
    }
    NSColor::blackColor().colorWithAlphaComponent(0.22).setStroke();
    sheet.setLineWidth(0.8);
    sheet.stroke();
    NSGraphicsContext::restoreGraphicsState_class();
}

/// Draw the folder as large as fits in `room`, in its middle.
pub fn draw(covers: &[Retained<NSImage>], room: NSRect) {
    let scale = (room.size.width / SIZE.width).min(room.size.height / SIZE.height);
    NSGraphicsContext::saveGraphicsState_class();
    let place = NSAffineTransform::transform();
    place.translateXBy_yBy(
        room.origin.x + (room.size.width - SIZE.width * scale) / 2.0,
        room.origin.y + (room.size.height - SIZE.height * scale) / 2.0,
    );
    place.scaleBy(scale);
    place.concat();

    fill(&back(), &rgb(64.0, 156.0, 232.0), &rgb(34.0, 118.0, 206.0));
    match covers {
        [] => {}
        [one] => page(one, 44.0, 4.0, 0.0),
        [first, second, ..] => {
            page(second, 58.0, 6.0, 5.0);
            page(first, 32.0, 4.0, -4.0);
        }
    }
    let top = if covers.is_empty() { 17.0 } else { 27.0 };
    let front = NSRect::new(at(0.0, top), NSSize::new(SIZE.width, SIZE.height - top));
    // A soft edge where the front stands over what is behind it.
    NSColor::blackColor().colorWithAlphaComponent(0.12).setFill();
    round(NSRect::new(at(0.0, top - 1.2), front.size), 9.0).fill();
    fill(&round(front, 9.0), &rgb(134.0, 208.0, 255.0), &rgb(62.0, 158.0, 244.0));
    // Light along the rim.
    let rim = NSRect::new(at(0.6, top + 0.6), NSSize::new(front.size.width - 1.2, front.size.height - 1.2));
    let rim = round(rim, 8.4);
    NSColor::whiteColor().colorWithAlphaComponent(0.38).setStroke();
    rim.setLineWidth(1.0);
    rim.stroke();
    NSGraphicsContext::restoreGraphicsState_class();
}

/// The folder alone, for small places.
pub fn image(size: f64) -> Retained<NSImage> {
    let draw = RcBlock::new(|area: NSRect| {
        draw(&[], area);
        true.into()
    });
    NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(size, size), true, &draw)
}
