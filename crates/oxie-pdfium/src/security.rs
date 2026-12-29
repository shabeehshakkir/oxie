//! Permanent PDF redaction, metadata scrubbing, and AES-256 encryption helpers.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{CString, c_int};
use std::fs::File;
use std::io::Read;
use std::sync::Arc;

use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
use lopdf::{
    Dictionary, Document, EncryptionState, EncryptionVersion, Object, ObjectId, Permissions,
    StringFormat,
};
use oxie_core::{
    EncryptOptions, EngineError, PageIndex, PageRect, PageSize, PageText, RedactionRegion, ScrubOptions,
    ScrubReport, TextChar, rects_intersect,
};

use crate::bindings::{
    FPDF_DOCUMENT, FPDF_PAGE, FPDFBitmap_BGRA, FS_RECTF, PdfiumLib,
};
use crate::edit::page_box_origin_and_height;
use crate::redact_content::Area;
use crate::render::render_page_content;

/// Read `N` cryptographically random bytes from `/dev/urandom`.
fn read_os_random<const N: usize>() -> Result<[u8; N], EngineError> {
    let mut buf = [0u8; N];
    let mut file = File::open("/dev/urandom")
        .map_err(|e| EngineError::Edit(format!("failed to open /dev/urandom: {e}")))?;
    file.read_exact(&mut buf)
        .map_err(|e| EngineError::Edit(format!("failed to read OS random bytes: {e}")))?;
    Ok(buf)
}

/// Remove metadata, XMP streams, annotations, and/or JavaScript actions from serialized PDF bytes.
pub fn scrub_pdf_bytes(
    bytes: &[u8],
    opts: &ScrubOptions,
) -> Result<(Vec<u8>, ScrubReport), EngineError> {
    let mut doc = Document::load_mem(bytes)
        .map_err(|e| EngineError::Edit(format!("failed to parse PDF for scrubbing: {e}")))?;
    if doc.is_encrypted() {
        return Err(EngineError::Edit(
            "cannot scrub an encrypted PDF without decrypting it first".to_string(),
        ));
    }

    let mut report = ScrubReport::default();
    let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();

    if opts.strip_info_dict
        && let Some(info_obj) = doc.trailer.remove(b"Info")
    {
        match info_obj {
            Object::Reference(id) => {
                let count = doc.get_dictionary(id).map(Dictionary::len).unwrap_or(1);
                report.removed_info_entries += count;
                doc.objects.remove(&id);
            }
            Object::Dictionary(dict) => {
                report.removed_info_entries += dict.len();
            }
            _ => {
                report.removed_info_entries += 1;
            }
        }
    }

    if opts.strip_xmp_metadata {
        let mut metadata_ids = HashSet::new();
        if let Ok(catalog) = doc.catalog_mut()
            && let Some(obj) = catalog.remove(b"Metadata")
        {
            report.removed_xmp_streams += 1;
            if let Ok(id) = obj.as_reference() {
                metadata_ids.insert(id);
            }
        }
        for &page_id in &page_ids {
            if let Ok(page_dict) = doc.get_dictionary_mut(page_id)
                && let Some(obj) = page_dict.remove(b"Metadata")
            {
                report.removed_xmp_streams += 1;
                if let Ok(id) = obj.as_reference() {
                    metadata_ids.insert(id);
                }
            }
        }
        for id in metadata_ids {
            doc.objects.remove(&id);
        }
    }

    if opts.strip_annotations {
        let mut annot_array_ids = HashSet::new();
        for &page_id in &page_ids {
            let (count, indirect_id) = match doc.get_dictionary(page_id).and_then(|p| p.get(b"Annots"))
            {
                Ok(Object::Array(arr)) => (arr.len(), None),
                Ok(Object::Reference(id)) => {
                    let n = doc
                        .get_object(*id)
                        .and_then(Object::as_array)
                        .map(Vec::len)
                        .unwrap_or(1);
                    (n, Some(*id))
                }
                _ => (0, None),
            };
            if let Ok(page_dict) = doc.get_dictionary_mut(page_id)
                && page_dict.remove(b"Annots").is_some()
            {
                report.removed_annotations += count;
                if let Some(id) = indirect_id {
                    annot_array_ids.insert(id);
                }
            }
        }
        for id in annot_array_ids {
            doc.objects.remove(&id);
        }
        // The form keeps its own list of the fields and what was typed in them.
        if let Ok(catalog) = doc.catalog_mut() {
            catalog.remove(b"AcroForm");
        }
    }

    if opts.strip_javascript {
        if let Ok(catalog) = doc.catalog_mut() {
            if catalog.remove(b"OpenAction").is_some() {
                report.removed_js_entries += 1;
            }
            if catalog.remove(b"AA").is_some() {
                report.removed_js_entries += 1;
            }
        }

        let names_ref = doc
            .catalog()
            .ok()
            .and_then(|c| c.get(b"Names").ok())
            .and_then(|o| o.as_reference().ok());
        if let Some(names_id) = names_ref {
            if let Ok(names_dict) = doc.get_dictionary_mut(names_id)
                && let Some(js_obj) = names_dict.remove(b"JavaScript")
            {
                report.removed_js_entries += 1;
                if let Ok(id) = js_obj.as_reference() {
                    doc.objects.remove(&id);
                }
            }
        } else if let Ok(catalog) = doc.catalog_mut()
            && let Ok(Object::Dictionary(names_dict)) = catalog.get_mut(b"Names")
            && let Some(js_obj) = names_dict.remove(b"JavaScript")
        {
            report.removed_js_entries += 1;
            if let Ok(id) = js_obj.as_reference() {
                doc.objects.remove(&id);
            }
        }

        for &page_id in &page_ids {
            if let Ok(page_dict) = doc.get_dictionary_mut(page_id)
                && page_dict.remove(b"AA").is_some()
            {
                report.removed_js_entries += 1;
            }
        }
    }

    // Whatever was unlinked above would otherwise still be readable in the file.
    doc.prune_objects();
    let mut out = Vec::new();
    doc.save_to(&mut out)
        .map_err(|e| EngineError::Edit(format!("failed to save scrubbed PDF: {e}")))?;
    Ok((out, report))
}

