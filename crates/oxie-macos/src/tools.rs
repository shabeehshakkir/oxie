//! Native macOS PDF Tools dialogs: Split, Merge, Add Pages (blank, PDF range, images),
//! Convert to Word (`.docx`), and Export Plain Text (`.txt`).
//!
//! Every dialog drops all `RefCell` borrows on `OxieWindowController` and
//! `DocumentTabState` before calling `runModal()` so background worker events
//! can never trigger a re-entrant borrow panic.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use objc2::AnyThread;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSBitmapImageRep,
    NSDeviceRGBColorSpace, NSGraphicsContext, NSImage, NSModalResponseOK,
    NSOpenPanel, NSPopUpButton, NSSavePanel, NSTextField, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSPoint, NSRect, NSSize, NSString,
};
use oxie_core::{
    AutoCropMode, DocumentCommand, ImagePageData, OcrMode, PageIndex,
    PageRotation, PageSize, PdfEngine, SaveMode,
    compute_pixel_diff_bgra, diff_documents, parse_margin_spec,
    parse_page_ranges, parse_split_groups, split_every_n,
};

use crate::protect_sheet::{ask_for_cleaning, ask_for_protection};
use crate::diff_view::{DiffPagePreview, DiffSessionData};
use crate::state::{SharedGraphicsHandle, bgra_to_nsimage};
use crate::window::OxieWindowController;

const MAX_IMAGE_EDGE_PX: usize = 2200;

fn show_warning(mtm: MainThreadMarker, title: &str, detail: &str) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(detail));
    alert.runModal();
}

fn paper_size_from_popup(idx: isize, active_size: PageSize) -> PageSize {
    match idx {
        1 => PageSize::new(595.28, 841.89), // A4
        2 => PageSize::new(612.0, 792.0),   // US Letter
        3 => PageSize::new(612.0, 1008.0),  // US Legal
        4 => PageSize::new(792.0, 612.0),   // Letter Landscape
        5 => PageSize::new(841.89, 595.28), // A4 Landscape
        _ => active_size,                   // Match Current Page
    }
}

fn insert_index_from_popup(idx: isize, active_page: PageIndex, page_count: u32) -> u32 {
    match idx {
        0 => 0,                                  // Beginning of document
        1 => active_page.0,                      // Before current page
        3 => page_count,                         // End of document
        _ => active_page.0.saturating_add(1),    // After current page
    }
}

fn add_label(mtm: MainThreadMarker, parent: &NSView, text: &str, x: f64, y: f64, w: f64) {
    let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    lbl.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(w, 18.0)));
    parent.addSubview(&lbl);
}

fn add_popup(
    mtm: MainThreadMarker,
    parent: &NSView,
    items: &[&str],
    selected: isize,
    x: f64,
    y: f64,
    w: f64,
) -> objc2::rc::Retained<NSPopUpButton> {
    let popup = NSPopUpButton::initWithFrame_pullsDown(
        mtm.alloc(),
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, 24.0)),
        false,
    );
    for it in items {
        popup.addItemWithTitle(&NSString::from_str(it));
    }
    popup.selectItemAtIndex(selected);
    parent.addSubview(&popup);
    popup
}

fn doc_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Document".to_string())
}

fn ask_where_to_save(mtm: MainThreadMarker, name: &str) -> Option<PathBuf> {
    let save = NSSavePanel::savePanel(mtm);
    save.setNameFieldStringValue(&NSString::from_str(name));
    #[allow(deprecated)]
    save.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[NSString::from_str("pdf")])));
    if save.runModal() != NSModalResponseOK {
        return None;
    }
    save.URL().and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()))
}

/// Save a copy without its hidden data.
pub fn prompt_scrub_metadata(ctrl: &Rc<RefCell<OxieWindowController>>) {
    let (mtm, window, stem) = {
        let c = ctrl.borrow();
        let stem = doc_stem(&c.state.borrow().path);
        (MainThreadMarker::from(&*c.window), c.window.clone(), stem)
    };
    if let Some(options) = ask_for_cleaning(mtm, &window, &stem)
        && let Some(dest_path) = ask_where_to_save(mtm, &format!("{stem} clean.pdf"))
        && let Ok(c) = ctrl.try_borrow()
    {
        c.state.borrow_mut().submit_save(SaveMode::ScrubMetadata { dest_path, options });
    }
}

/// Save a copy that needs a password, or that limits what others can do.
pub fn prompt_encrypt_pdf(ctrl: &Rc<RefCell<OxieWindowController>>) {
    let (mtm, window, stem) = {
        let c = ctrl.borrow();
        let stem = doc_stem(&c.state.borrow().path);
        (MainThreadMarker::from(&*c.window), c.window.clone(), stem)
    };
    if let Some(options) = ask_for_protection(mtm, &window, &stem)
        && let Some(dest_path) = ask_where_to_save(mtm, &format!("{stem} protected.pdf"))
        && let Ok(c) = ctrl.try_borrow()
    {
        c.state.borrow_mut().submit_save(SaveMode::EncryptPdf { dest_path, options });
    }
}

