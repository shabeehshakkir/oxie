//! Draws the pages of a design. The canvas, the small pages and the PDF all come from here, so
//! they cannot differ.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSBezierPath, NSColor, NSCompositingOperation, NSFont, NSFontAttributeName, NSFontManager, NSFontTraitMask, NSForegroundColorAttributeName,
    NSGraphicsContext, NSImage, NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSStringDrawing, NSStringNSExtendedStringDrawing,
    NSStringDrawingOptions, NSTextAlignment,
};
use objc2_core_foundation::{CFRetained, CFData, CFDictionary, CFMutableData, CFString, CFType, CFURL};
use objc2_core_graphics::{
    CGContext, CGDataConsumer, CGPDFContextAddDestinationAtPoint, CGPDFContextBeginPage, CGPDFContextClose,
    CGPDFContextCreate, CGPDFContextEndPage, CGPDFContextSetDestinationForRect, CGPDFContextSetURLForRect,
    CGPDFContextSetOutline, kCGPDFContextBleedBox, kCGPDFContextCreator, kCGPDFContextTitle, kCGPDFContextTrimBox,
};
use objc2_foundation::{NSArray, NSAttributedStringKey, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString};
use oxie_core::design::{Design, FontChoice, Item, NUMBER_UP, Part, TextAlign, Tone, contrast, qr_code};
use oxie_core::design_table::{Spot, Table};
use oxie_core::{ControlAction, PageIndex};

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

    /// How many dots a picture has.
    pub fn pixels(&self, name: &str) -> Option<(f64, f64)> {
        let rep = self.get(name)?.representations().firstObject()?;
        Some((rep.pixelsWide() as f64, rep.pixelsHigh() as f64))
    }
}

type Attributes = Retained<NSDictionary<NSAttributedStringKey, AnyObject>>;

/// How the words of `item` look, `k` times their size.
pub fn attributes(design: &Design, item: &Item, k: f64) -> Attributes {
    if let Part::Text { size, heading, align, tone, list, spacing, .. } = &item.part {
        // Lists have their bullets on the left.
        let align = if *list { TextAlign::Left } else { *align };
        let line = if *heading { 0.92 } else { 1.06 } * spacing;
        let font = font_of(design, *heading, size * k);
        return look_with(&font, align, design.color(*tone), line, if *list { size * k * 1.2 } else { 0.0 });
    }
    let (size, heading, align, color) = match &item.part {
        Part::Button { tone, .. } => (button_size(item), false, TextAlign::Center, design.ink_on(*tone)),
        Part::Contents { size, tone } => (*size, false, TextAlign::Left, design.color(*tone)),
        _ => (12.0, false, TextAlign::Left, [0; 3]),
    };
    look(&font_of(design, heading, size * k), align, color, if heading { 0.92 } else { 1.06 })
}

fn font_of(design: &Design, heading: bool, size: f64) -> Retained<NSFont> {
    let found = match design.font(heading) {
        FontChoice::Font(name) => NSFont::fontWithName_size(&NSString::from_str(name), size),
        FontChoice::Family(name) => objc2::MainThreadMarker::new().and_then(|mtm| {
            let (traits, weight) = if heading { (NSFontTraitMask::BoldFontMask, 9) } else { (NSFontTraitMask(0), 5) };
            let (all, name) = (NSFontManager::sharedFontManager(mtm), NSString::from_str(name));
            // Some families have no bold one.
            all.fontWithFamily_traits_weight_size(&name, traits, weight, size)
                .or_else(|| all.fontWithFamily_traits_weight_size(&name, NSFontTraitMask(0), 5, size))
        }),
    };
    found.unwrap_or_else(|| NSFont::systemFontOfSize(size))
}

/// What of a text is drawn: a list has a bullet before each line. While it is typed in it has not.
fn drawn_words(text: &str, list: bool) -> String {
    if !list {
        return text.to_string();
    }
    let line = |l: &str| if l.trim().is_empty() { String::new() } else { format!("•\t{l}") };
    text.split('\n').map(line).collect::<Vec<_>>().join("\n")
}

fn look(font: &NSFont, align: TextAlign, color: [u8; 3], line: f64) -> Attributes {
    look_with(font, align, color, line, 0.0)
}

