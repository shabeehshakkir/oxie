//! PDFium document mutation, annotation authoring, page organization, and atomic save helpers.

use std::ffi::{CString, c_int, c_ulong, c_void};
use std::fs::{self, File};
use std::io::Write;
use std::os::darwin::fs::FileTimesExt;
use std::os::macos::fs::MetadataExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use oxie_core::{
    AutoCropMode, BASELINE_DROP, CheckStyle, DocumentCommand, EngineError, FILL_INSET_PT,
    FILL_LINE_HEIGHT, InvalidationScope, MarkStyle, MarkupKind, PageFrame, PageIndex, PagePoint, PageRect, PageRotation,
    PageSize, comb_characters, comb_font_size, compute_move_pages_dest, detect_content_bounds_bgra,
    fit_text, union_content_bounds, unrotate_page_rect,
};

use crate::bindings::{
    FPDF_ANNOT_FLAG_PRINT, FPDF_ANNOT_FREETEXT, FPDF_ANNOT_STAMP, FPDF_ANNOT_HIGHLIGHT, FPDF_ANNOT_INK, FPDF_ANNOT_LINK, FPDF_ANNOT_SQUIGGLY, FPDF_ANNOT_WIDGET,
    FPDF_ANNOT_STRIKEOUT, FPDF_ANNOT_TEXT, FPDF_ANNOT_UNDERLINE, FPDF_DOCUMENT,
    FPDF_FILEWRITE, FPDF_FILLMODE_NONE, FPDF_FILLMODE_WINDING, FPDF_FORMHANDLE,
    FPDF_NO_INCREMENTAL, FPDF_PAGE, FPDF_PAGEOBJ_PATH, FPDF_PAGEOBJ_TEXT, FPDF_PAGEOBJECT,
    FPDF_TEXTRENDERMODE_INVISIBLE, FPDFANNOT_COLORTYPE_Color, FPDFBitmap_BGRA, FS_MATRIX,
    FS_POINTF, FS_QUADPOINTSF, FS_RECTF, FS_SIZEF, PdfiumLib, encode_utf16le_nul,
};
use crate::markup::{draw_turned_lines, find_markup, place_styled, recolor};
use crate::{shape, signature};

const LINECAP_ROUND: i32 = 1;

fn refresh_page_sizes(lib: &PdfiumLib, doc: FPDF_DOCUMENT, page_sizes: &mut Vec<PageSize>) {
    let count = unsafe { (lib.fns.FPDF_GetPageCount)(doc) }.max(0);
    page_sizes.clear();
    page_sizes.reserve(count as usize);
    for i in 0..count {
        let mut sz = FS_SIZEF {
            width: 612.0,
            height: 792.0,
        };
        let ok = unsafe { (lib.fns.FPDF_GetPageSizeByIndexF)(doc, i, &mut sz) };
        if ok != 0 && sz.width > 0.0 && sz.height > 0.0 {
            page_sizes.push(PageSize::new(sz.width, sz.height));
        } else {
            page_sizes.push(PageSize::new(612.0, 792.0));
        }
    }
}

fn load_page_for_edit(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    page_index: PageIndex,
    page_sizes: &[PageSize],
) -> Result<(FPDF_PAGE, PageSize, PageFrame), EngineError> {
    let size = page_sizes
        .get(page_index.as_usize())
        .copied()
        .ok_or(EngineError::PageOutOfRange(page_index.0))?;
    let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, page_index.0 as c_int) };
    if page.is_null() {
        return Err(EngineError::PageOutOfRange(page_index.0));
    }
    Ok((page, size, signature::page_frame(lib, page, size)))
}

/// Matrix that puts something at a spot of `PageFrame::upright_rect`, standing upright.
fn upright_at(frame: &PageFrame, x: f32, y: f32) -> FS_MATRIX {
    let [a, b, c, d, e, f] = frame.upright();
    FS_MATRIX { a, b, c, d, e: a * x + c * y + e, f: b * x + d * y + f }
}

fn rect_to_pdf(frame: &PageFrame, r: PageRect) -> (f32, f32, f32, f32) {
    frame.rect_to_pdf(r).into()
}

pub(crate) fn set_annot_contents(lib: &PdfiumLib, annot: *mut c_void, note: &str) {
    let trimmed = note.trim();
    if trimmed.is_empty() {
        return;
    }
    let key = CString::new("Contents").expect("valid key");
    let val = encode_utf16le_nul(trimmed);
    unsafe {
        (lib.fns.FPDFAnnot_SetStringValue)(annot, key.as_ptr(), val.as_ptr());
    }
}

/// Apply a single edit command to an open PDFium document. Caller must hold `lib.api_lock`.
/// Look of printed text, for the text that takes its place.
#[derive(Debug, Clone, Copy)]
pub struct PrintedStyle {
    ink: [u8; 3],
    bold: bool,
}

/// How an edit makes room on the page.
///
/// PDFium writes a page's instructions anew when it deletes something from them, and with some
/// files that moves everything else. Callers check the result and fall back to `Cover`.
#[derive(Debug, Clone, Copy)]
pub enum Clearing {
    Delete,
    /// Paint over what was there.
    Cover,
    /// The old text is gone already. This is how it looked.
    Done(Option<PrintedStyle>),
}

/// How the text in `rect` looks, and whether it belongs to an annotation instead of the page.
/// Caller must hold `lib.api_lock`.
pub fn text_to_replace(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    page_sizes: &[PageSize],
    page: PageIndex,
    rect: PageRect,
) -> Result<(Option<PrintedStyle>, bool), EngineError> {
    let (page, _, frame) = load_page_for_edit(lib, doc, page, page_sizes)?;
    let area = rect_to_pdf(&frame, rect);
    let mut in_annotation = false;
    remove_annots(lib, page, &[FPDF_ANNOT_FREETEXT], |a| {
        in_annotation |= is_centred_in(a, area);
        false
    });
    let mut style = None;
    for i in (0..unsafe { (lib.fns.FPDFPage_CountObjects)(page) }).rev() {
        let obj = unsafe { (lib.fns.FPDFPage_GetObject)(page, i) };
        if !obj.is_null() && touches_text(lib, obj, area) != Touch::None {
            style = printed_style(lib, obj);
            if style.is_some() {
                break;
            }
        }
    }
    unsafe { (lib.fns.FPDF_ClosePage)(page) };
    Ok((style, in_annotation))
}

fn printed_style(lib: &PdfiumLib, obj: FPDF_PAGEOBJECT) -> Option<PrintedStyle> {
    let (mut r, mut g, mut b, mut a) = (0_u32, 0_u32, 0_u32, 0_u32);
    let known = unsafe { (lib.fns.FPDFPageObj_GetFillColor)(obj, &mut r, &mut g, &mut b, &mut a) } != 0;
    known.then(|| PrintedStyle { ink: [r as u8, g as u8, b as u8], bold: is_bold_text(lib, obj) })
}

#[derive(PartialEq, Eq)]
enum Touch {
    None,
    Inside,
    Partly,
}

/// How a page object, if it is text, lies relative to an area.
fn touches_text(lib: &PdfiumLib, obj: FPDF_PAGEOBJECT, (l, b, r, t): (f32, f32, f32, f32)) -> Touch {
    let (mut ol, mut ob, mut or, mut ot) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
    if unsafe { (lib.fns.FPDFPageObj_GetType)(obj) } != FPDF_PAGEOBJ_TEXT
        || unsafe { (lib.fns.FPDFPageObj_GetBounds)(obj, &mut ol, &mut ob, &mut or, &mut ot) } == 0
    {
        return Touch::None;
    }
    if ol >= l - 2.0 && or <= r + 2.0 && ob >= b - 2.0 && ot <= t + 2.0 {
        Touch::Inside
    } else if or > l + 1.0 && ol < r - 1.0 && ot > b + 1.0 && ob < t - 1.0 {
        Touch::Partly
    } else {
        Touch::None
    }
}

/// Paint an area white.
fn cover_area(lib: &PdfiumLib, page: FPDF_PAGE, (l, b, r, t): (f32, f32, f32, f32), inset: f32) {
    let (w, h) = ((r - l - inset * 2.0).max(2.0), (t - b - inset * 2.0).max(2.0));
    let mask = unsafe { (lib.fns.FPDFPageObj_CreateNewRect)(l + inset, b + inset, w, h) };
    if !mask.is_null() {
        unsafe {
            (lib.fns.FPDFPageObj_SetFillColor)(mask, 255, 255, 255, 255);
            (lib.fns.FPDFPath_SetDrawMode)(mask, FPDF_FILLMODE_WINDING, 0);
            (lib.fns.FPDFPage_InsertObject)(page, mask);
        }
    }
}

