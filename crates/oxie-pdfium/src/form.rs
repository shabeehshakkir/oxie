//! Extracts interactive AcroForm widgets and vector line/box geometry from a PDFium page
//! and builds a column-aware `PageFormLayout`.

use std::ffi::{c_int, c_ulong};

use oxie_core::{
    Control, ControlAction, ControlKind, EngineError, FormField, FormFieldKind, FormFieldSource, LinkTarget,
    PageFormLayout, PageFrame, PageIndex, PageRect, PlacedControl,
    PageSize, PageText, TextChar, TypedNote, VectorBox, VectorSegment, analyze_page_form,
};

use crate::bindings::{
    FPDF_ANNOT_FREETEXT, FPDF_ANNOT_INK, FPDF_ANNOT_LINK, FPDF_ANNOT_STAMP, FPDF_ANNOT_WIDGET, FPDF_ANNOTATION, FPDF_DOCUMENT, FPDF_FORMFIELD_PUSHBUTTON, FPDF_FORMFLAG_REQUIRED, FPDF_FORMFIELD_CHECKBOX, FPDF_FORMFIELD_COMBOBOX,
    FPDF_FORMFIELD_LISTBOX, FPDF_FORMFIELD_RADIOBUTTON, FPDF_FORMFIELD_TEXTFIELD, FPDF_FORMHANDLE,
    FPDF_FORMFLAG_READONLY, FPDF_FORMFLAG_TEXT_MULTILINE, FPDF_PAGE, FPDF_PAGEOBJ_FORM,
    FPDF_PAGEOBJ_IMAGE, FPDF_PAGEOBJ_PATH, FPDF_PAGEOBJECT, FPDF_SEGMENT_BEZIERTO, FPDF_SEGMENT_LINETO,
    FPDF_SEGMENT_MOVETO, FS_MATRIX, FS_RECTF, PdfiumLib, decode_utf16le_nul,
};
use crate::raster::{INK_CHAR, SCAN_SCALE, ScanGeometry, analyze_scan};
use crate::render::render_page_content;

const IDENTITY_MATRIX: FS_MATRIX = FS_MATRIX {
    a: 1.0,
    b: 0.0,
    c: 0.0,
    d: 1.0,
    e: 0.0,
    f: 0.0,
};

fn annot_rect(lib: &PdfiumLib, annot: FPDF_ANNOTATION, frame: &PageFrame) -> Option<PageRect> {
    let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
    let ok = unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut r) } != 0;
    ok.then(|| frame.rect_from_pdf([r.left, r.bottom, r.right, r.top]))
}

fn concat_matrix(outer: FS_MATRIX, inner: FS_MATRIX) -> FS_MATRIX {
    FS_MATRIX {
        a: outer.a * inner.a + outer.c * inner.b,
        b: outer.b * inner.a + outer.d * inner.b,
        c: outer.a * inner.c + outer.c * inner.d,
        d: outer.b * inner.c + outer.d * inner.d,
        e: outer.a * inner.e + outer.c * inner.f + outer.e,
        f: outer.b * inner.e + outer.d * inner.f + outer.f,
    }
}

fn transform_pt(m: FS_MATRIX, x: f32, y: f32) -> (f32, f32) {
    (m.a * x + m.c * y + m.e, m.b * x + m.d * y + m.f)
}

pub(crate) fn read_u16_buf(query: impl Fn(*mut u16, c_ulong) -> c_ulong) -> String {
    let len = query(std::ptr::null_mut(), 0);
    if len <= 2 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize).div_ceil(2)];
    let written = query(buf.as_mut_ptr(), len);
    if written <= 2 {
        return String::new();
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), written as usize) };
    decode_utf16le_nul(bytes)
}