/// Compare the active PDF against another PDF with side-by-side overlays, pixel heatmap, and text diff.
pub fn prompt_compare_pdf(ctrl: &Rc<RefCell<OxieWindowController>>) {
    let (mtm, left_path, left_name, engine) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        let st = c.state.borrow();
        let name = st
            .path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "Current.pdf".to_string());
        (mtm, st.path.clone(), name, st.shared.borrow().pdf_engine.clone())
    };

    let open = NSOpenPanel::openPanel(mtm);
    open.setCanChooseFiles(true);
    open.setCanChooseDirectories(false);
    open.setAllowsMultipleSelection(false);
    open.setMessage(Some(&NSString::from_str(
        "Select a second PDF to compare against the active document.",
    )));
    #[allow(deprecated)]
    open.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
        NSString::from_str("pdf"),
    ])));
    if open.runModal() != NSModalResponseOK {
        return;
    }
    let Some(right_path) = open
        .URL()
        .and_then(|u| u.path())
        .map(|p| PathBuf::from(p.to_string()))
    else {
        return;
    };
    let right_name = right_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Compared.pdf".to_string());

    let (Ok(left_doc), Ok(right_doc)) = (
        engine.open_file(&left_path, None),
        engine.open_file(&right_path, None),
    ) else {
        show_warning(
            mtm,
            "Could Not Compare PDFs",
            "One of the selected PDF files could not be opened.",
        );
        return;
    };

    let max_compare_pages = 50u32;
    let l_count = left_doc.page_count().min(max_compare_pages);
    let r_count = right_doc.page_count().min(max_compare_pages);
    let total = l_count.max(r_count);

    let mut left_texts = Vec::with_capacity(l_count as usize);
    for i in 0..l_count {
        left_texts.push(
            left_doc
                .extract_page_text_with_options(PageIndex::new(i), false, OcrMode::Fast)
                .unwrap_or_default(),
        );
    }
    let mut right_texts = Vec::with_capacity(r_count as usize);
    for i in 0..r_count {
        right_texts.push(
            right_doc
                .extract_page_text_with_options(PageIndex::new(i), false, OcrMode::Fast)
                .unwrap_or_default(),
        );
    }

    let summary = diff_documents(&left_texts, &right_texts);
    let render_w = 512u32;
    let mut previews = Vec::with_capacity(total as usize);

    for i in 0..total {
        let p = PageIndex::new(i);
        let left_page_size = left_doc.page_sizes().get(i as usize).copied();
        let right_page_size = right_doc.page_sizes().get(i as usize).copied();
        let mut l_buf = Vec::new();
        let l_sz = (i < l_count)
            .then(|| left_doc.render_overview(p, render_w, PageRotation::Deg0, &mut l_buf).ok())
            .flatten();
        let mut r_buf = Vec::new();
        let r_sz = (i < r_count)
            .then(|| right_doc.render_overview(p, render_w, PageRotation::Deg0, &mut r_buf).ok())
            .flatten();

        let (hm_buf, hm_w, hm_h, pixel_change_pct) = match (l_sz, r_sz) {
            (Some(ls), Some(rs)) => compute_pixel_diff_bgra(
                &l_buf,
                ls.width as usize,
                ls.height as usize,
                &r_buf,
                rs.width as usize,
                rs.height as usize,
            ),
            (Some(ls), None) => compute_pixel_diff_bgra(
                &l_buf,
                ls.width as usize,
                ls.height as usize,
                &[],
                0,
                0,
            ),
            (None, Some(rs)) => compute_pixel_diff_bgra(
                &[],
                0,
                0,
                &r_buf,
                rs.width as usize,
                rs.height as usize,
            ),
            (None, None) => (Vec::new(), 0, 0, 0.0),
        };

        let left_img = l_sz.and_then(|s| bgra_to_nsimage(s, &l_buf));
        let right_img = r_sz.and_then(|s| bgra_to_nsimage(s, &r_buf));
        let heatmap_img = if hm_w > 0 && hm_h > 0 {
            bgra_to_nsimage(oxie_core::PixelSize::new(hm_w as u32, hm_h as u32), &hm_buf)
        } else {
            None
        };
        let text_diff = summary
            .pages
            .get(i as usize)
            .cloned()
            .unwrap_or_else(|| oxie_core::diff_page_texts(i, None, None));

        previews.push(DiffPagePreview {
            page_index: i,
            left_img,
            right_img,
            heatmap_img,
            pixel_change_pct,
            text_diff,
            left_page_size,
            right_page_size,
        });
    }

    if let Ok(mut c) = ctrl.try_borrow_mut() {
        c.open_diff_view(DiffSessionData {
            left_name,
            right_name,
            summary,
            previews,
        });
    }
}