/// `indent` is room for bullets.
fn look_with(font: &NSFont, align: TextAlign, color: [u8; 3], line: f64, indent: f64) -> Attributes {
    let style = NSMutableParagraphStyle::new();
    style.setAlignment(match align {
        TextAlign::Left => NSTextAlignment::Left,
        TextAlign::Center => NSTextAlignment::Center,
        TextAlign::Right => NSTextAlignment::Right,
    });
    style.setLineHeightMultiple(line);
    if indent > 0.0 {
        style.setHeadIndent(indent);
        style.setTabStops(Some(&NSArray::new()));
        style.setDefaultTabInterval(indent);
    }
    // SAFETY: Constants of AppKit.
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName, NSParagraphStyleAttributeName] };
    let color = rgb(color);
    let values: [&AnyObject; 3] = [font, &color, &style];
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

/// The height of a line of contents, in sizes of its text.
const ROW: f64 = 2.0;

/// Room around the words of a cell, across and down, in sizes of its text.
const CELL: (f64, f64) = (0.65, 0.5);

/// How the words of a cell look.
pub fn cell_look(design: &Design, table: &Table, (row, column): Spot, k: f64) -> Attributes {
    let header = table.header && row == 0;
    let color = if header { design.ink_on(table.tone) } else { design.color(Tone::Dark) };
    look(&font_of(design, header, table.size * k), table.aligns[column], color, 1.0)
}

/// Where the rows of a table begin, and where the last one ends, from its top.
fn row_tops(design: &Design, table: &Table, width: f64) -> Vec<f64> {
    let borders = table.borders();
    let mut top = 0.0;
    let mut tops = vec![0.0];
    for (r, row) in table.rows.iter().enumerate() {
        let empty = height_of("", &cell_look(design, table, (r, 0), 1.0), 1000.0);
        let tall = row.iter().enumerate().filter(|(_, words)| !words.is_empty()).map(|(c, words)| {
            let room = (borders[c + 1] - borders[c]) * width - table.size * CELL.0 * 2.0;
            height_of(words, &cell_look(design, table, (r, c), 1.0), room.max(1.0))
        });
        top += tall.fold(empty, f64::max) + table.size * CELL.1 * 2.0;
        tops.push(top);
    }
    tops
}

/// The place of a cell, with the room around its words.
pub fn cell_box(design: &Design, item: &Item, table: &Table, spot: Spot) -> NSRect {
    let (row, column) = table.within(spot);
    let (tops, borders) = (row_tops(design, table, item.w), table.borders());
    let (left, right) = (borders[column] * item.w, borders[column + 1] * item.w);
    rect(item.x + left, item.y + tops[row], right - left, tops[row + 1] - tops[row])
}

/// The place of the words in a cell.
pub fn cell_words(table: &Table, cell: NSRect) -> NSRect {
    let (x, y) = (table.size * CELL.0, table.size * CELL.1);
    let wide = (cell.size.width - x * 2.0).max(1.0);
    rect(cell.origin.x + x, cell.origin.y + y, wide, (cell.size.height - y * 2.0).max(1.0))
}

/// The cell at a point of the page.
pub fn cell_at(design: &Design, item: &Item, table: &Table, x: f64, y: f64) -> Spot {
    let before = |lines: &[f64], at: f64| lines[1..].iter().filter(|l| **l <= at).count();
    let row = before(&row_tops(design, table, item.w), y - item.y);
    table.within((row, before(&table.borders(), (x - item.x) / item.w)))
}

