use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ffi::c_ulong;

use oxie_core::{
    EngineError, LinkTarget, PageFrame, PageIndex, PageLink, PagePoint, PageRect, PageSize, PageText, TextChar,
};

use crate::bindings::{
    FPDF_DEST, FPDF_DOCUMENT, FPDF_LINK, FS_RECTF, PDFACTION_GOTO, PDFACTION_URI, PdfiumLib,
};
use crate::signature::page_frame;

pub fn extract_page_text(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    page_index: PageIndex,
    page_size: PageSize,
) -> Result<PageText, EngineError> {
    let _guard = lib.api_lock.lock();
    let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, page_index.0 as i32) };
    if page.is_null() {
        return Err(EngineError::PageOutOfRange(page_index.0));
    }

    let frame = page_frame(lib, page, page_size);
    let text_page = unsafe { (lib.fns.FPDFText_LoadPage)(page) };
    if text_page.is_null() {
        unsafe { (lib.fns.FPDF_ClosePage)(page) };
        return Ok(PageText::default());
    }

    let count = unsafe { (lib.fns.FPDFText_CountChars)(text_page) };
    let mut chars = Vec::with_capacity(count.max(0) as usize);

    for i in 0..count.max(0) {
        let code = unsafe { (lib.fns.FPDFText_GetUnicode)(text_page, i) };
        if code == 0 {
            continue;
        }
        let Some(ch) = char::from_u32(code) else {
            continue;
        };

        let mut loose = FS_RECTF {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        };
        let loose_ok = unsafe { (lib.fns.FPDFText_GetLooseCharBox)(text_page, i, &mut loose) };
        let rect = if loose_ok != 0 && (loose.right - loose.left).abs() > 0.01 && (loose.top - loose.bottom).abs() > 0.01 {
            frame.rect_from_pdf([loose.left, loose.bottom, loose.right, loose.top])
        } else {
            let (mut left, mut right, mut bottom, mut top) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
            let ok = unsafe {
                (lib.fns.FPDFText_GetCharBox)(
                    text_page,
                    i,
                    &mut left,
                    &mut right,
                    &mut bottom,
                    &mut top,
                )
            };
            if ok != 0 {
                frame.rect_from_pdf([left as f32, bottom as f32, right as f32, top as f32])
            } else {
                PageRect::new(0.0, 0.0, 0.0, 0.0)
            }
        };

        let font_size = unsafe { (lib.fns.FPDFText_GetFontSize)(text_page, i) } as f32;
        let font_weight = unsafe { (lib.fns.FPDFText_GetFontWeight)(text_page, i) };
        let is_hyphen = unsafe { (lib.fns.FPDFText_IsHyphen)(text_page, i) } == 1;
        let is_generated = unsafe { (lib.fns.FPDFText_IsGenerated)(text_page, i) } == 1;

        chars.push(TextChar {
            ch,
            rect,
            font_size: if font_size.is_finite() && font_size > 0.0 {
                font_size
            } else {
                rect.height
            },
            font_weight: if font_weight > 0 { font_weight } else { 400 },
            is_hyphen,
            is_generated,
        });
    }

    unsafe {
        (lib.fns.FPDFText_ClosePage)(text_page);
        (lib.fns.FPDF_ClosePage)(page);
    }

    Ok(PageText::from_chars(chars))
}

/// Where on its page a destination is, in PDF coordinates.
fn dest_point(lib: &PdfiumLib, dest: FPDF_DEST) -> Option<(f32, f32)> {
    const FIT_H: c_ulong = 3;
    const FIT_R: c_ulong = 5;
    const FIT_BH: c_ulong = 7;
    let (mut has_x, mut has_y, mut has_zoom) = (0, 0, 0);
    let (mut x, mut y, mut zoom) = (0.0, 0.0, 0.0);
    let ok = unsafe {
        (lib.fns.FPDFDest_GetLocationInPage)(
            dest, &mut has_x, &mut has_y, &mut has_zoom, &mut x, &mut y, &mut zoom,
        )
    };
    if ok != 0 && has_y != 0 {
        return Some((if has_x != 0 { x } else { 0.0 }, y));
    }
    let mut count: c_ulong = 0;
    let mut values = [0.0_f32; 4];
    match unsafe { (lib.fns.FPDFDest_GetView)(dest, &mut count, values.as_mut_ptr()) } {
        FIT_H | FIT_BH if count >= 1 => Some((0.0, values[0])),
        FIT_R if count >= 4 => Some((values[0], values[3])),
        _ => None,
    }
}