/// Encrypt serialized PDF bytes with PDF 2.0 AES-256 (V=5, R=6).
pub fn encrypt_pdf_bytes(bytes: &[u8], opts: &EncryptOptions) -> Result<Vec<u8>, EngineError> {
    if opts.user_password.is_empty() && opts.owner_password.is_empty() {
        return Err(EngineError::Edit(
            "at least one of user_password or owner_password must be non-empty".to_string(),
        ));
    }

    let mut doc = Document::load_mem(bytes)
        .map_err(|e| EngineError::Edit(format!("failed to parse PDF for encryption: {e}")))?;
    if doc.is_encrypted() {
        return Err(EngineError::Edit("PDF is already encrypted".to_string()));
    }

    let owner_password = if opts.owner_password.is_empty() {
        opts.user_password.as_str()
    } else {
        opts.owner_password.as_str()
    };
    let user_password = opts.user_password.as_str();

    let key: [u8; 32] = read_os_random()?;
    let mut crypt_filters: BTreeMap<Vec<u8>, Arc<dyn CryptFilter>> = BTreeMap::new();
    crypt_filters.insert(b"StdCF".to_vec(), Arc::new(Aes256CryptFilter));

    let mut permissions = Permissions::COPYABLE_FOR_ACCESSIBILITY;
    if opts.allow_print {
        permissions |= Permissions::PRINTABLE | Permissions::PRINTABLE_IN_HIGH_QUALITY;
    }
    if opts.allow_copy {
        permissions |= Permissions::COPYABLE;
    }
    if opts.allow_modify {
        permissions |= Permissions::MODIFIABLE | Permissions::ASSEMBLABLE;
    }
    if opts.allow_annotate {
        permissions |= Permissions::ANNOTABLE | Permissions::FILLABLE;
    }

    let version = EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters,
        file_encryption_key: &key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password,
        user_password,
        permissions,
    };
    let state = EncryptionState::try_from(version)
        .map_err(|e| EngineError::Edit(format!("failed to initialize AES-256 encryption: {e}")))?;

    doc.version = "2.0".to_string();
    if !doc.trailer.has(b"ID") {
        let id1: [u8; 16] = read_os_random()?;
        let id2: [u8; 16] = read_os_random()?;
        doc.trailer.set(
            b"ID",
            Object::Array(vec![
                Object::String(id1.to_vec(), StringFormat::Hexadecimal),
                Object::String(id2.to_vec(), StringFormat::Hexadecimal),
            ]),
        );
    }

    doc.encrypt(&state)
        .map_err(|e| EngineError::Edit(format!("failed to encrypt PDF: {e}")))?;

    let mut out = Vec::new();
    doc.save_to(&mut out)
        .map_err(|e| EngineError::Edit(format!("failed to save encrypted PDF: {e}")))?;
    Ok(out)
}