/// `without` is a cell that is being typed in.
fn draw_table(design: &Design, item: &Item, table: &Table, without: Option<Spot>) {
    let (tops, borders) = (row_tops(design, table, item.w), table.borders());
    let line = rgb(design.color(Tone::Dark)).colorWithAlphaComponent(0.2);
    for (r, row) in table.rows.iter().enumerate() {
        let (y, tall) = (item.y + tops[r], tops[r + 1] - tops[r]);
        let band = rect(item.x, y, item.w, tall);
        if table.header && r == 0 {
            rgb(design.color(table.tone)).setFill();
            NSBezierPath::fillRect(band);
        } else if table.stripes && (r + usize::from(table.header)) % 2 == 1 {
            rgb(design.color(Tone::Light)).setFill();
            NSBezierPath::fillRect(band);
        }
        for (c, words) in row.iter().enumerate().filter(|(c, w)| !w.is_empty() && without != Some((r, *c))) {
            let (left, right) = (borders[c] * item.w, borders[c + 1] * item.w);
            let place = cell_words(table, rect(item.x + left, y, right - left, tall));
            draw_words(words, rect(place.origin.x, place.origin.y, place.size.width, tall + 1000.0), &cell_look(design, table, (r, c), 1.0));
        }
        line.setFill();
        NSBezierPath::fillRect(rect(item.x, y + tall - 0.5, item.w, 0.5));
    }
}

/// Make every text as tall as its words need.
pub fn fit_texts(design: &mut Design) {
    for page in 0..design.pages.len() {
        for i in 0..design.pages[page].items.len() {
            let item = &design.pages[page].items[i];
            let height = match &item.part {
                Part::Text { text, list, .. } => height_of(&drawn_words(text, *list), &attributes(design, item, 1.0), item.w),
                Part::Code { .. } => item.w,
                Part::Table(t) => row_tops(design, t, item.w).last().copied().unwrap_or(1.0),
                Part::Contents { size, .. } => design.contents(page).len().max(1) as f64 * size * ROW,
                _ => continue,
            };
            design.pages[page].items[i].h = height;
        }
    }
}

/// Draw a page in points, from the top left, in the current context.
/// `without` is an item whose words are being typed, and which cell of it if it is a table.
pub fn draw_page(design: &Design, page: usize, pictures: &Pictures, without: Option<(usize, Spot)>) {
    draw_with_bleed(design, page, pictures, without, 0.0);
}

/// The same, with what is at the edge drawn `bleed` beyond it.
fn draw_with_bleed(design: &Design, page: usize, pictures: &Pictures, without: Option<(usize, Spot)>, bleed: f64) {
    let all = rect(-bleed, -bleed, design.width + bleed * 2.0, design.height + bleed * 2.0);
    NSGraphicsContext::saveGraphicsState_class();
    NSBezierPath::clipRect(all);
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(all);
    for (i, item) in design.shown(page) {
        if matches!(item.part, Part::Contents { .. }) {
            draw_contents(design, page, item);
        } else {
            draw_item(design, &design.bled(item, bleed), pictures, without.filter(|w| Some(w.0) == i).map(|w| w.1));
        }
    }
    if let Some((number, color)) = design.number_on(page) {
        let look = look(&font_of(design, false, 9.0), TextAlign::Center, color, 1.0);
        let place = rect(0.0, design.height - NUMBER_UP - 6.0, design.width, 14.0);
        draw_words(&number.to_string(), place, &look);
    }
    NSGraphicsContext::restoreGraphicsState_class();
}

/// Where the lines of a list of contents are, and the pages that they lead to.
fn contents_rows(design: &Design, page: usize, item: &Item) -> Vec<(NSRect, usize, String)> {
    let Part::Contents { size, .. } = item.part else { return Vec::new() };
    let row = size * ROW;
    let lines = design.contents(page).into_iter().enumerate();
    lines.map(|(i, (to, title))| (rect(item.x, item.y + i as f64 * row, item.w, row), to, title)).collect()
}

fn draw_contents(design: &Design, page: usize, item: &Item) {
    let Part::Contents { size, tone } = item.part else { return };
    let font = font_of(design, false, size);
    let words = look(&font, TextAlign::Left, design.color(tone), 1.0);
    let number = look(&font, TextAlign::Right, design.color(tone), 1.0);
    let line = rgb(design.color(tone)).colorWithAlphaComponent(0.18);
    for (place, to, title) in contents_rows(design, page, item) {
        let (x, y, w) = (place.origin.x, place.origin.y + size * 0.3, place.size.width);
        let room = (w - size * 3.0).max(size);
        // One line each, so a long heading ends early.
        let mut title = title;
        while height_of(&title, &words, room) > size * ROW && title.chars().count() > 2 {
            let short: String = title.trim_end_matches('…').chars().collect();
            let keep = short.chars().count() - 1;
            title = format!("{}…", short.chars().take(keep).collect::<String>().trim_end());
        }
        draw_words(&title, rect(x, y, room, size * ROW), &words);
        draw_words(&(to + 1).to_string(), rect(x, y, w, size * ROW), &number);
        line.setFill();
        NSBezierPath::fillRect(rect(x, place.origin.y + place.size.height - 0.75, w, 0.5));
    }
}