pub fn extract_page_links(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    page_index: PageIndex,
    page_size: PageSize,
    page_sizes: &[PageSize],
) -> Result<Vec<PageLink>, EngineError> {
    let _guard = lib.api_lock.lock();
    let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, page_index.0 as i32) };
    if page.is_null() {
        return Err(EngineError::PageOutOfRange(page_index.0));
    }

    let frame = page_frame(lib, page, page_size);
    let mut links = Vec::new();
    // Many links lead to the same few pages.
    let mut frames: HashMap<u32, PageFrame> = HashMap::new();
    let mut target_of = |dest: FPDF_DEST, idx: u32| {
        let point = dest_point(lib, dest).and_then(|(x, y)| {
            let frame = match frames.entry(idx) {
                Entry::Occupied(e) => *e.get(),
                Entry::Vacant(e) => {
                    let to = unsafe { (lib.fns.FPDF_LoadPage)(doc, idx as i32) };
                    if to.is_null() {
                        return None;
                    }
                    let frame = page_frame(lib, to, page_sizes.get(idx as usize).copied()?);
                    unsafe { (lib.fns.FPDF_ClosePage)(to) };
                    *e.insert(frame)
                }
            };
            let r = frame.rect_from_pdf([x, y, x, y]);
            Some(PagePoint::new(r.x, r.y))
        });
        LinkTarget::InternalPage(PageIndex::new(idx), point)
    };
    let mut start_pos = 0_i32;
    let mut link: FPDF_LINK = std::ptr::null_mut();

    while unsafe { (lib.fns.FPDFLink_Enumerate)(page, &mut start_pos, &mut link) } != 0 {
        let mut raw_rect = FS_RECTF {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        };
        if unsafe { (lib.fns.FPDFLink_GetAnnotRect)(link, &mut raw_rect) } == 0 {
            continue;
        }
        let rect = frame.rect_from_pdf([raw_rect.left, raw_rect.bottom, raw_rect.right, raw_rect.top]);

        let dest = unsafe { (lib.fns.FPDFLink_GetDest)(doc, link) };
        if !dest.is_null() {
            let idx = unsafe { (lib.fns.FPDFDest_GetDestPageIndex)(doc, dest) };
            if idx >= 0 {
                links.push(PageLink {
                    rect,
                    target: target_of(dest, idx as u32),
                });
                continue;
            }
        }

        let action = unsafe { (lib.fns.FPDFLink_GetAction)(link) };
        if !action.is_null() {
            let kind = unsafe { (lib.fns.FPDFAction_GetType)(action) };
            if kind == PDFACTION_GOTO {
                let d = unsafe { (lib.fns.FPDFAction_GetDest)(doc, action) };
                if !d.is_null() {
                    let idx = unsafe { (lib.fns.FPDFDest_GetDestPageIndex)(doc, d) };
                    if idx >= 0 {
                        links.push(PageLink {
                            rect,
                            target: target_of(d, idx as u32),
                        });
                    }
                }
            } else if kind == PDFACTION_URI {
                let len = unsafe {
                    (lib.fns.FPDFAction_GetURIPath)(doc, action, std::ptr::null_mut(), 0)
                };
                if len > 1 {
                    let mut buf = vec![0u8; len as usize];
                    let written = unsafe {
                        (lib.fns.FPDFAction_GetURIPath)(
                            doc,
                            action,
                            buf.as_mut_ptr().cast(),
                            len,
                        )
                    };
                    if written > 1 {
                        let slice = &buf[..(written as usize).saturating_sub(1)];
                        let uri = String::from_utf8_lossy(slice).to_string();
                        if !uri.is_empty() {
                            links.push(PageLink {
                                rect,
                                target: LinkTarget::ExternalUri(uri),
                            });
                        }
                    }
                }
            }
        }
    }

    // Also auto-detect plain-text URLs (https://, www., mailto:) via PDFium web links.
    let text_page = unsafe { (lib.fns.FPDFText_LoadPage)(page) };
    if !text_page.is_null() {
        let web_links = unsafe { (lib.fns.FPDFLink_LoadWebLinks)(text_page) };
        if !web_links.is_null() {
            let web_count = unsafe { (lib.fns.FPDFLink_CountWebLinks)(web_links) };
            for i in 0..web_count.max(0) {
                let u16_len =
                    unsafe { (lib.fns.FPDFLink_GetURL)(web_links, i, std::ptr::null_mut(), 0) };
                if u16_len <= 1 {
                    continue;
                }
                let mut u16_buf = vec![0u16; u16_len as usize];
                let copied = unsafe {
                    (lib.fns.FPDFLink_GetURL)(web_links, i, u16_buf.as_mut_ptr(), u16_len)
                };
                if copied <= 1 {
                    continue;
                }
                let uri = String::from_utf16_lossy(&u16_buf[..(copied as usize - 1)]);
                if uri.is_empty() {
                    continue;
                }
                let rect_count = unsafe { (lib.fns.FPDFLink_CountRects)(web_links, i) };
                for r_idx in 0..rect_count.max(0) {
                    let (mut l, mut t, mut r, mut b) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
                    if unsafe {
                        (lib.fns.FPDFLink_GetRect)(web_links, i, r_idx, &mut l, &mut t, &mut r, &mut b)
                    } != 0
                    {
                        let rect = frame.rect_from_pdf([l as f32, b as f32, r as f32, t as f32]);
                        let dup = links.iter().any(|existing| {
                            existing.rect.intersects(rect)
                                && matches!(&existing.target, LinkTarget::ExternalUri(u) if u == &uri)
                        });
                        if !dup {
                            links.push(PageLink {
                                rect,
                                target: LinkTarget::ExternalUri(uri.clone()),
                            });
                        }
                    }
                }
            }
            unsafe { (lib.fns.FPDFLink_CloseWebLinks)(web_links) };
        }
        unsafe { (lib.fns.FPDFText_ClosePage)(text_page) };
    }

    unsafe { (lib.fns.FPDF_ClosePage)(page) };
    Ok(links)
}
