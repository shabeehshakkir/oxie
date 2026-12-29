//! PDFium document mutation, annotation authoring, page organization, and atomic save helpers.

use std::ffi::{CString, c_int, c_ulong, c_void};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use oxie_core::{
    BASELINE_DROP, CheckStyle, DocumentCommand, EngineError, FILL_INSET_PT, FILL_LINE_HEIGHT,
    InvalidationScope, MarkupKind, PageIndex, PagePoint, PageRect, PageSize, comb_characters,
    comb_font_size, fit_text,
};

use crate::bindings::{
    FPDF_ANNOT_FLAG_PRINT, FPDF_ANNOT_FREETEXT, FPDF_ANNOT_STAMP, FPDF_ANNOT_HIGHLIGHT, FPDF_ANNOT_INK, FPDF_ANNOT_LINK, FPDF_ANNOT_WIDGET,
    FPDF_ANNOT_SQUARE, FPDF_ANNOT_STRIKEOUT, FPDF_ANNOT_TEXT, FPDF_ANNOT_UNDERLINE, FPDF_DOCUMENT,
    FPDF_FILEWRITE, FPDF_FILLMODE_NONE, FPDF_FILLMODE_WINDING, FPDF_FORMHANDLE,
    FPDF_NO_INCREMENTAL, FPDF_PAGE, FPDF_PAGEOBJ_PATH, FPDF_PAGEOBJ_TEXT, FPDF_PAGEOBJECT,
    FPDFANNOT_COLORTYPE_Color, FS_MATRIX,
    FS_POINTF, FS_QUADPOINTSF, FS_RECTF, FS_SIZEF, PdfiumLib, encode_utf16le_nul,
};
use crate::markup::{find_markup, recolor};
use crate::signature;

/// Returns `(origin_x, origin_y, box_height)` in PDF user space for mapping top-down
/// page-space coordinates back to PDF user space (handles non-zero `/CropBox`).
pub(crate) fn page_box_origin_and_height(
    lib: &PdfiumLib,
    page: FPDF_PAGE,
    page_size: PageSize,
) -> (f32, f32, f32) {
    let mut bbox = FS_RECTF {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    };
    if unsafe { (lib.fns.FPDF_GetPageBoundingBox)(page, &mut bbox) } != 0 {
        let h = (bbox.top - bbox.bottom).abs();
        if h > 0.1 {
            return (bbox.left.min(bbox.right), bbox.bottom.min(bbox.top), h);
        }
    }
    (0.0, 0.0, page_size.height_pt)
}

fn page_point_to_pdf(pt: PagePoint, ox: f32, oy: f32, box_h: f32) -> (f32, f32) {
    (pt.x + ox, (box_h - pt.y) + oy)
}

/// Returns `(left, bottom, right, top)` in PDF user space.
fn page_rect_to_pdf(r: PageRect, ox: f32, oy: f32, box_h: f32) -> (f32, f32, f32, f32) {
    let left = r.x + ox;
    let right = r.right() + ox;
    let top = (box_h - r.y) + oy;
    let bottom = (box_h - r.bottom()) + oy;
    (left.min(right), bottom.min(top), left.max(right), bottom.max(top))
}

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
) -> Result<(FPDF_PAGE, PageSize, f32, f32, f32), EngineError> {
    let size = page_sizes
        .get(page_index.as_usize())
        .copied()
        .ok_or(EngineError::PageOutOfRange(page_index.0))?;
    let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, page_index.0 as c_int) };
    if page.is_null() {
        return Err(EngineError::PageOutOfRange(page_index.0));
    }
    let (ox, oy, box_h) = page_box_origin_and_height(lib, page, size);
    Ok((page, size, ox, oy, box_h))
}

