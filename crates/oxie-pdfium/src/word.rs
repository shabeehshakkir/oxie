//! Reads everything about a page that a Word document needs: how each letter looks, lines, boxes
//! and pictures, links and marks.

use std::collections::HashMap;
use std::ffi::{CString, c_ulong, c_void};

use oxie_core::word::{Face, Glyph, Picture as PagePicture, Shape, ShapeKind, TextMark, WordPage, area_of_picture, encode_png, picture_areas, tables_on};
use oxie_core::{EngineError, ExtractedTable, MarkupKind, NoteKind, PageFrame, PageIndex, PageRect, PageSize, PageText};

use crate::bindings::*;
use crate::picture::Picture;
use crate::signature::page_frame;
use crate::{edit, markup, render, text};

/// Pixels per point in pictures.
const SCALE: f32 = 3.0;
const IDENTITY: FS_MATRIX = FS_MATRIX { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

/// A copy of a document in which typed text and filled fields are part of the pages.
pub struct FlatCopy<'a> {
    lib: &'a PdfiumLib,
    doc: FPDF_DOCUMENT,
    _bytes: Vec<u8>,
}

impl Drop for FlatCopy<'_> {
    fn drop(&mut self) {
        let _guard = self.lib.api_lock.lock();
        // SAFETY: Opened in `new` and closed only here.
        unsafe { (self.lib.fns.FPDF_CloseDocument)(self.doc) };
    }
}

impl<'a> FlatCopy<'a> {
    pub fn new(lib: &'a PdfiumLib, doc: FPDF_DOCUMENT, password: Option<&CString>) -> Result<Self, EngineError> {
        let _guard = lib.api_lock.lock();
        let bytes = edit::save_doc_to_bytes(lib, doc)?;
        let password = password.map_or(std::ptr::null(), |p| p.as_ptr());
        // SAFETY: The bytes live as long as the copy.
        let copy = unsafe { (lib.fns.FPDF_LoadMemDocument64)(bytes.as_ptr().cast(), bytes.len(), password) };
        if copy.is_null() {
            return Err(EngineError::InvalidDocument("the PDF could not be read for exporting".into()));
        }
        Ok(Self { lib, doc: copy, _bytes: bytes })
    }

    /// Read a page. `original` is the document this is a copy of. `recognized` is its text if that
    /// is only in a picture.
    pub fn read(
        &self,
        original: FPDF_DOCUMENT,
        index: PageIndex,
        size: PageSize,
        sizes: &[PageSize],
        recognized: Option<PageText>,
        with_pictures: bool,
    ) -> Result<WordPage, EngineError> {
        let lib = self.lib;
        let mut out = WordPage { size, scanned: recognized.is_some(), ..WordPage::default() };
        out.links = text::extract_page_links(lib, original, index, size, sizes)?.into_iter().map(|l| (l.rect, l.target)).collect();
        for m in markup::extract_page_markups(lib, original, index, size)? {
            let mark = match m.kind {
                NoteKind::Markup(MarkupKind::Highlight) => TextMark::Highlight(m.color),
                NoteKind::Markup(MarkupKind::Underline) => TextMark::Underline,
                NoteKind::Markup(MarkupKind::Strikeout) => TextMark::Strike,
                NoteKind::Comment => continue,
            };
            out.marks.extend(m.rects.into_iter().map(|r| (r, mark)));
        }

        let _guard = lib.api_lock.lock();
        flatten(lib, self.doc, index);
        // SAFETY: The page is closed below, and everything read from it before that.
        let page = unsafe { (lib.fns.FPDF_LoadPage)(self.doc, index.0 as i32) };
        if page.is_null() {
            return Err(EngineError::PageOutOfRange(index.0));
        }
        let frame = page_frame(lib, page, size);
        match recognized {
            Some(text) => take_recognized(text, &mut out),
            None => read_glyphs(lib, page, &frame, &mut out),
        }
        let count = unsafe { (lib.fns.FPDFPage_CountObjects)(page) }.max(0);
        let objects: Vec<FPDF_PAGEOBJECT> = (0..count).map(|i| unsafe { (lib.fns.FPDFPage_GetObject)(page, i) }).collect();
        read_shapes(lib, &objects, IDENTITY, &frame, 0, &mut out.shapes);
        let whole = size.width_pt * size.height_pt;
        out.scanned |= out.shapes.iter().any(|s| s.kind == ShapeKind::Image && s.rect.width * s.rect.height > whole * 0.6) && out.glyphs.len() > 40;

        if with_pictures {
            let areas = picture_areas(&out);
            if !areas.is_empty() {
                let longest = size.width_pt.max(size.height_pt).max(1.0);
                let scale = SCALE.min(4500.0 / longest);
                if let Some((pixels, w, h)) = render::render_page_content(lib, page, size, scale) {
                    for area in areas {
                        let area = area_of_picture(area, &out);
                        out.pictures.extend(cut_out(&pixels, w, h, area, scale));
                    }
                }
            }
        }
        unsafe { (lib.fns.FPDF_ClosePage)(page) };
        Ok(out)
    }
}