/// Extract an explicit list of pages (e.g. selected in the Page Organizer) into a new PDF.
pub fn prompt_extract_selected_pages(
    ctrl: &Rc<RefCell<OxieWindowController>>,
    pages: Vec<PageIndex>,
) {
    if pages.is_empty() {
        return;
    }
    let (mtm, stem) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        (mtm, doc_stem(&c.state.borrow().path))
    };
    let save = NSSavePanel::savePanel(mtm);
    save.setNameFieldStringValue(&NSString::from_str(&format!("{stem}_extracted.pdf")));
    save.setTitle(Some(&NSString::from_str(&format!(
        "Extract {} Selected Page(s)",
        pages.len()
    ))));
    #[allow(deprecated)]
    save.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
        NSString::from_str("pdf"),
    ])));
    if save.runModal() == NSModalResponseOK
        && let Some(dest_path) = save
            .URL()
            .and_then(|u| u.path())
            .map(|p| PathBuf::from(p.to_string()))
        && let Ok(c) = ctrl.try_borrow()
    {
        c.state
            .borrow_mut()
            .submit_save(SaveMode::ExtractPages { pages, dest_path });
    }
}

/// Split the active PDF using pre-built page groups (e.g. from visual Organizer dividers).
pub fn prompt_split_with_groups(
    ctrl: &Rc<RefCell<OxieWindowController>>,
    groups: Vec<Vec<PageIndex>>,
) {
    if groups.len() < 2 {
        return;
    }
    let (mtm, stem) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        (mtm, doc_stem(&c.state.borrow().path))
    };
    let folder = NSOpenPanel::openPanel(mtm);
    folder.setCanChooseFiles(false);
    folder.setCanChooseDirectories(true);
    folder.setCanCreateDirectories(true);
    folder.setAllowsMultipleSelection(false);
    folder.setPrompt(Some(&NSString::from_str(&format!(
        "Save {} Split PDFs Here",
        groups.len()
    ))));
    if folder.runModal() == NSModalResponseOK
        && let Some(dest_dir) = folder
            .URL()
            .and_then(|u| u.path())
            .map(|p| PathBuf::from(p.to_string()))
        && let Ok(c) = ctrl.try_borrow()
    {
        c.state.borrow_mut().submit_save(SaveMode::SplitIntoFiles {
            groups,
            dest_dir,
            base_name: stem,
        });
    }
}

/// Smart Margin Auto-Crop, manual trim, or lossless reset to original MediaBox.
pub fn prompt_crop_margins(
    ctrl: &Rc<RefCell<OxieWindowController>>,
    preselected_pages: Option<Vec<PageIndex>>,
) {
    let (mtm, active_page, total) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        let st = c.state.borrow();
        (mtm, st.active_page(), st.page_count())
    };
    if total == 0 {
        return;
    }
    let pre = preselected_pages.filter(|v| !v.is_empty());

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str("Crop & Auto-Crop Margins"));
    alert.setInformativeText(&NSString::from_str(
        "Trim excess whitespace across pages cleanly. Original content stays intact and can be reset anytime.",
    ));
    alert.addButtonWithTitle(&NSString::from_str("Apply Crop"));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));

    let box_view = NSView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(380.0, 134.0)),
    );
    add_label(mtm, &box_view, "Mode:", 0.0, 106.0, 96.0);
    let mode_popup = add_popup(
        mtm,
        &box_view,
        &[
            "Smart Auto-Crop (Uniform Margins)",
            "Smart Auto-Crop (Tight Per Page)",
            "Manual Trim (Left, Top, Right, Bottom pt)",
            "Reset Crop to Original Page Size",
        ],
        0,
        102.0,
        102.0,
        270.0,
    );

    let sel_label = pre
        .as_ref()
        .map(|v| format!("Selected Pages ({})", v.len()));
    let mut scope_items: Vec<&str> = Vec::new();
    if let Some(ref s) = sel_label {
        scope_items.push(s.as_str());
    }
    scope_items.extend([
        "All Pages",
        "Current Page",
        "Odd Pages",
        "Even Pages",
        "Custom Page Range",
    ]);
    add_label(mtm, &box_view, "Scope:", 0.0, 72.0, 96.0);
    let scope_popup = add_popup(mtm, &box_view, &scope_items, 0, 102.0, 68.0, 270.0);

    add_label(mtm, &box_view, "Padding/Trim:", 0.0, 38.0, 96.0);
    let pad_field = NSTextField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(102.0, 34.0), NSSize::new(270.0, 24.0)),
    );
    pad_field.setStringValue(&NSString::from_str("12"));
    pad_field.setPlaceholderString(Some(&NSString::from_str("e.g. 12 or 36, 24, 36, 24 (pt)")));
    box_view.addSubview(&pad_field);

    add_label(mtm, &box_view, "Range:", 0.0, 4.0, 96.0);
    let range_field = NSTextField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(102.0, 0.0), NSSize::new(270.0, 24.0)),
    );
    range_field.setStringValue(&NSString::from_str(&format!("{}", active_page.0 + 1)));
    range_field.setPlaceholderString(Some(&NSString::from_str("Used for Custom Range, e.g. 1-3, 5")));
    box_view.addSubview(&range_field);

    alert.setAccessoryView(Some(&box_view));
    if alert.runModal() != NSAlertFirstButtonReturn {
        return;
    }

    let has_pre = pre.is_some();
    let scope_idx = scope_popup.indexOfSelectedItem();
    let norm_scope = if has_pre { scope_idx - 1 } else { scope_idx };
    let pages = if has_pre && scope_idx == 0 {
        pre.unwrap_or_default()
    } else {
        match norm_scope {
            1 => vec![active_page],
            2 => (0..total).filter(|i| i % 2 == 0).map(PageIndex::new).collect(),
            3 => (0..total).filter(|i| i % 2 == 1).map(PageIndex::new).collect(),
            4 => match parse_page_ranges(&range_field.stringValue().to_string(), total) {
                Ok(list) => list,
                Err(msg) => {
                    show_warning(mtm, "Invalid Page Range", &msg);
                    return;
                }
            },
            _ => (0..total).map(PageIndex::new).collect(),
        }
    };

    let spec = pad_field.stringValue().to_string();
    let cmd = match mode_popup.indexOfSelectedItem() {
        0 | 1 => {
            let padding_pt = spec.trim().parse::<f32>().unwrap_or(12.0).clamp(0.0, 96.0);
            let mode = if mode_popup.indexOfSelectedItem() == 0 {
                AutoCropMode::UniformAcrossPages
            } else {
                AutoCropMode::PerPage
            };
            DocumentCommand::AutoCropPages {
                pages,
                mode,
                padding_pt,
            }
        }
        2 => match parse_margin_spec(&spec) {
            Ok(margins) => DocumentCommand::CropPagesMargins { pages, margins },
            Err(msg) => {
                show_warning(mtm, "Invalid Trim Values", &msg);
                return;
            }
        },
        _ => DocumentCommand::ResetCropPages { pages },
    };

    if let Ok(c) = ctrl.try_borrow() {
        let mut st = c.state.borrow_mut();
        st.status_flash = Some("Applying crop...".to_string());
        st.status_dirty = true;
        st.submit_command(cmd);
    }
}