pub fn extract_page_form_layout(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    form_handle: FPDF_FORMHANDLE,
    page_index: PageIndex,
    page_size: PageSize,
    page_text: Option<&PageText>,
) -> Result<PageFormLayout, EngineError> {
    let _guard = lib.api_lock.lock();
    let page = unsafe { (lib.fns.FPDF_LoadPage)(doc, page_index.0 as c_int) };
    if page.is_null() {
        return Err(EngineError::PageOutOfRange(page_index.0));
    }
    if !form_handle.is_null() {
        unsafe { (lib.fns.FORM_OnAfterLoadPage)(page, form_handle) };
    }

    let frame = crate::signature::page_frame(lib, page, page_size);
    let signatures = crate::signature::list(lib, page, page_size);
    let shapes = crate::shape::list(lib, page, page_size).into_iter().map(|(_, s)| s).collect();
    let mut acro_fields = Vec::new();
    let mut controls = Vec::new();

    if !form_handle.is_null() {
        let annot_count = unsafe { (lib.fns.FPDFPage_GetAnnotCount)(page) }.max(0);
        for i in 0..annot_count {
            let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, i) };
            if annot.is_null() {
                continue;
            }
            let subtype = unsafe { (lib.fns.FPDFAnnot_GetSubtype)(annot) };
            if subtype == FPDF_ANNOT_LINK
                && let Some(rect) = annot_rect(lib, annot, &frame)
            {
                let link = unsafe { (lib.fns.FPDFAnnot_GetLink)(annot) };
                let to_page = |_, page| LinkTarget::InternalPage(PageIndex::new(page), None);
                let action = match crate::text::link_target(lib, doc, link, to_page) {
                    Some(LinkTarget::InternalPage(page, _)) => ControlAction::Page(page),
                    Some(LinkTarget::ExternalUri(uri)) => ControlAction::Web(uri),
                    None => ControlAction::None,
                };
                let control =
                    Control { kind: ControlKind::Link { action }, rect, name: String::new(), required: false };
                controls.push(PlacedControl { annot_index: i as u32, control });
            }
            if subtype != FPDF_ANNOT_WIDGET {
                unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
                continue;
            }

            let Some(rect) = annot_rect(lib, annot, &frame) else {
                unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
                continue;
            };
            let ftype = unsafe { (lib.fns.FPDFAnnot_GetFormFieldType)(form_handle, annot) };
            let flags = unsafe { (lib.fns.FPDFAnnot_GetFormFieldFlags)(form_handle, annot) };
            let read_only = (flags & FPDF_FORMFLAG_READONLY) != 0;
            let multiline = (flags & FPDF_FORMFLAG_TEXT_MULTILINE) != 0;

            let name = read_u16_buf(|buf, len| unsafe {
                (lib.fns.FPDFAnnot_GetFormFieldName)(form_handle, annot, buf, len)
            });
            let mut font_size_pt = 11.0_f32;
            let mut fs_out = 0.0_f32;
            if unsafe { (lib.fns.FPDFAnnot_GetFontSize)(form_handle, annot, &mut fs_out) } != 0
                && fs_out > 2.0
            {
                font_size_pt = fs_out.clamp(6.0, 32.0);
            }

            let kind = match ftype {
                FPDF_FORMFIELD_CHECKBOX => {
                    let checked =
                        unsafe { (lib.fns.FPDFAnnot_IsChecked)(form_handle, annot) } != 0;
                    Some(FormFieldKind::CheckBox { checked })
                }
                FPDF_FORMFIELD_RADIOBUTTON => {
                    let checked =
                        unsafe { (lib.fns.FPDFAnnot_IsChecked)(form_handle, annot) } != 0;
                    Some(FormFieldKind::RadioButton { checked })
                }
                FPDF_FORMFIELD_TEXTFIELD => {
                    let value = read_u16_buf(|buf, len| unsafe {
                        (lib.fns.FPDFAnnot_GetFormFieldValue)(form_handle, annot, buf, len)
                    });
                    Some(FormFieldKind::TextField { value, multiline })
                }
                FPDF_FORMFIELD_COMBOBOX | FPDF_FORMFIELD_LISTBOX => {
                    let opt_count =
                        unsafe { (lib.fns.FPDFAnnot_GetOptionCount)(form_handle, annot) }.max(0);
                    let mut options = Vec::with_capacity(opt_count as usize);
                    let mut selected = None;
                    for oi in 0..opt_count {
                        let label = read_u16_buf(|buf, len| unsafe {
                            (lib.fns.FPDFAnnot_GetOptionLabel)(form_handle, annot, oi, buf, len)
                        });
                        if selected.is_none()
                            && unsafe {
                                (lib.fns.FPDFAnnot_IsOptionSelected)(form_handle, annot, oi)
                            } != 0
                        {
                            selected = Some(oi as usize);
                        }
                        options.push(label);
                    }
                    if ftype == FPDF_FORMFIELD_COMBOBOX {
                        let value = read_u16_buf(|buf, len| unsafe {
                            (lib.fns.FPDFAnnot_GetFormFieldValue)(form_handle, annot, buf, len)
                        });
                        Some(FormFieldKind::ComboBox {
                            options,
                            selected,
                            value,
                        })
                    } else {
                        Some(FormFieldKind::ListBox { options, selected })
                    }
                }
                _ => None,
            };

            unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
            let control_kind = match &kind {
                Some(FormFieldKind::TextField { multiline, .. }) => {
                    ControlKind::Text { multiline: *multiline, comb: None }
                }
                Some(FormFieldKind::CheckBox { .. }) => ControlKind::CheckBox,
                Some(FormFieldKind::ComboBox { options, .. }) => ControlKind::Choice { options: options.clone() },
                // The document session adds what it says and does.
                None if ftype == FPDF_FORMFIELD_PUSHBUTTON => {
                    ControlKind::Button { title: String::new(), color: [128; 3], action: ControlAction::None }
                }
                _ => ControlKind::Other,
            };
            let required = (flags & FPDF_FORMFLAG_REQUIRED) != 0;
            let control = Control { kind: control_kind, rect, name: name.clone(), required };
            controls.push(PlacedControl { annot_index: i as u32, control });
            if let Some(kind) = kind {
                acro_fields.push(FormField {
                    id: 0,
                    page: page_index,
                    rect,
                    source: FormFieldSource::AcroWidget {
                        annot_index: i as u32,
                    },
                    kind,
                    name,
                    font_size_pt,
                    read_only,
                });
            }
        }
    }

    let (notes, marks) = read_overlay_annotations(lib, page, &frame);

    // Extract vector line segments, thin bars, and closed boxes (including CTM & Form XObjects).
    let mut segments = Vec::new();
    let mut boxes = Vec::new();
    let mut images = ImageCover::default();
    let obj_count = unsafe { (lib.fns.FPDFPage_CountObjects)(page) }.max(0);
    let top_objs: Vec<FPDF_PAGEOBJECT> = (0..obj_count)
        .filter_map(|oi| {
            let obj = unsafe { (lib.fns.FPDFPage_GetObject)(page, oi) };
            if obj.is_null() { None } else { Some(obj) }
        })
        .collect();
    collect_page_objects(
        lib,
        &top_objs,
        IDENTITY_MATRIX,
        &frame,
        page_size,
        0,
        &mut segments,
        &mut boxes,
        &mut images,
    );

    // A page that is mostly image is a scan: its lines and boxes are only in the pixels.
    let page_area = page_size.width_pt * page_size.height_pt;
    let is_image_page = images.area >= page_area * 0.5;
    let scan = is_image_page
        .then(|| render_page_content(lib, page, page_size, SCAN_SCALE))
        .flatten()
        .map(|(px, w, h)| analyze_scan(&px, w, h, SCAN_SCALE));

    if !form_handle.is_null() {
        unsafe { (lib.fns.FORM_OnBeforeClosePage)(page, form_handle) };
    }
    unsafe { (lib.fns.FPDF_ClosePage)(page) };

    let mut layout = if let Some(scan) = scan {
        segments.extend(&scan.segments);
        boxes.extend(&scan.boxes);
        let text = text_with_ink(page_text, &scan);
        let has_real_text = page_text.is_some_and(|t| {
            t.chars
                .iter()
                .any(|c| !c.ch.is_whitespace() && c.ch != INK_CHAR)
        });
        let mut layout =
            analyze_page_form(page_index, page_size, &segments, &boxes, Some(&text), acro_fields);
        keep_blank_parts(&mut layout, &scan.ink, has_real_text);
        layout
    } else {
        analyze_page_form(page_index, page_size, &segments, &boxes, page_text, acro_fields)
    };
    layout.scan_px_per_pt = (is_image_page && images.pixels > 0.0)
        .then(|| (images.pixels / images.area).sqrt());
    layout.signatures = signatures;
    layout.shapes = shapes;
    layout.controls = controls;
    layout.attach_annotations(notes, &marks);
    Ok(layout)
}