/// The tables on a page. `text` is what was recognized if the page is a picture.
pub fn read_tables(lib: &PdfiumLib, doc: FPDF_DOCUMENT, index: PageIndex, size: PageSize, text: Option<&PageText>) -> Vec<ExtractedTable> {
    let mut out = WordPage { size, ..WordPage::default() };
    {
        let _guard = lib.api_lock.lock();
        // SAFETY: The page is closed below, and everything read from it before that.
        let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, index.0 as i32) };
        if page.is_null() {
            return Vec::new();
        }
        let frame = page_frame(lib, page, size);
        match text.filter(|t| t.from_ocr) {
            Some(text) => take_recognized(text.clone(), &mut out),
            None => read_glyphs(lib, page, &frame, &mut out),
        }
        let count = unsafe { (lib.fns.FPDFPage_CountObjects)(page) }.max(0);
        let objects: Vec<FPDF_PAGEOBJECT> = (0..count).map(|i| unsafe { (lib.fns.FPDFPage_GetObject)(page, i) }).collect();
        read_shapes(lib, &objects, IDENTITY, &frame, 0, &mut out.shapes);
        unsafe { (lib.fns.FPDF_ClosePage)(page) };
    }
    tables_on(out)
}

/// Draw annotations and fields into the page. Marks on text are kept as such, and comments are
/// not shown on paper either. Caller must hold `lib.api_lock`.
fn flatten(lib: &PdfiumLib, doc: FPDF_DOCUMENT, index: PageIndex) {
    // SAFETY: Each handle is checked and closed here.
    unsafe {
        let page = (lib.fns.FPDF_LoadPage)(doc, index.0 as i32);
        if page.is_null() {
            return;
        }
        let mut left = false;
        for i in (0..(lib.fns.FPDFPage_GetAnnotCount)(page).max(0)).rev() {
            let annot = (lib.fns.FPDFPage_GetAnnot)(page, i);
            if annot.is_null() {
                continue;
            }
            let kind = (lib.fns.FPDFAnnot_GetSubtype)(annot);
            (lib.fns.FPDFPage_CloseAnnot)(annot);
            const POPUP: i32 = 16;
            let is_mark = matches!(
                kind,
                FPDF_ANNOT_TEXT | FPDF_ANNOT_LINK | FPDF_ANNOT_HIGHLIGHT | FPDF_ANNOT_UNDERLINE | FPDF_ANNOT_SQUIGGLY | FPDF_ANNOT_STRIKEOUT | POPUP
            );
            if is_mark {
                (lib.fns.FPDFPage_RemoveAnnot)(page, i);
            } else {
                left = true;
            }
        }
        if left {
            (lib.fns.FPDFPage_Flatten)(page, 0);
        }
        (lib.fns.FPDF_ClosePage)(page);
    }
}

