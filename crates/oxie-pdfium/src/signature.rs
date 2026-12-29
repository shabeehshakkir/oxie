//! Signatures placed on a page. Each is a stamp annotation that also carries its own outline,
//! so it can be picked up again after the file has been closed.

use std::ffi::CStr;

use oxie_core::{EngineError, PageFrame, PageRect, PageSize, PathSeg, PlacedSignature, SignatureArt, turned, turned_bounds};

use crate::bindings::{
    FPDF_ANNOT_STAMP, FPDF_ANNOTATION, FPDF_FILLMODE_WINDING, FPDF_PAGE, FS_RECTF, PdfiumLib, encode_utf16le_nul,
};

const ART_KEY: &CStr = c"OxieSignature";
/// Printed along with the page.
pub(crate) const FLAG_PRINT: i32 = 4;

pub(crate) fn page_frame(lib: &PdfiumLib, page: FPDF_PAGE, size: PageSize) -> PageFrame {
    let quarter_turns = unsafe { (lib.fns.FPDFPage_GetRotation)(page) }.rem_euclid(4) as u8;
    let mut b = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
    let ok = unsafe { (lib.fns.FPDF_GetPageBoundingBox)(page, &mut b) } != 0;
    let (width, height) = ((b.right - b.left).abs(), (b.top - b.bottom).abs());
    if ok && width > 0.1 && height > 0.1 {
        return PageFrame { left: b.left.min(b.right), bottom: b.bottom.min(b.top), width, height, quarter_turns };
    }
    let (width, height) = if quarter_turns.is_multiple_of(2) {
        (size.width_pt, size.height_pt)
    } else {
        (size.height_pt, size.width_pt)
    };
    PageFrame { left: 0.0, bottom: 0.0, width, height, quarter_turns }
}

/// Caller must hold `lib.api_lock`.
pub fn place(
    lib: &PdfiumLib,
    page: FPDF_PAGE,
    size: PageSize,
    (rect, degrees): (PageRect, f32),
    color: [u8; 3],
    art: &SignatureArt,
) -> Result<(), EngineError> {
    let failed = || EngineError::Edit("The signature could not be added to this page.".to_string());
    let frame = page_frame(lib, page, size);
    let f = &lib.fns;
    let annot = unsafe { (f.FPDFPage_CreateAnnot)(page, FPDF_ANNOT_STAMP) };
    if annot.is_null() {
        return Err(failed());
    }
    let [left, bottom, right, top] = frame.rect_to_pdf(turned_bounds(rect, degrees));
    let mut segs = art.placed(rect).into_iter().map(|s| s.map(|x, y| {
        let (x, y) = turned(rect, degrees, (x, y));
        frame.to_pdf(x, y)
    }));
    let mut ok = false;
    if let Some(PathSeg::Move(x, y)) = segs.next() {
        unsafe {
            (f.FPDFAnnot_SetRect)(annot, &FS_RECTF { left, top, right, bottom });
            (f.FPDFAnnot_SetFlags)(annot, FLAG_PRINT);
            let path = (f.FPDFPageObj_CreateNewPath)(x, y);
            for s in segs {
                match s {
                    PathSeg::Move(x, y) => (f.FPDFPath_MoveTo)(path, x, y),
                    PathSeg::Line(x, y) => (f.FPDFPath_LineTo)(path, x, y),
                    PathSeg::Curve([a, b, c, d, e, g]) => (f.FPDFPath_BezierTo)(path, a, b, c, d, e, g),
                    PathSeg::Close => (f.FPDFPath_Close)(path),
                };
            }
            let [r, g, b] = color.map(u32::from);
            (f.FPDFPageObj_SetFillColor)(path, r, g, b, 255);
            (f.FPDFPath_SetDrawMode)(path, FPDF_FILLMODE_WINDING, 0);
            ok = (f.FPDFAnnot_AppendObject)(annot, path) != 0;
            if ok {
                let value = encode_utf16le_nul(&PlacedSignature::encode(color, degrees, art));
                (f.FPDFAnnot_SetStringValue)(annot, ART_KEY.as_ptr(), value.as_ptr());
            } else {
                (f.FPDFPageObj_Destroy)(path);
            }
        }
    }
    unsafe { (f.FPDFPage_CloseAnnot)(annot) };
    if !ok {
        let last = unsafe { (f.FPDFPage_GetAnnotCount)(page) } - 1;
        unsafe { (f.FPDFPage_RemoveAnnot)(page, last) };
        return Err(failed());
    }
    Ok(())
}

/// Text that Oxie keeps with one of its own stamps.
pub(crate) fn stored_text(lib: &PdfiumLib, annot: FPDF_ANNOTATION, key: &CStr) -> Option<String> {
    let f = &lib.fns;
    if unsafe { (f.FPDFAnnot_GetSubtype)(annot) } != FPDF_ANNOT_STAMP {
        return None;
    }
    let bytes = unsafe { (f.FPDFAnnot_GetStringValue)(annot, key.as_ptr(), std::ptr::null_mut(), 0) } as usize;
    if bytes <= 2 {
        return None;
    }
    let mut buf = vec![0_u16; bytes.div_ceil(2)];
    unsafe { (f.FPDFAnnot_GetStringValue)(annot, key.as_ptr(), buf.as_mut_ptr(), (buf.len() * 2) as _) };
    Some(String::from_utf16_lossy(&buf).trim_end_matches('\0').to_string())
}

/// Whether this is a signature, shape or highlight of Oxie's. A small one is still not a tick.
pub(crate) fn is_drawing(lib: &PdfiumLib, annot: FPDF_ANNOTATION) -> bool {
    [ART_KEY, crate::shape::SHAPE_KEY, crate::markup::MARK_KEY].iter().any(|key| stored_text(lib, annot, key).is_some())
}

fn read(lib: &PdfiumLib, annot: FPDF_ANNOTATION, frame: &PageFrame) -> Option<PlacedSignature> {
    let f = &lib.fns;
    let text = stored_text(lib, annot, ART_KEY)?;
    let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
    if unsafe { (f.FPDFAnnot_GetRect)(annot, &mut r) } == 0 {
        return None;
    }
    let rect = frame.rect_from_pdf([r.left, r.bottom, r.right, r.top]);
    PlacedSignature::decode(rect, &text)
}

fn on_page(lib: &PdfiumLib, page: FPDF_PAGE, size: PageSize) -> Vec<(i32, PlacedSignature)> {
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
pub fn list(lib: &PdfiumLib, page: FPDF_PAGE, size: PageSize) -> Vec<PlacedSignature> {
    on_page(lib, page, size).into_iter().map(|(_, s)| s).collect()
}

/// Caller must hold `lib.api_lock`.
pub fn remove(lib: &PdfiumLib, page: FPDF_PAGE, size: PageSize, rect: PageRect) -> bool {
    let near = |r: PageRect| {
        (r.x - rect.x).abs() + (r.y - rect.y).abs() + (r.right() - rect.right()).abs() + (r.bottom() - rect.bottom()).abs()
            < 2.0
    };
    on_page(lib, page, size)
        .into_iter()
        .rev()
        .find(|(_, s)| near(s.rect))
        .is_some_and(|(i, _)| unsafe { (lib.fns.FPDFPage_RemoveAnnot)(page, i) != 0 })
}