/// The page's own text plus the printed marks of a scan that no text layer accounts for.
fn text_with_ink(page_text: Option<&PageText>, scan: &ScanGeometry) -> PageText {
    let mut chars = page_text.map(|t| t.chars.clone()).unwrap_or_default();
    let known: Vec<PageRect> = chars
        .iter()
        .filter(|c| !c.ch.is_whitespace() && c.rect.width > 0.0)
        .map(|c| c.rect)
        .collect();
    chars.extend(scan.ink.iter().filter(|c| {
        let (x, y) = (c.rect.x + c.rect.width * 0.5, c.rect.y + c.rect.height * 0.5);
        !known.iter().any(|k| {
            x >= k.x - 2.0 && x <= k.right() + 2.0 && y >= k.y - 3.0 && y <= k.bottom() + 3.0
        })
    }));
    PageText::from_chars(chars)
}

/// Fields found on a scan may have print in them that cannot be read. Keep the empty part
/// of a writing line, and drop other fields that are not blank.
fn keep_blank_parts(layout: &mut PageFormLayout, ink: &[TextChar], has_real_text: bool) {
    layout.fields.retain_mut(|field| {
        if field.is_acro() || !field.kind.is_text_editable() {
            return true;
        }
        let r = field.rect;
        // Columns guessed from text alignment alone; unread marks are too vague for that,
        // but OCR'd or embedded real text gives reliable column geometry.
        let is_table_guess = !has_real_text
            && matches!(field.kind, FormFieldKind::TableCell { .. })
            && field.name.starts_with("Col ");
        if !field.kind.current_text().contains(INK_CHAR) {
            return !is_table_guess;
        }
        let FormFieldKind::BlankLine { existing_text } = &mut field.kind else {
            return false;
        };
        let mut print: Vec<(f32, f32)> = ink
            .iter()
            .map(|c| c.rect)
            .filter(|c| c.right() > r.x && c.x < r.right())
            .filter(|c| c.bottom() > r.y + 1.0 && c.y < r.bottom() - 1.0)
            .map(|c| (c.x, c.right()))
            .collect();
        print.push((r.right(), r.right()));
        print.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut from, mut best) = (r.x, (r.x, r.x));
        for (x1, x2) in print {
            if x1 - from > best.1 - best.0 {
                best = (from, x1);
            }
            from = from.max(x2 + 3.0);
        }
        field.rect = PageRect::new(best.0, r.y, best.1 - best.0, r.height);
        *existing_text = existing_text.replace(INK_CHAR, "").trim().to_string();
        field.rect.width >= 40.0
    });
}

