//! Reads highlights, underlines, strikeouts and comments out of a page, and edits them in place.

use std::ffi::{CStr, c_int, c_uint};

use oxie_core::{
    EngineError, MarkStyle, MarkupKind, NoteKind, PageFrame, PageIndex, PageMarkup, PageRect, PageSize, PageText,
};

use crate::bindings::{
    FPDF_ANNOT_HIGHLIGHT, FPDF_ANNOT_SQUIGGLY, FPDF_ANNOT_STAMP, FPDF_ANNOT_STRIKEOUT, FPDF_FILLMODE_WINDING, FPDF_ANNOT_TEXT, FPDF_ANNOT_UNDERLINE,
    FPDF_ANNOTATION, FPDF_DOCUMENT, FPDF_PAGE, FPDFANNOT_COLORTYPE_Color,
    FS_QUADPOINTSF, FS_RECTF, PdfiumLib, encode_utf16le_nul,
};
use crate::edit::set_annot_contents;
use crate::form::read_u16_buf;
use crate::shape::path;
use crate::signature::{FLAG_PRINT, page_frame, stored_text};
use crate::text::extract_page_text;

const APPEARANCE_NORMAL: c_int = 0;

/// Where a highlight with a shape of its own keeps its style and lines. It is a stamp, as PDFium
/// draws the usual kind only as a plain block.
pub(crate) const MARK_KEY: &CStr = c"OxieMark";

/// A highlight that Oxie drew itself.
struct Styled {
    style: MarkStyle,
    color: [u8; 3],
    /// How the page was turned when it was drawn, so that it keeps following the text.
    quarter_turns: u8,
    /// Left, bottom, right and top of each line, in the PDF's own coordinates.
    lines: Vec<[f32; 4]>,
}

impl Styled {
    fn encode(&self) -> String {
        let [r, g, b] = self.color;
        let mut text = format!("{} {r} {g} {b} {}", self.style.code(), self.quarter_turns);
        for v in self.lines.iter().flatten() {
            text.push_str(&format!(" {v:.2}"));
        }
        text
    }

    fn decode(text: &str) -> Option<Self> {
        let mut words = text.split_ascii_whitespace();
        let style = MarkStyle::from_code(words.next()?)?;
        let mut color = [0; 3];
        for c in &mut color {
            *c = words.next()?.parse().ok()?;
        }
        let quarter_turns = words.next()?.parse().ok().filter(|t| *t < 4)?;
        let numbers: Vec<f32> = words.map(|w| w.parse().ok()).collect::<Option<_>>()?;
        let lines: Vec<[f32; 4]> = numbers.as_chunks().0.to_vec();
        let valid = !lines.is_empty() && lines.len() * 4 == numbers.len() && numbers.iter().all(|n| n.is_finite());
        valid.then_some(Self { style, color, quarter_turns, lines })
    }

    fn of(lib: &PdfiumLib, annot: FPDF_ANNOTATION) -> Option<Self> {
        Self::decode(&stored_text(lib, annot, MARK_KEY)?)
    }

    /// Draw it on its annotation. All lines are one shape, so that none is darker where two meet.
    unsafe fn draw(&self, lib: &PdfiumLib, annot: FPDF_ANNOTATION, alpha: u8) -> bool {
        let f = &lib.fns;
        // Outlines are made for upright text, with y pointing down.
        let turn = PageFrame { left: 0.0, bottom: 0.0, width: 0.0, height: 0.0, quarter_turns: self.quarter_turns };
        let segs = self.lines.iter().flat_map(|&line| {
            self.style.outline(turn.rect_from_pdf(line)).into_iter().map(|s| s.map(|x, y| turn.to_pdf(x, y)))
        });
        let Some(object) = path(lib, segs) else { return false };
        let [r, g, b] = self.color.map(c_uint::from);
        unsafe {
            (f.FPDFPageObj_SetFillColor)(object, r, g, b, alpha.into());
            (f.FPDFPath_SetDrawMode)(object, FPDF_FILLMODE_WINDING, 0);
            (f.FPDFPageObj_SetBlendMode)(object, c"Multiply".as_ptr());
            if (f.FPDFAnnot_AppendObject)(annot, object) == 0 {
                (f.FPDFPageObj_Destroy)(object);
                return false;
            }
            let text = encode_utf16le_nul(&self.encode());
            (f.FPDFAnnot_SetStringValue)(annot, MARK_KEY.as_ptr(), text.as_ptr()) != 0
        }
    }
}

