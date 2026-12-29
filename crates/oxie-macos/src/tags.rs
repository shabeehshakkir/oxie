//! The colors of tags.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2_app_kit::{NSBezierPath, NSColor, NSImage};
use objc2_foundation::{NSPoint, NSRect, NSSize};

/// The Finder's tag colors, in its order.
pub const NAMES: [&str; 7] = ["Red", "Orange", "Yellow", "Green", "Blue", "Purple", "Gray"];
pub const COLORS: u8 = NAMES.len() as u8;

pub fn color(tag: u8) -> Retained<NSColor> {
    match tag {
        0 => NSColor::systemRedColor(),
        1 => NSColor::systemOrangeColor(),
        2 => NSColor::systemYellowColor(),
        3 => NSColor::systemGreenColor(),
        4 => NSColor::systemBlueColor(),
        5 => NSColor::systemPurpleColor(),
        _ => NSColor::systemGrayColor(),
    }
}

/// A round dot in the middle of an image of `size` points.
pub fn dot(tag: u8, size: f64) -> Retained<NSImage> {
    let draw = RcBlock::new(move |area: NSRect| {
        const DOT: f64 = 11.0;
        let edge = (area.size.width - DOT) / 2.0;
        color(tag).setFill();
        NSBezierPath::bezierPathWithOvalInRect(NSRect::new(NSPoint::new(edge, edge), NSSize::new(DOT, DOT))).fill();
        true.into()
    });
    NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(size, size), false, &draw)
}