/// Largest stamp or ink drawing that can pass for a tick in a checkbox.
pub(crate) const MAX_MARK_PT: f32 = 45.0;

/// Text annotations, and stamps or ink small enough to be ticks.
fn read_overlay_annotations(
    lib: &PdfiumLib,
    page: FPDF_PAGE,
    frame: &PageFrame,
) -> (Vec<TypedNote>, Vec<PageRect>) {
    let (mut notes, mut marks) = (Vec::new(), Vec::new());
    let count = unsafe { (lib.fns.FPDFPage_GetAnnotCount)(page) }.max(0);
    for i in 0..count {
        let annot = unsafe { (lib.fns.FPDFPage_GetAnnot)(page, i) };
        if annot.is_null() {
            continue;
        }
        let subtype = unsafe { (lib.fns.FPDFAnnot_GetSubtype)(annot) };
        let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
        if unsafe { (lib.fns.FPDFAnnot_GetRect)(annot, &mut r) } != 0 {
            let rect = frame.rect_from_pdf([r.left, r.bottom, r.right, r.top]);
            if subtype == FPDF_ANNOT_FREETEXT {
                let text = read_u16_buf(|buf, len| unsafe {
                    (lib.fns.FPDFAnnot_GetStringValue)(annot, c"Contents".as_ptr(), buf, len)
                });
                if !text.trim().is_empty() {
                    notes.push(TypedNote { rect, text: text.replace('\r', "\n") });
                }
            } else if matches!(subtype, FPDF_ANNOT_STAMP | FPDF_ANNOT_INK)
                && rect.width.max(rect.height) <= MAX_MARK_PT
                && !crate::signature::is_drawing(lib, annot)
            {
                marks.push(rect);
            }
        }
        unsafe { (lib.fns.FPDFPage_CloseAnnot)(annot) };
    }
    (notes, marks)
}

/// How much of a page is images, and how finely they are sampled.
#[derive(Default)]
struct ImageCover {
    area: f32,
    pixels: f32,
}