pub fn apply_command_to_doc(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    form_handle: FPDF_FORMHANDLE,
    page_sizes: &mut Vec<PageSize>,
    cmd: &DocumentCommand,
    clearing: Clearing,
) -> Result<(String, InvalidationScope), EngineError> {
    match cmd {
        DocumentCommand::AddMarkup {
            page: page_idx,
            kind,
            style,
            rects,
            color,
            note,
        } => {
            if rects.is_empty() {
                return Err(EngineError::Edit("no text selection to mark up".to_string()));
            }
            let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            if *kind == MarkupKind::Highlight && *style != MarkStyle::Plain {
                let drawn = place_styled(lib, page, &frame, *style, rects, *color, note);
                unsafe { (lib.fns.FPDF_ClosePage)(page) };
                drawn?;
                return Ok(("Add Highlight".to_string(), InvalidationScope::SinglePage(*page_idx)));
            }
            let subtype = match kind {
                MarkupKind::Highlight => FPDF_ANNOT_HIGHLIGHT,
                MarkupKind::Underline if *style == MarkStyle::Wavy => FPDF_ANNOT_SQUIGGLY,
                MarkupKind::Underline => FPDF_ANNOT_UNDERLINE,
                MarkupKind::Strikeout => FPDF_ANNOT_STRIKEOUT,
            };
            let annot = unsafe { (lib.fns.FPDFPage_CreateAnnot)(page, subtype) };
            if annot.is_null() {
                unsafe { (lib.fns.FPDF_ClosePage)(page) };
                return Err(EngineError::Edit("failed to create markup annotation".to_string()));
            }
            let mut union_l = f32::INFINITY;
            let mut union_b = f32::INFINITY;
            let mut union_r = f32::NEG_INFINITY;
            let mut union_t = f32::NEG_INFINITY;

            for r in rects {
                let (l, b, ri, t) = rect_to_pdf(&frame, *r);
                union_l = union_l.min(l);
                union_b = union_b.min(b);
                union_r = union_r.max(ri);
                union_t = union_t.max(t);
                // PDF spec 12.5.6.2 QuadPoints order: top-left, top-right, bottom-left, bottom-right.
                let ((x1, y1), (x2, y2)) = (frame.to_pdf(r.x, r.y), frame.to_pdf(r.right(), r.y));
                let ((x3, y3), (x4, y4)) = (frame.to_pdf(r.x, r.bottom()), frame.to_pdf(r.right(), r.bottom()));
                let quad = FS_QUADPOINTSF { x1, y1, x2, y2, x3, y3, x4, y4 };
                unsafe { (lib.fns.FPDFAnnot_AppendAttachmentPoints)(annot, &quad) };
            }
            let rect = FS_RECTF {
                left: union_l,
                bottom: union_b,
                right: union_r,
                top: union_t,
            };
            unsafe {
                (lib.fns.FPDFAnnot_SetColor)(
                    annot,
                    FPDFANNOT_COLORTYPE_Color,
                    color[0].into(),
                    color[1].into(),
                    color[2].into(),
                    color[3].into(),
                );
                (lib.fns.FPDFAnnot_SetRect)(annot, &rect);
                (lib.fns.FPDFAnnot_SetFlags)(annot, FPDF_ANNOT_FLAG_PRINT);
            }
            set_annot_contents(lib, annot, note);
            unsafe {
                draw_turned_lines(lib, annot, &frame, *color);
                (lib.fns.FPDFPage_CloseAnnot)(annot);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok((
                format!("Add {}", kind.label()),
                InvalidationScope::SinglePage(*page_idx),
            ))
        }

        DocumentCommand::AddStickyNote {
            page: page_idx,
            point,
            color,
            note,
        } => {
            if note.trim().is_empty() {
                return Err(EngineError::Edit("note text cannot be empty".to_string()));
            }
            let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let [left, bottom, right, top] = frame.rect_to_pdf(PageRect::new(point.x, point.y, 24.0, 24.0));
            let annot = unsafe { (lib.fns.FPDFPage_CreateAnnot)(page, FPDF_ANNOT_TEXT) };
            if annot.is_null() {
                unsafe { (lib.fns.FPDF_ClosePage)(page) };
                return Err(EngineError::Edit("failed to create note annotation".to_string()));
            }
            let rect = FS_RECTF { left, top, right, bottom };
            unsafe {
                (lib.fns.FPDFAnnot_SetColor)(
                    annot,
                    FPDFANNOT_COLORTYPE_Color,
                    color[0].into(),
                    color[1].into(),
                    color[2].into(),
                    color[3].into(),
                );
                (lib.fns.FPDFAnnot_SetRect)(annot, &rect);
                (lib.fns.FPDFAnnot_SetFlags)(annot, FPDF_ANNOT_FLAG_PRINT);
            }
            set_annot_contents(lib, annot, note);
            unsafe {
                (lib.fns.FPDFPage_CloseAnnot)(annot);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok(("Add Note".to_string(), InvalidationScope::SinglePage(*page_idx)))
        }

        DocumentCommand::AddInk {
            page: page_idx,
            strokes,
            color,
            stroke_width_pt,
        } => {
            let valid_strokes: Vec<&Vec<PagePoint>> =
                strokes.iter().filter(|s| s.len() >= 2).collect();
            if valid_strokes.is_empty() {
                return Err(EngineError::Edit("ink stroke needs at least two points".to_string()));
            }
            let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let annot = unsafe { (lib.fns.FPDFPage_CreateAnnot)(page, FPDF_ANNOT_INK) };
            if annot.is_null() {
                unsafe { (lib.fns.FPDF_ClosePage)(page) };
                return Err(EngineError::Edit("failed to create ink annotation".to_string()));
            }

            let pad = stroke_width_pt.max(1.5) * 1.5;
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;

            for stroke in &valid_strokes {
                let mut pts = Vec::with_capacity(stroke.len());
                for &p in *stroke {
                    let (px, py) = frame.to_pdf(p.x, p.y);
                    min_x = min_x.min(px);
                    min_y = min_y.min(py);
                    max_x = max_x.max(px);
                    max_y = max_y.max(py);
                    pts.push(FS_POINTF { x: px, y: py });
                }
                unsafe {
                    (lib.fns.FPDFAnnot_AddInkStroke)(annot, pts.as_ptr(), pts.len());
                }
            }

            let rect = FS_RECTF {
                left: min_x - pad,
                bottom: min_y - pad,
                right: max_x + pad,
                top: max_y + pad,
            };
            unsafe {
                (lib.fns.FPDFAnnot_SetColor)(
                    annot,
                    FPDFANNOT_COLORTYPE_Color,
                    color[0].into(),
                    color[1].into(),
                    color[2].into(),
                    color[3].into(),
                );
                (lib.fns.FPDFAnnot_SetBorder)(annot, 0.0, 0.0, stroke_width_pt.max(1.0));
                (lib.fns.FPDFAnnot_SetRect)(annot, &rect);
                (lib.fns.FPDFAnnot_SetFlags)(annot, FPDF_ANNOT_FLAG_PRINT);
                // Its own appearance, last as the calls above would reset it. Without one,
                // the points are joined by straight lines.
                for stroke in valid_strokes {
                    let curve = oxie_core::stroke_curve(stroke).into_iter().map(|s| s.map(|x, y| frame.to_pdf(x, y)));
                    let Some(line) = shape::path(lib, curve) else {
                        continue;
                    };
                    let [r, g, b, a] = color.map(u32::from);
                    (lib.fns.FPDFPageObj_SetStrokeColor)(line, r, g, b, a);
                    (lib.fns.FPDFPageObj_SetStrokeWidth)(line, stroke_width_pt.max(1.0));
                    (lib.fns.FPDFPageObj_SetLineCap)(line, LINECAP_ROUND);
                    (lib.fns.FPDFPageObj_SetLineJoin)(line, shape::JOIN_ROUND);
                    (lib.fns.FPDFPath_SetDrawMode)(line, FPDF_FILLMODE_NONE, 1);
                    if (lib.fns.FPDFAnnot_AppendObject)(annot, line) == 0 {
                        (lib.fns.FPDFPageObj_Destroy)(line);
                    }
                }
                (lib.fns.FPDFPage_CloseAnnot)(annot);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok(("Draw Ink".to_string(), InvalidationScope::SinglePage(*page_idx)))
        }

        DocumentCommand::PutShape { page: page_idx, shape, lifted } => {
            let (page, size, ..) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let placed = shape::place(lib, page, size, shape);
            unsafe { (lib.fns.FPDF_ClosePage)(page) };
            placed?;
            let label = if *lifted { "Change Shape" } else { "Add Shape" };
            Ok((label.to_string(), InvalidationScope::SinglePage(*page_idx)))
        }

        DocumentCommand::LiftShape { page: page_idx, bounds } => {
            let (page, size, ..) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let removed = shape::remove(lib, page, size, *bounds);
            unsafe { (lib.fns.FPDF_ClosePage)(page) };
            if !removed {
                return Err(EngineError::Edit("That shape is no longer on the page.".to_string()));
            }
            Ok(("Change Shape".to_string(), InvalidationScope::SinglePage(*page_idx)))
        }

        DocumentCommand::AddText {
            page: page_idx,
            point,
            text,
            font_size_pt,
            color,
        } => {
            if text.trim().is_empty() {
                return Err(EngineError::Edit("text cannot be empty".to_string()));
            }
            let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let (base_x, _, _, base_y) = frame.upright_rect(PageRect::new(point.x, point.y, 0.0, 0.0));
            let font_name = CString::new("Helvetica").expect("valid font");
            let size = font_size_pt.clamp(6.0, 144.0);
            let mut inserted = 0usize;

            for (idx, line) in text.lines().enumerate() {
                if line.is_empty() {
                    continue;
                }
                let obj =
                    unsafe { (lib.fns.FPDFPageObj_NewTextObj)(doc, font_name.as_ptr(), size) };
                if obj.is_null() {
                    continue;
                }
                let wide = encode_utf16le_nul(line);
                let ok_text = unsafe { (lib.fns.FPDFText_SetText)(obj, wide.as_ptr()) };
                if ok_text == 0 {
                    unsafe { (lib.fns.FPDFPageObj_Destroy)(obj) };
                    continue;
                }
                let matrix = upright_at(&frame, base_x, base_y - (idx as f32) * size * 1.25 - size * 0.85);
                unsafe {
                    (lib.fns.FPDFPageObj_SetFillColor)(
                        obj,
                        color[0].into(),
                        color[1].into(),
                        color[2].into(),
                        color[3].into(),
                    );
                    (lib.fns.FPDFPageObj_TransformF)(obj, &matrix);
                    if (lib.fns.FPDFPage_InsertObject)(page, obj) != 0 {
                        inserted += 1;
                    } else {
                        (lib.fns.FPDFPageObj_Destroy)(obj);
                    }
                }
            }

            if inserted == 0 {
                unsafe { (lib.fns.FPDF_ClosePage)(page) };
                return Err(EngineError::Edit("failed to insert text object".to_string()));
            }
            unsafe {
                (lib.fns.FPDFPage_GenerateContent)(page);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok(("Add Text".to_string(), InvalidationScope::SinglePage(*page_idx)))
        }

        DocumentCommand::UpdateMarkup {
            page: page_idx,
            kind,
            bounds,
            color,
            note,
        } => {
            let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let annot = find_markup(lib, page, &frame, *kind, *bounds)
                .map(|i| unsafe { (lib.fns.FPDFPage_GetAnnot)(page, i) })
                .filter(|a| !a.is_null());
            if let Some(annot) = annot {
                let text = encode_utf16le_nul(note.trim());
                unsafe {
                    if let Some(color) = color {
                        recolor(lib, annot, &frame, *color);
                    }
                    (lib.fns.FPDFAnnot_SetStringValue)(annot, c"Contents".as_ptr(), text.as_ptr());
                    (lib.fns.FPDFPage_CloseAnnot)(annot);
                }
            }
            unsafe { (lib.fns.FPDF_ClosePage)(page) };
            match annot {
                Some(_) => Ok((
                    format!("Edit {}", kind.label()),
                    InvalidationScope::SinglePage(*page_idx),
                )),
                None => Err(EngineError::Edit("That note is no longer in the PDF".to_string())),
            }
        }

        DocumentCommand::RemoveMarkup {
            page: page_idx,
            kind,
            bounds,
        } => {
            let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let removed = find_markup(lib, page, &frame, *kind, *bounds)
                .is_some_and(|i| unsafe { (lib.fns.FPDFPage_RemoveAnnot)(page, i) } != 0);
            unsafe { (lib.fns.FPDF_ClosePage)(page) };
            if removed {
                Ok((
                    format!("Remove {}", kind.label()),
                    InvalidationScope::SinglePage(*page_idx),
                ))
            } else {
                Err(EngineError::Edit("That note is no longer in the PDF".to_string()))
            }
        }

        DocumentCommand::PlaceSignature { page: page_idx, rect, degrees, color, art, lifted } => {
            let (page, size, ..) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let placed = signature::place(lib, page, size, (*rect, *degrees), *color, art);
            unsafe { (lib.fns.FPDF_ClosePage)(page) };
            placed?;
            let label = if *lifted { "Move Signature" } else { "Add Signature" };
            Ok((label.to_string(), InvalidationScope::SinglePage(*page_idx)))
        }

        DocumentCommand::LiftSignature { page: page_idx, rect } => {
            let (page, size, ..) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let removed = signature::remove(lib, page, size, *rect);
            unsafe { (lib.fns.FPDF_ClosePage)(page) };
            if !removed {
                return Err(EngineError::Edit("That signature is no longer on the page.".to_string()));
            }
            Ok(("Move Signature".to_string(), InvalidationScope::SinglePage(*page_idx)))
        }

        DocumentCommand::RemoveAnnotationAt {
            page: page_idx,
            point,
        } => {
            let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let (px, py) = frame.to_pdf(point.x, point.y);
            let count = unsafe { (lib.fns.FPDFPage_GetAnnotCount)(page) };
            let mut removed = false;
            for i in (0..count).rev() {
                let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, i) };
                if annot.is_null() {
                    continue;
                }
                let subtype = unsafe { (lib.fns.FPDFAnnot_GetSubtype)(annot) };
                // Links and form fields, signed ones included, are part of the document.
                if subtype == FPDF_ANNOT_LINK || subtype == FPDF_ANNOT_WIDGET {
                    unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
                    continue;
                }
                let mut r = FS_RECTF {
                    left: 0.0,
                    top: 0.0,
                    right: 0.0,
                    bottom: 0.0,
                };
                let ok = unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut r) };
                // The empty middle of a shape belongs to what is beneath it.
                let missed = shape::read(lib, annot, &frame).is_some_and(|s| !s.is_hit(*point));
                unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
                if ok == 0 || missed {
                    continue;
                }
                let l = r.left.min(r.right) - 6.0;
                let ri = r.left.max(r.right) + 6.0;
                let b = r.bottom.min(r.top) - 6.0;
                let t = r.bottom.max(r.top) + 6.0;
                if px >= l
                    && px <= ri
                    && py >= b
                    && py <= t
                    && unsafe { (lib.fns.FPDFPage_RemoveAnnot)(page, i) } != 0
                {
                    removed = true;
                    break;
                }
            }
            if !removed && matches!(clearing, Clearing::Delete) {
                // Also allow erasing small freehand checkmark/cross/dot stamps.
                let obj_count = unsafe { (lib.fns.FPDFPage_CountObjects)(page) };
                for i in (0..obj_count).rev() {
                    let obj = unsafe { (lib.fns.FPDFPage_GetObject)(page, i) };
                    if obj.is_null() {
                        continue;
                    }
                    if unsafe { (lib.fns.FPDFPageObj_GetType)(obj) } != FPDF_PAGEOBJ_PATH {
                        continue;
                    }
                    let (mut ol, mut ob, mut or, mut ot) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
                    if unsafe { (lib.fns.FPDFPageObj_GetBounds)(obj, &mut ol, &mut ob, &mut or, &mut ot) }
                        == 0
                    {
                        continue;
                    }
                    let ow = or - ol;
                    let oh = ot - ob;
                    if ow <= 28.0
                        && oh <= 28.0
                        && px >= ol - 4.0
                        && px <= or + 4.0
                        && py >= ob - 4.0
                        && py <= ot + 4.0
                        && unsafe { (lib.fns.FPDFPage_RemoveObject)(page, obj) } != 0
                    {
                        unsafe {
                            (lib.fns.FPDFPageObj_Destroy)(obj);
                            (lib.fns.FPDFPage_GenerateContent)(page);
                        }
                        removed = true;
                        break;
                    }
                }
            }
            unsafe { (lib.fns.FPDF_ClosePage)(page) };
            if removed {
                Ok((
                    "Remove Annotation".to_string(),
                    InvalidationScope::SinglePage(*page_idx),
                ))
            } else {
                Err(EngineError::Edit("No annotation found at that position".to_string()))
            }
        }

        DocumentCommand::RotatePage {
            page: page_idx,
            quarter_turns_cw,
        } => {
            if page_idx.as_usize() >= page_sizes.len() {
                return Err(EngineError::PageOutOfRange(page_idx.0));
            }
            let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, page_idx.0 as c_int) };
            if page.is_null() {
                return Err(EngineError::PageOutOfRange(page_idx.0));
            }
            let cur = unsafe { (lib.fns.FPDFPage_GetRotation)(page) };
            let next = (cur + (*quarter_turns_cw as c_int)).rem_euclid(4);
            unsafe {
                (lib.fns.FPDFPage_SetRotation)(page, next);
                (lib.fns.FPDF_ClosePage)(page);
            }
            refresh_page_sizes(lib, doc, page_sizes);
            Ok(("Rotate Page".to_string(), InvalidationScope::AllPages))
        }

        DocumentCommand::InsertBlankPage { at_index, size } => {
            let idx = (*at_index as usize).min(page_sizes.len()) as c_int;
            let page = unsafe {
                (lib.fns.FPDFPage_New)(doc, idx, size.width_pt as f64, size.height_pt as f64)
            };
            if page.is_null() {
                return Err(EngineError::Edit("failed to insert blank page".to_string()));
            }
            unsafe { (lib.fns.FPDF_ClosePage)(page) };
            refresh_page_sizes(lib, doc, page_sizes);
            Ok(("Insert Blank Page".to_string(), InvalidationScope::AllPages))
        }

        DocumentCommand::InsertBlankPages {
            at_index,
            count,
            size,
        } => {
            let n = (*count).clamp(1, 200);
            let base = (*at_index as usize).min(page_sizes.len()) as c_int;
            for offset in 0..n {
                let page = unsafe {
                    (lib.fns.FPDFPage_New)(
                        doc,
                        base + offset as c_int,
                        size.width_pt as f64,
                        size.height_pt as f64,
                    )
                };
                if page.is_null() {
                    refresh_page_sizes(lib, doc, page_sizes);
                    return Err(EngineError::Edit("failed to insert blank pages".to_string()));
                }
                unsafe { (lib.fns.FPDF_ClosePage)(page) };
            }
            refresh_page_sizes(lib, doc, page_sizes);
            let label = if n == 1 {
                "Insert Blank Page".to_string()
            } else {
                format!("Insert {n} Blank Pages")
            };
            Ok((label, InvalidationScope::AllPages))
        }

        DocumentCommand::DeletePage { page: page_idx } => {
            if page_sizes.len() <= 1 {
                return Err(EngineError::Edit("cannot delete the last remaining page".to_string()));
            }
            if page_idx.as_usize() >= page_sizes.len() {
                return Err(EngineError::PageOutOfRange(page_idx.0));
            }
            unsafe { (lib.fns.FPDFPage_Delete)(doc, page_idx.0 as c_int) };
            refresh_page_sizes(lib, doc, page_sizes);
            Ok(("Delete Page".to_string(), InvalidationScope::AllPages))
        }

        DocumentCommand::MovePage { from, to } => {
            let n = page_sizes.len();
            if from.as_usize() >= n {
                return Err(EngineError::PageOutOfRange(from.0));
            }
            if to.as_usize() >= n {
                return Err(EngineError::PageOutOfRange(to.0));
            }
            if from == to {
                return Err(EngineError::Edit("page is already at that position".to_string()));
            }
            let src = from.0 as c_int;
            // PDFium's FPDF_MovePages inserts before `dest_page_index` relative to original indices.
            let dest = if to.0 > from.0 {
                (to.0 + 1) as c_int
            } else {
                to.0 as c_int
            };
            let ok = unsafe { (lib.fns.FPDF_MovePages)(doc, &src, 1, dest) };
            if ok == 0 {
                return Err(EngineError::Edit("failed to reorder page".to_string()));
            }
            refresh_page_sizes(lib, doc, page_sizes);
            Ok(("Move Page".to_string(), InvalidationScope::AllPages))
        }

        DocumentCommand::InsertPdfPages {
            source_path,
            at_index,
        } => {
            import_pdf_pages_into(lib, doc, source_path, None, *at_index, page_sizes)?;
            Ok(("Insert PDF Pages".to_string(), InvalidationScope::AllPages))
        }

        DocumentCommand::InsertPdfPagesRange {
            source_path,
            page_indices,
            at_index,
        } => {
            let count = import_pdf_pages_into(
                lib,
                doc,
                source_path,
                page_indices.as_deref(),
                *at_index,
                page_sizes,
            )?;
            Ok((
                format!("Insert {count} PDF Page(s)"),
                InvalidationScope::AllPages,
            ))
        }

        DocumentCommand::InsertMultiplePdfs {
            source_paths,
            at_index,
        } => {
            if source_paths.is_empty() {
                return Err(EngineError::Edit("no PDF files selected".to_string()));
            }
            let mut cursor = (*at_index as usize).min(page_sizes.len()) as u32;
            let mut total_added = 0u32;
            for src in source_paths {
                let added = import_pdf_pages_into(lib, doc, src, None, cursor, page_sizes)?;
                cursor += added;
                total_added += added;
            }
            Ok((
                format!("Merged {total_added} Page(s) from {} PDF(s)", source_paths.len()),
                InvalidationScope::AllPages,
            ))
        }

        DocumentCommand::InsertImagePages { images, at_index } => {
            if images.is_empty() {
                return Err(EngineError::Edit("no images selected".to_string()));
            }
            let base = (*at_index as usize).min(page_sizes.len()) as c_int;
            for (offset, img) in images.iter().enumerate() {
                if img.width_px == 0
                    || img.height_px == 0
                    || img.bgra.len() < (img.width_px as usize) * (img.height_px as usize) * 4
                {
                    continue;
                }
                let (pw, ph) = fitted_image_page_size(img.width_px, img.height_px);
                let mut page =
                    unsafe { (lib.fns.FPDFPage_New)(doc, base + offset as c_int, pw, ph) };
                if page.is_null() {
                    refresh_page_sizes(lib, doc, page_sizes);
                    return Err(EngineError::Edit("failed to create image page".to_string()));
                }
                let stride = (img.width_px * 4) as c_int;
                let mut raw = img.bgra.clone();
                let bitmap = unsafe {
                    (lib.fns.FPDFBitmap_CreateEx)(
                        img.width_px as c_int,
                        img.height_px as c_int,
                        FPDFBitmap_BGRA,
                        raw.as_mut_ptr().cast(),
                        stride,
                    )
                };
                if bitmap.is_null() {
                    unsafe { (lib.fns.FPDF_ClosePage)(page) };
                    refresh_page_sizes(lib, doc, page_sizes);
                    return Err(EngineError::Edit("failed to allocate image bitmap".to_string()));
                }
                let img_obj = unsafe { (lib.fns.FPDFPageObj_NewImageObj)(doc) };
                if img_obj.is_null() {
                    unsafe {
                        (lib.fns.FPDFBitmap_Destroy)(bitmap);
                        (lib.fns.FPDF_ClosePage)(page);
                    }
                    refresh_page_sizes(lib, doc, page_sizes);
                    return Err(EngineError::Edit("failed to create image object".to_string()));
                }
                let ok_bmp =
                    unsafe { (lib.fns.FPDFImageObj_SetBitmap)(&mut page, 1, img_obj, bitmap) };
                let ok_mat =
                    unsafe { (lib.fns.FPDFImageObj_SetMatrix)(img_obj, pw, 0.0, 0.0, ph, 0.0, 0.0) };
                let ok_ins = if ok_bmp != 0 && ok_mat != 0 {
                    unsafe { (lib.fns.FPDFPage_InsertObject)(page, img_obj) }
                } else {
                    0
                };
                if ok_ins == 0 {
                    unsafe {
                        (lib.fns.FPDFPageObj_Destroy)(img_obj);
                        (lib.fns.FPDFBitmap_Destroy)(bitmap);
                        (lib.fns.FPDF_ClosePage)(page);
                    }
                    refresh_page_sizes(lib, doc, page_sizes);
                    return Err(EngineError::Edit("failed to embed image on page".to_string()));
                }
                unsafe {
                    (lib.fns.FPDFPage_GenerateContent)(page);
                    (lib.fns.FPDFBitmap_Destroy)(bitmap);
                    (lib.fns.FPDF_ClosePage)(page);
                }
            }
            refresh_page_sizes(lib, doc, page_sizes);
            Ok((
                format!("Insert {} Image Page(s)", images.len()),
                InvalidationScope::AllPages,
            ))
        }

        DocumentCommand::ToggleFormCheckbox {
            page: page_idx,
            annot_index,
        } => {
            if form_handle.is_null() {
                return Err(EngineError::Edit("form environment unavailable".to_string()));
            }
            let (page, ..) =
                load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            unsafe { (lib.fns.FORM_OnAfterLoadPage)(page, form_handle) };
            let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, *annot_index as c_int) };
            if annot.is_null() {
                unsafe {
                    (lib.fns.FORM_OnBeforeClosePage)(page, form_handle);
                    (lib.fns.FPDF_ClosePage)(page);
                }
                return Err(EngineError::Edit("form field not found".to_string()));
            }
            let mut fs_rect = FS_RECTF {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            };
            let ok_rect = unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut fs_rect) };
            unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
            if ok_rect != 0 {
                let cx = ((fs_rect.left + fs_rect.right) * 0.5) as f64;
                let cy = ((fs_rect.bottom + fs_rect.top) * 0.5) as f64;
                unsafe {
                    (lib.fns.FORM_OnLButtonDown)(form_handle, page, 0, cx, cy);
                    (lib.fns.FORM_OnLButtonUp)(form_handle, page, 0, cx, cy);
                    (lib.fns.FORM_ForceToKillFocus)(form_handle);
                }
            }
            unsafe {
                (lib.fns.FORM_OnBeforeClosePage)(page, form_handle);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok((
                "Toggle Checkbox".to_string(),
                InvalidationScope::SinglePage(*page_idx),
            ))
        }

        DocumentCommand::SetFormTextValue {
            page: page_idx,
            annot_index,
            value,
        } => {
            if form_handle.is_null() {
                return Err(EngineError::Edit("form environment unavailable".to_string()));
            }
            let (page, ..) =
                load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            unsafe { (lib.fns.FORM_OnAfterLoadPage)(page, form_handle) };
            let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, *annot_index as c_int) };
            if annot.is_null() {
                unsafe {
                    (lib.fns.FORM_OnBeforeClosePage)(page, form_handle);
                    (lib.fns.FPDF_ClosePage)(page);
                }
                return Err(EngineError::Edit("form text field not found".to_string()));
            }
            let mut fs_rect = FS_RECTF {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            };
            let ok_rect = unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut fs_rect) };
            unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
            if ok_rect != 0 {
                let cx = ((fs_rect.left + fs_rect.right) * 0.5) as f64;
                let cy = ((fs_rect.bottom + fs_rect.top) * 0.5) as f64;
                let wide = encode_utf16le_nul(value);
                unsafe {
                    (lib.fns.FORM_OnLButtonDown)(form_handle, page, 0, cx, cy);
                    (lib.fns.FORM_OnLButtonUp)(form_handle, page, 0, cx, cy);
                    (lib.fns.FORM_SelectAllText)(form_handle, page);
                    (lib.fns.FORM_ReplaceSelection)(form_handle, page, wide.as_ptr());
                    (lib.fns.FORM_ForceToKillFocus)(form_handle);
                }
            }
            unsafe {
                (lib.fns.FORM_OnBeforeClosePage)(page, form_handle);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok((
                "Update Form Field".to_string(),
                InvalidationScope::SinglePage(*page_idx),
            ))
        }

        DocumentCommand::SelectFormOption {
            page: page_idx,
            annot_index,
            option_index,
        } => {
            if form_handle.is_null() {
                return Err(EngineError::Edit("form environment unavailable".to_string()));
            }
            let (page, ..) =
                load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            unsafe { (lib.fns.FORM_OnAfterLoadPage)(page, form_handle) };
            let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, *annot_index as c_int) };
            if annot.is_null() {
                unsafe {
                    (lib.fns.FORM_OnBeforeClosePage)(page, form_handle);
                    (lib.fns.FPDF_ClosePage)(page);
                }
                return Err(EngineError::Edit("dropdown field not found".to_string()));
            }
            let mut fs_rect = FS_RECTF {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            };
            let ok_rect = unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut fs_rect) };
            unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
            if ok_rect != 0 {
                let cx = ((fs_rect.left + fs_rect.right) * 0.5) as f64;
                let cy = ((fs_rect.bottom + fs_rect.top) * 0.5) as f64;
                unsafe {
                    (lib.fns.FORM_OnLButtonDown)(form_handle, page, 0, cx, cy);
                    (lib.fns.FORM_OnLButtonUp)(form_handle, page, 0, cx, cy);
                    (lib.fns.FORM_SetIndexSelected)(form_handle, page, *option_index, 1);
                    (lib.fns.FORM_ForceToKillFocus)(form_handle);
                }
            }
            unsafe {
                (lib.fns.FORM_OnBeforeClosePage)(page, form_handle);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok((
                "Select Option".to_string(),
                InvalidationScope::SinglePage(*page_idx),
            ))
        }

        DocumentCommand::StampCheckmark {
            page: page_idx,
            rect,
            style,
            color,
        } => {
            let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let (l, b, r, t) = frame.upright_rect(*rect);
            let w = (r - l).max(4.0);
            let h = (t - b).max(4.0);

            // Replace any existing mark inside this box instead of stacking duplicates.
            clear_inner_marks(lib, page, rect_to_pdf(&frame, *rect), clearing);
            remove_mark_annots(lib, page, &frame, *rect);

            let upright = upright_at(&frame, 0.0, 0.0);
            match style {
                CheckStyle::Check => {
                    let tick_w = (w.min(h) * 0.14).clamp(1.2, 2.8);
                    let obj = unsafe {
                        (lib.fns.FPDFPageObj_CreateNewPath)(l + w * 0.20, b + h * 0.48)
                    };
                    if !obj.is_null() {
                        unsafe {
                            (lib.fns.FPDFPath_LineTo)(obj, l + w * 0.42, b + h * 0.24);
                            (lib.fns.FPDFPath_LineTo)(obj, l + w * 0.80, b + h * 0.76);
                            (lib.fns.FPDFPageObj_SetStrokeColor)(
                                obj,
                                color[0].into(),
                                color[1].into(),
                                color[2].into(),
                                255,
                            );
                            (lib.fns.FPDFPageObj_SetStrokeWidth)(obj, tick_w);
                            (lib.fns.FPDFPath_SetDrawMode)(obj, FPDF_FILLMODE_NONE, 1);
                            (lib.fns.FPDFPageObj_TransformF)(obj, &upright);
                            (lib.fns.FPDFPage_InsertObject)(page, obj);
                        }
                    }
                }
                CheckStyle::Cross => {
                    let cross_w = (w.min(h) * 0.14).clamp(1.2, 2.6);
                    for (x1, y1, x2, y2) in [
                        (l + w * 0.22, b + h * 0.22, l + w * 0.78, b + h * 0.78),
                        (l + w * 0.22, b + h * 0.78, l + w * 0.78, b + h * 0.22),
                    ] {
                        let obj = unsafe { (lib.fns.FPDFPageObj_CreateNewPath)(x1, y1) };
                        if !obj.is_null() {
                            unsafe {
                                (lib.fns.FPDFPath_LineTo)(obj, x2, y2);
                                (lib.fns.FPDFPageObj_SetStrokeColor)(
                                    obj,
                                    color[0].into(),
                                    color[1].into(),
                                    color[2].into(),
                                    255,
                                );
                                (lib.fns.FPDFPageObj_SetStrokeWidth)(obj, cross_w);
                                (lib.fns.FPDFPath_SetDrawMode)(obj, FPDF_FILLMODE_NONE, 1);
                                (lib.fns.FPDFPageObj_TransformF)(obj, &upright);
                            (lib.fns.FPDFPage_InsertObject)(page, obj);
                            }
                        }
                    }
                }
                CheckStyle::Dot => {
                    let rad = w.min(h) * 0.28;
                    let k = rad * 0.552_284_8;
                    let cx = (l + r) * 0.5;
                    let cy = (b + t) * 0.5;
                    let obj = unsafe { (lib.fns.FPDFPageObj_CreateNewPath)(cx + rad, cy) };
                    if !obj.is_null() {
                        unsafe {
                            (lib.fns.FPDFPath_BezierTo)(
                                obj,
                                cx + rad,
                                cy + k,
                                cx + k,
                                cy + rad,
                                cx,
                                cy + rad,
                            );
                            (lib.fns.FPDFPath_BezierTo)(
                                obj,
                                cx - k,
                                cy + rad,
                                cx - rad,
                                cy + k,
                                cx - rad,
                                cy,
                            );
                            (lib.fns.FPDFPath_BezierTo)(
                                obj,
                                cx - rad,
                                cy - k,
                                cx - k,
                                cy - rad,
                                cx,
                                cy - rad,
                            );
                            (lib.fns.FPDFPath_BezierTo)(
                                obj,
                                cx + k,
                                cy - rad,
                                cx + rad,
                                cy - k,
                                cx + rad,
                                cy,
                            );
                            (lib.fns.FPDFPath_Close)(obj);
                            (lib.fns.FPDFPageObj_SetFillColor)(
                                obj,
                                color[0].into(),
                                color[1].into(),
                                color[2].into(),
                                255,
                            );
                            (lib.fns.FPDFPath_SetDrawMode)(obj, FPDF_FILLMODE_WINDING, 0);
                            (lib.fns.FPDFPageObj_TransformF)(obj, &upright);
                            (lib.fns.FPDFPage_InsertObject)(page, obj);
                        }
                    }
                }
            }
            unsafe {
                (lib.fns.FPDFPage_GenerateContent)(page);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok((
                "Mark Checkbox".to_string(),
                InvalidationScope::SinglePage(*page_idx),
            ))
        }

        DocumentCommand::ClearCheckmark {
            page: page_idx,
            rect,
        } => {
            let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            clear_inner_marks(lib, page, rect_to_pdf(&frame, *rect), clearing);
            remove_mark_annots(lib, page, &frame, *rect);
            unsafe {
                (lib.fns.FPDFPage_GenerateContent)(page);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok((
                "Clear Mark".to_string(),
                InvalidationScope::SinglePage(*page_idx),
            ))
        }

        DocumentCommand::EditCellText {
            page: page_idx,
            rect,
            new_text,
            font_size_pt,
            color,
            clear_existing,
            clear_rect,
        } => {
            let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let (l, b, r, t) = rect_to_pdf(&frame, clear_rect.unwrap_or(*rect));

            // Replacing printed text keeps the look of the text it replaces.
            let mut style = None;
            if let Clearing::Done(look) = clearing {
                style = look;
            } else if *clear_existing && !remove_text_annots(lib, page, (l, b, r, t)) {
                // Text from another app sits in an annotation; the page beneath stays as it is.
                let mut need_cover = false;
                for i in (0..unsafe { (lib.fns.FPDFPage_CountObjects)(page) }).rev() {
                    let obj = unsafe { (lib.fns.FPDFPage_GetObject)(page, i) };
                    if obj.is_null() {
                        continue;
                    }
                    let touch = touches_text(lib, obj, (l, b, r, t));
                    if touch == Touch::None {
                        continue;
                    }
                    style = style.or_else(|| printed_style(lib, obj));
                    if touch == Touch::Inside && matches!(clearing, Clearing::Delete) {
                        unsafe {
                            if (lib.fns.FPDFPage_RemoveObject)(page, obj) != 0 {
                                (lib.fns.FPDFPageObj_Destroy)(obj);
                            }
                        }
                    } else {
                        need_cover = true;
                    }
                }
                // Text inside a nested drawing is not among the page's own objects.
                if need_cover || matches!(clearing, Clearing::Cover) {
                    cover_area(lib, page, (l, b, r, t), 1.5);
                }
            }
            let PrintedStyle { ink, bold } =
                style.unwrap_or(PrintedStyle { ink: [color[0], color[1], color[2]], bold: false });

            let (l, b, r, t) = frame.upright_rect(*rect);
            if !new_text.trim().is_empty() {
                let fitted = fit_text(new_text, r - l, t - b, *font_size_pt);
                let size = fitted.size;
                let font_name = CString::new(if bold { "Helvetica-Bold" } else { "Helvetica" })
                    .expect("valid font");
                let start_y = t - fitted.first_line_center - size * BASELINE_DROP;

                for (li, line) in fitted.lines.iter().enumerate() {
                    if line.is_empty() {
                        continue;
                    }
                    let obj =
                        unsafe { (lib.fns.FPDFPageObj_NewTextObj)(doc, font_name.as_ptr(), size) };
                    if obj.is_null() {
                        continue;
                    }
                    let wide = encode_utf16le_nul(line);
                    if unsafe { (lib.fns.FPDFText_SetText)(obj, wide.as_ptr()) } == 0 {
                        unsafe { (lib.fns.FPDFPageObj_Destroy)(obj) };
                        continue;
                    }
                    let matrix = upright_at(&frame, l + FILL_INSET_PT, start_y - li as f32 * size * FILL_LINE_HEIGHT);
                    unsafe {
                        (lib.fns.FPDFPageObj_SetFillColor)(
                            obj,
                            ink[0].into(),
                            ink[1].into(),
                            ink[2].into(),
                            255,
                        );
                        (lib.fns.FPDFPageObj_TransformF)(obj, &matrix);
                        if (lib.fns.FPDFPage_InsertObject)(page, obj) == 0 {
                            (lib.fns.FPDFPageObj_Destroy)(obj);
                        }
                    }
                }
            }

            unsafe {
                (lib.fns.FPDFPage_GenerateContent)(page);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok((
                "Edit Cell".to_string(),
                InvalidationScope::SinglePage(*page_idx),
            ))
        }

        DocumentCommand::EditCombText {
            page: page_idx,
            cell_rects,
            new_text,
            font_size_pt,
            color,
            clear_existing,
        } => {
            if cell_rects.is_empty() {
                return Err(EngineError::Edit("comb field has no slots".to_string()));
            }
            let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let mut union = cell_rects[0];
            for &cr in &cell_rects[1..] {
                union = union.union(cr);
            }
            let (ul, ub, ur, ut) = rect_to_pdf(&frame, union);

            // Text from another app sits in an annotation; the page beneath stays as it is.
            if *clear_existing
                && !matches!(clearing, Clearing::Done(_))
                && !remove_text_annots(lib, page, (ul, ub, ur, ut))
            {
                let mut need_cover = matches!(clearing, Clearing::Cover);
                for i in (0..unsafe { (lib.fns.FPDFPage_CountObjects)(page) }).rev() {
                    let obj = unsafe { (lib.fns.FPDFPage_GetObject)(page, i) };
                    if obj.is_null() || need_cover && matches!(clearing, Clearing::Cover) {
                        continue;
                    }
                    match touches_text(lib, obj, (ul, ub, ur, ut)) {
                        Touch::None => {}
                        Touch::Partly => need_cover = true,
                        Touch::Inside => unsafe {
                            if (lib.fns.FPDFPage_RemoveObject)(page, obj) != 0 {
                                (lib.fns.FPDFPageObj_Destroy)(obj);
                            }
                        },
                    }
                }
                if need_cover {
                    for &cell in cell_rects {
                        cover_area(lib, page, rect_to_pdf(&frame, cell), 1.2);
                    }
                }
            }

            let chars = comb_characters(new_text, cell_rects.len());
            let font_name = CString::new("Helvetica").expect("valid font");
            for (idx, ch) in chars.into_iter().enumerate() {
                if ch == ' ' {
                    continue;
                }
                let Some(&cr) = cell_rects.get(idx) else {
                    break;
                };
                let (l, b, r, t) = frame.upright_rect(cr);
                let size = comb_font_size(*font_size_pt, r - l, t - b);
                let obj =
                    unsafe { (lib.fns.FPDFPageObj_NewTextObj)(doc, font_name.as_ptr(), size) };
                if obj.is_null() {
                    continue;
                }
                let s = ch.to_string();
                let wide = encode_utf16le_nul(&s);
                if unsafe { (lib.fns.FPDFText_SetText)(obj, wide.as_ptr()) } == 0 {
                    unsafe { (lib.fns.FPDFPageObj_Destroy)(obj) };
                    continue;
                }
                let (mut ol, mut ob, mut or, mut ot) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
                let ok_bounds = unsafe {
                    (lib.fns.FPDFPageObj_GetBounds)(obj, &mut ol, &mut ob, &mut or, &mut ot)
                } != 0
                    && or > ol;
                // Centre each character in its slot, but keep all of them on one baseline.
                let half_w = if ok_bounds { (ol + or) * 0.5 } else { size * 0.26 };
                let e = (l + r) * 0.5 - half_w;
                let f = (b + t) * 0.5 - size * BASELINE_DROP;
                let matrix = upright_at(&frame, e, f);
                unsafe {
                    (lib.fns.FPDFPageObj_SetFillColor)(
                        obj,
                        color[0].into(),
                        color[1].into(),
                        color[2].into(),
                        255,
                    );
                    (lib.fns.FPDFPageObj_TransformF)(obj, &matrix);
                    if (lib.fns.FPDFPage_InsertObject)(page, obj) == 0 {
                        (lib.fns.FPDFPageObj_Destroy)(obj);
                    }
                }
            }

            unsafe {
                (lib.fns.FPDFPage_GenerateContent)(page);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok((
                "Fill Comb Field".to_string(),
                InvalidationScope::SinglePage(*page_idx),
            ))
        }

        DocumentCommand::ReplaceWith { .. } => Err(EngineError::Edit(
            "ReplaceWith must run via PdfiumDocumentSession::apply_command".to_string(),
        )),
        DocumentCommand::ApplyOcrLayer { .. } => Err(EngineError::Edit(
            "ApplyOcrLayer must run via PdfiumDocumentSession::apply_command".to_string(),
        )),

        DocumentCommand::MovePages { pages, drop_slot } => {
            let total = page_sizes.len() as u32;
            let Some((indices, dest)) = compute_move_pages_dest(total, pages, *drop_slot) else {
                return Ok(("Reorder Pages".to_string(), InvalidationScope::AllPages));
            };
            let ok = unsafe {
                (lib.fns.FPDF_MovePages)(doc, indices.as_ptr(), indices.len() as c_ulong, dest)
            };
            if ok == 0 {
                return Err(EngineError::Edit("failed to reorder pages".to_string()));
            }
            refresh_page_sizes(lib, doc, page_sizes);
            Ok((
                format!("Move {} Page(s)", indices.len()),
                InvalidationScope::AllPages,
            ))
        }

        DocumentCommand::RotatePages {
            pages,
            quarter_turns_cw,
        } => {
            let targets = dedup_valid_pages(pages, page_sizes.len());
            if targets.is_empty() {
                return Err(EngineError::Edit("no valid pages selected to rotate".to_string()));
            }
            for p in &targets {
                let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, p.0 as c_int) };
                if !page.is_null() {
                    let cur = unsafe { (lib.fns.FPDFPage_GetRotation)(page) };
                    let next = (cur + (*quarter_turns_cw as c_int)).rem_euclid(4);
                    unsafe {
                        (lib.fns.FPDFPage_SetRotation)(page, next);
                        (lib.fns.FPDF_ClosePage)(page);
                    }
                }
            }
            refresh_page_sizes(lib, doc, page_sizes);
            Ok((
                format!("Rotate {} Page(s)", targets.len()),
                InvalidationScope::AllPages,
            ))
        }

        DocumentCommand::DeletePages { pages } => {
            let mut targets = dedup_valid_pages(pages, page_sizes.len());
            if targets.is_empty() {
                return Err(EngineError::Edit("no valid pages selected to delete".to_string()));
            }
            if targets.len() >= page_sizes.len() {
                return Err(EngineError::Edit(
                    "Cannot delete all pages from a document.".to_string(),
                ));
            }
            targets.sort_by_key(|a| std::cmp::Reverse(a.0));
            for p in &targets {
                unsafe { (lib.fns.FPDFPage_Delete)(doc, p.0 as c_int) };
            }
            refresh_page_sizes(lib, doc, page_sizes);
            Ok((
                format!("Delete {} Page(s)", targets.len()),
                InvalidationScope::AllPages,
            ))
        }

        DocumentCommand::DuplicatePages { pages } => {
            let targets = dedup_valid_pages(pages, page_sizes.len());
            if targets.is_empty() {
                return Err(EngineError::Edit(
                    "no valid pages selected to duplicate".to_string(),
                ));
            }
            let src_bytes = save_doc_to_bytes(lib, doc)?;
            let src_doc = unsafe {
                (lib.fns.FPDF_LoadMemDocument64)(
                    src_bytes.as_ptr().cast(),
                    src_bytes.len(),
                    std::ptr::null(),
                )
            };
            if src_doc.is_null() {
                return Err(EngineError::Edit("failed to snapshot document for duplicate".into()));
            }
            let indices: Vec<c_int> = targets.iter().map(|p| p.0 as c_int).collect();
            let insert_at = targets
                .last()
                .map_or(page_sizes.len() as c_int, |p| (p.0 as c_int) + 1);
            let ok = unsafe {
                (lib.fns.FPDF_ImportPagesByIndex)(
                    doc,
                    src_doc,
                    indices.as_ptr(),
                    indices.len() as c_ulong,
                    insert_at,
                )
            };
            unsafe { (lib.fns.FPDF_CloseDocument)(src_doc) };
            if ok == 0 {
                return Err(EngineError::Edit("failed to duplicate selected pages".into()));
            }
            refresh_page_sizes(lib, doc, page_sizes);
            Ok((
                format!("Duplicate {} Page(s)", targets.len()),
                InvalidationScope::AllPages,
            ))
        }

        DocumentCommand::AutoCropPages {
            pages,
            mode,
            padding_pt,
        } => {
            let targets = dedup_valid_pages(pages, page_sizes.len());
            if targets.is_empty() {
                return Err(EngineError::Edit("no valid pages selected to crop".to_string()));
            }
            let mut detected: Vec<(PageIndex, PageSize, Option<PageRect>)> =
                Vec::with_capacity(targets.len());
            for &p in &targets {
                let sz = page_sizes[p.as_usize()];
                let long_edge = sz.width_pt.max(sz.height_pt).max(1.0);
                let scale = (2.0_f32).min(1600.0 / long_edge).max(1.0);
                let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, p.0 as c_int) };
                if page.is_null() {
                    detected.push((p, sz, None));
                    continue;
                }
                let rect = crate::render::render_page_content(lib, page, sz, scale)
                    .and_then(|(bgra, w, h)| {
                        detect_content_bounds_bgra(&bgra, w, h, sz, *padding_pt)
                    });
                unsafe { (lib.fns.FPDF_ClosePage)(page) };
                detected.push((p, sz, rect));
            }

            let mut cropped = 0usize;
            if *mode == AutoCropMode::UniformAcrossPages {
                // Compute median dimensions so matching pages share one uniform crop box;
                // outlier-sized pages fall back to their own detected box.
                let mut widths: Vec<f32> = detected.iter().map(|(_, s, _)| s.width_pt).collect();
                let mut heights: Vec<f32> = detected.iter().map(|(_, s, _)| s.height_pt).collect();
                widths.sort_by(f32::total_cmp);
                heights.sort_by(f32::total_cmp);
                let med_w = widths[widths.len() / 2];
                let med_h = heights[heights.len() / 2];
                let matching_rects: Vec<Option<PageRect>> = detected
                    .iter()
                    .filter(|(_, s, _)| {
                        (s.width_pt - med_w).abs() <= med_w * 0.05
                            && (s.height_pt - med_h).abs() <= med_h * 0.05
                    })
                    .map(|(_, _, r)| *r)
                    .collect();
                let uniform_rect =
                    union_content_bounds(&matching_rects, PageSize::new(med_w, med_h));

                for (p, sz, own_rect) in detected {
                    let is_matching = (sz.width_pt - med_w).abs() <= med_w * 0.05
                        && (sz.height_pt - med_h).abs() <= med_h * 0.05;
                    let chosen = if is_matching { uniform_rect } else { own_rect };
                    let Some(crop_r) = chosen else {
                        continue;
                    };
                    if crop_r.width >= sz.width_pt - 1.0 && crop_r.height >= sz.height_pt - 1.0 {
                        continue;
                    }
                    let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, p.0 as c_int) };
                    if !page.is_null() {
                        if apply_display_crop_rect(lib, page, sz, crop_r) {
                            cropped += 1;
                        }
                        unsafe { (lib.fns.FPDF_ClosePage)(page) };
                    }
                }
            } else {
                for (p, sz, own_rect) in detected {
                    let Some(crop_r) = own_rect else {
                        continue;
                    };
                    if crop_r.width >= sz.width_pt - 1.0 && crop_r.height >= sz.height_pt - 1.0 {
                        continue;
                    }
                    let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, p.0 as c_int) };
                    if !page.is_null() {
                        if apply_display_crop_rect(lib, page, sz, crop_r) {
                            cropped += 1;
                        }
                        unsafe { (lib.fns.FPDF_ClosePage)(page) };
                    }
                }
            }

            if cropped == 0 {
                return Err(EngineError::Edit(
                    "No extra margins detected to crop.".to_string(),
                ));
            }
            refresh_page_sizes(lib, doc, page_sizes);
            Ok((
                format!("Auto-Crop {cropped} Page(s)"),
                InvalidationScope::AllPages,
            ))
        }

        DocumentCommand::CropPagesMargins { pages, margins } => {
            let targets = dedup_valid_pages(pages, page_sizes.len());
            if targets.is_empty() {
                return Err(EngineError::Edit("no valid pages selected to crop".to_string()));
            }
            let mut cropped = 0usize;
            for p in targets {
                let sz = page_sizes[p.as_usize()];
                let cw = sz.width_pt - margins.left_pt - margins.right_pt;
                let ch = sz.height_pt - margins.top_pt - margins.bottom_pt;
                if cw < 36.0 || ch < 36.0 {
                    continue;
                }
                let crop_r = PageRect::new(margins.left_pt, margins.top_pt, cw, ch);
                let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, p.0 as c_int) };
                if !page.is_null() {
                    if apply_display_crop_rect(lib, page, sz, crop_r) {
                        cropped += 1;
                    }
                    unsafe { (lib.fns.FPDF_ClosePage)(page) };
                }
            }
            if cropped == 0 {
                return Err(EngineError::Edit(
                    "Margins are too large for the selected page size.".to_string(),
                ));
            }
            refresh_page_sizes(lib, doc, page_sizes);
            Ok((
                format!("Crop {cropped} Page(s)"),
                InvalidationScope::AllPages,
            ))
        }

        DocumentCommand::ResetCropPages { pages } => {
            let targets = dedup_valid_pages(pages, page_sizes.len());
            if targets.is_empty() {
                return Err(EngineError::Edit("no valid pages selected".to_string()));
            }
            for p in &targets {
                let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, p.0 as c_int) };
                if !page.is_null() {
                    let (mut ml, mut mb, mut mr, mut mt) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
                    if unsafe {
                        (lib.fns.FPDFPage_GetMediaBox)(page, &mut ml, &mut mb, &mut mr, &mut mt)
                    } != 0
                    {
                        unsafe {
                            (lib.fns.FPDFPage_SetCropBox)(page, ml, mb, mr, mt);
                        }
                    }
                    unsafe { (lib.fns.FPDF_ClosePage)(page) };
                }
            }
            refresh_page_sizes(lib, doc, page_sizes);
            Ok((
                format!("Reset Crop on {} Page(s)", targets.len()),
                InvalidationScope::AllPages,
            ))
        }

        DocumentCommand::RedactRegions { regions } => {
            let _ = regions;
            Err(EngineError::Edit("redaction is applied by the document session".to_string()))
        }
        DocumentCommand::PutControls { .. }
        | DocumentCommand::ChangeControl { .. }
        | DocumentCommand::RemoveControl { .. }
        | DocumentCommand::ClearForm => {
            Err(EngineError::Edit("fields are changed by the document session".to_string()))
        }
    }
}