/// Run Apple Vision OCR on scanned pages and embed a permanent, invisible searchable text layer.
pub fn prompt_recognize_text_ocr(ctrl: &Rc<RefCell<OxieWindowController>>) {
    let (mtm, active_page, total) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        let st = c.state.borrow();
        (mtm, st.active_page(), st.page_count())
    };
    if total == 0 {
        return;
    }

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str("Recognize Text (OCR)"));
    alert.setInformativeText(&NSString::from_str(
        "Uses Apple Vision on the Neural Engine to recognize text and embed an invisible, searchable text layer without changing how pages look.",
    ));
    alert.addButtonWithTitle(&NSString::from_str("Recognize Text"));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));

    let box_view = NSView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(360.0, 100.0)),
    );
    add_label(mtm, &box_view, "Scope:", 0.0, 72.0, 76.0);
    let scope_popup = add_popup(
        mtm,
        &box_view,
        &[
            "All Scanned Pages (Auto)",
            "Current Page",
            "All Pages",
            "Custom Page Range",
        ],
        0,
        82.0,
        68.0,
        270.0,
    );

    add_label(mtm, &box_view, "Range:", 0.0, 38.0, 76.0);
    let range_field = NSTextField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(82.0, 34.0), NSSize::new(270.0, 24.0)),
    );
    range_field.setStringValue(&NSString::from_str(&format!("{}", active_page.0 + 1)));
    range_field.setPlaceholderString(Some(&NSString::from_str("Used for Custom Range, e.g. 1-3, 5")));
    box_view.addSubview(&range_field);

    add_label(mtm, &box_view, "Quality:", 0.0, 4.0, 76.0);
    let quality_popup = add_popup(
        mtm,
        &box_view,
        &[
            "Accurate (Best Quality · Auto Language)",
            "Fast (Lowest Compute)",
        ],
        0,
        82.0,
        0.0,
        270.0,
    );

    alert.setAccessoryView(Some(&box_view));
    if alert.runModal() != NSAlertFirstButtonReturn {
        return;
    }

    let (pages, only_scanned) = match scope_popup.indexOfSelectedItem() {
        1 => (vec![active_page], false),
        2 => ((0..total).map(PageIndex::new).collect(), false),
        3 => {
            let spec = range_field.stringValue().to_string();
            match parse_page_ranges(&spec, total) {
                Ok(list) => (list, false),
                Err(msg) => {
                    show_warning(mtm, "Invalid Page Range", &msg);
                    return;
                }
            }
        }
        _ => ((0..total).map(PageIndex::new).collect(), true),
    };
    let mode = if quality_popup.indexOfSelectedItem() == 1 {
        OcrMode::Fast
    } else {
        OcrMode::Accurate
    };

    if let Ok(c) = ctrl.try_borrow() {
        let mut st = c.state.borrow_mut();
        st.status_flash = Some("Running OCR...".to_string());
        st.status_dirty = true;
        st.submit_command(DocumentCommand::ApplyOcrLayer {
            pages,
            mode,
            only_scanned,
        });
    }
}