/// Convert PDF user-space bounds `(l, b, r, t)` into top-down page space.
fn pdf_bounds_to_page_rect(
    l: f32,
    b: f32,
    r: f32,
    t: f32,
    ox: f32,
    oy: f32,
    box_h: f32,
) -> PageRect {
    let min_x = l.min(r) - ox;
    let max_x = l.max(r) - ox;
    let min_y_pdf = b.min(t);
    let max_y_pdf = b.max(t);
    let y = box_h - (max_y_pdf - oy);
    PageRect::new(min_x, y, max_x - min_x, max_y_pdf - min_y_pdf)
}

/// Convert a top-down `PageRect` into PDF user-space `(left, bottom, right, top)`.
fn page_rect_to_pdf(r: PageRect, ox: f32, oy: f32, box_h: f32) -> (f32, f32, f32, f32) {
    let left = r.x + ox;
    let right = r.right() + ox;
    let top = (box_h - r.y) + oy;
    let bottom = (box_h - r.bottom()) + oy;
    (left.min(right), bottom.min(top), left.max(right), bottom.max(top))
}

/// Replace the page with a picture of itself in which `rects` are black. Nothing of the original
/// text or images is left.
fn flatten_page(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    page: FPDF_PAGE,
    page_size: PageSize,
    rects: &[PageRect],
) -> Result<(), EngineError> {
    let (ox, oy, box_h) = page_box_origin_and_height(lib, page, page_size);

    // 1. Remove annotations intersecting any redaction region.
    let annot_count = unsafe { (lib.fns.FPDFPage_GetAnnotCount)(page) };
    for annot_idx in (0..annot_count).rev() {
        let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, annot_idx) };
        if annot.is_null() {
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
        let annot_rect = pdf_bounds_to_page_rect(r.left, r.bottom, r.right, r.top, ox, oy, box_h);
        if rects.iter().any(|&rr| rects_intersect(annot_rect, rr)) {
            unsafe {
                (lib.fns.FPDFPage_RemoveAnnot)(page, annot_idx);
            }
        }
    }

    let obj_count = unsafe { (lib.fns.FPDFPage_CountObjects)(page) };
    {
        // Scanned or embedded-image page: rasterize, burn opaque black pixels, replace all objects.
        let max_dim = page_size.width_pt.max(page_size.height_pt).max(1.0);
        let scale = (240.0_f32 / 72.0).min(2400.0 / max_dim).max(1.0);
        let (mut buf, w, h) = render_page_content(lib, page, page_size, scale).ok_or_else(|| {
            EngineError::Edit("failed to render page for image redaction".to_string())
        })?;

        let scale_x = w as f32 / page_size.width_pt.max(1.0);
        let scale_y = h as f32 / page_size.height_pt.max(1.0);
        {
            let (pixels, _) = buf.as_chunks_mut::<4>();
            for &rr in rects {
                let x0 = (rr.x * scale_x).floor().clamp(0.0, w as f32) as usize;
                let x1 = (rr.right() * scale_x).ceil().clamp(0.0, w as f32) as usize;
                let y0 = (rr.y * scale_y).floor().clamp(0.0, h as f32) as usize;
                let y1 = (rr.bottom() * scale_y).ceil().clamp(0.0, h as f32) as usize;
                for py in y0..y1 {
                    let row_start = py * w;
                    for px in &mut pixels[row_start + x0..row_start + x1] {
                        *px = [0, 0, 0, 255];
                    }
                }
            }
        }

        // Remove and destroy every existing page object so underlying image data is gone.
        for obj_idx in (0..obj_count).rev() {
            let obj = unsafe { (lib.fns.FPDFPage_GetObject)(page, obj_idx) };
            if !obj.is_null() && unsafe { (lib.fns.FPDFPage_RemoveObject)(page, obj) } != 0 {
                unsafe { (lib.fns.FPDFPageObj_Destroy)(obj) };
            }
        }

        let stride = (w * 4) as c_int;
        let bitmap = unsafe {
            (lib.fns.FPDFBitmap_CreateEx)(
                w as c_int,
                h as c_int,
                FPDFBitmap_BGRA,
                buf.as_mut_ptr().cast(),
                stride,
            )
        };
        if bitmap.is_null() {
            return Err(EngineError::Edit(
                "failed to create bitmap for redacted page".to_string(),
            ));
        }

        let img_obj = unsafe { (lib.fns.FPDFPageObj_NewImageObj)(doc) };
        if img_obj.is_null() {
            unsafe { (lib.fns.FPDFBitmap_Destroy)(bitmap) };
            return Err(EngineError::Edit(
                "failed to create image object for redacted page".to_string(),
            ));
        }

        let mut page_handle = page;
        let ok_bmp = unsafe { (lib.fns.FPDFImageObj_SetBitmap)(&mut page_handle, 1, img_obj, bitmap) };
        let ok_mat = unsafe {
            (lib.fns.FPDFImageObj_SetMatrix)(
                img_obj,
                page_size.width_pt as f64,
                0.0,
                0.0,
                page_size.height_pt as f64,
                ox as f64,
                oy as f64,
            )
        };
        let ok_ins = if ok_bmp != 0 && ok_mat != 0 {
            unsafe { (lib.fns.FPDFPage_InsertObject)(page, img_obj) }
        } else {
            0
        };
        if ok_ins == 0 {
            unsafe {
                (lib.fns.FPDFPageObj_Destroy)(img_obj);
                (lib.fns.FPDFBitmap_Destroy)(bitmap);
            }
            return Err(EngineError::Edit(
                "failed to embed redacted page image".to_string(),
            ));
        }

        unsafe {
            (lib.fns.FPDFPage_GenerateContent)(page);
            (lib.fns.FPDFBitmap_Destroy)(bitmap);
        }
    }
    Ok(())
}