fn dedup_valid_pages(pages: &[PageIndex], page_count: usize) -> Vec<PageIndex> {
    let mut set = std::collections::BTreeSet::new();
    for &p in pages {
        if p.as_usize() < page_count {
            set.insert(p.0);
        }
    }
    set.into_iter().map(PageIndex::new).collect()
}

fn get_current_pdf_box(
    lib: &PdfiumLib,
    page: FPDF_PAGE,
    fallback: PageSize,
) -> (f32, f32, f32, f32) {
    let (mut l, mut b, mut r, mut t) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
    let ok_crop = unsafe { (lib.fns.FPDFPage_GetCropBox)(page, &mut l, &mut b, &mut r, &mut t) };
    if ok_crop != 0 && (r - l).abs() > 1.0 && (t - b).abs() > 1.0 {
        return (l.min(r), b.min(t), l.max(r), b.max(t));
    }
    let ok_media = unsafe { (lib.fns.FPDFPage_GetMediaBox)(page, &mut l, &mut b, &mut r, &mut t) };
    if ok_media != 0 && (r - l).abs() > 1.0 && (t - b).abs() > 1.0 {
        return (l.min(r), b.min(t), l.max(r), b.max(t));
    }
    (0.0, 0.0, fallback.width_pt, fallback.height_pt)
}

