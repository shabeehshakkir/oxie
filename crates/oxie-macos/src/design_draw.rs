//! Draws the pages of a design. The canvas, the small pages and the PDF all come from here, so
//! they cannot differ.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSBezierPath, NSColor, NSCompositingOperation, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSGraphicsContext, NSImage, NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSStringDrawing, NSStringNSExtendedStringDrawing,
    NSStringDrawingOptions, NSTextAlignment,
};
use objc2_core_foundation::{CFData, CFDictionary, CFMutableData, CFString, CFType, CFURL};
use objc2_core_graphics::{
    CGContext, CGDataConsumer, CGPDFContextAddDestinationAtPoint, CGPDFContextBeginPage, CGPDFContextClose,
    CGPDFContextCreate, CGPDFContextEndPage, CGPDFContextSetDestinationForRect, CGPDFContextSetURLForRect,
    kCGPDFContextCreator, kCGPDFContextTitle,
};
use objc2_foundation::{NSAttributedStringKey, NSDictionary, NSPoint, NSRect, NSSize, NSString};
use oxie_core::ControlAction;
use oxie_core::design::{Design, Item, Part, TextAlign};

pub fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

pub fn rgb([r, g, b]: [u8; 3]) -> Retained<NSColor> {
    let part = |c: u8| f64::from(c) / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(part(r), part(g), part(b), 1.0)
}

/// The picture files of one design, read once.
#[derive(Default)]
pub struct Pictures {
    pub folder: RefCell<PathBuf>,
    read: RefCell<HashMap<String, Option<Retained<NSImage>>>>,
}

impl Pictures {
    pub fn in_folder(folder: PathBuf) -> Self {
        Self { folder: RefCell::new(folder), read: RefCell::default() }
    }

    fn get(&self, name: &str) -> Option<Retained<NSImage>> {
        let mut read = self.read.borrow_mut();
        let load = || {
            let path = self.folder.borrow().join(name);
            NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&path.to_string_lossy()))
        };
        read.entry(name.to_string()).or_insert_with(load).clone()
    }
}

type Attributes = Retained<NSDictionary<NSAttributedStringKey, AnyObject>>;

/// How the words of `item` look, `k` times their size.
pub fn attributes(design: &Design, item: &Item, k: f64) -> Attributes {
    let (size, heading, align, color) = match &item.part {
        Part::Text { size, heading, align, tone, .. } => (*size, *heading, *align, design.color(*tone)),
        Part::Button { tone, .. } => (button_size(item), false, TextAlign::Center, design.ink_on(*tone)),
        _ => (12.0, false, TextAlign::Left, [0; 3]),
    };
    let name = if heading { design.fonts().heading } else { design.fonts().body };
    let font = NSFont::fontWithName_size(&NSString::from_str(name), size * k)
        .unwrap_or_else(|| NSFont::systemFontOfSize(size * k));
    let style = NSMutableParagraphStyle::new();
    style.setAlignment(match align {
        TextAlign::Left => NSTextAlignment::Left,
        TextAlign::Center => NSTextAlignment::Center,
        TextAlign::Right => NSTextAlignment::Right,
    });
    style.setLineHeightMultiple(if heading { 0.92 } else { 1.06 });
    // SAFETY: Constants of AppKit.
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName, NSParagraphStyleAttributeName] };
    let color = rgb(color);
    let values: [&AnyObject; 3] = [&font, &color, &style];
    NSDictionary::from_slices(&keys, &values)
}

/// The size of a button's title follows from its height.
fn button_size(item: &Item) -> f64 {
    (item.h * 0.36).clamp(6.0, 60.0)
}

fn height_of(text: &str, attributes: &Attributes, width: f64) -> f64 {
    // An empty line at the end, or no text at all, still needs its room.
    let text = if text.is_empty() || text.ends_with('\n') { format!("{text}x") } else { text.to_string() };
    let options = NSStringDrawingOptions::UsesLineFragmentOrigin | NSStringDrawingOptions::UsesFontLeading;
    let room = NSSize::new(width, 100_000.0);
    // SAFETY: The attributes are of the types that they should be.
    let bounds = unsafe {
        NSString::from_str(&text).boundingRectWithSize_options_attributes_context(room, options, Some(attributes), None)
    };
    bounds.size.height.ceil()
}