#[allow(clippy::too_many_arguments)]
fn collect_page_objects(
    lib: &PdfiumLib,
    objs: &[FPDF_PAGEOBJECT],
    parent_ctm: FS_MATRIX,
    frame: &PageFrame,
    page_size: PageSize,
    depth: u8,
    segments: &mut Vec<VectorSegment>,
    boxes: &mut Vec<VectorBox>,
    images: &mut ImageCover,
) {
    if depth >= 8 {
        return;
    }

    for &obj in objs {
        if obj.is_null() {
            continue;
        }
        let obj_type = unsafe { (lib.fns.FPDFPageObj_GetType)(obj) };
        if obj_type == FPDF_PAGEOBJ_FORM {
            let mut local_m = IDENTITY_MATRIX;
            let _ = unsafe { (lib.fns.FPDFPageObj_GetMatrix)(obj, &mut local_m) };
            let ctm = concat_matrix(parent_ctm, local_m);
            let child_count = unsafe { (lib.fns.FPDFFormObj_CountObjects)(obj) }.max(0);
            let children: Vec<FPDF_PAGEOBJECT> = (0..child_count)
                .filter_map(|ci| {
                    let child = unsafe { (lib.fns.FPDFFormObj_GetObject)(obj, ci as c_ulong) };
                    if child.is_null() { None } else { Some(child) }
                })
                .collect();
            collect_page_objects(
                lib,
                &children,
                ctm,
                frame,
                page_size,
                depth + 1,
                segments,
                boxes,
                images,
            );
            continue;
        }
        if obj_type == FPDF_PAGEOBJ_IMAGE {
            // An image fills the unit square under its matrix.
            let mut local_m = IDENTITY_MATRIX;
            let _ = unsafe { (lib.fns.FPDFPageObj_GetMatrix)(obj, &mut local_m) };
            let m = concat_matrix(parent_ctm, local_m);
            let (mut w, mut h) = (0, 0);
            unsafe { (lib.fns.FPDFImageObj_GetImagePixelSize)(obj, &mut w, &mut h) };
            images.area += (m.a * m.d - m.b * m.c).abs();
            images.pixels += w as f32 * h as f32;
            continue;
        }
        if obj_type != FPDF_PAGEOBJ_PATH {
            continue;
        }

        let mut fill_mode = 0_i32;
        let mut stroke = 0_i32;
        if unsafe { (lib.fns.FPDFPath_GetDrawMode)(obj, &mut fill_mode, &mut stroke) } == 0 {
            continue;
        }
        let is_stroked = stroke != 0;
        let is_filled = fill_mode != 0;
        // Skip invisible clipping paths.
        if !is_stroked && !is_filled {
            continue;
        }

        let is_light_fill = if is_filled {
            let (mut r, mut g, mut b, mut a) = (0_u32, 0_u32, 0_u32, 255_u32);
            if unsafe { (lib.fns.FPDFPageObj_GetFillColor)(obj, &mut r, &mut g, &mut b, &mut a) }
                != 0
            {
                (r + g + b) >= 600 || a < 64
            } else {
                false
            }
        } else {
            false
        };

        let mut local_m = IDENTITY_MATRIX;
        let _ = unsafe { (lib.fns.FPDFPageObj_GetMatrix)(obj, &mut local_m) };
        let ctm = concat_matrix(parent_ctm, local_m);

        let seg_count = unsafe { (lib.fns.FPDFPath_CountSegments)(obj) }.max(0);
        if seg_count <= 0 {
            continue;
        }

        let mut start_pt: Option<(f32, f32)> = None;
        let mut cur_pt: Option<(f32, f32)> = None;
        let mut subpath_seg_count = 0usize;
        let mut has_curves = false;
        let mut subpath_bounds = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);

        let flush_subpath = |bounds: (f32, f32, f32, f32),
                             segs: usize,
                             curves: bool,
                             is_closed: bool,
                             segments: &mut Vec<VectorSegment>,
                             boxes: &mut Vec<VectorBox>| {
            if segs < 2 || !bounds.0.is_finite() {
                return;
            }
            let w = bounds.2 - bounds.0;
            let h = bounds.3 - bounds.1;
            if h <= 4.5 && w >= 8.0 {
                let my = (bounds.1 + bounds.3) * 0.5;
                segments.push(VectorSegment {
                    x1: bounds.0,
                    y1: my,
                    x2: bounds.2,
                    y2: my,
                });
            } else if w <= 5.0 && h >= 5.5 {
                let mx = (bounds.0 + bounds.2) * 0.5;
                segments.push(VectorSegment {
                    x1: mx,
                    y1: bounds.1,
                    x2: mx,
                    y2: bounds.3,
                });
            } else if (is_closed || (curves && segs >= 3))
                && segs >= 3
                && w >= 2.0
                && h >= 2.0
                && w <= page_size.width_pt * 0.98
            {
                boxes.push(VectorBox {
                    rect: PageRect::new(bounds.0, bounds.1, w, h),
                    is_round: curves,
                    is_stroked,
                    is_light_fill,
                });
            }
        };

        for si in 0..seg_count {
            let seg = unsafe { (lib.fns.FPDFPath_GetPathSegment)(obj, si) };
            if seg.is_null() {
                continue;
            }
            let stype = unsafe { (lib.fns.FPDFPathSegment_GetType)(seg) };
            let (mut px, mut py) = (0.0_f32, 0.0_f32);
            if unsafe { (lib.fns.FPDFPathSegment_GetPoint)(seg, &mut px, &mut py) } == 0 {
                continue;
            }
            let (wx, wy) = transform_pt(ctm, px, py);
            let (tx, ty) = frame.from_pdf(wx, wy);
            let closes = unsafe { (lib.fns.FPDFPathSegment_GetClose)(seg) } != 0;

            match stype {
                FPDF_SEGMENT_MOVETO => {
                    let prev_closed = start_pt.is_some_and(|(sx, sy)| {
                        cur_pt.is_some_and(|(cx, cy)| (cx - sx).abs() <= 1.8 && (cy - sy).abs() <= 1.8)
                    });
                    flush_subpath(
                        subpath_bounds,
                        subpath_seg_count,
                        has_curves,
                        prev_closed,
                        segments,
                        boxes,
                    );
                    start_pt = Some((tx, ty));
                    cur_pt = Some((tx, ty));
                    subpath_seg_count = 0;
                    has_curves = false;
                    subpath_bounds = (tx, ty, tx, ty);
                }
                FPDF_SEGMENT_LINETO => {
                    if let Some((cx, cy)) = cur_pt {
                        // The straight edges of an unstroked light fill are not visible lines.
                        let invisible_edge = is_light_fill
                            && !is_stroked
                            && ((cx - tx).abs() <= 0.5 || (cy - ty).abs() <= 0.5);
                        if !invisible_edge {
                            segments.push(VectorSegment {
                                x1: cx,
                                y1: cy,
                                x2: tx,
                                y2: ty,
                            });
                        }
                        subpath_seg_count += 1;
                    }
                    subpath_bounds.0 = subpath_bounds.0.min(tx);
                    subpath_bounds.1 = subpath_bounds.1.min(ty);
                    subpath_bounds.2 = subpath_bounds.2.max(tx);
                    subpath_bounds.3 = subpath_bounds.3.max(ty);
                    cur_pt = Some((tx, ty));
                    let returned = start_pt
                        .is_some_and(|(sx, sy)| (tx - sx).abs() <= 1.8 && (ty - sy).abs() <= 1.8);
                    if closes || (returned && subpath_seg_count >= 3) {
                        if closes
                            && let Some((sx, sy)) = start_pt
                            && !returned
                        {
                            if !is_light_fill || is_stroked {
                                segments.push(VectorSegment {
                                    x1: tx,
                                    y1: ty,
                                    x2: sx,
                                    y2: sy,
                                });
                            }
                            subpath_seg_count += 1;
                        }
                        flush_subpath(
                            subpath_bounds,
                            subpath_seg_count,
                            has_curves,
                            true,
                            segments,
                            boxes,
                        );
                        start_pt = None;
                        cur_pt = None;
                        subpath_seg_count = 0;
                        has_curves = false;
                    }
                }
                FPDF_SEGMENT_BEZIERTO => {
                    has_curves = true;
                    subpath_seg_count += 1;
                    subpath_bounds.0 = subpath_bounds.0.min(tx);
                    subpath_bounds.1 = subpath_bounds.1.min(ty);
                    subpath_bounds.2 = subpath_bounds.2.max(tx);
                    subpath_bounds.3 = subpath_bounds.3.max(ty);
                    cur_pt = Some((tx, ty));
                    if closes {
                        flush_subpath(
                            subpath_bounds,
                            subpath_seg_count,
                            has_curves,
                            true,
                            segments,
                            boxes,
                        );
                        start_pt = None;
                        cur_pt = None;
                        subpath_seg_count = 0;
                        has_curves = false;
                    }
                }
                _ => {
                    cur_pt = Some((tx, ty));
                }
            }
        }
        let tail_closed = start_pt.is_some_and(|(sx, sy)| {
            cur_pt.is_some_and(|(cx, cy)| (cx - sx).abs() <= 1.8 && (cy - sy).abs() <= 1.8)
        });
        flush_subpath(
            subpath_bounds,
            subpath_seg_count,
            has_curves,
            tail_closed,
            segments,
            boxes,
        );
    }
}