/// Add a highlight with a shape of its own. Caller must hold `lib.api_lock`.
pub(crate) fn place_styled(
    lib: &PdfiumLib,
    page: FPDF_PAGE,
    frame: &PageFrame,
    style: MarkStyle,
    rects: &[PageRect],
    [r, g, b, a]: [u8; 4],
    note: &str,
) -> Result<(), EngineError> {
    let failed = || EngineError::Edit("The highlight could not be added to this page.".to_string());
    let lines: Vec<[f32; 4]> = rects.iter().map(|r| frame.rect_to_pdf(*r)).collect();
    // The ends and edges reach out a little.
    let reach = |r: &PageRect| {
        let room = r.height * 0.35;
        PageRect::new(r.x - room, r.y - room, r.width + room * 2.0, r.height + room * 2.0)
    };
    let Some(area) = rects.iter().map(reach).reduce(|a, b| a.union(b)) else {
        return Err(failed());
    };
    let [left, bottom, right, top] = frame.rect_to_pdf(area);
    let annot = unsafe { (lib.fns.FPDFPage_CreateAnnot)(page, FPDF_ANNOT_STAMP) };
    if annot.is_null() {
        return Err(failed());
    }
    unsafe {
        (lib.fns.FPDFAnnot_SetRect)(annot, &FS_RECTF { left, top, right, bottom });
        (lib.fns.FPDFAnnot_SetFlags)(annot, FLAG_PRINT);
        let drawn = Styled { style, color: [r, g, b], quarter_turns: frame.quarter_turns, lines }.draw(lib, annot, a);
        set_annot_contents(lib, annot, note);
        (lib.fns.FPDFPage_CloseAnnot)(annot);
        if !drawn {
            (lib.fns.FPDFPage_RemoveAnnot)(page, (lib.fns.FPDFPage_GetAnnotCount)(page) - 1);
            return Err(failed());
        }
    }
    Ok(())
}

fn kind_of(lib: &PdfiumLib, annot: FPDF_ANNOTATION) -> Option<NoteKind> {
    Some(match unsafe { (lib.fns.FPDFAnnot_GetSubtype)(annot) } {
        FPDF_ANNOT_HIGHLIGHT => NoteKind::Markup(MarkupKind::Highlight),
        FPDF_ANNOT_UNDERLINE | FPDF_ANNOT_SQUIGGLY => NoteKind::Markup(MarkupKind::Underline),
        FPDF_ANNOT_STRIKEOUT => NoteKind::Markup(MarkupKind::Strikeout),
        FPDF_ANNOT_TEXT => NoteKind::Comment,
        FPDF_ANNOT_STAMP if Styled::of(lib, annot).is_some() => NoteKind::Markup(MarkupKind::Highlight),
        _ => return None,
    })
}

