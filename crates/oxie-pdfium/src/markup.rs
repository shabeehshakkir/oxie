//! Reads highlights, underlines, strikeouts and comments out of a page, and edits them in place.

use std::ffi::{c_int, c_uint};

use oxie_core::{
    EngineError, MarkupKind, NoteKind, PageIndex, PageMarkup, PageRect, PageSize, PageText,
};

use crate::bindings::{
    FPDF_ANNOT_HIGHLIGHT, FPDF_ANNOT_STRIKEOUT, FPDF_ANNOT_TEXT, FPDF_ANNOT_UNDERLINE,
    FPDF_ANNOTATION, FPDF_ANNOTATION_SUBTYPE, FPDF_DOCUMENT, FPDF_PAGE, FPDFANNOT_COLORTYPE_Color,
    FS_QUADPOINTSF, FS_RECTF, PdfiumLib,
};
use crate::form::{page_box_origin_and_height, pdf_to_top_down, read_u16_buf};
use crate::text::extract_page_text;

const APPEARANCE_NORMAL: c_int = 0;

fn kind_of(subtype: FPDF_ANNOTATION_SUBTYPE) -> Option<NoteKind> {
    Some(match subtype {
        FPDF_ANNOT_HIGHLIGHT => NoteKind::Markup(MarkupKind::Highlight),
        FPDF_ANNOT_UNDERLINE => NoteKind::Markup(MarkupKind::Underline),
        FPDF_ANNOT_STRIKEOUT => NoteKind::Markup(MarkupKind::Strikeout),
        FPDF_ANNOT_TEXT => NoteKind::Comment,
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

/// Reads one annotation, if it is one the notes list shows.
fn read_markup(
    lib: &PdfiumLib,
    annot: FPDF_ANNOTATION,
    (ox, oy, box_h): (f32, f32, f32),
) -> Option<PageMarkup> {
    let kind = kind_of(unsafe { (lib.fns.FPDFAnnot_GetSubtype)(annot) })?;
    let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
    if unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut r) } == 0 {
        return None;
    }
    let to_page = |l: f32, b: f32, r: f32, t: f32| {
        pdf_to_top_down(l.min(r), b.min(t), l.max(r), b.max(t), ox, oy, box_h)
    };
    let bounds = to_page(r.left, r.bottom, r.right, r.top);
    let mut rects = Vec::new();
    if kind != NoteKind::Comment {
        for i in 0..unsafe { (lib.fns.FPDFAnnot_CountAttachmentPoints)(annot) } {
            let mut q = FS_QUADPOINTSF {
                x1: 0.0, y1: 0.0, x2: 0.0, y2: 0.0, x3: 0.0, y3: 0.0, x4: 0.0, y4: 0.0,
            };
            if unsafe { (lib.fns.FPDFAnnot_GetAttachmentPoints)(annot, i, &mut q) } != 0 {
                let xs = [q.x1, q.x2, q.x3, q.x4];
                let ys = [q.y1, q.y2, q.y3, q.y4];
                rects.push(to_page(
                    xs.into_iter().fold(f32::INFINITY, f32::min),
                    ys.into_iter().fold(f32::INFINITY, f32::min),
                    xs.into_iter().fold(f32::NEG_INFINITY, f32::max),
                    ys.into_iter().fold(f32::NEG_INFINITY, f32::max),
                ));
            }
        }
    }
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
        color: unsafe { annotation_color(lib, annot) },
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
        let origin = page_box_origin_and_height(lib, page, page_size);
        for i in 0..unsafe { (lib.fns.FPDFPage_GetAnnotCount)(page) } {
            let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, i) };
            if annot.is_null() {
                continue;
            }
            found.extend(read_markup(lib, annot, origin));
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
    origin: (f32, f32, f32),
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
        let same = kind_of(unsafe { (lib.fns.FPDFAnnot_GetSubtype)(annot) }) == Some(kind)
            && unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut r) } != 0
            && pdf_to_top_down(r.left, r.bottom, r.right, r.top, origin.0, origin.1, origin.2)
                .is_close_to(bounds, 0.5);
        unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
        same
    })
}

/// Repaint an annotation. PDFium refuses while a drawn appearance is attached, so that goes
/// first and is drawn again from the new colour.
pub(crate) unsafe fn recolor(lib: &PdfiumLib, annot: FPDF_ANNOTATION, [r, g, b, a]: [u8; 4]) {
    unsafe {
        (lib.fns.FPDFAnnot_SetAP)(annot, APPEARANCE_NORMAL, std::ptr::null());
        (lib.fns.FPDFAnnot_SetColor)(
            annot,
            FPDFANNOT_COLORTYPE_Color,
            r.into(),
            g.into(),
            b.into(),
            a.into(),
        );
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