/// Add 1 or more blank pages with chosen position and paper size.
pub fn prompt_add_blank_pages(ctrl: &Rc<RefCell<OxieWindowController>>) {
    let (mtm, active_page, page_count, active_size) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        let st = c.state.borrow();
        let ap = st.active_page();
        let sz = st
            .page_sizes
            .get(ap.as_usize())
            .copied()
            .unwrap_or(PageSize::new(612.0, 792.0));
        (mtm, ap, st.page_count(), sz)
    };

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str("Add Blank Pages"));
    alert.setInformativeText(&NSString::from_str(
        "Choose how many blank pages to add, where to place them, and the page size.",
    ));
    alert.addButtonWithTitle(&NSString::from_str("Add Pages"));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));

    let box_view = NSView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(340.0, 100.0)),
    );
    add_label(mtm, &box_view, "Count:", 0.0, 72.0, 88.0);
    let count_field = NSTextField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(92.0, 68.0), NSSize::new(80.0, 24.0)),
    );
    count_field.setStringValue(&NSString::from_str("1"));
    box_view.addSubview(&count_field);

    add_label(mtm, &box_view, "Position:", 0.0, 38.0, 88.0);
    let pos_popup = add_popup(
        mtm,
        &box_view,
        &[
            "Beginning of Document",
            "Before Current Page",
            "After Current Page",
            "End of Document",
        ],
        2,
        92.0,
        34.0,
        240.0,
    );

    add_label(mtm, &box_view, "Page Size:", 0.0, 4.0, 88.0);
    let size_popup = add_popup(
        mtm,
        &box_view,
        &[
            "Match Current Page",
            "A4 (210 x 297 mm)",
            "US Letter (8.5 x 11 in)",
            "US Legal (8.5 x 14 in)",
            "Letter Landscape",
            "A4 Landscape",
        ],
        0,
        92.0,
        0.0,
        240.0,
    );

    alert.setAccessoryView(Some(&box_view));
    let _ = alert.window().makeFirstResponder(Some(&count_field));
    if alert.runModal() != NSAlertFirstButtonReturn {
        return;
    }

    let count = count_field
        .stringValue()
        .to_string()
        .trim()
        .parse::<u32>()
        .unwrap_or(1)
        .clamp(1, 200);
    let at_index = insert_index_from_popup(pos_popup.indexOfSelectedItem(), active_page, page_count);
    let size = paper_size_from_popup(size_popup.indexOfSelectedItem(), active_size);

    if let Ok(c) = ctrl.try_borrow() {
        c.state
            .borrow_mut()
            .submit_command(DocumentCommand::InsertBlankPages {
                at_index,
                count,
                size,
            });
    }
}

/// Insert all pages or a specific page range from another PDF into the active document.
pub fn prompt_insert_pdf_pages(ctrl: &Rc<RefCell<OxieWindowController>>) {
    let (mtm, active_page, page_count) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        let st = c.state.borrow();
        (mtm, st.active_page(), st.page_count())
    };

    let open = NSOpenPanel::openPanel(mtm);
    open.setCanChooseFiles(true);
    open.setCanChooseDirectories(false);
    open.setAllowsMultipleSelection(false);
    #[allow(deprecated)]
    open.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
        NSString::from_str("pdf"),
    ])));
    if open.runModal() != NSModalResponseOK {
        return;
    }
    let Some(source_path) = open
        .URL()
        .and_then(|u| u.path())
        .map(|p| PathBuf::from(p.to_string()))
    else {
        return;
    };

    // Inspect source page count briefly to validate optional page range.
    let src_total = {
        let engine = ctrl
            .try_borrow()
            .ok()
            .map(|c| c.state.borrow().shared.borrow().pdf_engine.clone());
        match engine.and_then(|e| e.open_file(&source_path, None).ok()) {
            Some(sess) => sess.page_count(),
            None => 0,
        }
    };
    if src_total == 0 {
        show_warning(
            mtm,
            "Could Not Read PDF",
            &format!("{} could not be opened or has no pages.", source_path.display()),
        );
        return;
    }

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str("Insert Pages from PDF"));
    alert.setInformativeText(&NSString::from_str(&format!(
        "Source has {src_total} page(s). Enter 'all' or ranges like 1-3, 5."
    )));
    alert.addButtonWithTitle(&NSString::from_str("Insert"));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));

    let box_view = NSView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(340.0, 68.0)),
    );
    add_label(mtm, &box_view, "Pages:", 0.0, 40.0, 76.0);
    let range_field = NSTextField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(82.0, 36.0), NSSize::new(250.0, 24.0)),
    );
    range_field.setStringValue(&NSString::from_str("all"));
    box_view.addSubview(&range_field);

    add_label(mtm, &box_view, "Position:", 0.0, 6.0, 76.0);
    let pos_popup = add_popup(
        mtm,
        &box_view,
        &[
            "Beginning of Document",
            "Before Current Page",
            "After Current Page",
            "End of Document",
        ],
        2,
        82.0,
        2.0,
        250.0,
    );

    alert.setAccessoryView(Some(&box_view));
    let _ = alert.window().makeFirstResponder(Some(&range_field));
    if alert.runModal() != NSAlertFirstButtonReturn {
        return;
    }

    let spec = range_field.stringValue().to_string();
    let page_indices = if spec.trim().is_empty() || spec.trim().eq_ignore_ascii_case("all") {
        None
    } else {
        match parse_page_ranges(&spec, src_total) {
            Ok(list) => Some(list.into_iter().map(|p| p.0).collect()),
            Err(msg) => {
                show_warning(mtm, "Invalid Page Range", &msg);
                return;
            }
        }
    };
    let at_index = insert_index_from_popup(pos_popup.indexOfSelectedItem(), active_page, page_count);

    if let Ok(c) = ctrl.try_borrow() {
        c.state
            .borrow_mut()
            .submit_command(DocumentCommand::InsertPdfPagesRange {
                source_path,
                page_indices,
                at_index,
            });
    }
}