fn apply_display_crop_rect(
    lib: &PdfiumLib,
    page: FPDF_PAGE,
    display_size: PageSize,
    crop_display_rect: PageRect,
) -> bool {
    let rot_raw = unsafe { (lib.fns.FPDFPage_GetRotation)(page) }.rem_euclid(4) as u8;
    let rot = PageRotation::from_u8(rot_raw);
    let (cur_l, cur_b, cur_r, cur_t) = get_current_pdf_box(lib, page, display_size);
    let orig_size = PageSize::new((cur_r - cur_l).max(1.0), (cur_t - cur_b).max(1.0));
    let unrot = unrotate_page_rect(crop_display_rect, orig_size, rot);

    let new_l = (cur_l + unrot.x).clamp(cur_l, cur_r);
    let new_r = (cur_l + unrot.right()).clamp(new_l, cur_r);
    let new_t = (cur_t - unrot.y).clamp(cur_b, cur_t);
    let new_b = (cur_t - unrot.bottom()).clamp(cur_b, new_t);
    if (new_r - new_l) < 36.0 || (new_t - new_b) < 36.0 {
        return false;
    }
    unsafe { (lib.fns.FPDFPage_SetCropBox)(page, new_l, new_b, new_r, new_t) };
    true
}

/// Embed invisible, word-aligned searchable PDF text layers onto the given pages.
/// Returns the total number of embedded words. Caller must hold `lib.api_lock`.
pub fn embed_ocr_text_layers(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    page_sizes: &[PageSize],
    pages: &[(PageIndex, crate::ocr::OcrPageResult)],
) -> Result<usize, EngineError> {
    let font_name = CString::new("Helvetica").expect("valid font");
    let mut total_words = 0usize;

    for (page_idx, ocr_res) in pages {
        if ocr_res.words.is_empty() {
            continue;
        }
        let (page, _, frame) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
        let mut page_words = 0usize;

        for word in &ocr_res.words {
            let trimmed = word.text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let font_size = (word.rect.height * 0.85).clamp(5.0, 96.0);
            let obj = unsafe { (lib.fns.FPDFPageObj_NewTextObj)(doc, font_name.as_ptr(), font_size) };
            if obj.is_null() {
                continue;
            }
            let wide = encode_utf16le_nul(trimmed);
            if unsafe { (lib.fns.FPDFText_SetText)(obj, wide.as_ptr()) } == 0 {
                unsafe { (lib.fns.FPDFPageObj_Destroy)(obj) };
                continue;
            }
            unsafe {
                let _ = (lib.fns.FPDFTextObj_SetTextRenderMode)(obj, FPDF_TEXTRENDERMODE_INVISIBLE);
            }

            let (mut ol, mut ob, mut or, mut ot) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
            let has_bounds = unsafe {
                (lib.fns.FPDFPageObj_GetBounds)(obj, &mut ol, &mut ob, &mut or, &mut ot)
            } != 0
                && or > ol;
            let nat_w = if has_bounds { (or - ol).max(0.5) } else { word.rect.width.max(0.5) };
            let sx = (word.rect.width / nat_w).clamp(0.25, 4.0);
            let (left, bottom, _, top) = frame.upright_rect(word.rect);
            let baseline_y = bottom + (top - bottom) * 0.16;
            let mut matrix = upright_at(&frame, left - if has_bounds { ol * sx } else { 0.0 }, baseline_y);
            matrix.a *= sx;
            matrix.b *= sx;
            unsafe {
                (lib.fns.FPDFPageObj_TransformF)(obj, &matrix);
                if (lib.fns.FPDFPage_InsertObject)(page, obj) != 0 {
                    page_words += 1;
                } else {
                    (lib.fns.FPDFPageObj_Destroy)(obj);
                }
            }
        }

        if page_words > 0 {
            unsafe { (lib.fns.FPDFPage_GenerateContent)(page) };
            total_words += page_words;
        }
        unsafe { (lib.fns.FPDF_ClosePage)(page) };
    }

    Ok(total_words)
}