/// Make every text as tall as its words need.
pub fn fit_texts(design: &mut Design) {
    for page in 0..design.pages.len() {
        for i in 0..design.pages[page].items.len() {
            let item = &design.pages[page].items[i];
            if let Part::Text { text, .. } = &item.part {
                let height = height_of(text, &attributes(design, item, 1.0), item.w);
                design.pages[page].items[i].h = height;
            }
        }
    }
}

/// Draw a page in points, from the top left, in the current context.
pub fn draw_page(design: &Design, page: usize, pictures: &Pictures, without: Option<usize>) {
    let all = rect(0.0, 0.0, design.width, design.height);
    NSGraphicsContext::saveGraphicsState_class();
    NSBezierPath::clipRect(all);
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(all);
    for (i, item) in design.pages[page].items.iter().enumerate() {
        draw_item(design, item, pictures, without == Some(i));
    }
    NSGraphicsContext::restoreGraphicsState_class();
}

fn draw_item(design: &Design, item: &Item, pictures: &Pictures, wordless: bool) {
    let frame = rect(item.x, item.y, item.w, item.h);
    match &item.part {
        Part::Shape { tone, round } => {
            rgb(design.color(*tone)).setFill();
            if *round {
                NSBezierPath::bezierPathWithOvalInRect(frame).fill();
            } else {
                NSBezierPath::fillRect(frame);
            }
        }
        Part::Picture { file, sample } => {
            NSGraphicsContext::saveGraphicsState_class();
            NSBezierPath::clipRect(frame);
            match file.as_ref().and_then(|f| pictures.get(f)) {
                Some(image) => draw_picture(&image, frame),
                None => draw_scene(frame, *sample),
            }
            NSGraphicsContext::restoreGraphicsState_class();
        }
        Part::Text { text, .. } => {
            if !wordless {
                draw_words(text, rect(item.x, item.y, item.w, item.h + 1000.0), &attributes(design, item, 1.0));
            }
        }
        Part::Button { title, tone, .. } => {
            rgb(design.color(*tone)).setFill();
            let r = item.h.min(item.w) * 0.5;
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(frame, r, r).fill();
            if !wordless {
                draw_words(title, title_frame(design, item), &attributes(design, item, 1.0));
            }
        }
    }
}

/// Where the title of a button goes: in the middle of it.
pub fn title_frame(design: &Design, item: &Item) -> NSRect {
    let h = height_of("x", &attributes(design, item, 1.0), 1000.0);
    rect(item.x, item.y + (item.h - h) * 0.5, item.w, h)
}

fn draw_words(text: &str, frame: NSRect, attributes: &Attributes) {
    // SAFETY: The attributes are of the types that they should be.
    unsafe { NSString::from_str(text).drawInRect_withAttributes(frame, Some(attributes)) };
}

/// Fill the frame, and leave out what does not fit.
fn draw_picture(image: &NSImage, frame: NSRect) {
    let size = image.size();
    if size.width <= 0.0 || size.height <= 0.0 {
        return;
    }
    let k = (frame.size.width / size.width).max(frame.size.height / size.height);
    let (w, h) = (size.width * k, size.height * k);
    let place = rect(
        frame.origin.x + (frame.size.width - w) * 0.5,
        frame.origin.y + (frame.size.height - h) * 0.5,
        w,
        h,
    );
    // SAFETY: There are no hints.
    unsafe {
        image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            place,
            NSRect::ZERO,
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        );
    }
}

