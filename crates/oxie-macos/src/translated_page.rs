//! Puts translated words in the place of the printed ones when a page is drawn. The PDF itself
//! stays as it is.

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{NonNull, null};

use objc2_core_foundation::{
    CFArray, CFAttributedString, CFDictionary, CFRange, CFRetained, CFString, CFType, CGAffineTransform, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{CGBitmapContextCreate, CGColor, CGColorSpace, CGContext, CGPath};
use objc2_core_text::{
    CTFont, CTFontSymbolicTraits, CTFrame, CTFramesetter, CTLine, CTParagraphStyle, CTParagraphStyleSetting,
    CTParagraphStyleSpecifier, CTTextAlignment, kCTFontAttributeName, kCTForegroundColorAttributeName,
    kCTParagraphStyleAttributeName,
};
use oxie_cache::PagePainter;
use oxie_core::word::PageParagraph;
use oxie_core::{PageIndex, PageRect, PageRotation, PageSize, PixelSize};
use parking_lot::Mutex;

/// Blue, green, red and alpha, as PDFium writes them.
const LAYOUT: u32 = 2 | (2 << 12);
/// Text gets this much smaller at most.
const SMALLEST: f32 = 0.5;

/// Lines of text that were laid out, one frame for each column the paragraph goes through, and
/// how far they go up to stand where the old ones stood.
struct Laid(Vec<CFRetained<CTFrame>>, f64);

// SAFETY: A frame does not change once it is made, and is only used behind the lock.
unsafe impl Send for Laid {}

struct Block {
    source: PageParagraph,
    text: String,
    laid: Option<Laid>,
    paper: Option<[u8; 3]>,
}

struct Page {
    size: PageSize,
    blocks: Vec<Block>,
}

#[derive(Default)]
pub struct TranslatedPages(Mutex<HashMap<PageIndex, Page>>);

impl TranslatedPages {
    /// Show these translations on a page. Returns whether that is any different from before.
    pub fn put(&self, page: PageIndex, size: PageSize, items: Vec<(PageParagraph, String)>) -> bool {
        let mut pages = self.0.lock();
        let before = pages.get(&page).map_or(&[][..], |p| &p.blocks);
        if before.len() == items.len() && before.iter().zip(&items).all(|(b, i)| b.source == i.0 && b.text == i.1) {
            return false;
        }
        let mut old = pages.remove(&page).map_or(Vec::new(), |p| p.blocks);
        let blocks = items
            .into_iter()
            .map(|(source, text)| match old.iter().position(|b| b.source == source && b.text == text) {
                Some(at) => old.swap_remove(at),
                None => Block { source, text, laid: None, paper: None },
            })
            .collect();
        pages.insert(page, Page { size, blocks });
        true
    }
}

impl PagePainter for TranslatedPages {
    fn paint(&self, page: PageIndex, buf: &mut [u8], size: PixelSize, scale: Option<f32>, origin: (f32, f32), rotation: PageRotation) {
        let mut pages = self.0.lock();
        let Some(Page { size: paper_size, blocks }) = pages.get_mut(&page) else { return };
        let (w, h) = (size.width as usize, size.height as usize);
        if blocks.is_empty() || w == 0 || h == 0 || buf.len() < w * h * 4 {
            return;
        }
        let s = scale.unwrap_or(size.width as f32 / rotation.rotate_size(*paper_size).width_pt.max(1.0));
        let place = Place { s, origin, rotation, page: *paper_size };
        let seen: Vec<usize> = (0..blocks.len())
            .filter(|i| blocks[*i].source.areas.iter().any(|a| place.pixels(reach(*a, &blocks[*i].source), w, h).is_some()))
            .collect();
        for &i in &seen {
            let block = &mut blocks[i];
            if block.paper.is_none() {
                block.paper = paper_color(buf, w, &block.source.areas, |a| place.pixels(a, w, h));
            }
            if block.laid.is_none() {
                block.laid = Some(lay_out(&block.source, &block.text, paper_size.height_pt));
            }
        }
        if seen.is_empty() {
            return;
        }
        let Some(space) = CGColorSpace::new_device_rgb() else { return };
        // SAFETY: The buffer has room for all rows, as was checked, and outlives the context.
        let context = unsafe { CGBitmapContextCreate(buf.as_mut_ptr().cast::<c_void>(), w, h, 8, w * 4, Some(&space), LAYOUT) };
        let Some(context) = context else { return };
        let c = Some(&*context);
        CGContext::concat_ctm(c, place.transform(h as f32));
        // All old words go first, as paragraphs may stand close together.
        for &i in &seen {
            let block = &blocks[i];
            let [r, g, b] = block.paper.unwrap_or([255; 3]).map(|v| f64::from(v) / 255.0);
            CGContext::set_rgb_fill_color(c, r, g, b, 1.0);
            for a in &block.source.areas {
                CGContext::fill_rect(c, upright(PageRect::new(a.x - 1.0, a.y - 0.5, a.width + 2.0, a.height + 1.0), paper_size.height_pt));
            }
        }
        for &i in &seen {
            let Some(Laid(frames, up)) = &blocks[i].laid else { continue };
            let still = CGAffineTransform { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0 };
            CGContext::save_g_state(c);
            CGContext::concat_ctm(c, CGAffineTransform { ty: *up, ..still });
            for frame in frames {
                CGContext::set_text_matrix(c, still);
                unsafe { frame.draw(&context) };
            }
            CGContext::restore_g_state(c);
        }
    }
}

/// Where the picture that is drawn into is on its page.
struct Place {
    s: f32,
    origin: (f32, f32),
    rotation: PageRotation,
    page: PageSize,
}

impl Place {
    /// From points counted from the top of the page to pixels counted from the top of the picture.
    fn matrix(&self) -> [f32; 6] {
        let (s, (ox, oy)) = (self.s, self.origin);
        let (w, h) = (self.page.width_pt * s, self.page.height_pt * s);
        match self.rotation {
            PageRotation::Deg0 => [s, 0.0, 0.0, s, -ox, -oy],
            PageRotation::Deg90 => [0.0, s, -s, 0.0, h - ox, -oy],
            PageRotation::Deg180 => [-s, 0.0, 0.0, -s, w - ox, h - oy],
            PageRotation::Deg270 => [0.0, -s, s, 0.0, -ox, w - oy],
        }
    }

    /// The same for Core Graphics, which counts from the bottom in both.
    fn transform(&self, picture_height: f32) -> CGAffineTransform {
        let [a, b, c, d, e, f] = self.matrix();
        let height = self.page.height_pt;
        CGAffineTransform {
            a: a.into(),
            b: (-b).into(),
            c: (-c).into(),
            d: d.into(),
            tx: (c * height + e).into(),
            ty: (picture_height - d * height - f).into(),
        }
    }

    /// The pixels of an area: left, top, right and bottom. `None` if it is outside.
    fn pixels(&self, r: PageRect, w: usize, h: usize) -> Option<[usize; 4]> {
        let [a, b, c, d, e, f] = self.matrix();
        let at = |x: f32, y: f32| (a * x + c * y + e, b * x + d * y + f);
        let (p, q) = (at(r.x, r.y), at(r.right(), r.bottom()));
        let clip = |v: f32, most: usize| v.clamp(0.0, most as f32) as usize;
        let out = [clip(p.0.min(q.0), w), clip(p.1.min(q.1), h), clip(p.0.max(q.0).ceil(), w), clip(p.1.max(q.1).ceil(), h)];
        (out[0] < out[2] && out[1] < out[3]).then_some(out)
    }
}

/// The color that most of the area has, which is what the letters stand on.
fn paper_color(buf: &[u8], w: usize, areas: &[PageRect], pixels: impl Fn(PageRect) -> Option<[usize; 4]>) -> Option<[u8; 3]> {
    let mut counts: HashMap<[u8; 3], u32> = HashMap::new();
    for [left, top, right, bottom] in areas.iter().filter_map(|a| pixels(*a)) {
        let step = (((right - left) * (bottom - top)) as f32 / 4000.0).sqrt().max(1.0) as usize;
        for y in (top..bottom).step_by(step) {
            for x in (left..right).step_by(step) {
                let at = (y * w + x) * 4;
                *counts.entry([buf[at + 2], buf[at + 1], buf[at]]).or_default() += 1;
            }
        }
    }
    counts.into_iter().max_by_key(|c| c.1).map(|c| c.0)
}

fn upright(r: PageRect, page_height: f32) -> CGRect {
    CGRect::new(CGPoint::new(r.x.into(), (page_height - r.bottom()).into()), CGSize::new(r.width.into(), r.height.into()))
}

/// All that new words in `a` may touch, as they can be wider and hang lower than the old ones.
fn reach(a: PageRect, p: &PageParagraph) -> PageRect {
    let a = p.print.room.unwrap_or(a);
    let more = p.print.size;
    PageRect::new(a.x - 2.0, a.y - more, a.width + 4.0, a.height + more * 2.0)
}

/// How far the first line has to go up to stand where the old one stood.
fn rise(frame: &CTFrame, p: &PageParagraph, page_height: f32) -> f64 {
    let (base, size) = (p.print.base, f64::from(p.print.size));
    // SAFETY: There is room for the one place that is asked for.
    let line = unsafe {
        if base <= 0.0 || frame.lines().count() == 0 {
            return 0.0;
        }
        let mut at = CGPoint::new(0.0, 0.0);
        frame.line_origins(CFRange { location: 0, length: 1 }, NonNull::from(&mut at));
        at.y
    };
    // The place of a line counts from the bottom of the space that the text was set in.
    let bottom = CGPath::bounding_box(Some(&*unsafe { frame.path() })).origin.y;
    let up = f64::from(page_height - base) - (bottom + line);
    if up.abs() < size { up } else { 0.0 }
}

/// Set the text into the areas, in the size it was printed in or as much smaller as it takes.
fn lay_out(p: &PageParagraph, text: &str, page_height: f32) -> Laid {
    let mut k = 1.0;
    loop {
        let (frames, fits) = set(p, text, page_height, k);
        if fits || k <= SMALLEST {
            let up = frames.first().map_or(0.0, |f| rise(f, p, page_height));
            return Laid(frames, up);
        }
        k -= 0.03;
    }
}

fn set(p: &PageParagraph, text: &str, page_height: f32, k: f32) -> (Vec<CFRetained<CTFrame>>, bool) {
    let print = &p.print;
    let size = print.size.max(4.0) * k;
    let leading = f64::from((print.leading * k).max(size * 1.05));
    let first = f64::from(print.first_indent);
    // Without hyphens, lines of the same width would have wide gaps in them.
    let align = if print.centered { CTTextAlignment::Center } else { CTTextAlignment::Natural };
    fn setting<T>(spec: CTParagraphStyleSpecifier, value: &T) -> CTParagraphStyleSetting {
        CTParagraphStyleSetting { spec, valueSize: size_of::<T>(), value: NonNull::from(value).cast() }
    }
    let settings = [
        setting(CTParagraphStyleSpecifier::Alignment, &align),
        setting(CTParagraphStyleSpecifier::MinimumLineHeight, &leading),
        setting(CTParagraphStyleSpecifier::MaximumLineHeight, &leading),
        setting(CTParagraphStyleSpecifier::FirstLineHeadIndent, &first),
    ];
    // SAFETY: The settings point to values that live until the style has copied them.
    let style = unsafe { CTParagraphStyle::new(settings.as_ptr(), settings.len()) };
    let [r, g, b] = print.color.map(|v| f64::from(v) / 255.0);
    let color = CGColor::new_srgb(r, g, b, 1.0);
    let font = font_for(p, size);
    let keys = unsafe { [kCTFontAttributeName, kCTForegroundColorAttributeName, kCTParagraphStyleAttributeName] };
    let values: [&CFType; 3] = [&font, &color, &style];
    let looks = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    let string = unsafe { CFAttributedString::new(None, Some(&CFString::from_str(text)), Some(looks.as_opaque())) };
    let Some(string) = string else { return (Vec::new(), true) };
    let setter = unsafe { CTFramesetter::with_attributed_string(&string) };
    let all = text.encode_utf16().count() as isize;
    let mut done = 0;
    let mut frames = Vec::new();
    for a in &p.areas {
        if done >= all {
            break;
        }
        // The last line needs room below it that the printed letters do not take up.
        let a = print.room.as_ref().unwrap_or(a);
        let room = PageRect::new(a.x, a.y, a.width + 1.0, a.height + size * 0.35);
        unsafe {
            let path = CGPath::with_rect(upright(room, page_height), null());
            let frame = setter.frame(CFRange { location: done, length: 0 }, &path, None);
            done += frame.visible_string_range().length;
            frames.push(frame);
        }
    }
    let whole = !frames.iter().any(|f| breaks_a_word(f, text));
    (frames, done >= all && whole)
}

/// Whether a line ends in the middle of a word because the word is too long for it.
fn breaks_a_word(frame: &CTFrame, text: &str) -> bool {
    let units: Vec<u16> = text.encode_utf16().collect();
    // Scripts that have no spaces may break anywhere.
    let is_letter = |i: usize| units.get(i).and_then(|u| char::from_u32(u32::from(*u))).is_some_and(|c| c.is_alphabetic() && (c as u32) < 0x0E00);
    // SAFETY: The array holds the lines of the frame.
    let lines = unsafe { CFRetained::cast_unchecked::<CFArray<CTLine>>(frame.lines()) };
    lines.iter().any(|l| {
        let range = unsafe { l.string_range() };
        let end = (range.location + range.length).max(0) as usize;
        end > 0 && is_letter(end - 1) && is_letter(end)
    })
}

/// The font of the paragraph, or one like it.
fn font_for(p: &PageParagraph, size: f32) -> CFRetained<CTFont> {
    let named = |name: &str| unsafe { CTFont::with_name(&CFString::from_str(name), size.into(), null()) };
    let mut font = named(&p.print.font);
    let found = unsafe { font.family_name() }.to_string();
    if !found.eq_ignore_ascii_case(&p.print.font) {
        font = named(if p.print.serif { "Times New Roman" } else { "Helvetica" });
    }
    let mut traits = CTFontSymbolicTraits::empty();
    traits.set(CTFontSymbolicTraits::BoldTrait, p.print.bold);
    traits.set(CTFontSymbolicTraits::ItalicTrait, p.print.italic);
    if traits.is_empty() {
        return font;
    }
    unsafe { font.copy_with_symbolic_traits(0.0, null(), traits, traits) }.unwrap_or(font)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxie_core::word::Print;

    fn paragraph(area: PageRect) -> PageParagraph {
        let print = Print { font: "Helvetica".into(), size: 12.0, leading: 14.0, ..Print::default() };
        PageParagraph { text: "Old".into(), areas: vec![area], print, ..PageParagraph::default() }
    }

    #[test]
    fn long_text_gets_smaller_until_it_fits() {
        let p = paragraph(PageRect::new(20.0, 20.0, 200.0, 42.0));
        assert!(set(&p, "A few words", 400.0, 1.0).1);
        let long = "Many more words than there were before ".repeat(5);
        assert!(!set(&p, &long, 400.0, 1.0).1);
        let shown: isize = lay_out(&p, &long, 400.0).0.iter().map(|f| unsafe { f.visible_string_range() }.length).sum();
        assert_eq!(shown as usize, long.len());
    }

    #[test]
    fn long_words_are_not_broken() {
        let p = paragraph(PageRect::new(20.0, 20.0, 60.0, 28.0));
        assert!(!set(&p, "leveranciersselectie", 400.0, 1.0).1);
        assert!(lay_out(&p, "leveranciersselectie", 400.0).0.iter().all(|f| !breaks_a_word(f, "leveranciersselectie")));
    }

    #[test]
    fn new_words_stand_where_the_old_ones_stood_also_across_pictures() {
        let page = PageSize { width_pt: 100.0, height_pt: 60.0 };
        let mut p = paragraph(PageRect::new(10.0, 20.0, 60.0, 12.0));
        p.print.base = 30.0;
        let pages = TranslatedPages::default();
        pages.put(PageIndex::new(0), page, vec![(p, "HgH".to_string())]);
        let paint = |top: f32, height: u32| {
            let mut buf = vec![255_u8; 100 * height as usize * 4];
            pages.paint(PageIndex::new(0), &mut buf, PixelSize::new(100, height), Some(1.0), (0.0, top), PageRotation::Deg0);
            buf
        };
        let whole = paint(0.0, 60);
        let lowest = (0..60).rev().find(|y| (10..17).any(|x| whole[(y * 100 + x) * 4] < 120)).unwrap();
        assert!((29..=30).contains(&lowest), "{lowest}");
        // The letter that hangs lower goes on in the picture below.
        let halves = [paint(0.0, 32), paint(32.0, 28)].concat();
        let differs = whole.iter().zip(&halves).filter(|(a, b)| a.abs_diff(**b) > 40).count();
        assert_eq!(differs, 0);
        assert!(halves[32 * 400..].iter().any(|v| *v < 200));
    }

    #[test]
    fn words_are_replaced_on_the_color_they_stand_on_however_the_page_is_turned() {
        let page = PageSize { width_pt: 200.0, height_pt: 100.0 };
        for rotation in [PageRotation::Deg0, PageRotation::Deg90, PageRotation::Deg180, PageRotation::Deg270] {
            let turned = rotation.rotate_size(page);
            let (w, h) = (turned.width_pt as usize, turned.height_pt as usize);
            let place = Place { s: 1.0, origin: (0.0, 0.0), rotation, page };
            let mut buf = vec![255_u8; w * h * 4];
            let [l, t, r, b] = place.pixels(PageRect::new(10.0, 10.0, 120.0, 30.0), w, h).unwrap();
            for (y, x) in (t..b).flat_map(|y| (l..r).map(move |x| (y, x))) {
                // Light blue, with a red line where words were.
                let old = place.pixels(PageRect::new(20.0, 32.0, 90.0, 3.0), w, h).unwrap();
                let red = (old[0]..old[2]).contains(&x) && (old[1]..old[3]).contains(&y);
                buf[(y * w + x) * 4..][..4].copy_from_slice(if red { &[0, 0, 255, 255] } else { &[255, 230, 200, 255] });
            }
            let pages = TranslatedPages::default();
            let words = vec![(paragraph(PageRect::new(12.0, 12.0, 110.0, 26.0)), "Nieuw".to_string())];
            assert!(pages.put(PageIndex::new(0), page, words.clone()));
            assert!(!pages.put(PageIndex::new(0), page, words));
            pages.paint(PageIndex::new(0), &mut buf, PixelSize::new(w as u32, h as u32), None, (0.0, 0.0), rotation);
            let count = |f: &dyn Fn(&[u8]) -> bool| buf.chunks(4).filter(|p| f(p)).count();
            assert_eq!(count(&|p| p == [0, 0, 255, 255]), 0, "{rotation:?}: the old words are gone");
            assert!(count(&|p| p[0] < 90 && p[1] < 90 && p[2] < 90) > 20, "{rotation:?}: the new ones are there");
            // They begin at the top left of the area as the page is read.
            let [l, t, r, b] = place.pixels(PageRect::new(12.0, 12.0, 45.0, 15.0), w, h).unwrap();
            let there = (t..b).flat_map(|y| (l..r).map(move |x| (y * w + x) * 4)).filter(|i| buf[*i] < 90).count();
            assert_eq!(there, count(&|p| p[0] < 90), "{rotation:?}");
            assert_eq!(buf[3], 255);
        }
    }
}