/// Insert one or more image files (PNG, JPEG, HEIC, TIFF, WebP) as new PDF pages.
pub fn prompt_insert_images(ctrl: &Rc<RefCell<OxieWindowController>>) {
    let (mtm, active_page, page_count) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        let st = c.state.borrow();
        (mtm, st.active_page(), st.page_count())
    };

    let open = NSOpenPanel::openPanel(mtm);
    open.setCanChooseFiles(true);
    open.setCanChooseDirectories(false);
    open.setAllowsMultipleSelection(true);
    #[allow(deprecated)]
    open.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
        NSString::from_str("png"),
        NSString::from_str("jpg"),
        NSString::from_str("jpeg"),
        NSString::from_str("heic"),
        NSString::from_str("tiff"),
        NSString::from_str("tif"),
        NSString::from_str("webp"),
        NSString::from_str("bmp"),
    ])));
    if open.runModal() != NSModalResponseOK {
        return;
    }

    let mut images = Vec::new();
    for url in open.URLs().iter() {
        if let Some(path) = url.path()
            && let Some(decoded) = decode_image_to_bgra(Path::new(&path.to_string()))
        {
            images.push(decoded);
        }
    }
    if images.is_empty() {
        show_warning(
            mtm,
            "No Supported Images",
            "Could not decode any of the selected image files.",
        );
        return;
    }

    let at_index = active_page.0.saturating_add(1).min(page_count);
    if let Ok(c) = ctrl.try_borrow() {
        c.state
            .borrow_mut()
            .submit_command(DocumentCommand::InsertImagePages { images, at_index });
    }
}

/// Decode an image file via AppKit into an opaque BGRA8 bitmap capped at `MAX_IMAGE_EDGE_PX`.
fn decode_image_to_bgra(path: &Path) -> Option<ImagePageData> {
    let img = NSImage::initWithContentsOfFile(
        NSImage::alloc(),
        &NSString::from_str(&path.to_string_lossy()),
    )?;
    let src_sz = img.size();
    let max_dim = src_sz.width.max(src_sz.height);
    if max_dim < 1.0 {
        return None;
    }
    let scale = if max_dim > MAX_IMAGE_EDGE_PX as f64 {
        MAX_IMAGE_EDGE_PX as f64 / max_dim
    } else {
        1.0
    };
    let w = (src_sz.width * scale).round().max(1.0) as usize;
    let h = (src_sz.height * scale).round().max(1.0) as usize;

    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            w as isize,
            h as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (w * 4) as isize,
            32,
        )
    }?;
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    objc2_app_kit::NSColor::whiteColor().setFill();
    let dst = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w as f64, h as f64));
    objc2_app_kit::NSRectFill(dst);
    img.drawInRect_fromRect_operation_fraction(
        dst,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
        objc2_app_kit::NSCompositingOperation::SourceOver,
        1.0,
    );
    ctx.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();

    let ptr = rep.bitmapData();
    if ptr.is_null() {
        return None;
    }
    let len = w * h * 4;
    let rgba = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut bgra = vec![255u8; len];
    let (src_px, _) = rgba.as_chunks::<4>();
    let (dst_px, _) = bgra.as_chunks_mut::<4>();
    for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = 255;
    }
    Some(ImagePageData {
        width_px: w as u32,
        height_px: h as u32,
        bgra,
    })
}

