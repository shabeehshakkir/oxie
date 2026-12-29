use oxie_core::{
    EngineError, PageIndex, PageRotation, PageSize, PixelSize, RenderOutcome, TileRenderRequest,
};

use crate::bindings::{
    FPDF_ANNOT, FPDF_DOCUMENT, FPDF_FORMHANDLE, FPDF_LCD_TEXT, FPDF_PAGE, FPDFBitmap_BGRA, FS_MATRIX,
    FS_RECTF, PdfiumLib,
};

const RENDER_FLAGS: i32 = FPDF_ANNOT | FPDF_LCD_TEXT;
const OPAQUE_WHITE_ARGB: std::ffi::c_ulong = 0xFFFF_FFFF;

/// Pages kept open: enough for a two-page spread and the page before or after it.
const MAX_OPEN_PAGES: usize = 3;

/// The last few pages drawn, kept parsed. A page takes a dozen tiles or more to fill the
/// screen, and parsing it for each one costs more than drawing them.
#[derive(Default)]
pub struct OpenPages {
    /// Most recently used last.
    pages: Vec<(PageIndex, FPDF_PAGE)>,
}

// SAFETY: The handles are only used by the thread that owns the session, under `lib.api_lock`.
unsafe impl Send for OpenPages {}

impl OpenPages {
    /// The page, loaded if need be. The caller holds the API lock.
    fn open(
        &mut self,
        lib: &PdfiumLib,
        doc: FPDF_DOCUMENT,
        form_handle: FPDF_FORMHANDLE,
        index: PageIndex,
    ) -> Result<FPDF_PAGE, EngineError> {
        if let Some(at) = self.pages.iter().position(|(p, _)| *p == index) {
            let entry = self.pages.remove(at);
            self.pages.push(entry);
            return Ok(entry.1);
        }
        let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, index.0 as i32) };
        if page.is_null() {
            return Err(EngineError::PageOutOfRange(index.0));
        }
        if !form_handle.is_null() {
            unsafe { (lib.fns.FORM_OnAfterLoadPage)(page, form_handle) };
        }
        if self.pages.len() >= MAX_OPEN_PAGES {
            let (_, oldest) = self.pages.remove(0);
            close_page(lib, form_handle, oldest);
        }
        self.pages.push((index, page));
        Ok(page)
    }

    /// Close every page. Needed before the document changes or closes. The caller holds the
    /// API lock.
    pub fn close_all(&mut self, lib: &PdfiumLib, form_handle: FPDF_FORMHANDLE) {
        for (_, page) in self.pages.drain(..) {
            close_page(lib, form_handle, page);
        }
    }
}

fn close_page(lib: &PdfiumLib, form_handle: FPDF_FORMHANDLE, page: FPDF_PAGE) {
    unsafe {
        if !form_handle.is_null() {
            (lib.fns.FORM_OnBeforeClosePage)(page, form_handle);
        }
        (lib.fns.FPDF_ClosePage)(page);
    }
}


#[allow(clippy::too_many_arguments)]
pub fn render_tile(
    pages: &mut OpenPages,
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    form_handle: FPDF_FORMHANDLE,
    page_size: PageSize,
    req: &TileRenderRequest,
    buf: &mut [u8],
    cancel: &dyn Fn() -> bool,
) -> Result<RenderOutcome, EngineError> {
    if cancel() {
        return Ok(RenderOutcome::Cancelled);
    }

    let w = req.pixel_size.width;
    let h = req.pixel_size.height;
    let required = req.pixel_size.byte_len_rgba8();
    if w == 0 || h == 0 || buf.len() < required {
        return Err(EngineError::Render(format!(
            "invalid tile buffer: {w}x{h}, len={}, need={required}",
            buf.len()
        )));
    }

    let stride = (w * 4) as i32;
    let _guard = lib.api_lock.lock();
    if cancel() {
        return Ok(RenderOutcome::Cancelled);
    }

    let page = pages.open(lib, doc, form_handle, req.page)?;

    let bitmap = unsafe {
        (lib.fns.FPDFBitmap_CreateEx)(
            w as i32,
            h as i32,
            FPDFBitmap_BGRA,
            buf.as_mut_ptr().cast(),
            stride,
        )
    };
    if bitmap.is_null() {
        return Err(EngineError::Render("FPDFBitmap_CreateEx returned null".to_string()));
    }

    unsafe {
        (lib.fns.FPDFBitmap_FillRect)(bitmap, 0, 0, w as i32, h as i32, OPAQUE_WHITE_ARGB);
    }

    // PDFium `FPDF_RenderPageBitmapWithMatrix` applies `matrix` in top-down page space.
    let s = req.scale_px_per_pt;
    let (ox, oy) = req.tile_origin_px;
    let pw = page_size.width_pt;
    let ph = page_size.height_pt;
    let matrix = match req.rotation {
        PageRotation::Deg0 => FS_MATRIX {
            a: s,
            b: 0.0,
            c: 0.0,
            d: s,
            e: -ox,
            f: -oy,
        },
        PageRotation::Deg90 => FS_MATRIX {
            a: 0.0,
            b: s,
            c: -s,
            d: 0.0,
            e: s * ph - ox,
            f: -oy,
        },
        PageRotation::Deg180 => FS_MATRIX {
            a: -s,
            b: 0.0,
            c: 0.0,
            d: -s,
            e: s * pw - ox,
            f: s * ph - oy,
        },
        PageRotation::Deg270 => FS_MATRIX {
            a: 0.0,
            b: -s,
            c: s,
            d: 0.0,
            e: -ox,
            f: s * pw - oy,
        },
    };
    let clip = FS_RECTF {
        left: 0.0,
        top: 0.0,
        right: w as f32,
        bottom: h as f32,
    };

    unsafe {
        (lib.fns.FPDF_RenderPageBitmapWithMatrix)(bitmap, page, &matrix, &clip, RENDER_FLAGS);
        if !form_handle.is_null() {
            let eff = req.rotation.rotate_size(page_size);
            let full_w = (s * eff.width_pt).round().max(1.0) as i32;
            let full_h = (s * eff.height_pt).round().max(1.0) as i32;
            let start_x = (-ox).round() as i32;
            let start_y = (-oy).round() as i32;
            (lib.fns.FPDF_FFLDraw)(
                form_handle,
                bitmap,
                page,
                start_x,
                start_y,
                full_w,
                full_h,
                req.rotation.quarter_turns() as i32,
                RENDER_FLAGS,
            );
        }
        (lib.fns.FPDFBitmap_Destroy)(bitmap);
    }

    Ok(RenderOutcome::Completed)
}

