//! Hardware-accelerated OCR and scanned-page detection using Apple's built-in
//! `Vision.framework` (`VNRecognizeTextRequest` on Apple Neural Engine / Metal GPU).
//!
//! Zero external crates, zero bundle bloat. On non-macOS targets, OCR gracefully
//! returns empty results.

use oxie_core::{EngineError, OcrMode, PageIndex, PageRect, PageSize, PageText};

use crate::bindings::{FPDF_DOCUMENT, FPDF_PAGE, FPDF_PAGEOBJ_IMAGE, PdfiumLib};
use crate::render;

/// Minimum non-whitespace embedded characters before a page is treated as already digital.
pub const DIGITAL_TEXT_THRESHOLD: usize = 15;

/// A single recognized word with its top-down page-space bounding box.
#[derive(Debug, Clone)]
pub struct OcrWord {
    pub text: String,
    pub rect: PageRect,
    #[allow(dead_code)]
    pub confidence: f32,
    /// True when another word follows on the same visual line.
    pub followed_by_space: bool,
}

/// Complete OCR output for one page.
#[derive(Debug, Clone, Default)]
pub struct OcrPageResult {
    pub words: Vec<OcrWord>,
    pub page_text: PageText,
    #[allow(dead_code)]
    pub avg_confidence: f32,
}

/// Fast geometric probe indicating whether a PDF page is likely a scanned image.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScanProbe {
    pub is_scanned: bool,
    #[allow(dead_code)]
    pub image_coverage: f32,
    pub scan_px_per_pt: Option<f32>,
}

/// Inspect a loaded page's top-level objects to determine if it is a scanned image page.
/// Caller must hold `lib.api_lock`.
pub fn probe_page_scan(
    lib: &PdfiumLib,
    page: FPDF_PAGE,
    page_size: PageSize,
    embedded_non_ws: usize,
) -> ScanProbe {
    if embedded_non_ws >= DIGITAL_TEXT_THRESHOLD {
        return ScanProbe::default();
    }
    let page_area = (page_size.width_pt * page_size.height_pt).max(1.0);
    let obj_count = unsafe { (lib.fns.FPDFPage_CountObjects)(page) }.max(0);
    let mut total_img_area = 0.0_f32;
    let mut max_img_area = 0.0_f32;
    let mut img_pixels = 0.0_f32;

    for i in 0..obj_count {
        let obj = unsafe { (lib.fns.FPDFPage_GetObject)(page, i) };
        if obj.is_null() {
            continue;
        }
        let kind = unsafe { (lib.fns.FPDFPageObj_GetType)(obj) };
        if kind != FPDF_PAGEOBJ_IMAGE {
            continue;
        }
        let (mut l, mut b, mut r, mut t) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
        if unsafe { (lib.fns.FPDFPageObj_GetBounds)(obj, &mut l, &mut b, &mut r, &mut t) } != 0 {
            let w = (r - l).abs();
            let h = (t - b).abs();
            let area = w * h;
            total_img_area += area;
            max_img_area = max_img_area.max(area);
            let (mut pw, mut ph) = (0_u32, 0_u32);
            if unsafe { (lib.fns.FPDFImageObj_GetImagePixelSize)(obj, &mut pw, &mut ph) } != 0
                && pw > 0
                && ph > 0
            {
                img_pixels += (pw as f32) * (ph as f32);
            }
        }
    }

    let image_coverage = total_img_area / page_area;
    let is_scanned = image_coverage >= 0.25
        || (embedded_non_ws == 0 && max_img_area >= 72.0 * 72.0);
    let scan_px_per_pt = (total_img_area > 1.0 && img_pixels > 0.0)
        .then(|| (img_pixels / total_img_area).sqrt());

    ScanProbe {
        is_scanned,
        image_coverage,
        scan_px_per_pt,
    }
}