/// A boat on the water, to stand in for a picture.
fn draw_scene(frame: NSRect, sample: u8) {
    let wide = frame.size.width > frame.size.height * 1.5;
    // The part of a 200 x 200 drawing to show.
    let (top, tall) = if wide { (80.0, 92.0) } else { (0.0, 200.0) };
    let k = (frame.size.width / 200.0).max(frame.size.height / tall);
    let dx = frame.origin.x + (frame.size.width - 200.0 * k) * 0.5;
    let dy = frame.origin.y + (frame.size.height - tall * k) * 0.5 - top * k;
    let p = |x: f64, y: f64| NSPoint::new(dx + x * k, dy + y * k);
    let shape = |points: &[(f64, f64)], color: [u8; 3]| {
        let path = NSBezierPath::bezierPath();
        path.moveToPoint(p(points[0].0, points[0].1));
        points[1..].iter().for_each(|q| path.lineToPoint(p(q.0, q.1)));
        path.closePath();
        rgb(color).setFill();
        path.fill();
    };
    let dot = |x: f64, y: f64, r: f64, color: [u8; 3]| {
        rgb(color).setFill();
        let o = p(x - r, y - r);
        NSBezierPath::bezierPathWithOvalInRect(rect(o.x, o.y, r * 2.0 * k, r * 2.0 * k)).fill();
    };
    let line = |points: &[(f64, f64)], width: f64, color: [u8; 3]| {
        let path = NSBezierPath::bezierPath();
        path.setLineWidth(width * k);
        path.setLineCapStyle(objc2_app_kit::NSLineCapStyle::Round);
        path.moveToPoint(p(points[0].0, points[0].1));
        // Three more points make a curve.
        match points[1..] {
            [a, b, c] => path.curveToPoint_controlPoint1_controlPoint2(p(c.0, c.1), p(a.0, a.1), p(b.0, b.1)),
            _ => points[1..].iter().for_each(|q| path.lineToPoint(p(q.0, q.1))),
        }
        rgb(color).setStroke();
        path.stroke();
    };
    let which = usize::from(sample % 3);
    rgb([[191, 224, 230], [247, 217, 176], [207, 227, 200]][which]).setFill();
    NSBezierPath::fillRect(frame);
    dot([142.0, 60.0, 120.0][which], 52.0, 17.0, [255, 244, 210]);
    let hills = [(0.0, 96.0), (40.0, 62.0), (68.0, 86.0), (108.0, 42.0), (152.0, 90.0), (200.0, 60.0)];
    shape(&[&hills[..], &[(200.0, 120.0), (0.0, 120.0)]].concat(), [127, 169, 166]);
    let near = [(0.0, 112.0), (52.0, 86.0), (98.0, 110.0), (142.0, 84.0), (200.0, 116.0)];
    shape(&[&near[..], &[(200.0, 120.0), (0.0, 120.0)]].concat(), [79, 130, 127]);
    shape(&[(0.0, 118.0), (200.0, 118.0), (200.0, 200.0), (0.0, 200.0)], [43, 116, 128]);
    for y in [138.0, 176.0] {
        for i in 0..4 {
            let (x, up) = (f64::from(i) * 50.0, if i % 2 == 0 { -5.0 } else { 5.0 });
            line(&[(x, y), (x + 17.0, y + up), (x + 33.0, y + up), (x + 50.0, y)], 2.0, [95, 163, 170]);
        }
    }
    let boat = NSBezierPath::bezierPath();
    boat.moveToPoint(p(58.0, 154.0));
    boat.curveToPoint_controlPoint1_controlPoint2(p(142.0, 154.0), p(86.0, 165.0), p(114.0, 165.0));
    boat.curveToPoint_controlPoint1_controlPoint2(p(58.0, 154.0), p(124.0, 174.0), p(76.0, 174.0));
    rgb([242, 112, 63]).setFill();
    boat.fill();
    line(&[(99.0, 152.0), (99.0, 137.0)], 7.0, [22, 51, 58]);
    dot(99.0, 128.0, 5.5, [243, 199, 160]);
    line(&[(76.0, 158.0), (122.0, 134.0)], 2.4, [251, 243, 223]);
}