/// Whether the part of the page that may be drawn on has nothing of this object in it.
///
/// # Safety
/// `object` must be on an open page, and the caller must hold `lib.api_lock`.
unsafe fn is_clipped_away(lib: &PdfiumLib, object: FPDF_PAGEOBJECT) -> bool {
    let f = &lib.fns;
    // SAFETY: See above. Every index is below its count.
    unsafe {
        let clip = (f.FPDFPageObj_GetClipPath)(object);
        if clip.is_null() {
            return false;
        }
        let (mut l, mut b, mut r, mut t) = (0.0, 0.0, 0.0, 0.0);
        if (f.FPDFPageObj_GetBounds)(object, &mut l, &mut b, &mut r, &mut t) == 0 || t - b < 0.01 {
            return false;
        }
        for path in 0..(f.FPDFClipPath_CountPaths)(clip).max(0) {
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for i in 0..(f.FPDFClipPath_CountPathSegments)(clip, path).max(0) {
                let (mut x, mut y) = (0.0, 0.0);
                let segment = (f.FPDFClipPath_GetPathSegment)(clip, path, i);
                if !segment.is_null() && (f.FPDFPathSegment_GetPoint)(segment, &mut x, &mut y) != 0 {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                }
            }
            // A sliver of a letter cannot be read.
            let (width, height) = (x1.min(r) - x0.max(l), y1.min(t) - y0.max(b));
            if x0 <= x1 && (width <= 0.0 || height < (t - b) * 0.2) {
                return true;
            }
        }
        false
    }
}

fn read_glyphs(lib: &PdfiumLib, page: FPDF_PAGE, frame: &PageFrame, out: &mut WordPage) {
    let f = &lib.fns;
    let bounds = PageRect::new(-2.0, -2.0, out.size.width_pt + 4.0, out.size.height_pt + 4.0);
    // SAFETY: The text page is closed below; every index is below the count.
    unsafe {
        let text = (f.FPDFText_LoadPage)(page);
        if text.is_null() {
            return;
        }
        let mut faces: HashMap<Face, u16> = HashMap::new();
        let mut last_object: *mut c_void = std::ptr::null_mut();
        let mut face = 0;
        let mut hidden = false;
        for i in 0..(f.FPDFText_CountChars)(text).max(0) {
            let Some(ch) = char::from_u32((f.FPDFText_GetUnicode)(text, i)).filter(|c| *c != '\0') else { continue };
            if (f.FPDFText_IsGenerated)(text, i) == 1 {
                let here = out.glyphs.last().copied();
                if let Some(last) = here {
                    out.glyphs.push(Glyph { ch, rect: PageRect::new(last.rect.right(), last.rect.y, 0.0, last.rect.height), ..last });
                }
                continue;
            }
            let object = (f.FPDFText_GetTextObject)(text, i);
            if object.is_null() || object != last_object {
                last_object = object;
                hidden = !object.is_null() && is_clipped_away(lib, object);
                let now = read_face(lib, text, object, i);
                let next = faces.len() as u16;
                face = *faces.entry(now.clone()).or_insert_with(|| {
                    out.faces.push(now);
                    next
                });
            }
            if hidden {
                continue;
            }
            let mut m = IDENTITY;
            (f.FPDFText_GetMatrix)(text, i, &mut m);
            let mut loose = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
            let ok = (f.FPDFText_GetLooseCharBox)(text, i, &mut loose) != 0;
            let mut rect = frame.rect_from_pdf([loose.left, loose.bottom, loose.right, loose.top]);
            // Fonts of large brackets claim far more room than they use.
            let tall = rect.height > (f.FPDFText_GetFontSize)(text, i) as f32 * m.c.hypot(m.d) * 1.9;
            if !ok || rect.width < 0.01 || rect.height < 0.01 || (tall && m.a > 0.0) {
                let (mut l, mut r, mut b, mut t) = (0.0, 0.0, 0.0, 0.0);
                (f.FPDFText_GetCharBox)(text, i, &mut l, &mut r, &mut b, &mut t);
                rect = frame.rect_from_pdf([l as f32, b as f32, r as f32, t as f32]);
            }
            if !bounds.intersects(rect) {
                continue;
            }
            let (mut x, mut y) = (0.0, 0.0);
            let has_origin = (f.FPDFText_GetCharOrigin)(text, i, &mut x, &mut y) != 0;
            let base = if has_origin { frame.from_pdf(x as f32, y as f32).1 } else { rect.bottom() - rect.height * 0.2 };
            let (o, d) = (frame.from_pdf(0.0, 0.0), frame.from_pdf(m.a, m.b));
            let (dx, dy) = (d.0 - o.0, d.1 - o.1);
            let turned = !(dx > 0.0 && dy.abs() < dx * 0.15);
            let scale = m.c.hypot(m.d);
            let size = (f.FPDFText_GetFontSize)(text, i) as f32 * if scale > 0.0 { scale } else { 1.0 };
            let size = if size.is_finite() && size > 0.5 { size } else { rect.height * 0.85 };
            out.glyphs.push(Glyph { ch, rect, base, size, face, turned });
        }
        (f.FPDFText_ClosePage)(text);
    }
}

