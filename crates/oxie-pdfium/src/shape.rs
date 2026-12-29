//! Shapes on a page. Each is a stamp annotation that also carries its own description, so it
//! can be changed again after the file has been closed.

use std::ffi::CStr;

use oxie_core::{EngineError, PageRect, PageSize, PathSeg, Shape, ShapeFill, ShapeKind};

use crate::bindings::{
    FPDF_ANNOT_STAMP, FPDF_ANNOTATION, FPDF_FILLMODE_NONE, FPDF_FILLMODE_WINDING, FPDF_PAGE, FPDF_PAGEOBJECT,
    FS_RECTF, PdfiumLib, encode_utf16le_nul,
};
use crate::signature::{FLAG_PRINT, page_frame, stored_text};

pub const SHAPE_KEY: &CStr = c"OxieShape";
const JOIN_MITER: i32 = 0;
pub(crate) const JOIN_ROUND: i32 = 1;

pub(crate) fn path(lib: &PdfiumLib, segs: impl IntoIterator<Item = PathSeg>) -> Option<FPDF_PAGEOBJECT> {
    let f = &lib.fns;
    let mut segs = segs.into_iter();
    let Some(PathSeg::Move(x, y)) = segs.next() else {
        return None;
    };
    unsafe {
        let path = (f.FPDFPageObj_CreateNewPath)(x, y);
        for s in segs {
            match s {
                PathSeg::Move(x, y) => (f.FPDFPath_MoveTo)(path, x, y),
                PathSeg::Line(x, y) => (f.FPDFPath_LineTo)(path, x, y),
                PathSeg::Curve([a, b, c, d, e, g]) => (f.FPDFPath_BezierTo)(path, a, b, c, d, e, g),
                PathSeg::Close => (f.FPDFPath_Close)(path),
            };
        }
        Some(path)
    }
}

/// Caller must hold `lib.api_lock`.
pub fn place(lib: &PdfiumLib, page: FPDF_PAGE, size: PageSize, shape: &Shape) -> Result<(), EngineError> {
    let failed = || EngineError::Edit("The shape could not be added to this page.".to_string());
    let frame = page_frame(lib, page, size);
    let f = &lib.fns;
    let area = frame.rect_to_pdf(shape.bounds());
    let [left, bottom, right, top] = area;
    let to_pdf = |s: PathSeg| s.map(|x, y| frame.to_pdf(x, y));
    let style = &shape.style;
    let [r, g, b] = shape.color.map(u32::from);
    let annot = unsafe { (f.FPDFPage_CreateAnnot)(page, FPDF_ANNOT_STAMP) };
    if annot.is_null() {
        return Err(failed());
    }
    let mut ok = true;
    let mut add = |object: FPDF_PAGEOBJECT| {
        ok = ok && unsafe { (f.FPDFAnnot_AppendObject)(annot, object) } != 0;
        if !ok {
            unsafe { (f.FPDFPageObj_Destroy)(object) };
        }
    };
    unsafe {
        (f.FPDFAnnot_SetRect)(annot, &FS_RECTF { left, top, right, bottom });
        (f.FPDFAnnot_SetFlags)(annot, FLAG_PRINT);
        if style.fill != ShapeFill::None
            && !style.kind.is_line()
            && let Some(p) = path(lib, shape.outline().into_iter().map(to_pdf))
        {
            (f.FPDFPageObj_SetFillColor)(p, r, g, b, (style.fill.alpha() * 255.0).round() as u32);
            (f.FPDFPath_SetDrawMode)(p, FPDF_FILLMODE_WINDING, 0);
            add(p);
        }
        if let Some(p) = path(lib, shape.outline().into_iter().map(to_pdf)) {
            (f.FPDFPageObj_SetStrokeColor)(p, r, g, b, 255);
            (f.FPDFPageObj_SetStrokeWidth)(p, style.width);
            (f.FPDFPageObj_SetLineJoin)(p, if style.kind == ShapeKind::Box { JOIN_MITER } else { JOIN_ROUND });
            if let Some(dash) = style.dash() {
                (f.FPDFPageObj_SetDashArray)(p, dash.as_ptr(), dash.len(), 0.0);
            }
            (f.FPDFPath_SetDrawMode)(p, FPDF_FILLMODE_NONE, 1);
            add(p);
        }
        if let Some(p) = path(lib, shape.heads().into_iter().map(to_pdf)) {
            (f.FPDFPageObj_SetFillColor)(p, r, g, b, 255);
            (f.FPDFPath_SetDrawMode)(p, FPDF_FILLMODE_WINDING, 0);
            add(p);
        }
        if ok {
            let text = encode_utf16le_nul(&shape.encode(area, |x, y| frame.to_pdf(x, y)));
            (f.FPDFAnnot_SetStringValue)(annot, SHAPE_KEY.as_ptr(), text.as_ptr());
        }
        (f.FPDFPage_CloseAnnot)(annot);
        if !ok {
            let last = (f.FPDFPage_GetAnnotCount)(page) - 1;
            (f.FPDFPage_RemoveAnnot)(page, last);
            return Err(failed());
        }
    }
    Ok(())
}

pub(crate) fn read(
    lib: &PdfiumLib,
    annot: FPDF_ANNOTATION,
    frame: &oxie_core::PageFrame,
) -> Option<Shape> {
    let text = stored_text(lib, annot, SHAPE_KEY)?;
    let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
    if unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut r) } == 0 {
        return None;
    }
    let area = [r.left.min(r.right), r.bottom.min(r.top), r.left.max(r.right), r.bottom.max(r.top)];
    Shape::decode(&text, area, |x, y| frame.from_pdf(x, y))
}

/// The shapes on a page, the topmost last. Caller must hold `lib.api_lock`.
pub fn list(lib: &PdfiumLib, page: FPDF_PAGE, size: PageSize) -> Vec<(i32, Shape)> {
    let frame = page_frame(lib, page, size);
    let count = unsafe { (lib.fns.FPDFPage_GetAnnotCount)(page) };
    (0..count)
        .filter_map(|i| {
            let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, i) };
            if annot.is_null() {
                return None;
            }
            let found = read(lib, annot, &frame);
            unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
            Some((i, found?))
        })
        .collect()
}

/// Caller must hold `lib.api_lock`.
pub fn remove(lib: &PdfiumLib, page: FPDF_PAGE, size: PageSize, bounds: PageRect) -> bool {
    list(lib, page, size)
        .into_iter()
        .rev()
        .find(|(_, s)| s.bounds().is_close_to(bounds, 0.5))
        .is_some_and(|(i, _)| unsafe { (lib.fns.FPDFPage_RemoveAnnot)(page, i) != 0 })
}