fn clear_inner_marks(lib: &PdfiumLib, page: FPDF_PAGE, area: (f32, f32, f32, f32), clearing: Clearing) {
    let delete = !matches!(clearing, Clearing::Cover);
    if visit_inner_marks(lib, page, area, delete) > 0 && !delete {
        cover_area(lib, page, area, 1.2);
    }
}

/// Count the drawn marks inside a box, and delete them if asked to.
fn visit_inner_marks(lib: &PdfiumLib, page: FPDF_PAGE, (l, b, r, t): (f32, f32, f32, f32), delete: bool) -> usize {
    let bw = (r - l).max(1.0);
    let bh = (t - b).max(1.0);
    let mut removed = 0usize;
    let obj_count = unsafe { (lib.fns.FPDFPage_CountObjects)(page) };
    for i in (0..obj_count).rev() {
        let obj = unsafe { (lib.fns.FPDFPage_GetObject)(page, i) };
        if obj.is_null() {
            continue;
        }
        if unsafe { (lib.fns.FPDFPageObj_GetType)(obj) } != FPDF_PAGEOBJ_PATH {
            continue;
        }
        // Use transformed vertex bounds rather than stroke-inflated GetBounds so mitered
        // tick marks and diagonal crosses inside the box are cleanly replaced/cleared
        // without touching the outer checkbox border.
        let seg_count = unsafe { (lib.fns.FPDFPath_CountSegments)(obj) }.max(0);
        if seg_count <= 0 {
            continue;
        }
        let mut m = FS_MATRIX {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: 0.0,
            f: 0.0,
        };
        let _ = unsafe { (lib.fns.FPDFPageObj_GetMatrix)(obj, &mut m) };
        let (mut vl, mut vb, mut vr, mut vt) = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        for si in 0..seg_count {
            let seg = unsafe { (lib.fns.FPDFPath_GetPathSegment)(obj, si) };
            if seg.is_null() {
                continue;
            }
            let (mut px, mut py) = (0.0_f32, 0.0_f32);
            if unsafe { (lib.fns.FPDFPathSegment_GetPoint)(seg, &mut px, &mut py) } != 0 {
                let wx = m.a * px + m.c * py + m.e;
                let wy = m.b * px + m.d * py + m.f;
                vl = vl.min(wx);
                vb = vb.min(wy);
                vr = vr.max(wx);
                vt = vt.max(wy);
            }
        }
        if !vl.is_finite() {
            continue;
        }
        let fits_inside = vl >= l - 0.5 && vr <= r + 0.5 && vb >= b - 0.5 && vt <= t + 0.5;
        let vw = vr - vl;
        let vh = vt - vb;
        let strictly_smaller = vw <= bw * 0.88 && vh <= bh * 0.88;
        if fits_inside
            && strictly_smaller
            && (!delete || unsafe { (lib.fns.FPDFPage_RemoveObject)(page, obj) } != 0)
        {
            if delete {
                unsafe { (lib.fns.FPDFPageObj_Destroy)(obj) };
            }
            removed += 1;
        }
    }
    removed
}