/// Caller must hold `lib.api_lock`.
unsafe fn read_face(lib: &PdfiumLib, text: FPDF_TEXTPAGE, object: FPDF_PAGEOBJECT, i: i32) -> Face {
    let f = &lib.fns;
    let (mut name, mut flags) = (vec![0_u8; 256], 0);
    // SAFETY: The buffers are as long as said, and a null object is not used.
    unsafe {
        let len = (f.FPDFText_GetFontInfo)(text, i, name.as_mut_ptr().cast(), name.len() as c_ulong, &mut flags) as usize;
        name.truncate(len.saturating_sub(1).min(255));
        let font = String::from_utf8_lossy(&name).into_owned();
        let lower = font.to_lowercase();
        let (mut r, mut g, mut b, mut a) = (0, 0, 0, 255);
        (f.FPDFText_GetFillColor)(text, i, &mut r, &mut g, &mut b, &mut a);
        let mut weight = (f.FPDFText_GetFontWeight)(text, i);
        if weight <= 0 && !object.is_null() {
            let font = (f.FPDFTextObj_GetFont)(object);
            if !font.is_null() {
                weight = (f.FPDFFont_GetWeight)(font);
            }
        }
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        let named_bold = has(&["bold", "black", "heavy", "-bd", "cmbx", "sfbx", "demi"]) || lower.ends_with("-b");
        // Fonts without a style in their name are told by their weight.
        let bold = named_bold || (weight >= 650 && !has(&["regular", "light", "roman", "medium", "book"])) || flags & (1 << 18) != 0;
        let italic = has(&["italic", "oblique", "cmti", "cmmi", "-it", "slanted"]) || lower.ends_with("-i") || (flags & (1 << 6) != 0 && !has(&["regular"]));
        let mono = flags & 1 != 0 || has(&["courier", "mono", "consol", "menlo", "cmtt", "monaco"]);
        let color = [r, g, b].map(|v| v.min(255) as u8);
        // Nearly black is meant to be black.
        let color = if color.iter().all(|v| *v < 38) { [0; 3] } else { color };
        Face { font, bold, italic, mono, serif: flags & 2 != 0, color }
    }
}

/// Use text that was recognized in a picture. Its sizes vary with the letters in each word, so
/// those close to each other are taken for the same.
fn take_recognized(text: PageText, out: &mut WordPage) {
    out.faces = vec![Face { font: "Arial".into(), ..Face::default() }];
    let mut lines: Vec<Vec<oxie_core::TextChar>> = vec![Vec::new()];
    for c in text.chars {
        if c.ch == '\n' {
            lines.push(Vec::new());
        } else if let Some(line) = lines.last_mut() {
            line.push(c);
        }
    }
    let middle = |mut v: Vec<f32>| {
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(10.0)
    };
    let heights: Vec<f32> = lines.iter().map(|l| middle(l.iter().map(|c| c.rect.height).collect())).collect();
    let usual = middle(lines.iter().zip(&heights).flat_map(|(l, h)| l.iter().map(move |_| *h)).collect());
    for (line, height) in lines.into_iter().zip(heights) {
        let height = if (height / usual - 1.0).abs() < 0.22 { usual } else { height };
        let base = middle(line.iter().map(|c| c.rect.bottom()).collect()) - height * 0.2;
        for c in &line {
            out.glyphs.push(Glyph { ch: c.ch, rect: c.rect, base, size: (height * 0.8).round().max(5.0), face: 0, turned: false });
        }
        if let Some(last) = out.glyphs.last().copied() {
            out.glyphs.push(Glyph { ch: '\n', ..last });
        }
    }
}