fn set_annot_contents(lib: &PdfiumLib, annot: *mut c_void, note: &str) {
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
pub fn apply_command_to_doc(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    form_handle: FPDF_FORMHANDLE,
    page_sizes: &mut Vec<PageSize>,
    cmd: &DocumentCommand,
) -> Result<(String, InvalidationScope), EngineError> {
    match cmd {
        DocumentCommand::AddMarkup {
            page: page_idx,
            kind,
            rects,
            color,
            note,
        } => {
            if rects.is_empty() {
                return Err(EngineError::Edit("no text selection to mark up".to_string()));
            }
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let subtype = match kind {
                MarkupKind::Highlight => FPDF_ANNOT_HIGHLIGHT,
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
                let (l, b, ri, t) = page_rect_to_pdf(*r, ox, oy, box_h);
                union_l = union_l.min(l);
                union_b = union_b.min(b);
                union_r = union_r.max(ri);
                union_t = union_t.max(t);
                // PDF spec 12.5.6.2 QuadPoints order: top-left, top-right, bottom-left, bottom-right.
                let quad = FS_QUADPOINTSF {
                    x1: l,
                    y1: t,
                    x2: ri,
                    y2: t,
                    x3: l,
                    y3: b,
                    x4: ri,
                    y4: b,
                };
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
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let (px, py) = page_point_to_pdf(*point, ox, oy, box_h);
            let annot = unsafe { (lib.fns.FPDFPage_CreateAnnot)(page, FPDF_ANNOT_TEXT) };
            if annot.is_null() {
                unsafe { (lib.fns.FPDF_ClosePage)(page) };
                return Err(EngineError::Edit("failed to create note annotation".to_string()));
            }
            let rect = FS_RECTF {
                left: px,
                bottom: py - 24.0,
                right: px + 24.0,
                top: py,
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
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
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

            for stroke in valid_strokes {
                let mut pts = Vec::with_capacity(stroke.len());
                for &p in stroke {
                    let (px, py) = page_point_to_pdf(p, ox, oy, box_h);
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
                (lib.fns.FPDFPage_CloseAnnot)(annot);
                (lib.fns.FPDF_ClosePage)(page);
            }
            Ok(("Draw Ink".to_string(), InvalidationScope::SinglePage(*page_idx)))
        }

        DocumentCommand::AddRect {
            page: page_idx,
            rect,
            stroke_color,
            fill_color,
            stroke_width_pt,
        } => {
            if rect.width < 2.0 || rect.height < 2.0 {
                return Err(EngineError::Edit("rectangle is too small".to_string()));
            }
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let (l, b, r, t) = page_rect_to_pdf(*rect, ox, oy, box_h);

            if let Some(fill) = fill_color {
                let obj = unsafe { (lib.fns.FPDFPageObj_CreateNewRect)(l, b, r - l, t - b) };
                if obj.is_null() {
                    unsafe { (lib.fns.FPDF_ClosePage)(page) };
                    return Err(EngineError::Edit("failed to create rectangle".to_string()));
                }
                let do_stroke = if stroke_color[3] > 0 && *stroke_width_pt > 0.0 {
                    1
                } else {
                    0
                };
                unsafe {
                    (lib.fns.FPDFPageObj_SetFillColor)(
                        obj,
                        fill[0].into(),
                        fill[1].into(),
                        fill[2].into(),
                        fill[3].into(),
                    );
                    (lib.fns.FPDFPageObj_SetStrokeColor)(
                        obj,
                        stroke_color[0].into(),
                        stroke_color[1].into(),
                        stroke_color[2].into(),
                        stroke_color[3].into(),
                    );
                    (lib.fns.FPDFPageObj_SetStrokeWidth)(obj, (*stroke_width_pt).max(0.5));
                    (lib.fns.FPDFPath_SetDrawMode)(obj, FPDF_FILLMODE_WINDING, do_stroke);
                    if (lib.fns.FPDFPage_InsertObject)(page, obj) == 0 {
                        (lib.fns.FPDFPageObj_Destroy)(obj);
                        (lib.fns.FPDF_ClosePage)(page);
                        return Err(EngineError::Edit("failed to insert rectangle".to_string()));
                    }
                    (lib.fns.FPDFPage_GenerateContent)(page);
                    (lib.fns.FPDF_ClosePage)(page);
                }
                Ok(("Add Redaction Box".to_string(), InvalidationScope::SinglePage(*page_idx)))
            } else {
                let annot = unsafe { (lib.fns.FPDFPage_CreateAnnot)(page, FPDF_ANNOT_SQUARE) };
                if annot.is_null() {
                    unsafe { (lib.fns.FPDF_ClosePage)(page) };
                    return Err(EngineError::Edit("failed to create box annotation".to_string()));
                }
                let fs_rect = FS_RECTF {
                    left: l,
                    bottom: b,
                    right: r,
                    top: t,
                };
                unsafe {
                    (lib.fns.FPDFAnnot_SetColor)(
                        annot,
                        FPDFANNOT_COLORTYPE_Color,
                        stroke_color[0].into(),
                        stroke_color[1].into(),
                        stroke_color[2].into(),
                        stroke_color[3].into(),
                    );
                    (lib.fns.FPDFAnnot_SetBorder)(annot, 0.0, 0.0, (*stroke_width_pt).max(1.0));
                    (lib.fns.FPDFAnnot_SetRect)(annot, &fs_rect);
                    (lib.fns.FPDFAnnot_SetFlags)(annot, FPDF_ANNOT_FLAG_PRINT);
                    (lib.fns.FPDFPage_CloseAnnot)(annot);
                    (lib.fns.FPDF_ClosePage)(page);
                }
                Ok(("Add Box".to_string(), InvalidationScope::SinglePage(*page_idx)))
            }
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
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let (base_x, base_y) = page_point_to_pdf(*point, ox, oy, box_h);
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
                let matrix = FS_MATRIX {
                    a: 1.0,
                    b: 0.0,
                    c: 0.0,
                    d: 1.0,
                    e: base_x,
                    f: base_y - (idx as f32) * size * 1.25 - size * 0.85,
                };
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
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let annot = find_markup(lib, page, (ox, oy, box_h), *kind, *bounds)
                .map(|i| unsafe { (lib.fns.FPDFPage_GetAnnot)(page, i) })
                .filter(|a| !a.is_null());
            if let Some(annot) = annot {
                let text = encode_utf16le_nul(note.trim());
                unsafe {
                    if let Some(color) = color {
                        recolor(lib, annot, *color);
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
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let removed = find_markup(lib, page, (ox, oy, box_h), *kind, *bounds)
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
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let (px, py) = page_point_to_pdf(*point, ox, oy, box_h);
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
                unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
                if ok == 0 {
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
            if !removed {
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
            let insert_at = (*at_index as usize).min(page_sizes.len()) as c_int;
            let ok = unsafe {
                (lib.fns.FPDF_ImportPagesByIndex)(doc, src_doc, std::ptr::null(), 0, insert_at)
            };
            unsafe { (lib.fns.FPDF_CloseDocument)(src_doc) };
            if ok == 0 {
                return Err(EngineError::Edit("failed to import pages from PDF".to_string()));
            }
            refresh_page_sizes(lib, doc, page_sizes);
            Ok(("Insert PDF Pages".to_string(), InvalidationScope::AllPages))
        }

        DocumentCommand::ToggleFormCheckbox {
            page: page_idx,
            annot_index,
        } => {
            if form_handle.is_null() {
                return Err(EngineError::Edit("form environment unavailable".to_string()));
            }
            let (page, _sz, _ox, _oy, _box_h) =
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
            let (page, _sz, _ox, _oy, _box_h) =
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
            let (page, _sz, _ox, _oy, _box_h) =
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
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let (l, b, r, t) = page_rect_to_pdf(*rect, ox, oy, box_h);
            let w = (r - l).max(4.0);
            let h = (t - b).max(4.0);

            // Replace any existing mark inside this box instead of stacking duplicates.
            remove_inner_mark_paths(lib, page, l, b, r, t);
            remove_mark_annots(lib, page, l, b, r, t);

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
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let (l, b, r, t) = page_rect_to_pdf(*rect, ox, oy, box_h);
            remove_inner_mark_paths(lib, page, l, b, r, t);
            remove_mark_annots(lib, page, l, b, r, t);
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
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let (l, b, r, t) = page_rect_to_pdf(clear_rect.unwrap_or(*rect), ox, oy, box_h);

            // Replacing printed text keeps the look of the text it replaces.
            let mut ink = [color[0], color[1], color[2]];
            let mut bold = false;
            let mut style_found = false;
            // Text from another app sits in an annotation; the page beneath stays as it is.
            let replaced_note = *clear_existing && remove_text_annots(lib, page, (l, b, r, t));
            if *clear_existing && !replaced_note {
                let mut need_mask = false;
                let obj_count = unsafe { (lib.fns.FPDFPage_CountObjects)(page) };
                for i in (0..obj_count).rev() {
                    let obj = unsafe { (lib.fns.FPDFPage_GetObject)(page, i) };
                    if obj.is_null() {
                        continue;
                    }
                    if unsafe { (lib.fns.FPDFPageObj_GetType)(obj) } != FPDF_PAGEOBJ_TEXT {
                        continue;
                    }
                    let (mut ol, mut ob, mut or, mut ot) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
                    if unsafe { (lib.fns.FPDFPageObj_GetBounds)(obj, &mut ol, &mut ob, &mut or, &mut ot) }
                        == 0
                    {
                        continue;
                    }
                    let inside = ol >= l - 2.0 && or <= r + 2.0 && ob >= b - 2.0 && ot <= t + 2.0;
                    let overlaps = or > l + 1.0 && ol < r - 1.0 && ot > b + 1.0 && ob < t - 1.0;
                    if (inside || overlaps) && !style_found {
                        let (mut cr, mut cg, mut cb, mut ca) = (0_u32, 0_u32, 0_u32, 0_u32);
                        unsafe {
                            if (lib.fns.FPDFPageObj_GetFillColor)(
                                obj, &mut cr, &mut cg, &mut cb, &mut ca,
                            ) != 0
                            {
                                ink = [cr as u8, cg as u8, cb as u8];
                                style_found = true;
                            }
                        }
                        bold = is_bold_text(lib, obj);
                    }
                    if inside {
                        unsafe {
                            if (lib.fns.FPDFPage_RemoveObject)(page, obj) != 0 {
                                (lib.fns.FPDFPageObj_Destroy)(obj);
                            }
                        }
                    } else if overlaps {
                        need_mask = true;
                    }
                }
                if need_mask {
                    let inset = 1.5_f32;
                    let mw = (r - l - inset * 2.0).max(2.0);
                    let mh = (t - b - inset * 2.0).max(2.0);
                    let mask = unsafe {
                        (lib.fns.FPDFPageObj_CreateNewRect)(l + inset, b + inset, mw, mh)
                    };
                    if !mask.is_null() {
                        unsafe {
                            (lib.fns.FPDFPageObj_SetFillColor)(mask, 255, 255, 255, 255);
                            (lib.fns.FPDFPath_SetDrawMode)(mask, FPDF_FILLMODE_WINDING, 0);
                            (lib.fns.FPDFPage_InsertObject)(page, mask);
                        }
                    }
                }
            }

            let (l, b, r, t) = page_rect_to_pdf(*rect, ox, oy, box_h);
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
                    let matrix = FS_MATRIX {
                        a: 1.0,
                        b: 0.0,
                        c: 0.0,
                        d: 1.0,
                        e: l + FILL_INSET_PT,
                        f: start_y - li as f32 * size * FILL_LINE_HEIGHT,
                    };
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
            let (page, _sz, ox, oy, box_h) = load_page_for_edit(lib, doc, *page_idx, page_sizes)?;
            let mut union = cell_rects[0];
            for &cr in &cell_rects[1..] {
                union = union.union(cr);
            }
            let (ul, ub, ur, ut) = page_rect_to_pdf(union, ox, oy, box_h);

            // Text from another app sits in an annotation; the page beneath stays as it is.
            let replaced_note = *clear_existing && remove_text_annots(lib, page, (ul, ub, ur, ut));
            if *clear_existing && !replaced_note {
                let mut need_mask = false;
                let obj_count = unsafe { (lib.fns.FPDFPage_CountObjects)(page) };
                for i in (0..obj_count).rev() {
                    let obj = unsafe { (lib.fns.FPDFPage_GetObject)(page, i) };
                    if obj.is_null() {
                        continue;
                    }
                    if unsafe { (lib.fns.FPDFPageObj_GetType)(obj) } != FPDF_PAGEOBJ_TEXT {
                        continue;
                    }
                    let (mut ol, mut ob, mut or, mut ot) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
                    if unsafe {
                        (lib.fns.FPDFPageObj_GetBounds)(obj, &mut ol, &mut ob, &mut or, &mut ot)
                    } == 0
                    {
                        continue;
                    }
                    let cx = (ol + or) * 0.5;
                    let cy = (ob + ot) * 0.5;
                    let center_in = cx >= ul && cx <= ur && cy >= ub && cy <= ut;
                    let inside = ol >= ul - 2.0 && or <= ur + 2.0 && ob >= ub - 2.0 && ot <= ut + 2.0;
                    if center_in && inside {
                        unsafe {
                            if (lib.fns.FPDFPage_RemoveObject)(page, obj) != 0 {
                                (lib.fns.FPDFPageObj_Destroy)(obj);
                            }
                        }
                    } else if center_in {
                        need_mask = true;
                    }
                }
                if need_mask {
                    for &cr in cell_rects {
                        let (l, b, r, t) = page_rect_to_pdf(cr, ox, oy, box_h);
                        let inset = 1.2_f32;
                        let mw = (r - l - inset * 2.0).max(2.0);
                        let mh = (t - b - inset * 2.0).max(2.0);
                        let mask = unsafe {
                            (lib.fns.FPDFPageObj_CreateNewRect)(l + inset, b + inset, mw, mh)
                        };
                        if !mask.is_null() {
                            unsafe {
                                (lib.fns.FPDFPageObj_SetFillColor)(mask, 255, 255, 255, 255);
                                (lib.fns.FPDFPath_SetDrawMode)(mask, FPDF_FILLMODE_WINDING, 0);
                                (lib.fns.FPDFPage_InsertObject)(page, mask);
                            }
                        }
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
                let (l, b, r, t) = page_rect_to_pdf(cr, ox, oy, box_h);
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
                let matrix = FS_MATRIX {
                    a: 1.0,
                    b: 0.0,
                    c: 0.0,
                    d: 1.0,
                    e,
                    f,
                };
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
    }
}

fn remove_inner_mark_paths(lib: &PdfiumLib, page: FPDF_PAGE, l: f32, b: f32, r: f32, t: f32) -> usize {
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
            && unsafe { (lib.fns.FPDFPage_RemoveObject)(page, obj) } != 0
        {
            unsafe { (lib.fns.FPDFPageObj_Destroy)(obj) };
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
    hit: impl Fn(&FS_RECTF) -> bool,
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
            && hit(&r);
        unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
        if matches {
            removed |= unsafe { (lib.fns.FPDFPage_RemoveAnnot)(page, i) } != 0;
        }
    }
    removed
}

/// Delete text annotations centred inside the area.
fn remove_text_annots(lib: &PdfiumLib, page: FPDF_PAGE, (l, b, r, t): (f32, f32, f32, f32)) -> bool {
    remove_annots(lib, page, &[FPDF_ANNOT_FREETEXT], |a| {
        let (cx, cy) = ((a.left + a.right) * 0.5, (a.bottom + a.top) * 0.5);
        cx >= l && cx <= r && cy >= b && cy <= t
    })
}

/// Delete tick-sized stamps and ink belonging to a checkbox. A hand-drawn tick often
/// spills into the box above or below; it belongs to the one it covers most.
fn remove_mark_annots(lib: &PdfiumLib, page: FPDF_PAGE, l: f32, b: f32, r: f32, t: f32) -> bool {
    remove_annots(lib, page, &[FPDF_ANNOT_STAMP, FPDF_ANNOT_INK], |a| {
        let (left, right) = (a.left.min(a.right), a.left.max(a.right));
        let (low, high) = (a.bottom.min(a.top), a.bottom.max(a.top));
        let width = (right.min(r) - left.max(l)).max(0.0);
        let covered = |shift: f32| width * (high.min(t + shift) - low.max(b + shift)).max(0.0);
        let row = (t - b) * 1.2;
        (right - left).max(high - low) <= crate::form::MAX_MARK_PT
            && covered(0.0) >= (r - l) * (t - b) * 0.3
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

/// Crash-safe atomic write: validates `%PDF-` header, writes sibling temp file, fsyncs, and renames.
pub fn atomic_write_pdf(bytes: &[u8], dest: &Path) -> Result<(), EngineError> {
    if bytes.len() < 8 || !bytes.starts_with(b"%PDF-") {
        return Err(EngineError::Edit("refusing to write invalid PDF output".to_string()));
    }
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(".oxie-tmp-{}-{nanos}.pdf", std::process::id()));

    let write_res = (|| -> Result<(), EngineError> {
        let mut f = File::create(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp_path, dest) {
        let _ = fs::remove_file(&tmp_path);
        return Err(EngineError::Io(e));
    }
    Ok(())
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