/// Append one or more PDF files to the end of the active document (undoable).
pub fn prompt_append_pdfs(ctrl: &Rc<RefCell<OxieWindowController>>) {
    let (mtm, page_count) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        let page_count = c.state.borrow().page_count();
        (mtm, page_count)
    };

    let open = NSOpenPanel::openPanel(mtm);
    open.setCanChooseFiles(true);
    open.setCanChooseDirectories(false);
    open.setAllowsMultipleSelection(true);
    open.setMessage(Some(&NSString::from_str(
        "Select one or more PDF files to append to the active document.",
    )));
    #[allow(deprecated)]
    open.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
        NSString::from_str("pdf"),
    ])));
    if open.runModal() != NSModalResponseOK {
        return;
    }

    let source_paths: Vec<PathBuf> = open
        .URLs()
        .iter()
        .filter_map(|u| u.path().map(|p| PathBuf::from(p.to_string())))
        .collect();
    if source_paths.is_empty() {
        return;
    }

    if let Ok(c) = ctrl.try_borrow() {
        c.state
            .borrow_mut()
            .submit_command(DocumentCommand::InsertMultiplePdfs {
                source_paths,
                at_index: page_count,
            });
    }
}

/// Merge two or more PDF files into a brand-new PDF and open it in Oxie.
pub fn prompt_merge_pdfs_new_file(
    mtm: MainThreadMarker,
    shared: &SharedGraphicsHandle,
    on_open_merged: impl Fn(PathBuf),
) {
    let open = NSOpenPanel::openPanel(mtm);
    open.setCanChooseFiles(true);
    open.setCanChooseDirectories(false);
    open.setAllowsMultipleSelection(true);
    open.setMessage(Some(&NSString::from_str(
        "Select two or more PDF files to merge into a new document.",
    )));
    #[allow(deprecated)]
    open.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
        NSString::from_str("pdf"),
    ])));
    if open.runModal() != NSModalResponseOK {
        return;
    }

    let sources: Vec<PathBuf> = open
        .URLs()
        .iter()
        .filter_map(|u| u.path().map(|p| PathBuf::from(p.to_string())))
        .collect();
    if sources.len() < 2 {
        show_warning(
            mtm,
            "Select at Least Two PDFs",
            "Choose two or more PDF files to merge.",
        );
        return;
    }

    let save = NSSavePanel::savePanel(mtm);
    save.setNameFieldStringValue(&NSString::from_str("Merged.pdf"));
    #[allow(deprecated)]
    save.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
        NSString::from_str("pdf"),
    ])));
    if save.runModal() != NSModalResponseOK {
        return;
    }
    let Some(dest) = save
        .URL()
        .and_then(|u| u.path())
        .map(|p| PathBuf::from(p.to_string()))
    else {
        return;
    };

    let engine = shared.borrow().pdf_engine.clone();
    match engine.merge_files(&sources, &dest) {
        Ok(_total) => {
            on_open_merged(dest);
        }
        Err(e) => {
            show_warning(mtm, "Merge Failed", &e.to_string());
        }
    }
}