/// Group the usable regions by page.
pub(crate) fn regions_by_page(
    page_sizes: &[PageSize],
    regions: &[RedactionRegion],
) -> BTreeMap<PageIndex, Vec<PageRect>> {
    let mut by_page: BTreeMap<PageIndex, Vec<PageRect>> = BTreeMap::new();
    for region in regions {
        if region.page.as_usize() < page_sizes.len() && region.rect.width > 0.0 && region.rect.height > 0.0 {
            by_page.entry(region.page).or_default().push(region.rect);
        }
    }
    by_page
}

/// The same rectangles in PDF user space. Caller must hold `lib.api_lock`.
pub(crate) fn pdf_areas(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    page_sizes: &[PageSize],
    by_page: &BTreeMap<PageIndex, Vec<PageRect>>,
) -> Result<BTreeMap<PageIndex, Vec<Area>>, EngineError> {
    let mut out = BTreeMap::new();
    for (&index, rects) in by_page {
        let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, index.0 as c_int) };
        if page.is_null() {
            return Err(EngineError::PageOutOfRange(index.0));
        }
        let (ox, oy, box_h) = page_box_origin_and_height(lib, page, page_sizes[index.as_usize()]);
        unsafe { (lib.fns.FPDF_ClosePage)(page) };
        let areas = rects.iter().map(|&r| {
            let (l, b, r, t) = page_rect_to_pdf(r, ox, oy, box_h);
            [l, b, r, t].map(f64::from)
        });
        out.insert(index, areas.collect());
    }
    Ok(out)
}