/// Everything on a page that leads somewhere.
fn links(design: &Design, page: usize) -> Vec<(NSRect, ControlAction)> {
    let mut found = Vec::new();
    for (_, item) in design.shown(page) {
        let place = rect(item.x, item.y, item.w, item.h);
        match &item.part {
            Part::Button { action, .. } => found.push((place, action.clone())),
            Part::Code { address } if !address.is_empty() => found.push((place, ControlAction::Web(address.clone()))),
            _ => {}
        }
        let rows = contents_rows(design, page, item).into_iter();
        found.extend(rows.map(|(r, to, _)| (r, ControlAction::Page(PageIndex::new(to as u32)))));
    }
    found
}

fn draw_item(design: &Design, item: &Item, pictures: &Pictures, without: Option<Spot>) {
    let context = NSGraphicsContext::currentContext().filter(|_| item.opacity < 1.0).map(|c| c.CGContext());
    if let Some(context) = &context {
        // As one, so that what overlaps within it does not show.
        CGContext::save_g_state(Some(context));
        CGContext::set_alpha(Some(context), item.opacity);
        // SAFETY: There is nothing more to say about the layer.
        unsafe { CGContext::begin_transparency_layer(Some(context), None) };
    }
    draw_solid(design, item, pictures, without);
    if let Some(context) = &context {
        CGContext::end_transparency_layer(Some(context));
        CGContext::restore_g_state(Some(context));
    }
}