/// Briefly lock PDFium, check scan eligibility, render an adaptive-DPI BGRA bitmap,
/// and release the lock so Vision ANE execution never blocks tile rendering.
pub fn render_for_ocr(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    page_index: PageIndex,
    page_size: PageSize,
    mode: OcrMode,
    only_scanned: bool,
    embedded_non_ws: usize,
) -> Result<Option<(Vec<u8>, usize, usize)>, EngineError> {
    if only_scanned && embedded_non_ws >= DIGITAL_TEXT_THRESHOLD {
        return Ok(None);
    }

    let _guard = lib.api_lock.lock();
    let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, page_index.0 as i32) };
    if page.is_null() {
        return Err(EngineError::PageOutOfRange(page_index.0));
    }

    let probe = probe_page_scan(lib, page, page_size, embedded_non_ws);
    if only_scanned && !probe.is_scanned {
        unsafe { (lib.fns.FPDF_ClosePage)(page) };
        return Ok(None);
    }

    let (target_dpi, max_edge) = match mode {
        OcrMode::Fast => (150.0_f32, 1800.0_f32),
        OcrMode::Accurate => (240.0_f32, 2400.0_f32),
    };
    let mut target_scale = target_dpi / 72.0;
    // Never upsample a low-DPI scan past its native pixel density.
    if let Some(native_scale) = probe.scan_px_per_pt
        && native_scale >= 1.0
        && native_scale < target_scale
    {
        target_scale = native_scale;
    }
    let long_edge = page_size.width_pt.max(page_size.height_pt).max(1.0);
    let scale = target_scale.min(max_edge / long_edge).max(1.0);

    let rendered = render::render_page_content(lib, page, page_size, scale);
    unsafe { (lib.fns.FPDF_ClosePage)(page) };
    Ok(rendered)
}

#[cfg(target_os = "macos")]
mod vision {
    use std::ffi::c_void;