/// Render a loaded page's own content, without annotations, as BGRA at `scale` pixels per
/// point. The caller holds the API lock.
pub fn render_page_content(
    lib: &PdfiumLib,
    page: FPDF_PAGE,
    page_size: PageSize,
    scale: f32,
) -> Option<(Vec<u8>, usize, usize)> {
    let w = (page_size.width_pt * scale).round() as usize;
    let h = (page_size.height_pt * scale).round() as usize;
    if w == 0 || h == 0 || w * h > 24_000_000 {
        return None;
    }
    let mut buf = vec![255_u8; w * h * 4];
    let (iw, ih) = (w as i32, h as i32);
    unsafe {
        let bitmap = (lib.fns.FPDFBitmap_CreateEx)(
            iw,
            ih,
            FPDFBitmap_BGRA,
            buf.as_mut_ptr().cast(),
            iw * 4,
        );
        if bitmap.is_null() {
            return None;
        }
        (lib.fns.FPDFBitmap_FillRect)(bitmap, 0, 0, iw, ih, OPAQUE_WHITE_ARGB);
        (lib.fns.FPDF_RenderPageBitmap)(bitmap, page, 0, 0, iw, ih, 0, 0);
        (lib.fns.FPDFBitmap_Destroy)(bitmap);
    }
    Some((buf, w, h))
}

#[allow(clippy::too_many_arguments)]
pub fn render_overview(
    pages: &mut OpenPages,
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    form_handle: FPDF_FORMHANDLE,
    page_index: PageIndex,
    page_size: PageSize,
    target_width_px: u32,
    rotation: PageRotation,
    buf: &mut Vec<u8>,
) -> Result<PixelSize, EngineError> {
    let eff = rotation.rotate_size(page_size);
    let w = target_width_px.clamp(32, 512);
    let aspect = if eff.width_pt > 0.0 {
        eff.height_pt / eff.width_pt
    } else {
        1.294
    };
    let h = ((w as f32 * aspect).round() as u32).clamp(32, 512);
    let actual_w = if (w as f32 * aspect) > 512.0 {
        ((512.0 / aspect).round() as u32).clamp(32, 512)
    } else {
        w
    };
    let pixel_size = PixelSize::new(actual_w, h);
    let required = pixel_size.byte_len_rgba8();
    buf.resize(required, 255);

    let stride = (actual_w * 4) as i32;
    let _guard = lib.api_lock.lock();

    let page = pages.open(lib, doc, form_handle, page_index)?;

    let bitmap = unsafe {
        (lib.fns.FPDFBitmap_CreateEx)(
            actual_w as i32,
            h as i32,
            FPDFBitmap_BGRA,
            buf.as_mut_ptr().cast(),
            stride,
        )
    };
    if bitmap.is_null() {
        return Err(EngineError::Render("overview bitmap allocation failed".to_string()));
    }

    unsafe {
        (lib.fns.FPDFBitmap_FillRect)(
            bitmap,
            0,
            0,
            actual_w as i32,
            h as i32,
            OPAQUE_WHITE_ARGB,
        );
        (lib.fns.FPDF_RenderPageBitmap)(
            bitmap,
            page,
            0,
            0,
            actual_w as i32,
            h as i32,
            rotation.quarter_turns() as i32,
            FPDF_ANNOT,
        );
        if !form_handle.is_null() {
            (lib.fns.FPDF_FFLDraw)(
                form_handle,
                bitmap,
                page,
                0,
                0,
                actual_w as i32,
                h as i32,
                rotation.quarter_turns() as i32,
                FPDF_ANNOT,
            );
        }
        (lib.fns.FPDFBitmap_Destroy)(bitmap);
    }

    Ok(pixel_size)
}