/// The design as a PDF. Its text can be selected and its buttons work.
pub fn pdf_of(design: &Design, pictures: &Pictures) -> Option<Vec<u8>> {
    let data = CFMutableData::new(None, 0)?;
    let consumer = CGDataConsumer::with_cf_data(Some(&data))?;
    let all = rect(0.0, 0.0, design.width, design.height);
    let (title, creator) = (CFString::from_str(&design.title), CFString::from_static_str("Oxie"));
    // SAFETY: Constants of Core Graphics.
    let keys = unsafe { [kCGPDFContextTitle, kCGPDFContextCreator] };
    let info = CFDictionary::<CFString, CFType>::from_slices(&keys, &[title.as_ref(), creator.as_ref()]);
    // SAFETY: The page and the dictionary are valid while this runs.
    let context = unsafe { CGPDFContextCreate(Some(&consumer), &all, Some(info.as_opaque())) }?;
    let page_name = |i: usize| CFString::from_str(&format!("page-{}", i + 1));
    for (i, page) in design.pages.iter().enumerate() {
        // SAFETY: No page dictionary is needed: the page is as large as the media box.
        unsafe { CGPDFContextBeginPage(Some(&context), None) };
        CGContext::save_g_state(Some(&context));
        CGContext::translate_ctm(Some(&context), 0.0, design.height);
        CGContext::scale_ctm(Some(&context), 1.0, -1.0);
        NSGraphicsContext::saveGraphicsState_class();
        let drawing = NSGraphicsContext::graphicsContextWithCGContext_flipped(&context, true);
        NSGraphicsContext::setCurrentContext(Some(&drawing));
        draw_page(design, i, pictures, None);
        NSGraphicsContext::restoreGraphicsState_class();
        CGContext::restore_g_state(Some(&context));

        CGPDFContextAddDestinationAtPoint(Some(&context), &page_name(i), NSPoint::new(0.0, design.height));
        for item in &page.items {
            let Part::Button { action, .. } = &item.part else { continue };
            // Links are placed from the bottom, whatever the context says.
            let place = rect(item.x, design.height - item.y - item.h, item.w, item.h);
            match action {
                ControlAction::Web(address) => {
                    if let Some(url) = CFURL::from_string(None, &CFString::from_str(address), None) {
                        CGPDFContextSetURLForRect(Some(&context), &url, place);
                    }
                }
                ControlAction::Page(p) if (p.0 as usize) < design.pages.len() => {
                    CGPDFContextSetDestinationForRect(Some(&context), &page_name(p.0 as usize), place);
                }
                _ => {}
            }
        }
        CGPDFContextEndPage(Some(&context));
    }
    CGPDFContextClose(Some(&context));
    let data: &CFData = &data;
    Some(data.to_vec())
}


#[cfg(test)]
mod tests {
    use super::*;
    use oxie_core::design::layouts;
    use oxie_core::{LinkTarget, PageIndex, PdfEngine};
    use oxie_pdfium::PdfiumEngine;

    #[test]
    fn an_exported_design_is_a_pdf_with_text_and_working_buttons() {
        let engine = PdfiumEngine::load_default().unwrap();
        let mut design = layouts(false).remove(0).0;
        fit_texts(&mut design);
        let to = [ControlAction::Page(PageIndex::new(1)), ControlAction::Web("mailto:me@oxie.dev".into())];
        for (page, to) in design.pages.iter_mut().zip(to) {
            for item in &mut page.items {
                if let Part::Button { action, .. } = &mut item.part {
                    *action = to.clone();
                }
            }
        }
        let button = design.pages[0].items.iter().find(|i| matches!(i.part, Part::Button { .. })).cloned().unwrap();
        let file = std::env::temp_dir().join(format!("oxie-design-{}.pdf", std::process::id()));
        std::fs::write(&file, pdf_of(&design, &Pictures::default()).unwrap()).unwrap();
        let pdf = engine.open_file(&file, None).unwrap();
        assert_eq!(pdf.page_count(), 2);
        let words = pdf.extract_page_text(PageIndex::new(0)).unwrap().full_text;
        assert!(words.contains("Before you come") && words.contains("Book a tour"), "{words}");
        let links = pdf.extract_page_links(PageIndex::new(0)).unwrap();
        assert_eq!(links.len(), 1);
        let at = links[0].rect;
        assert!((f64::from(at.x) - button.x).abs() < 1.0 && (f64::from(at.y) - button.y).abs() < 1.0, "{at:?}");
        assert!(matches!(links[0].target, LinkTarget::InternalPage(PageIndex(1), _)));
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn every_font_is_on_the_mac() {
        for f in oxie_core::design::FONTS {
            for name in [f.heading, f.body] {
                assert!(NSFont::fontWithName_size(&NSString::from_str(name), 12.0).is_some(), "{name}");
            }
        }
    }
}