/// Delete annotations of the given kinds whose PDF-space rect satisfies `hit`.
fn remove_annots(
    lib: &PdfiumLib,
    page: FPDF_PAGE,
    subtypes: &[c_int],
    mut hit: impl FnMut(&FS_RECTF) -> bool,
) -> bool {
    let mut removed = false;
    let count = unsafe { (lib.fns.FPDFPage_GetAnnotCount)(page) }.max(0);
    for i in (0..count).rev() {
        let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, i) };
        if annot.is_null() {
            continue;
        }
        let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
        let matches = subtypes.contains(&unsafe { (lib.fns.FPDFAnnot_GetSubtype)(annot) })
            && unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut r) } != 0
            && !signature::is_drawing(lib, annot)
            && hit(&r);
        unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
        if matches {
            removed |= unsafe { (lib.fns.FPDFPage_RemoveAnnot)(page, i) } != 0;
        }
    }
    removed
}

/// Delete text annotations centred inside the area.
fn remove_text_annots(lib: &PdfiumLib, page: FPDF_PAGE, area: (f32, f32, f32, f32)) -> bool {
    remove_annots(lib, page, &[FPDF_ANNOT_FREETEXT], |a| is_centred_in(a, area))
}

fn is_centred_in(a: &FS_RECTF, (l, b, r, t): (f32, f32, f32, f32)) -> bool {
    let (cx, cy) = ((a.left + a.right) * 0.5, (a.bottom + a.top) * 0.5);
    cx >= l && cx <= r && cy >= b && cy <= t
}