/// The colour an appearance stream paints with: its last three-component colour operator.
fn appearance_color(stream: &str) -> Option<[u8; 3]> {
    let tokens: Vec<&str> = stream.split_ascii_whitespace().collect();
    let at = tokens
        .iter()
        .rposition(|t| matches!(*t, "rg" | "RG" | "sc" | "SC" | "scn" | "SCN"))?;
    let mut rgb = [0u8; 3];
    for (out, token) in rgb.iter_mut().zip(tokens.get(at.checked_sub(3)?..at)?) {
        *out = (token.parse::<f32>().ok()?.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    Some(rgb)
}

unsafe fn annotation_color(lib: &PdfiumLib, annot: FPDF_ANNOTATION) -> [u8; 3] {
    let (mut r, mut g, mut b, mut a): (c_uint, c_uint, c_uint, c_uint) = (0, 0, 0, 0);
    let known = unsafe {
        (lib.fns.FPDFAnnot_GetColor)(
            annot,
            FPDFANNOT_COLORTYPE_Color,
            &mut r,
            &mut g,
            &mut b,
            &mut a,
        )
    } != 0;
    if known {
        return [r as u8, g as u8, b as u8];
    }
    // PDFium won't name the colour of an annotation that carries its own appearance.
    let stream = read_u16_buf(|buf, len| unsafe {
        (lib.fns.FPDFAnnot_GetAP)(annot, APPEARANCE_NORMAL, buf, len)
    });
    appearance_color(&stream).unwrap_or([250, 204, 26])
}

/// The lines of text a highlight, underline or strikeout belongs to.
fn quads(lib: &PdfiumLib, annot: FPDF_ANNOTATION, frame: &PageFrame) -> Vec<PageRect> {
    let count = unsafe { (lib.fns.FPDFAnnot_CountAttachmentPoints)(annot) };
    (0..count)
        .filter_map(|i| {
            let mut q = FS_QUADPOINTSF {
                x1: 0.0, y1: 0.0, x2: 0.0, y2: 0.0, x3: 0.0, y3: 0.0, x4: 0.0, y4: 0.0,
            };
            let known = unsafe { (lib.fns.FPDFAnnot_GetAttachmentPoints)(annot, i, &mut q) } != 0;
            let (xs, ys) = ([q.x1, q.x2, q.x3, q.x4], [q.y1, q.y2, q.y3, q.y4]);
            let least = |v: [f32; 4]| v.into_iter().fold(f32::INFINITY, f32::min);
            let most = |v: [f32; 4]| v.into_iter().fold(f32::NEG_INFINITY, f32::max);
            known.then(|| frame.rect_from_pdf([least(xs), least(ys), most(xs), most(ys)]))
        })
        .collect()
}

/// PDFium draws underlines and strikeouts for pages that are not turned. On the others, the line
/// would run down the side of the words, so it is drawn here.
pub(crate) unsafe fn draw_turned_lines(lib: &PdfiumLib, annot: FPDF_ANNOTATION, frame: &PageFrame, color: [u8; 4]) {
    let subtype = unsafe { (lib.fns.FPDFAnnot_GetSubtype)(annot) };
    let is_line = matches!(subtype, FPDF_ANNOT_UNDERLINE | FPDF_ANNOT_SQUIGGLY | FPDF_ANNOT_STRIKEOUT);
    if frame.quarter_turns.is_multiple_of(4) || !is_line {
        return;
    }
    let [r, g, b, _] = color.map(|c| f32::from(c) / 255.0);
    let mut stream = format!("{r:.3} {g:.3} {b:.3} RG 1 w");
    for line in quads(lib, annot, frame) {
        let y = if subtype == FPDF_ANNOT_STRIKEOUT { line.y + line.height * 0.5 } else { line.bottom() - 1.0 };
        let steps = if subtype == FPDF_ANNOT_SQUIGGLY { (line.width / 2.0).ceil().max(1.0) as usize } else { 1 };
        for i in 0..=steps {
            let up = if steps > 1 && i % 2 == 1 { 2.0 } else { 0.0 };
            let (x, y) = frame.to_pdf(line.x + line.width * i as f32 / steps as f32, y - up);
            stream.push_str(&format!(" {x:.2} {y:.2} {}", if i == 0 { "m" } else { "l" }));
        }
        stream.push_str(" S");
    }
    let stream = encode_utf16le_nul(&stream);
    unsafe { (lib.fns.FPDFAnnot_SetAP)(annot, APPEARANCE_NORMAL, stream.as_ptr()) };
}

/// Reads one annotation, if it is one the notes list shows.
fn read_markup(
    lib: &PdfiumLib,
    annot: FPDF_ANNOTATION,
    frame: &PageFrame,
) -> Option<PageMarkup> {
    let kind = kind_of(lib, annot)?;
    let styled = Styled::of(lib, annot);
    let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
    if unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut r) } == 0 {
        return None;
    }
    let bounds = frame.rect_from_pdf([r.left, r.bottom, r.right, r.top]);
    let mut rects = Vec::new();
    if kind != NoteKind::Comment {
        rects = quads(lib, annot, frame);
    }
    rects.extend(styled.iter().flat_map(|s| &s.lines).map(|&line| frame.rect_from_pdf(line)));
    if rects.is_empty() {
        rects.push(bounds);
    }
    let note = read_u16_buf(|buf, len| unsafe {
        (lib.fns.FPDFAnnot_GetStringValue)(annot, c"Contents".as_ptr(), buf, len)
    });
    Some(PageMarkup {
        kind,
        bounds,
        rects,
        color: styled.map_or_else(|| unsafe { annotation_color(lib, annot) }, |s| s.color),
        note: note.replace("\r\n", "\n").replace('\r', "\n").trim().to_string(),
        quote: String::new(),
    })
}