/// Split or extract pages from the active PDF using 4 modes.
pub fn prompt_split_pdf(ctrl: &Rc<RefCell<OxieWindowController>>) {
    let (mtm, total, active_page, stem) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        let st = c.state.borrow();
        (mtm, st.page_count(), st.active_page(), doc_stem(&st.path))
    };
    if total == 0 {
        return;
    }

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str("Split or Extract PDF"));
    alert.setInformativeText(&NSString::from_str(&format!(
        "This document has {total} page(s). Choose how to split or extract it."
    )));
    alert.addButtonWithTitle(&NSString::from_str("Continue"));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));

    let box_view = NSView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(360.0, 72.0)),
    );
    add_label(mtm, &box_view, "Mode:", 0.0, 44.0, 76.0);
    let mode_popup = add_popup(
        mtm,
        &box_view,
        &[
            "Extract pages into one PDF (e.g. 1-3, 5)",
            "Split by ranges into separate PDFs (e.g. 1-3; 4-end)",
            "Split every N pages",
            "Split at current page into two PDFs",
        ],
        0,
        82.0,
        40.0,
        270.0,
    );

    add_label(mtm, &box_view, "Value:", 0.0, 8.0, 76.0);
    let value_field = NSTextField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(82.0, 4.0), NSSize::new(270.0, 24.0)),
    );
    value_field.setStringValue(&NSString::from_str(&format!(
        "1-{}",
        total.clamp(1, 3)
    )));
    box_view.addSubview(&value_field);

    alert.setAccessoryView(Some(&box_view));
    if alert.runModal() != NSAlertFirstButtonReturn {
        return;
    }

    let spec = value_field.stringValue().to_string();
    match mode_popup.indexOfSelectedItem() {
        0 => {
            let pages = match parse_page_ranges(&spec, total) {
                Ok(p) => p,
                Err(msg) => {
                    show_warning(mtm, "Invalid Page Range", &msg);
                    return;
                }
            };
            let save = NSSavePanel::savePanel(mtm);
            save.setNameFieldStringValue(&NSString::from_str(&format!("{stem}_extracted.pdf")));
            #[allow(deprecated)]
            save.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
                NSString::from_str("pdf"),
            ])));
            if save.runModal() == NSModalResponseOK
                && let Some(dest_path) = save
                    .URL()
                    .and_then(|u| u.path())
                    .map(|p| PathBuf::from(p.to_string()))
                && let Ok(c) = ctrl.try_borrow()
            {
                c.state.borrow_mut().submit_save(SaveMode::ExtractPages {
                    pages,
                    dest_path,
                });
            }
        }
        mode_idx => {
            let groups = match mode_idx {
                1 => match parse_split_groups(&spec, total) {
                    Ok(g) => g,
                    Err(msg) => {
                        show_warning(mtm, "Invalid Split Ranges", &msg);
                        return;
                    }
                },
                2 => {
                    let n = match spec.trim().parse::<u32>() {
                        Ok(v) if v >= 1 => v,
                        _ => {
                            show_warning(
                                mtm,
                                "Invalid Page Count",
                                "Enter a positive number of pages per file (for example: 2).",
                            );
                            return;
                        }
                    };
                    split_every_n(total, n)
                }
                _ => {
                    if total < 2 {
                        show_warning(
                            mtm,
                            "Cannot Split Single Page",
                            "This document only has 1 page.",
                        );
                        return;
                    }
                    let split_after = active_page.0.clamp(0, total - 2);
                    let first: Vec<PageIndex> = (0..=split_after).map(PageIndex::new).collect();
                    let second: Vec<PageIndex> =
                        ((split_after + 1)..total).map(PageIndex::new).collect();
                    vec![first, second]
                }
            };

            let folder = NSOpenPanel::openPanel(mtm);
            folder.setCanChooseFiles(false);
            folder.setCanChooseDirectories(true);
            folder.setCanCreateDirectories(true);
            folder.setAllowsMultipleSelection(false);
            folder.setPrompt(Some(&NSString::from_str("Save Split PDFs Here")));
            if folder.runModal() == NSModalResponseOK
                && let Some(dest_dir) = folder
                    .URL()
                    .and_then(|u| u.path())
                    .map(|p| PathBuf::from(p.to_string()))
                && let Ok(c) = ctrl.try_borrow()
            {
                c.state.borrow_mut().submit_save(SaveMode::SplitIntoFiles {
                    groups,
                    dest_dir,
                    base_name: stem,
                });
            }
        }
    }
}

/// Convert the active PDF to a Word `.docx` document.
pub fn prompt_convert_to_word(ctrl: &Rc<RefCell<OxieWindowController>>) {
    let (mtm, suggested, title) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        let st = c.state.borrow();
        let stem = doc_stem(&st.path);
        (mtm, format!("{stem}.docx"), st.title.clone())
    };

    let save = NSSavePanel::savePanel(mtm);
    save.setNameFieldStringValue(&NSString::from_str(&suggested));
    save.setTitle(Some(&NSString::from_str("Convert PDF to Word (.docx)")));
    #[allow(deprecated)]
    save.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
        NSString::from_str("docx"),
    ])));
    if save.runModal() == NSModalResponseOK
        && let Some(dest_path) = save
            .URL()
            .and_then(|u| u.path())
            .map(|p| PathBuf::from(p.to_string()))
        && let Ok(c) = ctrl.try_borrow()
    {
        c.state
            .borrow_mut()
            .submit_save(SaveMode::ExportDocx { dest_path, title });
    }
}

/// Export all extracted text from the active PDF as a clean UTF-8 `.txt` file.
pub fn prompt_export_plain_text(ctrl: &Rc<RefCell<OxieWindowController>>) {
    let (mtm, suggested) = {
        let c = ctrl.borrow();
        let mtm = MainThreadMarker::from(&*c.window);
        let stem = doc_stem(&c.state.borrow().path);
        (mtm, format!("{stem}.txt"))
    };

    let save = NSSavePanel::savePanel(mtm);
    save.setNameFieldStringValue(&NSString::from_str(&suggested));
    save.setTitle(Some(&NSString::from_str("Export Plain Text (.txt)")));
    #[allow(deprecated)]
    save.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
        NSString::from_str("txt"),
    ])));
    if save.runModal() == NSModalResponseOK
        && let Some(dest_path) = save
            .URL()
            .and_then(|u| u.path())
            .map(|p| PathBuf::from(p.to_string()))
        && let Ok(c) = ctrl.try_borrow()
    {
        c.state
            .borrow_mut()
            .submit_save(SaveMode::ExportPlainText { dest_path });
    }
}