fn concat(o: FS_MATRIX, i: FS_MATRIX) -> FS_MATRIX {
    FS_MATRIX {
        a: o.a * i.a + o.c * i.b,
        b: o.b * i.a + o.d * i.b,
        c: o.a * i.c + o.c * i.d,
        d: o.b * i.c + o.d * i.d,
        e: o.a * i.e + o.c * i.f + o.e,
        f: o.b * i.e + o.d * i.f + o.f,
    }
}

fn around(points: &[(f32, f32)]) -> PageRect {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for (x, y) in points {
        (x0, y0, x1, y1) = (x0.min(*x), y0.min(*y), x1.max(*x), y1.max(*y));
    }
    PageRect::new(x0, y0, x1 - x0, y1 - y0)
}

/// Caller must hold `lib.api_lock`.
fn read_shapes(lib: &PdfiumLib, objects: &[FPDF_PAGEOBJECT], outer: FS_MATRIX, frame: &PageFrame, depth: u8, out: &mut Vec<Shape>) {
    const SHADING: i32 = 4;
    let f = &lib.fns;
    if depth > 8 {
        return;
    }
    for &obj in objects.iter().filter(|o| !o.is_null()) {
        let kind = unsafe { (f.FPDFPageObj_GetType)(obj) };
        let mut own = IDENTITY;
        unsafe { (f.FPDFPageObj_GetMatrix)(obj, &mut own) };
        let m = concat(outer, own);
        let at = |x: f32, y: f32| frame.from_pdf(m.a * x + m.c * y + m.e, m.b * x + m.d * y + m.f);
        match kind {
            FPDF_PAGEOBJ_FORM => {
                let count = unsafe { (f.FPDFFormObj_CountObjects)(obj) }.max(0);
                let inner: Vec<FPDF_PAGEOBJECT> = (0..count).map(|i| unsafe { (f.FPDFFormObj_GetObject)(obj, i as c_ulong) }).collect();
                read_shapes(lib, &inner, m, frame, depth + 1, out);
            }
            FPDF_PAGEOBJ_IMAGE => {
                let rect = around(&[at(0.0, 0.0), at(1.0, 0.0), at(0.0, 1.0), at(1.0, 1.0)]);
                out.push(Shape { kind: ShapeKind::Image, rect, fill: None, stroked: false });
            }
            SHADING => {
                let (mut l, mut b, mut r, mut t) = (0.0, 0.0, 0.0, 0.0);
                if unsafe { (f.FPDFPageObj_GetBounds)(obj, &mut l, &mut b, &mut r, &mut t) } != 0 {
                    let o = |x: f32, y: f32| frame.from_pdf(outer.a * x + outer.c * y + outer.e, outer.b * x + outer.d * y + outer.f);
                    out.push(Shape { kind: ShapeKind::Drawing, rect: around(&[o(l, b), o(r, t), o(l, t), o(r, b)]), fill: None, stroked: false });
                }
            }
            FPDF_PAGEOBJ_PATH => read_path(lib, obj, at, out),
            _ => {}
        }
    }
}