/// Letter widths of one of the fonts every PDF reader supplies. Caller must hold `lib.api_lock`.
pub(crate) fn standard_font_widths(lib: &PdfiumLib, name: &str) -> Option<Vec<f64>> {
    const HIGH: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";
    let name = CString::new(name).ok()?;
    let doc = unsafe { (lib.fns.FPDF_CreateNewDocument)() };
    if doc.is_null() {
        return None;
    }
    let font = unsafe { (lib.fns.FPDFText_LoadStandardFont)(doc, name.as_ptr()) };
    let widths = (!font.is_null()).then(|| {
        let widths = (0..=255u8).map(|code| {
            let ch = match code {
                0x80..=0x9f => HIGH.chars().nth(usize::from(code - 0x80)).unwrap_or(' '),
                _ => char::from(code),
            };
            let mut width = 0.0;
            unsafe { (lib.fns.FPDFFont_GetGlyphWidth)(font, ch as u32, 1000.0, &mut width) };
            f64::from(width)
        });
        let widths = widths.collect();
        unsafe { (lib.fns.FPDFFont_Close)(font) };
        widths
    });
    unsafe { (lib.fns.FPDF_CloseDocument)(doc) };
    widths
}

fn middle(r: PageRect) -> (f32, f32) {
    (r.x + r.width / 2.0, r.y + r.height / 2.0)
}

fn is_printed(c: &&TextChar) -> bool {
    !c.is_generated && !c.is_hyphen && !c.ch.is_whitespace() && !c.ch.is_control()
}

/// Whether `after` is `before` with exactly the letters in `rects` gone and nothing else moved.
pub(crate) fn only_removed(before: &PageText, after: &PageText, rects: &[PageRect]) -> bool {
    let covered = |r: PageRect| {
        let (x, y) = middle(r);
        rects.iter().any(|a| x > a.x && x < a.right() && y > a.y && y < a.bottom())
    };
    !after.chars.iter().filter(is_printed).any(|c| covered(c.rect)) && rest_unmoved(before, after, rects)
}

/// Whether the letters of `before` outside `rects` are all where they were.
pub(crate) fn rest_unmoved(before: &PageText, after: &PageText, rects: &[PageRect]) -> bool {
    // Letters on the edge of a box may go either way.
    let clear = |r: PageRect| {
        let core = PageRect::new(r.x + r.width * 0.2, r.y + r.height * 0.2, r.width * 0.6, r.height * 0.6);
        !rects.iter().any(|&a| rects_intersect(core, a))
    };
    let mut left: HashMap<char, Vec<(f32, f32)>> = HashMap::new();
    for c in after.chars.iter().filter(is_printed) {
        left.entry(c.ch).or_default().push(middle(c.rect));
    }
    before.chars.iter().filter(is_printed).filter(|c| clear(c.rect)).all(|c| {
        let (x, y) = middle(c.rect);
        let Some(spots) = left.get_mut(&c.ch) else { return false };
        let found = spots.iter().position(|s| (s.0 - x).abs() < 0.75 && (s.1 - y).abs() < 0.75);
        found.map(|i| spots.swap_remove(i)).is_some()
    })
}

/// Turn pages into pictures with their regions blacked out. Caller must hold `lib.api_lock`.
pub(crate) fn flatten_pages(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    page_sizes: &[PageSize],
    by_page: &BTreeMap<PageIndex, Vec<PageRect>>,
    pages: &BTreeSet<PageIndex>,
) -> Result<(), EngineError> {
    for &index in pages {
        let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, index.0 as c_int) };
        if page.is_null() {
            return Err(EngineError::PageOutOfRange(index.0));
        }
        // The regions are measured on the page before it is turned.
        let turn = unsafe { (lib.fns.FPDFPage_GetRotation)(page) };
        let mut size = page_sizes[index.as_usize()];
        if turn % 2 != 0 {
            size = PageSize::new(size.height_pt, size.width_pt);
        }
        unsafe { (lib.fns.FPDFPage_SetRotation)(page, 0) };
        let result = flatten_page(lib, doc, page, size, &by_page[&index]);
        unsafe {
            (lib.fns.FPDFPage_SetRotation)(page, turn);
            (lib.fns.FPDF_ClosePage)(page);
        }
        result?;
    }
    Ok(())
}