    use objc2::encode::{Encoding, RefEncode};
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, sel};
    use objc2_foundation::{NSArray, NSDictionary, NSRange, NSRect, NSString};
    use oxie_core::{EngineError, OcrMode, PageRect, PageSize, PageText, TextChar};

    use super::{OcrPageResult, OcrWord};

    #[repr(C)]
    struct CGImage {
        _priv: [u8; 0],
    }

    // SAFETY: Matches CoreGraphics' opaque `CGImageRef` Objective-C type encoding `^{CGImage=}`.
    unsafe impl RefEncode for CGImage {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
    }

    const K_CG_BITMAP_BYTE_ORDER_32_LITTLE: u32 = 2 << 12;
    const K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST: u32 = 6;
    const K_CG_COLOR_RENDERING_INTENT_DEFAULT: i32 = 0;

    const VN_REQUEST_TEXT_RECOGNITION_LEVEL_ACCURATE: isize = 0;
    const VN_REQUEST_TEXT_RECOGNITION_LEVEL_FAST: isize = 1;

    #[link(name = "Vision", kind = "framework")]
    unsafe extern "C" {}

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(space: *mut c_void);
        fn CGDataProviderCreateWithData(
            info: *mut c_void,
            data: *const c_void,
            size: usize,
            release_data: Option<extern "C" fn(*mut c_void, *const c_void, usize)>,
        ) -> *mut c_void;
        fn CGDataProviderRelease(provider: *mut c_void);
        fn CGImageCreate(
            width: usize,
            height: usize,
            bits_per_component: usize,
            bits_per_pixel: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
            provider: *mut c_void,
            decode: *const f64,
            should_interpolate: bool,
            intent: i32,
        ) -> *mut CGImage;
        fn CGImageRelease(image: *mut CGImage);
    }

    struct CgImageGuard {
        space: *mut c_void,
        provider: *mut c_void,
        image: *mut CGImage,
    }

    impl Drop for CgImageGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.image.is_null() {
                    CGImageRelease(self.image);
                }
                if !self.provider.is_null() {
                    CGDataProviderRelease(self.provider);
                }
                if !self.space.is_null() {
                    CGColorSpaceRelease(self.space);
                }
            }
        }
    }

    struct RawLine {
        top_y: f32,
        center_y: f32,
        left_x: f32,
        height: f32,
        words: Vec<OcrWord>,
    }

    fn norm_to_page_rect(bbox: NSRect, page_size: PageSize) -> PageRect {
        let pw = page_size.width_pt.max(1.0);
        let ph = page_size.height_pt.max(1.0);
        let nx = bbox.origin.x.clamp(0.0, 1.0) as f32;
        let ny = bbox.origin.y.clamp(0.0, 1.0) as f32;
        let nw = bbox.size.width.max(0.0) as f32;
        let nh = bbox.size.height.max(0.0) as f32;
        let x = (nx * pw).clamp(0.0, pw);
        let y = ((1.0 - ny - nh) * ph).clamp(0.0, ph);
        let w = (nw * pw).min(pw - x).max(0.5);
        let h = (nh * ph).min(ph - y).max(0.5);
        PageRect::new(x, y, w, h)
    }

    fn extract_word_spans(s: &str) -> Vec<(&str, usize, usize)> {
        let mut spans = Vec::new();
        let mut utf16_pos = 0usize;
        let mut start_byte: Option<usize> = None;
        let mut start_u16 = 0usize;

        for (byte_idx, ch) in s.char_indices() {
            let len16 = ch.len_utf16();
            if ch.is_whitespace() {
                if let Some(sb) = start_byte.take() {
                    spans.push((&s[sb..byte_idx], start_u16, utf16_pos - start_u16));
                }
            } else if start_byte.is_none() {
                start_byte = Some(byte_idx);
                start_u16 = utf16_pos;
            }
            utf16_pos += len16;
        }
        if let Some(sb) = start_byte {
            spans.push((&s[sb..], start_u16, utf16_pos - start_u16));
        }
        spans
    }

    pub fn recognize_bgra(
        bgra: &[u8],
        w: usize,
        h: usize,
        page_size: PageSize,
        mode: OcrMode,
    ) -> Result<OcrPageResult, EngineError> {
        let expected_len = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| EngineError::Render("OCR image dimensions overflow".to_string()))?;
        if w == 0 || h == 0 || bgra.len() < expected_len {
            return Ok(OcrPageResult::default());
        }

        autoreleasepool(|_| {
            let space = unsafe { CGColorSpaceCreateDeviceRGB() };
            if space.is_null() {
                return Err(EngineError::Render(
                    "CGColorSpaceCreateDeviceRGB failed".to_string(),
                ));
            }
            let provider = unsafe {
                CGDataProviderCreateWithData(
                    std::ptr::null_mut(),
                    bgra.as_ptr().cast(),
                    expected_len,
                    None,
                )
            };
            if provider.is_null() {
                unsafe { CGColorSpaceRelease(space) };
                return Err(EngineError::Render(
                    "CGDataProviderCreateWithData failed".to_string(),
                ));
            }
            let image = unsafe {
                CGImageCreate(
                    w,
                    h,
                    8,
                    32,
                    w * 4,
                    space,
                    K_CG_BITMAP_BYTE_ORDER_32_LITTLE | K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST,
                    provider,
                    std::ptr::null(),
                    false,
                    K_CG_COLOR_RENDERING_INTENT_DEFAULT,
                )
            };
            let cg_guard = CgImageGuard {
                space,
                provider,
                image,
            };
            if cg_guard.image.is_null() {
                return Err(EngineError::Render("CGImageCreate failed".to_string()));
            }

            let req_cls = AnyClass::get(c"VNRecognizeTextRequest").ok_or_else(|| {
                EngineError::Render("Vision framework unavailable (VNRecognizeTextRequest)".into())
            })?;
            let handler_cls = AnyClass::get(c"VNImageRequestHandler").ok_or_else(|| {
                EngineError::Render("Vision framework unavailable (VNImageRequestHandler)".into())
            })?;

            let request: Option<Retained<AnyObject>> = unsafe { msg_send![req_cls, new] };
            let request = request.ok_or_else(|| {
                EngineError::Render("Failed to allocate VNRecognizeTextRequest".into())
            })?;

            let (level, use_lang_correction) = match mode {
                OcrMode::Accurate => (VN_REQUEST_TEXT_RECOGNITION_LEVEL_ACCURATE, true),
                OcrMode::Fast => (VN_REQUEST_TEXT_RECOGNITION_LEVEL_FAST, false),
            };
            unsafe {
                let _: () = msg_send![&*request, setRecognitionLevel: level];
                let _: () = msg_send![&*request, setUsesLanguageCorrection: use_lang_correction];
                let _: () = msg_send![&*request, setMinimumTextHeight: 0.008_f32];
                if mode == OcrMode::Accurate {
                    let has_auto: bool = msg_send![
                        &*request,
                        respondsToSelector: sel!(setAutomaticallyDetectsLanguage:)
                    ];
                    if has_auto {
                        let _: () = msg_send![&*request, setAutomaticallyDetectsLanguage: true];
                    }
                }
            }

            let empty_opts: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
            let handler: Option<Retained<AnyObject>> = unsafe {
                let alloc: *mut AnyObject = msg_send![handler_cls, alloc];
                let raw: *mut AnyObject =
                    msg_send![alloc, initWithCGImage: cg_guard.image, options: &*empty_opts];
                Retained::from_raw(raw)
            };
            let handler = handler.ok_or_else(|| {
                EngineError::Render("Failed to create VNImageRequestHandler".into())
            })?;

            let req_array = NSArray::from_retained_slice(std::slice::from_ref(&request));
            let mut ns_error: *mut AnyObject = std::ptr::null_mut();
            let ok: bool = unsafe {
                msg_send![&*handler, performRequests: &*req_array, error: &mut ns_error]
            };
            if !ok {
                let detail = if !ns_error.is_null() {
                    let desc: *mut NSString = unsafe { msg_send![ns_error, localizedDescription] };
                    if !desc.is_null() {
                        unsafe { &*desc }.to_string()
                    } else {
                        "unknown Vision error".to_string()
                    }
                } else {
                    "performRequests returned NO".to_string()
                };
                return Err(EngineError::Render(format!("Vision OCR failed: {detail}")));
            }

            let results: *mut AnyObject = unsafe { msg_send![&*request, results] };
            if results.is_null() {
                drop(handler);
                drop(cg_guard);
                return Ok(OcrPageResult::default());
            }
            let obs_count: usize = unsafe { msg_send![results, count] };
            let mut raw_lines = Vec::with_capacity(obs_count);
            let mut conf_sum = 0.0_f32;
            let mut conf_count = 0usize;

            for i in 0..obs_count {
                let obs: *mut AnyObject = unsafe { msg_send![results, objectAtIndex: i] };
                if obs.is_null() {
                    continue;
                }
                let candidates: *mut AnyObject =
                    unsafe { msg_send![obs, topCandidates: 1usize] };
                if candidates.is_null() {
                    continue;
                }
                let cand_count: usize = unsafe { msg_send![candidates, count] };
                if cand_count == 0 {
                    continue;
                }
                let cand: *mut AnyObject = unsafe { msg_send![candidates, objectAtIndex: 0usize] };
                if cand.is_null() {
                    continue;
                }
                let text_ptr: *mut NSString = unsafe { msg_send![cand, string] };
                if text_ptr.is_null() {
                    continue;
                }
                let line_str = unsafe { &*text_ptr }.to_string();
                let spans = extract_word_spans(&line_str);
                if spans.is_empty() {
                    continue;
                }
                let confidence: f32 = unsafe { msg_send![cand, confidence] };
                let obs_bbox: NSRect = unsafe { msg_send![obs, boundingBox] };
                let line_rect = norm_to_page_rect(obs_bbox, page_size);
                let total_u16 = line_str.encode_utf16().count().max(1) as f32;

                let mut words = Vec::with_capacity(spans.len());
                for (w_text, start_u16, len_u16) in spans {
                    let range = NSRange::new(start_u16, len_u16);
                    let mut range_err: *mut AnyObject = std::ptr::null_mut();
                    let rect_obs: *mut AnyObject = unsafe {
                        msg_send![cand, boundingBoxForRange: range, error: &mut range_err]
                    };
                    let rect = if !rect_obs.is_null() {
                        let wb: NSRect = unsafe { msg_send![rect_obs, boundingBox] };
                        norm_to_page_rect(wb, page_size)
                    } else {
                        let frac_x = start_u16 as f32 / total_u16;
                        let frac_w = len_u16 as f32 / total_u16;
                        PageRect::new(
                            line_rect.x + line_rect.width * frac_x,
                            line_rect.y,
                            (line_rect.width * frac_w).max(0.5),
                            line_rect.height,
                        )
                    };
                    words.push(OcrWord {
                        text: w_text.to_string(),
                        rect,
                        confidence,
                        followed_by_space: false,
                    });
                    conf_sum += confidence;
                    conf_count += 1;
                }

                raw_lines.push(RawLine {
                    top_y: line_rect.y,
                    center_y: line_rect.y + line_rect.height * 0.5,
                    left_x: line_rect.x,
                    height: line_rect.height,
                    words,
                });
            }

            // Ensure Objective-C objects release before CgImageGuard drops the backing CGImage.
            drop(req_array);
            drop(handler);
            drop(request);
            drop(cg_guard);

            // Sort observations in natural reading order: top-to-bottom visual lines,
            // left-to-right within each line.
            raw_lines.sort_by(|a, b| a.center_y.total_cmp(&b.center_y).then(a.left_x.total_cmp(&b.left_x)));
            let mut visual_rows: Vec<Vec<RawLine>> = Vec::new();
            for line in raw_lines {
                if let Some(row) = visual_rows.last_mut() {
                    let ref_line = &row[0];
                    let tol = ref_line.height.min(line.height) * 0.5;
                    if (line.center_y - ref_line.center_y).abs() <= tol {
                        row.push(line);
                        continue;
                    }
                }
                visual_rows.push(vec![line]);
            }
            for row in &mut visual_rows {
                row.sort_by(|a, b| a.left_x.total_cmp(&b.left_x).then(a.top_y.total_cmp(&b.top_y)));
            }

            let mut ordered_words = Vec::new();
            let mut chars: Vec<TextChar> = Vec::new();
            for (row_idx, row) in visual_rows.into_iter().enumerate() {
                if row_idx > 0
                    && let Some(prev) = chars.last().copied()
                {
                    chars.push(TextChar {
                        ch: '\n',
                        rect: PageRect::new(prev.rect.right(), prev.rect.y, 0.0, prev.rect.height),
                        font_size: prev.font_size,
                        font_weight: 400,
                        is_hyphen: false,
                        is_generated: true,
                    });
                }
                let mut row_words: Vec<OcrWord> = row.into_iter().flat_map(|r| r.words).collect();
                let last_idx = row_words.len().saturating_sub(1);
                for (wi, mut word) in row_words.drain(..).enumerate() {
                    word.followed_by_space = wi < last_idx;
                    let char_count = word.text.chars().count().max(1);
                    let cw = word.rect.width / char_count as f32;
                    let font_size = (word.rect.height * 0.85).clamp(6.0, 96.0);
                    for (ci, ch) in word.text.chars().enumerate() {
                        chars.push(TextChar {
                            ch,
                            rect: PageRect::new(
                                word.rect.x + cw * ci as f32,
                                word.rect.y,
                                cw.max(0.5),
                                word.rect.height,
                            ),
                            font_size,
                            font_weight: 400,
                            is_hyphen: false,
                            is_generated: false,
                        });
                    }
                    if word.followed_by_space {
                        chars.push(TextChar {
                            ch: ' ',
                            rect: PageRect::new(
                                word.rect.right(),
                                word.rect.y,
                                (font_size * 0.28).max(1.5),
                                word.rect.height,
                            ),
                            font_size,
                            font_weight: 400,
                            is_hyphen: false,
                            is_generated: true,
                        });
                    }
                    ordered_words.push(word);
                }
            }

            let avg_confidence = if conf_count > 0 {
                conf_sum / conf_count as f32
            } else {
                0.0
            };

            Ok(OcrPageResult {
                words: ordered_words,
                page_text: PageText::from_ocr_chars(chars),
                avg_confidence,
            })
        })
    }
}

#[cfg(target_os = "macos")]
pub use vision::recognize_bgra;

#[cfg(not(target_os = "macos"))]
pub fn recognize_bgra(
    _bgra: &[u8],
    _w: usize,
    _h: usize,
    _page_size: PageSize,
    _mode: OcrMode,
) -> Result<OcrPageResult, EngineError> {
    Ok(OcrPageResult::default())
}