fn read_path(lib: &PdfiumLib, obj: FPDF_PAGEOBJECT, at: impl Fn(f32, f32) -> (f32, f32), out: &mut Vec<Shape>) {
    let f = &lib.fns;
    let (mut fill_mode, mut stroke) = (0, 0);
    // SAFETY: The caller holds the lock and the object is on an open page.
    let fill = unsafe {
        if (f.FPDFPath_GetDrawMode)(obj, &mut fill_mode, &mut stroke) == 0 || (fill_mode == 0 && stroke == 0) {
            return;
        }
        let (mut r, mut g, mut b, mut a) = (0, 0, 0, 255);
        let known = (f.FPDFPageObj_GetFillColor)(obj, &mut r, &mut g, &mut b, &mut a) != 0;
        if fill_mode != 0 && a < 8 && stroke == 0 {
            return;
        }
        // Seen through, a color is lighter.
        let light = |v: u32| (255.0 - (255.0 - v.min(255) as f32) * a.min(255) as f32 / 255.0) as u8;
        (fill_mode != 0 && known).then(|| [light(r), light(g), light(b)])
    };
    let stroked = stroke != 0;
    let mut parts: Vec<(Vec<(f32, f32)>, bool)> = Vec::new();
    for i in 0..unsafe { (f.FPDFPath_CountSegments)(obj) }.max(0) {
        let (kind, point) = unsafe {
            let segment = (f.FPDFPath_GetPathSegment)(obj, i);
            let (mut x, mut y) = (0.0, 0.0);
            if segment.is_null() || (f.FPDFPathSegment_GetPoint)(segment, &mut x, &mut y) == 0 {
                continue;
            }
            ((f.FPDFPathSegment_GetType)(segment), at(x, y))
        };
        if kind == FPDF_SEGMENT_MOVETO || parts.is_empty() {
            parts.push((Vec::new(), false));
        }
        if let Some((points, curved)) = parts.last_mut() {
            points.push(point);
            *curved |= kind == FPDF_SEGMENT_BEZIERTO;
        }
    }
    let mut drawing: Vec<(f32, f32)> = Vec::new();
    for (points, curved) in parts.into_iter().filter(|p| p.0.len() > 1) {
        let rect = around(&points);
        let straight = !curved && points.windows(2).all(|w| (w[0].0 - w[1].0).abs() < 0.4 || (w[0].1 - w[1].1).abs() < 0.4);
        let thin = rect.width < 2.6 || rect.height < 2.6;
        let shape = |kind: ShapeKind, rect: PageRect| Shape { kind, rect, fill, stroked };
        if thin && (rect.width > 3.0 || rect.height > 3.0) && !curved {
            // White lines cannot be seen.
            if stroked || fill.is_some_and(|c| c.iter().any(|v| *v < 245)) {
                out.push(shape(ShapeKind::Line, rect));
            }
        } else if straight && points.len() <= 6 && points.len() >= 4 {
            out.push(shape(ShapeKind::Box, rect));
        } else if straight && fill.is_none() {
            out.extend(points.windows(2).map(|w| shape(ShapeKind::Line, around(w))));
        } else {
            drawing.extend(points);
        }
    }
    if !drawing.is_empty() {
        out.push(Shape { kind: ShapeKind::Drawing, rect: around(&drawing), fill, stroked });
    }
}

/// The part of a page in `area` as a PNG, or as a JPEG if that is much smaller.
fn cut_out(pixels: &[u8], w: usize, h: usize, area: PageRect, scale: f32) -> Option<PagePicture> {
    let x0 = (area.x * scale).floor().max(0.0) as usize;
    let y0 = (area.y * scale).floor().max(0.0) as usize;
    let x1 = ((area.right() * scale).ceil() as usize).min(w);
    let y1 = ((area.bottom() * scale).ceil() as usize).min(h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let mut rgb = Vec::with_capacity((x1 - x0) * (y1 - y0) * 3);
    for y in y0..y1 {
        for p in pixels[(y * w + x0) * 4..(y * w + x1) * 4].as_chunks::<4>().0 {
            rgb.extend([p[2], p[1], p[0]]);
        }
    }
    let png = encode_png(&rgb, x1 - x0, y1 - y0);
    if png.len() > 150_000
        && let Some(jpeg) = Picture::from_samples(&rgb, x1 - x0, y1 - y0, 3).and_then(|p| p.to_jpeg(0.88))
        && jpeg.len() * 2 < png.len()
    {
        return Some(PagePicture { area, data: jpeg, is_jpeg: true });
    }
    Some(PagePicture { area, data: png, is_jpeg: false })
}