/// Delete tick-sized stamps and ink belonging to a checkbox. A hand-drawn tick often
/// spills into the box above or below; it belongs to the one it covers most.
fn remove_mark_annots(lib: &PdfiumLib, page: FPDF_PAGE, frame: &PageFrame, r: PageRect) -> bool {
    remove_annots(lib, page, &[FPDF_ANNOT_STAMP, FPDF_ANNOT_INK], |a| {
        let a = frame.rect_from_pdf([a.left, a.bottom, a.right, a.top]);
        let width = (a.right().min(r.right()) - a.x.max(r.x)).max(0.0);
        let covered = |shift: f32| width * (a.bottom().min(r.bottom() + shift) - a.y.max(r.y + shift)).max(0.0);
        let row = r.height * 1.2;
        a.width.max(a.height) <= crate::form::MAX_MARK_PT
            && covered(0.0) >= r.width * r.height * 0.3
            && covered(0.0) >= covered(row).max(covered(-row))
    })
}

fn is_bold_text(lib: &PdfiumLib, text_obj: FPDF_PAGEOBJECT) -> bool {
    let font = unsafe { (lib.fns.FPDFTextObj_GetFont)(text_obj) };
    if font.is_null() {
        return false;
    }
    if unsafe { (lib.fns.FPDFFont_GetWeight)(font) } >= 600 {
        return true;
    }
    // Many fonts carry no weight, so fall back to the name.
    let mut name = [0_u8; 128];
    unsafe { (lib.fns.FPDFFont_GetBaseFontName)(font, name.as_mut_ptr().cast(), name.len()) };
    let end = name.iter().position(|b| *b == 0).unwrap_or(0);
    String::from_utf8_lossy(&name[..end]).to_ascii_lowercase().contains("bold")
}

#[repr(C)]
struct VecFileWrite {
    base: FPDF_FILEWRITE,
    buf: Vec<u8>,
}

unsafe extern "C" fn write_block_to_vec(
    self_ptr: *mut FPDF_FILEWRITE,
    data: *const c_void,
    size: c_ulong,
) -> c_int {
    if self_ptr.is_null() || data.is_null() {
        return 0;
    }
    let writer = unsafe { &mut *(self_ptr as *mut VecFileWrite) };
    let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) };
    writer.buf.extend_from_slice(bytes);
    1
}

/// Serialize an open PDFium document into bytes. Caller must hold `lib.api_lock`.
pub fn save_doc_to_bytes(lib: &PdfiumLib, doc: FPDF_DOCUMENT) -> Result<Vec<u8>, EngineError> {
    let mut writer = VecFileWrite {
        base: FPDF_FILEWRITE {
            version: 1,
            WriteBlock: Some(write_block_to_vec),
        },
        buf: Vec::with_capacity(64 * 1024),
    };
    let ok = unsafe { (lib.fns.FPDF_SaveAsCopy)(doc, &mut writer.base, FPDF_NO_INCREMENTAL) };
    if ok == 0 || writer.buf.is_empty() {
        return Err(EngineError::Edit("PDFium failed to serialize document".to_string()));
    }
    Ok(writer.buf)
}