fn draw_solid(design: &Design, item: &Item, pictures: &Pictures, without: Option<Spot>) {
    let wordless = without.is_some();
    let frame = rect(item.x, item.y, item.w, item.h);
    let corner = item.corner.min(item.w * 0.5).min(item.h * 0.5);
    let outline = || NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(frame, corner, corner);
    match &item.part {
        Part::Shape { tone, round } => {
            rgb(design.color(*tone)).setFill();
            if *round {
                NSBezierPath::bezierPathWithOvalInRect(frame).fill();
            } else if corner > 0.0 {
                outline().fill();
            } else {
                NSBezierPath::fillRect(frame);
            }
        }
        Part::Picture { file, sample, zoom, focus } => {
            NSGraphicsContext::saveGraphicsState_class();
            if corner > 0.0 {
                outline().addClip();
            } else {
                NSBezierPath::clipRect(frame);
            }
            match file.as_ref().and_then(|f| pictures.get(f)) {
                Some(image) => draw_picture(&image, picture_place(&image, frame, *zoom, *focus), 1.0),
                None => draw_scene(frame, *sample),
            }
            NSGraphicsContext::restoreGraphicsState_class();
        }
        Part::Code { address } => draw_code(design, address, frame),
        Part::Table(table) => draw_table(design, item, table, without),
        Part::Text { text, list, .. } => {
            if !wordless {
                draw_words(&drawn_words(text, *list), rect(item.x, item.y, item.w, item.h + 1000.0), &attributes(design, item, 1.0));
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
        // Needs to know the other pages, see `draw_contents`.
        Part::Contents { .. } => {}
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

/// A QR code with the empty border that scanners need. Without an address, only its place.
fn draw_code(design: &Design, address: &str, frame: NSRect) {
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(frame);
    let Some(rows) = Some(address).filter(|a| !a.is_empty()).and_then(qr_code) else {
        NSColor::systemGrayColor().setStroke();
        let place = rect(frame.origin.x + 1.0, frame.origin.y + 1.0, frame.size.width - 2.0, frame.size.height - 2.0);
        NSBezierPath::bezierPathWithRect(place).stroke();
        let look = look(&NSFont::systemFontOfSize(frame.size.width * 0.2), TextAlign::Center, [128; 3], 1.0);
        let middle = frame.origin.y + frame.size.height * 0.37;
        draw_words("QR", rect(frame.origin.x, middle, frame.size.width, frame.size.height), &look);
        return;
    };
    let dark = design.color(Tone::Dark);
    rgb(if contrast(dark, [255; 3]) >= 7.0 { dark } else { [0; 3] }).setFill();
    let k = frame.size.width / (rows.len() + 8) as f64;
    let path = NSBezierPath::bezierPath();
    for (y, row) in rows.iter().enumerate() {
        let mut x = 0;
        // Squares next to each other are one, so that no lines show between them.
        for run in row.chunk_by(|a, b| a == b) {
            if run[0] {
                let (left, top) = (frame.origin.x + (x + 4) as f64 * k, frame.origin.y + (y + 4) as f64 * k);
                path.appendBezierPathWithRect(rect(left, top, run.len() as f64 * k, k));
            }
            x += run.len();
        }
    }
    path.fill();
}

/// Where all of a picture is, so that it fills the frame.
fn picture_place(image: &NSImage, frame: NSRect, zoom: f64, focus: [f64; 2]) -> NSRect {
    let size = image.size();
    if size.width <= 0.0 || size.height <= 0.0 {
        return NSRect::ZERO;
    }
    let k = (frame.size.width / size.width).max(frame.size.height / size.height) * zoom;
    let (w, h) = (size.width * k, size.height * k);
    let (x, y) = ((frame.size.width - w) * focus[0], (frame.size.height - h) * focus[1]);
    rect(frame.origin.x + x, frame.origin.y + y, w, h)
}

/// The place of all of an item's picture.
pub fn whole_picture(item: &Item, pictures: &Pictures) -> Option<NSRect> {
    let Part::Picture { file: Some(file), zoom, focus, .. } = &item.part else { return None };
    Some(picture_place(&*pictures.get(file)?, rect(item.x, item.y, item.w, item.h), *zoom, *focus))
}

/// Show faintly what of a picture its frame leaves out.
pub fn draw_ghost(design: &Design, item: &Item, pictures: &Pictures) {
    let Part::Picture { file: Some(file), .. } = &item.part else { return };
    if let (Some(image), Some(place)) = (pictures.get(file), whole_picture(item, pictures)) {
        draw_picture(&image, place, 0.35);
        draw_item(design, item, pictures, None);
    }
}

fn draw_picture(image: &NSImage, place: NSRect, opacity: f64) {
    if place.size.width <= 0.0 {
        return;
    }
    // SAFETY: There are no hints.
    unsafe {
        image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            place,
            NSRect::ZERO,
            NSCompositingOperation::SourceOver,
            opacity,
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

/// How far colors go beyond the edge in print: 3 mm, as print shops ask for.
const BLEED: f64 = 3.0 * 72.0 / 25.4;
/// Room around the page for the marks that show where to cut.
const MARGIN: f64 = BLEED + 20.0;

/// The design as a PDF. Its text can be selected and its buttons work.
/// For a print shop it goes beyond the edges and has marks to cut and fold along.
pub fn pdf_of(design: &Design, pictures: &Pictures, for_print: bool) -> Option<Vec<u8>> {
    let (bleed, margin) = if for_print { (BLEED, MARGIN) } else { (0.0, 0.0) };
    let data = CFMutableData::new(None, 0)?;
    let consumer = CGDataConsumer::with_cf_data(Some(&data))?;
    let all = rect(0.0, 0.0, design.width + margin * 2.0, design.height + margin * 2.0);
    let (title, creator) = (CFString::from_str(&design.title), CFString::from_static_str("Oxie"));
    // SAFETY: Constants of Core Graphics.
    let keys = unsafe { [kCGPDFContextTitle, kCGPDFContextCreator] };
    let info = CFDictionary::<CFString, CFType>::from_slices(&keys, &[title.as_ref(), creator.as_ref()]);
    // SAFETY: The page and the dictionary are valid while this runs.
    let context = unsafe { CGPDFContextCreate(Some(&consumer), &all, Some(info.as_opaque())) }?;
    let page_name = |i: usize| CFString::from_str(&format!("page-{}", i + 1));
    for i in 0..design.pages.len() {
        let boxes = for_print.then(|| {
            let cut = rect(margin, margin, design.width, design.height);
            let by = margin - bleed;
            let ink = rect(by, by, design.width + bleed * 2.0, design.height + bleed * 2.0);
            // SAFETY: Constants of Core Graphics.
            let keys = unsafe { [kCGPDFContextTrimBox, kCGPDFContextBleedBox] };
            CFDictionary::<CFString, CFData>::from_slices(&keys, &[&*box_data(cut), &*box_data(ink)])
        });
        // SAFETY: The boxes are of the right types. Without them the page is all there is.
        unsafe { CGPDFContextBeginPage(Some(&context), boxes.as_ref().map(|b| b.as_opaque())) };
        CGContext::save_g_state(Some(&context));
        CGContext::translate_ctm(Some(&context), margin, design.height + margin);
        CGContext::scale_ctm(Some(&context), 1.0, -1.0);
        NSGraphicsContext::saveGraphicsState_class();
        let drawing = NSGraphicsContext::graphicsContextWithCGContext_flipped(&context, true);
        NSGraphicsContext::setCurrentContext(Some(&drawing));
        draw_with_bleed(design, i, pictures, None, bleed);
        if for_print {
            draw_marks(design, i);
        }
        NSGraphicsContext::restoreGraphicsState_class();
        CGContext::restore_g_state(Some(&context));

        CGPDFContextAddDestinationAtPoint(Some(&context), &page_name(i), NSPoint::new(margin, design.height + margin));
        for (r, action) in links(design, i) {
            // Links are placed from the bottom, whatever the context says.
            let up = design.height - r.origin.y - r.size.height;
            let place = rect(margin + r.origin.x, margin + up, r.size.width, r.size.height);
            match &action {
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
    if design.pages.len() > 1 && design.folds.is_empty() {
        add_outline(design, &context);
    }
    CGPDFContextClose(Some(&context));
    let data: &CFData = &data;
    Some(data.to_vec())
}


/// A box of a page, as Core Graphics wants it.
fn box_data(r: NSRect) -> CFRetained<CFData> {
    let numbers = [r.origin.x, r.origin.y, r.size.width, r.size.height];
    CFData::from_bytes(&numbers.map(f64::to_ne_bytes).concat())
}

/// Thin lines outside the page: solid ones to cut along, dashed ones to fold along.
fn draw_marks(design: &Design, page: usize) {
    let (near, far) = (BLEED + 3.0, BLEED + 17.0);
    let (w, h) = (design.width, design.height);
    let line = |x1: f64, y1: f64, x2: f64, y2: f64, dashed: bool| {
        let path = NSBezierPath::bezierPath();
        path.moveToPoint(NSPoint::new(x1, y1));
        path.lineToPoint(NSPoint::new(x2, y2));
        path.setLineWidth(0.35);
        if dashed {
            // SAFETY: The pattern has as many parts as is said.
            unsafe { path.setLineDash_count_phase([2.0, 2.0].as_ptr(), 2, 0.0) };
        }
        path.stroke();
    };
    NSColor::blackColor().setStroke();
    let across = [0.0, w].map(|x| (x, false)).into_iter().chain(design.folds_on(page).into_iter().map(|x| (x, true)));
    for (x, fold) in across {
        line(x, -near, x, -far, fold);
        line(x, h + near, x, h + far, fold);
    }
    for y in [0.0, h] {
        line(-near, y, -far, y, false);
        line(w + near, y, w + far, y, false);
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGPDFOutlineTitle: &'static NSString;
    static kCGPDFOutlineChildren: &'static NSString;
    static kCGPDFOutlineDestination: &'static NSString;
}

/// Let readers list the headings beside the pages.
fn add_outline(design: &Design, context: &CGContext) {
    // SAFETY: Constants of Core Graphics, which are strings.
    let (title, children, to) = unsafe { (kCGPDFOutlineTitle, kCGPDFOutlineChildren, kCGPDFOutlineDestination) };
    let entries: Vec<_> = (0..design.pages.len())
        .filter_map(|p| {
            let (name, page) = (NSString::from_str(&design.page_title(p)?), NSNumber::new_usize(p + 1));
            Some(NSDictionary::<NSString, AnyObject>::from_slices(&[title, to], &[&*name as &AnyObject, &*page]))
        })
        .collect();
    if entries.is_empty() {
        return;
    }
    // With a title at the top, Core Graphics leaves all of it out.
    let entries = NSArray::from_retained_slice(&entries);
    let root = NSDictionary::<NSString, AnyObject>::from_slices(&[children], &[&*entries as &AnyObject]);
    // SAFETY: These are the same type to both frameworks.
    let root: &CFDictionary = unsafe { &*Retained::as_ptr(&root).cast() };
    // SAFETY: The outline is built as Core Graphics describes it.
    unsafe { CGPDFContextSetOutline(context, Some(root)) };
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
        std::fs::write(&file, pdf_of(&design, &Pictures::default(), false).unwrap()).unwrap();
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
    fn contents_lead_to_their_pages_and_print_has_room_for_marks() {
        let engine = PdfiumEngine::load_default().unwrap();
        let mut design = layouts(false).remove(2).0;
        design.add_contents();
        design.numbers = true;
        fit_texts(&mut design);
        let open = |for_print: bool| {
            let file = std::env::temp_dir().join(format!("oxie-contents-{}-{for_print}.pdf", std::process::id()));
            std::fs::write(&file, pdf_of(&design, &Pictures::default(), for_print).unwrap()).unwrap();
            let pdf = engine.open_file(&file, None).unwrap();
            std::fs::remove_file(file).unwrap();
            pdf
        };
        let pdf = open(false);
        let words = pdf.extract_page_text(PageIndex::new(1)).unwrap().full_text;
        assert!(words.contains("A longer summer") && words.contains('3'), "{words}");
        let links = pdf.extract_page_links(PageIndex::new(1)).unwrap();
        assert!(matches!(links[..], [oxie_core::PageLink { target: LinkTarget::InternalPage(PageIndex(2), _), .. }]));
        let headings: Vec<_> = pdf.outline().iter().map(|o| format!("{o:?}")).collect();
        assert!(headings.concat().contains("A longer summer"), "{headings:?}");
        let print = open(true).page_sizes()[0];
        assert!((f64::from(print.width_pt) - design.width - MARGIN * 2.0).abs() < 0.1);
    }

    #[test]
    fn tables_grow_with_their_words_and_stay_text() {
        let engine = PdfiumEngine::load_default().unwrap();
        let mut design = layouts(false).remove(5).0;
        let cells = [["Tour", "Price"], ["The short loop", "25"], ["Evening", "35"]];
        let table = Table::new(cells.iter().map(|r| r.map(String::from).to_vec()).collect());
        design.pages[0].items.push(Item::new(60.0, 60.0, 300.0, 1.0, Part::Table(table)));
        fit_texts(&mut design);
        let item = design.pages[0].items[0].clone();
        let Part::Table(table) = &item.part else { unreachable!() };
        let last = cell_box(&design, &item, table, (2, 1));
        assert!((last.origin.y + last.size.height - item.y - item.h).abs() < 0.01);
        assert_eq!(cell_at(&design, &item, table, last.origin.x + 5.0, last.origin.y + 5.0), (2, 1));
        assert_eq!(cell_at(&design, &item, table, 0.0, 9999.0), (2, 0));
        let mut longer = design.clone();
        if let Part::Table(t) = &mut longer.pages[0].items[0].part {
            t.rows[1][0] = "Many more words than fit on one line of this column".into();
        }
        fit_texts(&mut longer);
        assert!(longer.pages[0].items[0].h > item.h + 10.0);
        let file = std::env::temp_dir().join(format!("oxie-table-{}.pdf", std::process::id()));
        std::fs::write(&file, pdf_of(&design, &Pictures::default(), false).unwrap()).unwrap();
        let words = engine.open_file(&file, None).unwrap().extract_page_text(PageIndex::new(0)).unwrap().full_text;
        std::fs::remove_file(file).unwrap();
        assert!(cells.iter().flatten().all(|w| words.contains(w)), "{words}");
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