/// The text a markup covers. Lines that follow on from each other are read as one passage, so
/// words hyphenated across them come out whole.
fn text_under(text: &PageText, rects: &[PageRect]) -> String {
    let mut passages: Vec<(usize, usize)> = Vec::new();
    for r in rects {
        let covered = |i: &usize| {
            let c = text.chars[*i].rect;
            c.width > 0.0
                && c.height > 0.0
                && (r.x - 0.5..=r.right() + 0.5).contains(&(c.x + c.width * 0.5))
                && (r.y..=r.bottom()).contains(&(c.y + c.height * 0.5))
        };
        let Some(first) = (0..text.chars.len()).find(covered) else {
            continue;
        };
        let end = (first..text.chars.len()).rfind(covered).unwrap_or(first) + 1;
        match passages.last_mut() {
            Some(prev) if (prev.1..=prev.1 + 3).contains(&first) => prev.1 = end,
            _ => passages.push((first, end)),
        }
    }
    passages
        .into_iter()
        .map(|(start, end)| text.clean_text(start, end).trim().to_string())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn extract_page_markups(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    page_index: PageIndex,
    page_size: PageSize,
) -> Result<Vec<PageMarkup>, EngineError> {
    let mut found = Vec::new();
    {
        let _guard = lib.api_lock.lock();
        let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, page_index.0 as c_int) };
        if page.is_null() {
            return Err(EngineError::PageOutOfRange(page_index.0));
        }
        let frame = page_frame(lib, page, page_size);
        for i in 0..unsafe { (lib.fns.FPDFPage_GetAnnotCount)(page) } {
            let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, i) };
            if annot.is_null() {
                continue;
            }
            found.extend(read_markup(lib, annot, &frame));
            unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
        }
        unsafe { (lib.fns.FPDF_ClosePage)(page) };
    }
    if found.iter().any(|m| m.kind != NoteKind::Comment) {
        let text = extract_page_text(lib, doc, page_index, page_size)?;
        for m in found.iter_mut().filter(|m| m.kind != NoteKind::Comment) {
            m.quote = text_under(&text, &m.rects);
        }
    }
    Ok(found)
}

/// Index of the topmost annotation of this kind at `bounds`. Caller must hold `lib.api_lock`.
pub(crate) fn find_markup(
    lib: &PdfiumLib,
    page: FPDF_PAGE,
    frame: &PageFrame,
    kind: NoteKind,
    bounds: PageRect,
) -> Option<c_int> {
    let count = unsafe { (lib.fns.FPDFPage_GetAnnotCount)(page) };
    (0..count).rev().find(|&i| {
        let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, i) };
        if annot.is_null() {
            return false;
        }
        let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
        let same = kind_of(lib, annot) == Some(kind)
            && unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut r) } != 0
            && frame.rect_from_pdf([r.left, r.bottom, r.right, r.top])
                .is_close_to(bounds, 0.5);
        unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
        same
    })
}

/// Repaint an annotation. PDFium refuses while a drawn appearance is attached, so that goes
/// first and is drawn again from the new colour.
pub(crate) unsafe fn recolor(lib: &PdfiumLib, annot: FPDF_ANNOTATION, frame: &PageFrame, [r, g, b, a]: [u8; 4]) {
    let styled = Styled::of(lib, annot);
    unsafe {
        (lib.fns.FPDFAnnot_SetAP)(annot, APPEARANCE_NORMAL, std::ptr::null());
        if let Some(styled) = styled {
            Styled { color: [r, g, b], ..styled }.draw(lib, annot, a);
            return;
        }
        (lib.fns.FPDFAnnot_SetColor)(
            annot,
            FPDFANNOT_COLORTYPE_Color,
            r.into(),
            g.into(),
            b.into(),
            a.into(),
        );
        draw_turned_lines(lib, annot, frame, [r, g, b, a]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_paint_colour_of_an_appearance() {
        assert_eq!(appearance_color("/GS gs 1 0.8 0 rg 10 10 m f"), Some([255, 204, 0]));
        assert_eq!(appearance_color("/Cs1 cs 0 1 0 sc 1 1 m f"), Some([0, 255, 0]));
        assert_eq!(appearance_color("/Fm0 Do"), None);
        assert_eq!(appearance_color("rg"), None);
    }
}