/// Put `bytes` at `dest` in one step, so that a crash leaves either the old file or the new one.
/// A file that was there passes on its tags, permissions and creation date.
pub fn atomic_write_bytes(bytes: &[u8], dest: &Path) -> Result<(), EngineError> {
    // Through a link, rather than in its place.
    let dest = &fs::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
    let old = fs::metadata(dest).ok();
    let is_locked = |m: &fs::Metadata| m.st_flags() & (libc::UF_IMMUTABLE | libc::SF_IMMUTABLE) != 0;
    if old.as_ref().is_some_and(|m| m.permissions().readonly() || is_locked(m)) {
        let name = dest.file_name().unwrap_or_default().to_string_lossy();
        return Err(EngineError::Edit(format!(
            "“{name}” is read-only. Use Save As to keep your changes in another file."
        )));
    }
    replace_file(bytes, dest, |temporary, file| {
        if old.is_none() {
            file.set_permissions(fs::Permissions::from_mode(0o644))?;
        }
        if let Some(old) = &old {
            take_over_details(dest, temporary);
            let times = fs::FileTimes::new().set_modified(SystemTime::now());
            file.set_times(match old.created() {
                Ok(created) => times.set_created(created),
                Err(_) => times,
            })?;
        }
        file.sync_all()
    })
}

/// Write a copy for Oxie's own use, which only this user can read.
pub fn write_working_copy(bytes: &[u8], dest: &Path) -> Result<(), EngineError> {
    replace_file(bytes, dest, |_, file| file.set_permissions(fs::Permissions::from_mode(0o600)))
}

fn replace_file(
    bytes: &[u8],
    dest: &Path,
    finish: impl FnOnce(&Path, &File) -> std::io::Result<()>,
) -> Result<(), EngineError> {
    let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    // The clock alone is not enough: two files can be written in the same microsecond.
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let temporary = parent.join(format!(".oxie-tmp-{}-{nanos}-{count}", std::process::id()));
    let written = (|| {
        // Closed to others until it is known who may read it.
        let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
        file.write_all(bytes)?;
        finish(&temporary, &file)?;
        fs::rename(&temporary, dest)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    Ok(written?)
}

/// Finder's tags and comments, permissions and the like. What cannot be copied is left out.
fn take_over_details(from: &Path, to: &Path) {
    let path = |p: &Path| CString::new(p.as_os_str().as_bytes()).ok();
    if let (Some(from), Some(to)) = (path(from), path(to)) {
        let what = libc::COPYFILE_ACL | libc::COPYFILE_STAT | libc::COPYFILE_XATTR;
        // SAFETY: Both paths end in NUL and outlive the call.
        unsafe { libc::copyfile(from.as_ptr(), to.as_ptr(), std::ptr::null_mut(), what) };
    }
}

/// Crash-safe atomic write: validates `%PDF-` header, writes sibling temp file, fsyncs, and renames.
pub fn atomic_write_pdf(bytes: &[u8], dest: &Path) -> Result<(), EngineError> {
    if bytes.len() < 8 || !bytes.starts_with(b"%PDF-") {
        return Err(EngineError::Edit("refusing to write invalid PDF output".to_string()));
    }
    atomic_write_bytes(bytes, dest)
}

fn fitted_image_page_size(w_px: u32, h_px: u32) -> (f64, f64) {
    let (max_w, max_h) = if w_px >= h_px {
        (792.0_f64, 612.0_f64)
    } else {
        (612.0_f64, 792.0_f64)
    };
    let rw = w_px as f64;
    let rh = h_px as f64;
    let scale = (max_w / rw).min(max_h / rh);
    ((rw * scale).max(72.0), (rh * scale).max(72.0))
}

fn import_pdf_pages_into(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    source_path: &Path,
    page_indices: Option<&[u32]>,
    at_index: u32,
    page_sizes: &mut Vec<PageSize>,
) -> Result<u32, EngineError> {
    let src_bytes = fs::read(source_path)?;
    if src_bytes.is_empty() {
        return Err(EngineError::InvalidDocument("source PDF is empty".to_string()));
    }
    let src_doc = unsafe {
        (lib.fns.FPDF_LoadMemDocument64)(
            src_bytes.as_ptr().cast(),
            src_bytes.len(),
            std::ptr::null(),
        )
    };
    if src_doc.is_null() {
        return Err(EngineError::Edit(format!(
            "could not open source PDF: {}",
            source_path.display()
        )));
    }
    let src_count = unsafe { (lib.fns.FPDF_GetPageCount)(src_doc) }.max(0) as u32;
    let insert_at = (at_index as usize).min(page_sizes.len()) as c_int;
    let (ok, imported_count) = if let Some(idxs) = page_indices {
        if idxs.is_empty() {
            unsafe { (lib.fns.FPDF_CloseDocument)(src_doc) };
            return Err(EngineError::Edit("no source pages selected".to_string()));
        }
        let c_idxs: Vec<c_int> = idxs.iter().map(|&p| p as c_int).collect();
        let ok = unsafe {
            (lib.fns.FPDF_ImportPagesByIndex)(
                doc,
                src_doc,
                c_idxs.as_ptr(),
                c_idxs.len() as c_ulong,
                insert_at,
            )
        };
        (ok, c_idxs.len() as u32)
    } else {
        let ok = unsafe {
            (lib.fns.FPDF_ImportPagesByIndex)(doc, src_doc, std::ptr::null(), 0, insert_at)
        };
        (ok, src_count)
    };
    unsafe { (lib.fns.FPDF_CloseDocument)(src_doc) };
    if ok == 0 {
        return Err(EngineError::Edit(format!(
            "failed to import pages from {}",
            source_path.display()
        )));
    }
    refresh_page_sizes(lib, doc, page_sizes);
    Ok(imported_count)
}

/// Make a new PDF with the pages that `command` adds to it. Caller must hold `lib.api_lock`.
pub fn create_pdf(lib: &PdfiumLib, command: &DocumentCommand, dest: &Path) -> Result<(), EngineError> {
    let doc = unsafe { (lib.fns.FPDF_CreateNewDocument)() };
    if doc.is_null() {
        return Err(EngineError::Edit("A new PDF could not be made.".to_string()));
    }
    let mut sizes = Vec::new();
    let made = apply_command_to_doc(lib, doc, std::ptr::null_mut(), &mut sizes, command, Clearing::Delete)
        .and_then(|_| save_doc_to_bytes(lib, doc));
    unsafe { (lib.fns.FPDF_CloseDocument)(doc) };
    if sizes.is_empty() {
        return Err(EngineError::Edit("There is nothing to make a PDF of.".to_string()));
    }
    write_working_copy(&made?, dest)
}

/// Merge multiple PDF files in order into a single new PDF written atomically to `dest`.
/// Caller must hold `lib.api_lock`.
pub fn merge_pdf_files(
    lib: &PdfiumLib,
    sources: &[PathBuf],
    dest: &Path,
) -> Result<u32, EngineError> {
    if sources.len() < 2 {
        return Err(EngineError::Edit("select at least two PDF files to merge".to_string()));
    }
    let out_doc = unsafe { (lib.fns.FPDF_CreateNewDocument)() };
    if out_doc.is_null() {
        return Err(EngineError::Edit("failed to create merged PDF document".to_string()));
    }
    let mut page_sizes = Vec::new();
    let mut cursor = 0u32;
    for src in sources {
        match import_pdf_pages_into(lib, out_doc, src, None, cursor, &mut page_sizes) {
            Ok(added) => cursor += added,
            Err(e) => {
                unsafe { (lib.fns.FPDF_CloseDocument)(out_doc) };
                return Err(e);
            }
        }
    }
    let bytes = save_doc_to_bytes(lib, out_doc);
    unsafe { (lib.fns.FPDF_CloseDocument)(out_doc) };
    atomic_write_pdf(&bytes?, dest)?;
    Ok(cursor)
}

/// Split an open PDF document into multiple files in `dest_dir`.
/// Caller must hold `lib.api_lock`.
pub fn split_doc_into_files(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    groups: &[Vec<PageIndex>],
    dest_dir: &Path,
    base_name: &str,
) -> Result<Vec<PathBuf>, EngineError> {
    if groups.is_empty() {
        return Err(EngineError::Edit("no split page groups specified".to_string()));
    }
    fs::create_dir_all(dest_dir)?;
    let stem: String = base_name
        .trim_end_matches(".pdf")
        .trim_end_matches(".PDF")
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe_stem = if stem.trim().is_empty() {
        "Split"
    } else {
        stem.trim()
    };

    let mut written = Vec::with_capacity(groups.len());
    for (idx, group) in groups.iter().enumerate() {
        if group.is_empty() {
            continue;
        }
        let contiguous = group
            .windows(2)
            .all(|w| w[1].0 == w[0].0.saturating_add(1));
        let fname = if contiguous && group.len() == 1 {
            format!("{safe_stem}_p{}.pdf", group[0].0 + 1)
        } else if contiguous {
            format!(
                "{safe_stem}_p{}-{}.pdf",
                group[0].0 + 1,
                group[group.len() - 1].0 + 1
            )
        } else {
            format!("{safe_stem}_part{}.pdf", idx + 1)
        };
        let dest = dest_dir.join(fname);
        extract_pages_to_pdf(lib, doc, group, &dest)?;
        written.push(dest);
    }
    Ok(written)
}

/// Extract a list of pages from `doc` into a new standalone PDF written atomically to `dest`.
/// Caller must hold `lib.api_lock`.
pub fn extract_pages_to_pdf(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    pages: &[PageIndex],
    dest: &Path,
) -> Result<(), EngineError> {
    if pages.is_empty() {
        return Err(EngineError::Edit("no pages selected for extraction".to_string()));
    }
    let new_doc = unsafe { (lib.fns.FPDF_CreateNewDocument)() };
    if new_doc.is_null() {
        return Err(EngineError::Edit("failed to create output PDF document".to_string()));
    }
    let indices: Vec<c_int> = pages.iter().map(|p| p.0 as c_int).collect();
    let ok = unsafe {
        (lib.fns.FPDF_ImportPagesByIndex)(
            new_doc,
            doc,
            indices.as_ptr(),
            indices.len() as c_ulong,
            0,
        )
    };
    if ok == 0 {
        unsafe { (lib.fns.FPDF_CloseDocument)(new_doc) };
        return Err(EngineError::Edit("failed to copy pages into new PDF".to_string()));
    }
    let bytes = save_doc_to_bytes(lib, new_doc);
    unsafe { (lib.fns.FPDF_CloseDocument)(new_doc) };
    atomic_write_pdf(&bytes?, dest)
}
