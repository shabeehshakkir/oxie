use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use oxie_core::{
    EngineError, LinkTarget, PageIndex, PageRect, PageRotation, PageSize, PdfEngine, PixelSize, RenderOutcome, SaveMode,
    TileRenderRequest,
};
use oxie_pdfium::PdfiumEngine;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Build a valid 3-page PDF in pure Rust with:
/// - Page 0 (200x200 pt): 4 colored quadrants (top-left RED, top-right GREEN,
///   bottom-left BLUE, bottom-right YELLOW), text "Hello Oxie PDF Viewer",
///   and a URI link annotation.
/// - Page 1 & Page 2: simple text pages.
/// - Outline item "Go To Page 2" pointing to Page 1 (0-based).
fn build_synthetic_pdf() -> Vec<u8> {
    // PDF coordinates: origin bottom-left (0,0), top-right (200,200).
    let page0_stream = concat!(
        "1 0 0 rg 0 100 100 100 re f\n",     // top-left RED
        "0 1 0 rg 100 100 100 100 re f\n",   // top-right GREEN
        "0 0 1 rg 0 0 100 100 re f\n",       // bottom-left BLUE
        "1 1 0 rg 100 0 100 100 re f\n",     // bottom-right YELLOW
        "0 0 0 rg BT /F1 12 Tf 10 150 Td (Hello Oxie PDF Viewer) Tj 0 -20 Td (https://oxie.dev/docs) Tj ET\n",
    );
    let page1_stream = "BT /F1 14 Tf 20 120 Td (Second Page Content) Tj ET\n";
    let page2_stream = "BT /F1 14 Tf 20 120 Td (Third Page Content) Tj ET\n";

    let mut objects: Vec<String> = Vec::new();
    // 1: Catalog
    objects.push("<< /Type /Catalog /Pages 2 0 R /Outlines 11 0 R >>".to_string());
    // 2: Pages
    objects.push("<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".to_string());
    // 3: Page 0 (with URI link annot 10)
    objects.push(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
         /Resources << /Font << /F1 6 0 R >> >> /Contents 7 0 R /Annots [10 0 R \
         << /Type /Annot /Subtype /Link /Rect [130 20 150 30] /Dest [4 0 R /XYZ 20 134 null] >> \
         << /Type /Annot /Subtype /Link /Rect [130 40 150 50] /Dest [5 0 R /Fit] >> \
         << /Type /Annot /Subtype /Link /Rect [130 60 150 70] /A << /S /GoTo /D [5 0 R /FitH 150] >> >>] >>"
            .to_string(),
    );
    // 4: Page 1
    objects.push(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
         /Resources << /Font << /F1 6 0 R >> >> /Contents 8 0 R >>"
            .to_string(),
    );
    // 5: Page 2
    objects.push(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
         /Resources << /Font << /F1 6 0 R >> >> /Contents 9 0 R >>"
            .to_string(),
    );
    // 6: Font
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());
    // 7, 8, 9: Streams
    objects.push(format!(
        "<< /Length {} >>\nstream\n{}endstream",
        page0_stream.len(),
        page0_stream
    ));
    objects.push(format!(
        "<< /Length {} >>\nstream\n{}endstream",
        page1_stream.len(),
        page1_stream
    ));
    objects.push(format!(
        "<< /Length {} >>\nstream\n{}endstream",
        page2_stream.len(),
        page2_stream
    ));
    // 10: Link annotation on page 0
    objects.push(
        "<< /Type /Annot /Subtype /Link /Rect [10 140 120 170] /Border [0 0 0] \
         /A << /S /URI /URI (https://example.com/oxie) >> >>"
            .to_string(),
    );
    // 11: Outlines root
    objects.push("<< /Type /Outlines /First 12 0 R /Last 12 0 R /Count 1 >>".to_string());
    // 12: Outline item pointing to page 1 (0-based)
    objects.push(
        "<< /Title (Go To Page 2) /Parent 11 0 R /Dest [4 0 R /Fit] >>".to_string(),
    );

    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = vec![0usize; objects.len() + 1];

    for (i, obj) in objects.iter().enumerate() {
        let obj_num = i + 1;
        offsets[obj_num] = out.len();
        write!(out, "{obj_num} 0 obj\n{obj}\nendobj\n").unwrap();
    }

    let xref_offset = out.len();
    write!(out, "xref\n0 {}\n", objects.len() + 1).unwrap();
    writeln!(out, "0000000000 65535 f ").unwrap();
    for off in &offsets[1..] {
        writeln!(out, "{off:010} 00000 n ").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        objects.len() + 1
    )
    .unwrap();
    out
}

fn write_temp_pdf(bytes: &[u8]) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("oxie_test_{}_{}.pdf", std::process::id(), id));
    fs::write(&path, bytes).unwrap();
    path
}

fn sample_bgra(buf: &[u8], w: u32, x: u32, y: u32) -> (u8, u8, u8, u8) {
    let i = ((y * w + x) * 4) as usize;
    (buf[i + 2], buf[i + 1], buf[i], buf[i + 3]) // (R, G, B, A)
}

#[test]
fn pdfium_metadata_outline_links_and_text() {
    let path = write_temp_pdf(&build_synthetic_pdf());
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let session = engine.open_file(&path, None).expect("open synthetic pdf");

    assert_eq!(session.page_count(), 3);
    assert_eq!(session.page_sizes()[0].width_pt, 200.0);
    assert_eq!(session.page_sizes()[0].height_pt, 200.0);

    let outline = session.outline();
    assert_eq!(outline.len(), 1);
    assert_eq!(outline[0].title, "Go To Page 2");
    assert_eq!(outline[0].target_page, Some(PageIndex::new(1)));

    let links = session.extract_page_links(PageIndex::new(0)).unwrap();
    assert!(
        links.iter().any(|l| matches!(&l.target, LinkTarget::ExternalUri(u) if u == "https://example.com/oxie")),
        "missing annot link: {links:?}"
    );
    assert!(
        links.iter().any(|l| matches!(&l.target, LinkTarget::ExternalUri(u) if u == "https://oxie.dev/docs")),
        "missing auto-detected web link: {links:?}"
    );
    let inner: Vec<_> = links
        .iter()
        .filter_map(|l| match l.target {
            LinkTarget::InternalPage(page, at) => Some((page.0, at.map(|p| (p.x.round(), p.y.round())))),
            LinkTarget::ExternalUri(_) => None,
        })
        .collect();
    assert_eq!(inner, [(1, Some((20.0, 66.0))), (2, None), (2, Some((0.0, 50.0)))]);

    let annot_link = links
        .iter()
        .find(|l| matches!(&l.target, LinkTarget::ExternalUri(u) if u == "https://example.com/oxie"))
        .unwrap();
    // Rect in PDF coords was y=[140..170] on 200pt page -> top-down y=[30..60].
    assert!((annot_link.rect.y - 30.0).abs() < 1.0);

    let text = session.extract_page_text(PageIndex::new(0)).unwrap();
    assert!(
        text.full_text.contains("Hello Oxie PDF Viewer"),
        "unexpected text: {:?}",
        text.full_text
    );
    let h_char = text.chars.iter().find(|c| c.ch == 'H').unwrap();
    assert!(h_char.rect.y < 60.0 && h_char.rect.y > 25.0, "h rect={:?}", h_char.rect);
    assert!(h_char.font_size >= 10.0, "expected font size, got {}", h_char.font_size);

    let _ = fs::remove_file(&path);
}

#[test]
fn pdfium_tile_orientation_four_quadrants() {
    let path = write_temp_pdf(&build_synthetic_pdf());
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let session = engine.open_file(&path, None).expect("open synthetic pdf");

    // Scale 2.0 => full page is 400x400 px, split into 4 tiles of 200x200 px.
    let cases = [
        // (tile_origin_px, sample_xy, expected_rgb_predicate, label)
        ((0.0, 0.0), (150, 150), (true, false, false), "top-left RED"),
        ((200.0, 0.0), (50, 50), (false, true, false), "top-right GREEN"),
        ((0.0, 200.0), (50, 150), (false, false, true), "bottom-left BLUE"),
        ((200.0, 200.0), (150, 150), (true, true, false), "bottom-right YELLOW"),
    ];

    for (origin, (sx, sy), (want_r, want_g, want_b), label) in cases {
        let mut buf = vec![0u8; 200 * 200 * 4];
        let req = TileRenderRequest {
            page: PageIndex::new(0),
            scale_px_per_pt: 2.0,
            page_clip_pt: PageRect::new(origin.0 / 2.0, origin.1 / 2.0, 100.0, 100.0),
            pixel_size: PixelSize::new(200, 200),
            tile_origin_px: origin,
            rotation: PageRotation::Deg0,
        };
        let outcome = session.render_tile(&req, &mut buf, &|| false).unwrap();
        assert_eq!(outcome, RenderOutcome::Completed);

        let (r, g, b, a) = sample_bgra(&buf, 200, sx, sy);
        assert_eq!(a, 255, "{label}: alpha");
        assert_eq!(r > 200, want_r, "{label}: got rgb=({r},{g},{b})");
        assert_eq!(g > 200, want_g, "{label}: got rgb=({r},{g},{b})");
        assert_eq!(b > 200, want_b, "{label}: got rgb=({r},{g},{b})");
    }

    // Verify 90-degree clockwise rotation moves top-left RED into top-right tile.
    let mut rot_buf = vec![0u8; 200 * 200 * 4];
    let rot_req = TileRenderRequest {
        page: PageIndex::new(0),
        scale_px_per_pt: 2.0,
        page_clip_pt: PageRect::new(100.0, 0.0, 100.0, 100.0),
        pixel_size: PixelSize::new(200, 200),
        tile_origin_px: (200.0, 0.0),
        rotation: PageRotation::Deg90,
    };
    session.render_tile(&rot_req, &mut rot_buf, &|| false).unwrap();
    let (rr, rg, rb, _) = sample_bgra(&rot_buf, 200, 150, 50);
    assert!(rr > 200 && rg < 50 && rb < 50, "Deg90 top-right expected RED, got ({rr},{rg},{rb})");

    // Empty file must fail cleanly instead of crashing mmap.
    let empty_path = write_temp_pdf(&[]);
    assert!(engine.open_file(&empty_path, None).is_err());

    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(&empty_path);
}

#[test]
fn cropped_page_text_coordinates_match_crop_box() {
    let stream = "BT /F1 12 Tf 100 680 Td (CroppedWord) Tj ET\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /CropBox [72 72 540 720] \
         /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>"
            .to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}endstream", stream.len(), stream),
    ];

    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = vec![0usize; objects.len() + 1];
    for (i, obj) in objects.iter().enumerate() {
        let obj_num = i + 1;
        offsets[obj_num] = out.len();
        write!(out, "{obj_num} 0 obj\n{obj}\nendobj\n").unwrap();
    }
    let xref_offset = out.len();
    write!(out, "xref\n0 {}\n", objects.len() + 1).unwrap();
    writeln!(out, "0000000000 65535 f ").unwrap();
    for off in &offsets[1..] {
        writeln!(out, "{off:010} 00000 n ").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        objects.len() + 1
    )
    .unwrap();

    let path = write_temp_pdf(&out);
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let session = engine.open_file(&path, None).expect("open cropped pdf");
    let text = session.extract_page_text(PageIndex::new(0)).unwrap();

    assert!(text.full_text.contains("CroppedWord"));
    let first = text.chars.iter().find(|c| c.ch == 'C').expect("find 'C'");
    // CropBox origin is (72, 72) and height is 720 - 72 = 648; text baseline at (100, 680)
    // maps to x ≈ 28 (100 - 72) and top-down y ≈ 28..42 (648 - (680 - 72) = 40).
    assert!(
        first.rect.x > 18.0 && first.rect.x < 40.0,
        "expected crop-relative x near 28, got {:?}",
        first.rect
    );
    assert!(
        first.rect.y > 20.0 && first.rect.y < 52.0,
        "expected crop-relative y near 28..40, got {:?}",
        first.rect
    );
    assert!(first.rect.right() < 468.0 && first.rect.bottom() < 648.0);

    let _ = fs::remove_file(&path);
}

#[test]
fn pdfium_edit_annotations_text_save_reopen_and_undo() {
    use oxie_core::{DocumentCommand, MarkupKind, PagePoint, PageSize, SaveMode};

    let src_path = write_temp_pdf(&build_synthetic_pdf());
    let save_as_path = src_path.with_file_name(format!(
        "oxie_saved_{}.pdf",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&src_path, None).expect("open pdf");

    assert!(!session.is_dirty());

    let mut before_px = Vec::new();
    session
        .render_overview(PageIndex::new(0), 200, PageRotation::Deg0, &mut before_px)
        .unwrap();

    // Highlight + Underline + Ink + Filled Rect + Added Text.
    let s1 = session
        .apply_command(&DocumentCommand::AddMarkup {
            page: PageIndex::new(0),
            kind: MarkupKind::Highlight,
            style: oxie_core::MarkStyle::Plain,
            rects: vec![PageRect::new(10.0, 30.0, 80.0, 14.0)],
            color: [255, 224, 30, 140],
            note: "Important intro".to_string(),
        })
        .expect("add highlight");
    assert!(s1.dirty && s1.can_undo && !s1.can_redo);

    session
        .apply_command(&DocumentCommand::AddMarkup {
            page: PageIndex::new(0),
            kind: MarkupKind::Underline,
            style: oxie_core::MarkStyle::Plain,
            rects: vec![PageRect::new(10.0, 50.0, 60.0, 12.0)],
            color: [0, 97, 255, 220],
            note: String::new(),
        })
        .expect("add underline");

    session
        .apply_command(&DocumentCommand::AddInk {
            page: PageIndex::new(0),
            strokes: vec![vec![
                PagePoint::new(20.0, 120.0),
                PagePoint::new(60.0, 140.0),
                PagePoint::new(120.0, 125.0),
            ]],
            color: [220, 40, 40, 255],
            stroke_width_pt: 2.5,
        })
        .expect("add ink");

    session
        .apply_command(&DocumentCommand::PutShape {
            page: PageIndex::new(0),
            shape: oxie_core::Shape {
                style: oxie_core::ShapeStyle { fill: oxie_core::ShapeFill::Solid, ..Default::default() },
                from: PagePoint::new(120.0, 120.0),
                to: PagePoint::new(160.0, 150.0),
                color: [0, 0, 0],
            },
            lifted: false,
        })
        .expect("add filled rect");

    session
        .apply_command(&DocumentCommand::AddText {
            page: PageIndex::new(0),
            point: PagePoint::new(15.0, 175.0),
            text: "OxieEditedText".to_string(),
            font_size_pt: 14.0,
            color: [10, 10, 10, 255],
        })
        .expect("add text");

    // Erase the ink annotation by clicking on it.
    session
        .apply_command(&DocumentCommand::RemoveAnnotationAt {
            page: PageIndex::new(0),
            point: PagePoint::new(60.0, 140.0),
        })
        .expect("remove ink annot");

    // Undo removing ink, then redo removing it.
    let u = session.undo().expect("undo").expect("some undo");
    assert!(u.can_redo);
    let r = session.redo().expect("redo").expect("some redo");
    assert!(r.can_undo);

    // SaveAs -> reopen -> verify text & changed pixels.
    let out = session
        .save_pdf(&SaveMode::WorkingCopy {
            path: save_as_path.clone(),
        })
        .expect("save as");
    assert!(!out.cleared_dirty);

    let reopened = engine.open_file(&save_as_path, None).expect("reopen saved");
    let text = reopened.extract_page_text(PageIndex::new(0)).unwrap();
    assert!(
        text.full_text.contains("OxieEditedText"),
        "missing inserted text in saved pdf: {:?}",
        text.full_text
    );
    let mut after_px = Vec::new();
    reopened
        .render_overview(PageIndex::new(0), 200, PageRotation::Deg0, &mut after_px)
        .unwrap();
    assert_ne!(before_px, after_px, "rendered pixels must reflect edits");

    // SaveInPlace clears dirty and supports blank page + undo back to clean state.
    let inplace = session
        .save_pdf(&SaveMode::SaveInPlace {
            path: save_as_path.clone(),
        })
        .expect("save in place");
    assert!(inplace.cleared_dirty && !session.is_dirty());

    session
        .apply_command(&DocumentCommand::InsertBlankPage {
            at_index: 3,
            size: PageSize::new(300.0, 400.0),
        })
        .expect("insert blank");
    assert!(session.is_dirty());
    session.undo().expect("undo blank").expect("some");
    assert!(!session.is_dirty(), "undo back to saved revision clears dirty");

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&save_as_path);
}

#[test]
fn pdfium_page_organizer_rotate_insert_move_delete_merge_extract() {
    use oxie_core::{DocumentCommand, PageSize, SaveMode};

    let main_path = write_temp_pdf(&build_synthetic_pdf());
    let extra_path = write_temp_pdf(&build_synthetic_pdf());
    let extract_path = main_path.with_file_name(format!(
        "oxie_extract_{}.pdf",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));

    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&main_path, None).expect("open main");
    assert_eq!(session.page_count(), 3);

    // Insert a non-square blank page (300x500) at index 1, then rotate it CW -> 500x300.
    session
        .apply_command(&DocumentCommand::InsertBlankPage {
            at_index: 1,
            size: PageSize::new(300.0, 500.0),
        })
        .unwrap();
    assert_eq!(session.page_count(), 4);
    session
        .apply_command(&DocumentCommand::RotatePage {
            page: PageIndex::new(1),
            quarter_turns_cw: 1,
        })
        .unwrap();
    assert_eq!(session.page_sizes()[1].width_pt, 500.0);
    assert_eq!(session.page_sizes()[1].height_pt, 300.0);

    // Move "Third Page Content" (now index 3) to index 0.
    session
        .apply_command(&DocumentCommand::MovePage {
            from: PageIndex::new(3),
            to: PageIndex::new(0),
        })
        .unwrap();
    let p0_text = session.extract_page_text(PageIndex::new(0)).unwrap();
    assert!(
        p0_text.full_text.contains("Third Page Content"),
        "expected moved third page at 0, got {:?}",
        p0_text.full_text
    );

    // Delete blank page (now index 2).
    session
        .apply_command(&DocumentCommand::DeletePage {
            page: PageIndex::new(2),
        })
        .unwrap();
    assert_eq!(session.page_count(), 3);

    // Merge 3 pages from extra PDF -> 6 total.
    session
        .apply_command(&DocumentCommand::InsertPdfPages {
            source_path: extra_path.clone(),
            at_index: 3,
        })
        .unwrap();
    assert_eq!(session.page_count(), 6);

    // Extract page 0 to a standalone PDF.
    session
        .save_pdf(&SaveMode::ExtractPages {
            pages: vec![PageIndex::new(0)],
            dest_path: extract_path.clone(),
        })
        .unwrap();
    let extracted = engine.open_file(&extract_path, None).expect("open extracted");
    assert_eq!(extracted.page_count(), 1);
    assert!(
        extracted
            .extract_page_text(PageIndex::new(0))
            .unwrap()
            .full_text
            .contains("Third Page Content")
    );

    // Guard against deleting the last remaining page.
    let mut single = engine.open_file(&extract_path, None).unwrap();
    assert!(
        single
            .apply_command(&DocumentCommand::DeletePage {
                page: PageIndex::new(0),
            })
            .is_err()
    );

    let _ = fs::remove_file(&main_path);
    let _ = fs::remove_file(&extra_path);
    let _ = fs::remove_file(&extract_path);
}

#[test]
fn pdfium_acroform_fill_checkbox_text_and_save() {
    use oxie_core::{DocumentCommand, FormFieldKind, FormFieldSource, SaveMode};

    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R] /NeedAppearances true /DR << /Font << /Helv 4 0 R >> >> /DA (/Helv 12 Tf 0 g) >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /Helv 4 0 R >> >> /Annots [5 0 R 6 0 R] >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (FullName) /V (Old Name) /Rect [72 680 280 704] /P 3 0 R /DA (/Helv 12 Tf 0 g) /F 4 >>".to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (AgreeBox) /V /Off /AS /Off /Rect [72 620 90 638] /P 3 0 R /F 4 /MK << /CA (4) >> >>".to_string(),
    ];
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = vec![0usize; objects.len() + 1];
    for (i, obj) in objects.iter().enumerate() {
        offsets[i + 1] = out.len();
        write!(out, "{} 0 obj\n{obj}\nendobj\n", i + 1).unwrap();
    }
    let xref_offset = out.len();
    write!(out, "xref\n0 {}\n", objects.len() + 1).unwrap();
    writeln!(out, "0000000000 65535 f ").unwrap();
    for off in &offsets[1..] {
        writeln!(out, "{off:010} 00000 n ").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        objects.len() + 1
    )
    .unwrap();

    let src_path = write_temp_pdf(&out);
    let saved_path = src_path.with_file_name(format!(
        "oxie_form_saved_{}.pdf",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&src_path, None).expect("open acroform pdf");

    let layout = session
        .extract_page_form_layout(PageIndex::new(0), None)
        .expect("extract form layout");
    assert!(layout.has_acro_widgets);

    let text_field = layout
        .fields
        .iter()
        .find(|f| matches!(f.kind, FormFieldKind::TextField { .. }))
        .expect("text field detected");
    let cb_field = layout
        .fields
        .iter()
        .find(|f| matches!(f.kind, FormFieldKind::CheckBox { .. }))
        .expect("checkbox detected");

    assert_eq!(text_field.name, "FullName");
    assert_eq!(text_field.kind.current_text(), "Old Name");
    assert!(matches!(cb_field.kind, FormFieldKind::CheckBox { checked: false }));

    let FormFieldSource::AcroWidget { annot_index: txt_idx } = text_field.source else {
        panic!("expected AcroWidget text");
    };
    let FormFieldSource::AcroWidget { annot_index: cb_idx } = cb_field.source else {
        panic!("expected AcroWidget checkbox");
    };

    session
        .apply_command(&DocumentCommand::SetFormTextValue {
            page: PageIndex::new(0),
            annot_index: txt_idx,
            value: "Ada Lovelace".to_string(),
        })
        .expect("set form text");
    session
        .apply_command(&DocumentCommand::ToggleFormCheckbox {
            page: PageIndex::new(0),
            annot_index: cb_idx,
        })
        .expect("toggle checkbox");

    session
        .save_pdf(&SaveMode::WorkingCopy {
            path: saved_path.clone(),
        })
        .expect("save filled form");

    let reopened = engine.open_file(&saved_path, None).expect("reopen saved form");
    let re_layout = reopened
        .extract_page_form_layout(PageIndex::new(0), None)
        .expect("re-extract layout");
    let re_txt = re_layout
        .fields
        .iter()
        .find(|f| matches!(f.kind, FormFieldKind::TextField { .. }))
        .unwrap();
    let re_cb = re_layout
        .fields
        .iter()
        .find(|f| matches!(f.kind, FormFieldKind::CheckBox { .. }))
        .unwrap();

    assert_eq!(re_txt.kind.current_text(), "Ada Lovelace");
    assert!(
        matches!(re_cb.kind, FormFieldKind::CheckBox { checked: true }),
        "expected checkbox to persist checked, got {:?}",
        re_cb.kind
    );

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&saved_path);
}

#[test]
fn pdfium_flat_table_columns_checkbox_and_cell_edit() {
    use oxie_core::{CheckStyle, DocumentCommand, FormFieldKind, SaveMode};

    // Single PDF content stream with a 3-col x 2-row ruled table + 12x12 checkbox.
    let stream = concat!(
        "0.5 w 0 0 0 RG\n",
        // Horizontal lines (PDF bottom-up y=600, 628, 656)
        "50 656 m 500 656 l S\n",
        "50 628 m 500 628 l S\n",
        "50 600 m 500 600 l S\n",
        // Vertical column lines (x=50, 200, 350, 500)
        "50 600 m 50 656 l S\n",
        "200 600 m 200 656 l S\n",
        "350 600 m 350 656 l S\n",
        "500 600 m 500 656 l S\n",
        // Flat checkbox 12x12 at (50, 540)
        "50 540 12 12 re S\n",
        // Text in all 3 columns of row 0
        "BT /F1 11 Tf 58 638 Td (ColOne) Tj ET\n",
        "BT /F1 11 Tf 208 638 Td (OldMid) Tj ET\n",
        "BT /F1 11 Tf 358 638 Td (ColEnd) Tj ET\n",
    );
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}endstream", stream.len(), stream),
    ];
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = vec![0usize; objects.len() + 1];
    for (i, obj) in objects.iter().enumerate() {
        offsets[i + 1] = out.len();
        write!(out, "{} 0 obj\n{obj}\nendobj\n", i + 1).unwrap();
    }
    let xref_offset = out.len();
    write!(out, "xref\n0 {}\n", objects.len() + 1).unwrap();
    writeln!(out, "0000000000 65535 f ").unwrap();
    for off in &offsets[1..] {
        writeln!(out, "{off:010} 00000 n ").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        objects.len() + 1
    )
    .unwrap();

    let src_path = write_temp_pdf(&out);
    let saved_path = src_path.with_file_name(format!(
        "oxie_table_saved_{}.pdf",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&src_path, None).expect("open table pdf");
    let pt = session.extract_page_text(PageIndex::new(0)).unwrap();
    let layout = session
        .extract_page_form_layout(PageIndex::new(0), Some(&pt))
        .expect("extract flat layout");

    let cells: Vec<_> = layout
        .fields
        .iter()
        .filter(|f| matches!(f.kind, FormFieldKind::TableCell { .. }))
        .collect();
    assert_eq!(cells.len(), 6, "expected 3x2 cells, got {cells:?}");
    let mid_cell = cells
        .iter()
        .find(|c| c.kind.current_text().contains("OldMid"))
        .expect("middle cell found");
    let cb = layout
        .fields
        .iter()
        .find(|f| matches!(f.kind, FormFieldKind::CheckBox { .. }))
        .expect("flat checkbox found");

    // Stamp checkmark + replace middle column text.
    session
        .apply_command(&DocumentCommand::StampCheckmark {
            page: PageIndex::new(0),
            rect: cb.rect,
            style: CheckStyle::Check,
            color: [0, 97, 255, 255],
        })
        .expect("stamp check");
    session
        .apply_command(&DocumentCommand::EditCellText {
            page: PageIndex::new(0),
            rect: mid_cell.rect,
            new_text: "NewValue".to_string(),
            font_size_pt: 11.0,
            color: [16, 16, 20, 255],
            clear_existing: true,
                clear_rect: None,
        })
        .expect("edit middle cell");

    session
        .save_pdf(&SaveMode::WorkingCopy {
            path: saved_path.clone(),
        })
        .expect("save table");

    let reopened = engine.open_file(&saved_path, None).expect("reopen table");
    let re_text = reopened.extract_page_text(PageIndex::new(0)).unwrap();
    assert!(re_text.full_text.contains("ColOne"), "col 1 preserved");
    assert!(re_text.full_text.contains("NewValue"), "col 2 updated: {:?}", re_text.full_text);
    assert!(!re_text.full_text.contains("OldMid"), "old col 2 text removed: {:?}", re_text.full_text);
    assert!(re_text.full_text.contains("ColEnd"), "col 3 preserved");

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&saved_path);
}

fn build_pdf_from_objects(objects: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = vec![0usize; objects.len() + 1];
    for (i, obj) in objects.iter().enumerate() {
        offsets[i + 1] = out.len();
        write!(out, "{} 0 obj\n{obj}\nendobj\n", i + 1).unwrap();
    }
    let xref_offset = out.len();
    write!(out, "xref\n0 {}\n", objects.len() + 1).unwrap();
    writeln!(out, "0000000000 65535 f ").unwrap();
    for off in &offsets[1..] {
        writeln!(out, "{off:010} 00000 n ").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        objects.len() + 1
    )
    .unwrap();
    out
}

fn count_dark_pixels_in_rect(
    buf: &[u8],
    tile_w: u32,
    tile_h: u32,
    rect: oxie_core::PageRect,
    scale: f32,
) -> usize {
    let x0 = ((rect.x * scale).floor() as i32).max(0) as u32;
    let y0 = ((rect.y * scale).floor() as i32).max(0) as u32;
    let x1 = (((rect.x + rect.width) * scale).ceil() as u32).min(tile_w);
    let y1 = (((rect.y + rect.height) * scale).ceil() as u32).min(tile_h);
    let mut dark = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * tile_w + x) * 4) as usize;
            let b = buf[idx];
            let g = buf[idx + 1];
            let r = buf[idx + 2];
            if r < 180 || g < 180 || b < 180 {
                dark += 1;
            }
        }
    }
    dark
}

#[test]
fn pdfium_ctm_radio_thin_rect_table_and_underscore_detection() {
    use oxie_core::FormFieldKind;

    // 1. CTM-translated checkbox: 12x12 at (0,0) shifted to (120,650) -> top-down y=130..142.
    // 2. Bezier radio circle centered at (126, 616), radius 6 -> top-down y=170..182.
    // 3. Thin filled-rect horizontal & vertical table bars.
    // 4. Underscore blank line in text.
    let k = 6.0_f32 * 0.552_284_8;
    let stream = format!(
        concat!(
            "q 1 0 0 1 120 650 cm 0.5 w 0 0 0 RG 0 0 12 12 re S Q\n",
            "0.5 w 0 0 0 RG ",
            "132 616 m ",
            "132 {y1:.3} {x1:.3} 622 126 622 c ",
            "{x2:.3} 622 120 {y1:.3} 120 616 c ",
            "120 {y2:.3} {x2:.3} 610 126 610 c ",
            "{x1:.3} 610 132 {y2:.3} 132 616 c h S\n",
            // Thin filled-rect 2-col table borders (top y=560, mid y=532, bot y=504)
            "0 0 0 rg ",
            "50 559 300 1 re f ",
            "50 531 300 1 re f ",
            "50 503 300 1 re f ",
            "50 503 1 57 re f ",
            "200 503 1 57 re f ",
            "349 503 1 57 re f\n",
            // Underscore blank line
            "BT /F1 11 Tf 50 450 Td (Name: __________) Tj ET\n",
        ),
        x1 = 126.0 + k,
        x2 = 126.0 - k,
        y1 = 616.0 + k,
        y2 = 616.0 - k,
    );
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}endstream", stream.len(), stream),
    ];
    let pdf = build_pdf_from_objects(&objects);
    let src_path = write_temp_pdf(&pdf);
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let session = engine.open_file(&src_path, None).expect("open ctm pdf");
    let pt = session.extract_page_text(PageIndex::new(0)).unwrap();
    let layout = session
        .extract_page_form_layout(PageIndex::new(0), Some(&pt))
        .expect("extract layout");

    let cb = layout
        .fields
        .iter()
        .find(|f| matches!(f.kind, FormFieldKind::CheckBox { .. }))
        .expect("CTM checkbox detected");
    assert!((cb.rect.x - 120.0).abs() < 1.5, "cb.rect.x={}", cb.rect.x);
    assert!((cb.rect.y - 130.0).abs() < 1.5, "cb.rect.y={}", cb.rect.y);

    let radio = layout
        .fields
        .iter()
        .find(|f| f.kind.is_radio())
        .expect("Bezier radio circle detected");
    assert!((radio.rect.x - 120.0).abs() < 1.5, "radio.rect.x={}", radio.rect.x);
    assert!((radio.rect.y - 170.0).abs() < 1.5, "radio.rect.y={}", radio.rect.y);

    let cells: Vec<_> = layout
        .fields
        .iter()
        .filter(|f| matches!(f.kind, FormFieldKind::TableCell { .. }))
        .collect();
    assert_eq!(cells.len(), 4, "expected 2x2 thin-rect table cells, got {cells:?}");

    assert!(
        layout
            .fields
            .iter()
            .any(|f| matches!(f.kind, FormFieldKind::BlankLine { .. })),
        "expected underscore blank line"
    );

    let _ = fs::remove_file(&src_path);
}

#[test]
fn pdfium_stamp_replace_and_clear_updates_rendered_pixels() {
    use oxie_core::{CheckStyle, DocumentCommand, FormFieldKind};

    let stream = "0.5 w 0 0 0 RG 50 700 18 18 re S\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}endstream", stream.len(), stream),
    ];
    let pdf = build_pdf_from_objects(&objects);
    let src_path = write_temp_pdf(&pdf);
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&src_path, None).expect("open stamp pdf");
    let layout = session
        .extract_page_form_layout(PageIndex::new(0), None)
        .expect("extract layout");
    let cb = layout
        .fields
        .iter()
        .find(|f| matches!(f.kind, FormFieldKind::CheckBox { .. }))
        .expect("checkbox found")
        .clone();
    assert!(!cb.kind.is_checked());

    let scale = 2.0_f32;
    let tile_w = 256_u32;
    let tile_h = 256_u32;
    let inner = oxie_core::PageRect::new(cb.rect.x + 3.0, cb.rect.y + 3.0, cb.rect.width - 6.0, cb.rect.height - 6.0);
    let render_once = |sess: &dyn oxie_core::PdfDocumentSession| {
        let mut buf = vec![255u8; (tile_w * tile_h * 4) as usize];
        let req = TileRenderRequest {
            page: PageIndex::new(0),
            scale_px_per_pt: scale,
            page_clip_pt: oxie_core::PageRect::new(0.0, 0.0, 128.0, 128.0),
            pixel_size: PixelSize::new(tile_w, tile_h),
            tile_origin_px: (0.0, 0.0),
            rotation: PageRotation::Deg0,
        };
        sess.render_tile(&req, &mut buf, &|| false).expect("render tile");
        buf
    };

    let empty_buf = render_once(session.as_ref());
    assert_eq!(count_dark_pixels_in_rect(&empty_buf, tile_w, tile_h, inner, scale), 0);

    // Stamp Check -> dark ink inside box
    session
        .apply_command(&DocumentCommand::StampCheckmark {
            page: PageIndex::new(0),
            rect: cb.rect,
            style: CheckStyle::Check,
            color: [22, 26, 36, 255],
        })
        .expect("stamp check");
    let check_buf = render_once(session.as_ref());
    let check_dark = count_dark_pixels_in_rect(&check_buf, tile_w, tile_h, inner, scale);
    assert!(check_dark > 20, "expected check mark ink, got {check_dark}");

    // Replace with Cross
    session
        .apply_command(&DocumentCommand::StampCheckmark {
            page: PageIndex::new(0),
            rect: cb.rect,
            style: CheckStyle::Cross,
            color: [22, 26, 36, 255],
        })
        .expect("stamp cross");
    let cross_buf = render_once(session.as_ref());
    let cross_dark = count_dark_pixels_in_rect(&cross_buf, tile_w, tile_h, inner, scale);
    assert!(cross_dark > 20, "expected cross mark ink, got {cross_dark}");

    // Replace with Dot (Bezier circle)
    session
        .apply_command(&DocumentCommand::StampCheckmark {
            page: PageIndex::new(0),
            rect: cb.rect,
            style: CheckStyle::Dot,
            color: [22, 26, 36, 255],
        })
        .expect("stamp dot");
    let dot_buf = render_once(session.as_ref());
    let dot_dark = count_dark_pixels_in_rect(&dot_buf, tile_w, tile_h, inner, scale);
    assert!(dot_dark > 40, "expected filled circle dot ink, got {dot_dark}");

    // Clear mark -> inner returns to white while outer border stays intact!
    session
        .apply_command(&DocumentCommand::ClearCheckmark {
            page: PageIndex::new(0),
            rect: cb.rect,
        })
        .expect("clear mark");
    let cleared_buf = render_once(session.as_ref());
    assert_eq!(count_dark_pixels_in_rect(&cleared_buf, tile_w, tile_h, inner, scale), 0);
    let border_dark = count_dark_pixels_in_rect(&cleared_buf, tile_w, tile_h, cb.rect, scale);
    assert!(border_dark > 20, "expected outer box border preserved, got {border_dark}");

    let _ = fs::remove_file(&src_path);
}

#[test]
fn pdfium_acro_checkbox_renders_via_ffldraw() {
    use oxie_core::{DocumentCommand, FormFieldKind};

    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /NeedAppearances true >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R] >>".to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (Agree) /Rect [50 700 70 720] /P 3 0 R /AS /Off >>".to_string(),
    ];
    let pdf = build_pdf_from_objects(&objects);
    let src_path = write_temp_pdf(&pdf);
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&src_path, None).expect("open acro pdf");
    let layout = session
        .extract_page_form_layout(PageIndex::new(0), None)
        .expect("extract layout");
    let cb = layout
        .fields
        .iter()
        .find(|f| matches!(f.kind, FormFieldKind::CheckBox { .. }))
        .expect("acro checkbox found")
        .clone();
    let oxie_core::FormFieldSource::AcroWidget { annot_index } = cb.source else {
        panic!("expected AcroWidget");
    };

    let render_once = |sess: &dyn oxie_core::PdfDocumentSession| {
        let mut buf = vec![255u8; (256 * 256 * 4) as usize];
        let req = TileRenderRequest {
            page: PageIndex::new(0),
            scale_px_per_pt: 2.0,
            page_clip_pt: oxie_core::PageRect::new(0.0, 0.0, 128.0, 128.0),
            pixel_size: PixelSize::new(256, 256),
            tile_origin_px: (0.0, 0.0),
            rotation: PageRotation::Deg0,
        };
        sess.render_tile(&req, &mut buf, &|| false).expect("render tile");
        buf
    };

    let before = render_once(session.as_ref());
    session
        .apply_command(&DocumentCommand::ToggleFormCheckbox {
            page: PageIndex::new(0),
            annot_index,
        })
        .expect("toggle checkbox");
    let after = render_once(session.as_ref());
    assert_ne!(before, after, "FPDF_FFLDraw should visibly render checked AcroForm checkbox");

    let _ = fs::remove_file(&src_path);
}

#[test]
fn pdfium_ffldraw_zoomed_scrolled_and_rotated_after_edits() {
    use oxie_core::{CheckStyle, DocumentCommand, FormFieldKind, PagePoint, PageRect};

    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R] /NeedAppearances true >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 6 0 R >> >> /Annots [4 0 R 5 0 R] >>".to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (Agree) /Rect [50 700 70 720] /P 3 0 R /AS /Off >>".to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (FullName) /Rect [50 650 220 676] /P 3 0 R /V () >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let pdf = build_pdf_from_objects(&objects);
    let src_path = write_temp_pdf(&pdf);
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&src_path, None).expect("open acro pdf");
    let layout = session
        .extract_page_form_layout(PageIndex::new(0), None)
        .expect("extract layout");

    let cb = layout
        .fields
        .iter()
        .find(|f| matches!(f.kind, FormFieldKind::CheckBox { .. }))
        .expect("acro checkbox");
    let tx = layout
        .fields
        .iter()
        .find(|f| matches!(f.kind, FormFieldKind::TextField { .. }))
        .expect("acro text field");

    let oxie_core::FormFieldSource::AcroWidget { annot_index: cb_idx } = cb.source else {
        panic!("expected AcroWidget checkbox");
    };
    let oxie_core::FormFieldSource::AcroWidget { annot_index: tx_idx } = tx.source else {
        panic!("expected AcroWidget text field");
    };

    session
        .apply_command(&DocumentCommand::ToggleFormCheckbox {
            page: PageIndex::new(0),
            annot_index: cb_idx,
        })
        .expect("toggle checkbox");
    session
        .apply_command(&DocumentCommand::SetFormTextValue {
            page: PageIndex::new(0),
            annot_index: tx_idx,
            value: "Alice Example".to_string(),
        })
        .expect("set text");
    session
        .apply_command(&DocumentCommand::AddText {
            page: PageIndex::new(0),
            point: PagePoint::new(100.0, 200.0),
            text: "Added Note".to_string(),
            font_size_pt: 14.0,
            color: [22, 26, 36, 255],
        })
        .expect("add text");
    session
        .apply_command(&DocumentCommand::StampCheckmark {
            page: PageIndex::new(0),
            rect: PageRect::new(200.0, 200.0, 14.0, 14.0),
            style: CheckStyle::Check,
            color: [22, 26, 36, 255],
        })
        .expect("stamp check");

    let _ = session.undo().expect("undo stamp");
    let _ = session.redo().expect("redo stamp");

    // Render scrolled/zoomed tiles with negative start_x/start_y and overviews in all 4 rotations.
    for rot in [
        PageRotation::Deg0,
        PageRotation::Deg90,
        PageRotation::Deg180,
        PageRotation::Deg270,
    ] {
        let mut buf = vec![255u8; (512 * 512 * 4) as usize];
        let req = TileRenderRequest {
            page: PageIndex::new(0),
            scale_px_per_pt: 2.5,
            page_clip_pt: PageRect::new(102.4, 102.4, 204.8, 204.8),
            pixel_size: PixelSize::new(512, 512),
            tile_origin_px: (256.0, 256.0),
            rotation: rot,
        };
        session
            .render_tile(&req, &mut buf, &|| false)
            .expect("render zoomed/rotated tile");

        let mut ov = Vec::new();
        let sz = session
            .render_overview(PageIndex::new(0), 256, rot, &mut ov)
            .expect("render rotated overview");
        assert!(sz.width > 0 && sz.height > 0);
    }

    let _ = fs::remove_file(&src_path);
}

#[test]
fn pdfium_open_top_comb_fields_and_centered_digit_placement() {
    use oxie_core::{DocumentCommand, FormFieldKind, SaveMode};

    // Mirrors a Dutch IND form:
    // 2.1 V-number: 10-slot open-top comb (baseline y=650, ticks y=650..662, 16pt wide)
    // 2.2 Name: thick filled underline bar (y=605, 300pt wide, 1.5pt tall)
    // 2.3 Date of birth: 8-slot open-top comb (baseline y=550, ticks y=550..566, 20pt wide)
    //     with 3pt thick filled-rect Day|Month|Year group separators!
    let mut stream = String::new();
    stream.push_str("0.6 w 0 0 0 RG 0 0 0 rg\n");
    // 2.1 V-number
    stream.push_str("200 650 m 360 650 l S\n");
    for i in 0..=10 {
        let x = 200.0 + i as f32 * 16.0;
        stream.push_str(&format!("{x:.1} 650 m {x:.1} 662 l S\n"));
    }
    // 2.2 Name thick underline
    stream.push_str("200 605 300 1.5 re f\n");
    // 2.3 Date of birth with bold filled separators at slots 2 and 4
    stream.push_str("200 550 m 360 550 l S\n");
    for i in 0..=8 {
        let x = 200.0 + i as f32 * 20.0;
        if i == 2 || i == 4 {
            stream.push_str(&format!("{:.1} 550 3.0 16.0 re f\n", x - 1.5));
        } else {
            stream.push_str(&format!("{x:.1} 550 m {x:.1} 566 l S\n"));
        }
    }
    stream.push_str("BT /F1 10 Tf 50 653 Td (2.1 V-number) Tj ET\n");
    stream.push_str("BT /F1 10 Tf 50 608 Td (2.2 Name) Tj ET\n");
    stream.push_str("BT /F1 10 Tf 50 553 Td (2.3 Date of birth) Tj ET\n");
    stream.push_str("BT /F1 9 Tf 202 570 Td (Day) Tj ET\n");
    stream.push_str("BT /F1 9 Tf 242 570 Td (Month) Tj ET\n");
    stream.push_str("BT /F1 9 Tf 282 570 Td (Year) Tj ET\n");

    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}endstream", stream.len(), stream),
    ];
    let pdf = build_pdf_from_objects(&objects);
    let src_path = write_temp_pdf(&pdf);
    let saved_path = src_path.with_file_name(format!(
        "oxie_comb_saved_{}.pdf",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&src_path, None).expect("open ind pdf");
    let pt = session.extract_page_text(PageIndex::new(0)).unwrap();
    let layout = session
        .extract_page_form_layout(PageIndex::new(0), Some(&pt))
        .expect("extract form layout");

    let combs: Vec<&Vec<oxie_core::PageRect>> = layout
        .fields
        .iter()
        .filter_map(|f| match &f.kind {
            FormFieldKind::CombField { cell_rects, .. } => Some(cell_rects),
            _ => None,
        })
        .collect();
    assert_eq!(combs.len(), 2, "expected V-number + DOB combs, got {:?}", layout.fields);
    assert_eq!(combs[0].len(), 10, "expected 10 V-number boxes");
    assert_eq!(combs[1].len(), 8, "expected 8 DOB boxes");
    assert!(
        layout
            .fields
            .iter()
            .any(|f| matches!(f.kind, FormFieldKind::BlankLine { .. })),
        "expected 2.2 Name underline field"
    );

    let dob_cells = combs[1].clone();
    session
        .apply_command(&DocumentCommand::EditCombText {
            page: PageIndex::new(0),
            cell_rects: dob_cells.clone(),
            new_text: "29-12-1998".to_string(),
            font_size_pt: 12.0,
            color: [22, 26, 36, 255],
            clear_existing: false,
        })
        .expect("fill DOB comb");

    session
        .save_pdf(&SaveMode::WorkingCopy {
            path: saved_path.clone(),
        })
        .expect("save comb pdf");

    let reopened = engine.open_file(&saved_path, None).expect("reopen comb pdf");
    let re_text = reopened.extract_page_text(PageIndex::new(0)).unwrap();
    let expected = ['2', '9', '1', '2', '1', '9', '9', '8'];
    for (idx, exp_ch) in expected.iter().enumerate() {
        let cr = dob_cells[idx];
        let found = re_text.chars.iter().any(|tc| {
            let cx = tc.rect.x + tc.rect.width * 0.5;
            let cy = tc.rect.y + tc.rect.height * 0.5;
            tc.ch == *exp_ch && cr.contains(oxie_core::PagePoint::new(cx, cy))
        });
        assert!(
            found,
            "expected digit '{exp_ch}' centered inside DOB slot {idx} ({cr:?})"
        );
    }

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&saved_path);
}

#[test]
fn editing_printed_text_keeps_its_style_and_long_entries_stay_in_the_field() {
    use oxie_core::{DocumentCommand, PagePoint, PageSize};

    let stream = "0 0 1 rg BT /F1 14 Tf 50 700 Td (Old heading) Tj ET\n\
                  0 0 0 RG 1 w 200 600 m 300 600 l S\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}endstream", stream.len(), stream),
    ];
    let src_path = write_temp_pdf(&build_pdf_from_objects(&objects));
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&src_path, None).expect("open");
    let page = PageIndex::new(0);
    let text = session.extract_page_text(page).unwrap();
    let layout = session.extract_page_form_layout(page, Some(&text)).unwrap();

    let heading = layout.entry_at(PagePoint::new(70.0, 88.0), Some(&text), PageSize::new(612.0, 792.0));
    assert_eq!(heading.kind.current_text(), "Old heading");
    let line = layout.fields.iter().find(|f| f.kind.is_text_editable()).expect("blank line");
    let long = "WIDE MEMO TEXT THAT IS TOO LONG";
    for (rect, new_text, size, clear) in [
        (heading.rect, "New heading", heading.font_size_pt, true),
        (line.rect, long, line.font_size_pt, false),
    ] {
        session
            .apply_command(&DocumentCommand::EditCellText {
                page,
                rect,
                new_text: new_text.to_string(),
                font_size_pt: size,
                color: [255, 0, 0, 255],
                clear_existing: clear,
                clear_rect: None,
            })
            .expect("edit");
    }

    let after = session.extract_page_text(page).unwrap();
    assert!(after.full_text.contains("New heading"));
    assert!(!after.full_text.contains("Old heading"));
    // Set in Helvetica this heading is 82pt wide; in Helvetica-Bold, 86pt.
    let heading_end = after.chars.iter().filter(|c| c.rect.y < 150.0).map(|c| c.rect.right()).fold(0.0, f32::max);
    let heading_width = heading_end - after.chars[0].rect.x;
    assert!(heading_width > 84.0, "bold lost: {heading_width}");
    let end = after.chars.iter().filter(|c| c.rect.y > 150.0).map(|c| c.rect.right()).fold(0.0, f32::max);
    assert!(end <= line.rect.right(), "entry overflows: {end} > {}", line.rect.right());

    let size = PixelSize::new(256, 64);
    let mut buf = vec![255u8; 256 * 64 * 4];
    let req = TileRenderRequest {
        page,
        scale_px_per_pt: 1.0,
        page_clip_pt: PageRect::new(0.0, 60.0, 256.0, 64.0),
        pixel_size: size,
        tile_origin_px: (0.0, 60.0),
        rotation: PageRotation::Deg0,
    };
    session.render_tile(&req, &mut buf, &|| false).unwrap();
    // BGRA: the replacement heading stays blue instead of taking the red ink.
    assert!(buf.chunks(4).any(|p| p[0] > 200 && p[2] < 80));
    assert!(!buf.chunks(4).any(|p| p[2] > 200 && p[0] < 80));
    let _ = fs::remove_file(&src_path);
}

#[test]
fn answers_left_by_other_apps_are_replaced_not_overprinted() {
    use oxie_core::DocumentCommand;

    let stream = "0 0 0 RG 1 w 200 600 m 450 600 l S\n\
                  200 500 11 11 re S\n200 487 11 11 re S\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R /Annots [6 0 R 7 0 R] >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}endstream", stream.len(), stream),
        "<< /Type /Annot /Subtype /FreeText /Rect [205 602 260 616] /Contents (OLDNAME) /DA (/Helv 11 Tf 0 g) >>".to_string(),
        "<< /Type /Annot /Subtype /Stamp /Rect [197 488 230 506] >>".to_string(),
    ];
    let src_path = write_temp_pdf(&build_pdf_from_objects(&objects));
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&src_path, None).expect("open");
    let page = PageIndex::new(0);
    let read = |session: &dyn oxie_core::PdfDocumentSession| {
        let text = session.extract_page_text(page).unwrap();
        let layout = session.extract_page_form_layout(page, Some(&text)).unwrap();
        let line = layout.fields.iter().find(|f| f.kind.is_text_editable()).expect("line").clone();
        let ticks: Vec<_> = layout
            .fields
            .iter()
            .filter(|f| f.kind.is_checkbox_like())
            .map(|f| (f.rect, f.kind.is_checked()))
            .collect();
        (line, ticks)
    };

    let (line, ticks) = read(&*session);
    assert_eq!(line.kind.current_text(), "OLDNAME");
    assert_eq!(ticks.iter().map(|t| t.1).collect::<Vec<_>>(), [false, true], "the tick belongs to the lower box");

    for command in [
        DocumentCommand::StampCheckmark {
            page,
            rect: ticks[0].0,
            style: oxie_core::CheckStyle::Check,
            color: [0, 0, 0, 255],
        },
        DocumentCommand::ClearCheckmark { page, rect: ticks[0].0 },
    ] {
        session.apply_command(&command).expect("tick");
    }
    let (_, ticks) = read(&*session);
    assert_eq!(
        ticks.iter().map(|t| t.1).collect::<Vec<_>>(),
        [false, true],
        "ticking and unticking one box must leave its neighbour alone"
    );

    for command in [
        DocumentCommand::EditCellText {
            page,
            rect: line.rect,
            new_text: "NEWNAME".to_string(),
            font_size_pt: line.font_size_pt,
            color: [0, 0, 0, 255],
            clear_existing: true,
                clear_rect: None,
        },
        DocumentCommand::ClearCheckmark { page, rect: ticks[1].0 },
    ] {
        session.apply_command(&command).expect("edit");
    }
    let (line, ticks) = read(&*session);
    assert_eq!(line.kind.current_text(), "NEWNAME");
    assert!(ticks.iter().all(|t| !t.1), "stamp still ticks the box");
}

#[test]
fn blanks_on_a_scanned_page_are_found_and_stay_usable_once_filled() {
    use oxie_core::{DocumentCommand, FormFieldKind};

    let (w, h) = (612_usize, 792_usize);
    let mut px = vec![0xF0_u8; w * h];
    let mut fill = |x: usize, y: usize, fw: usize, fh: usize| {
        for row in y..y + fh {
            px[row * w + x..row * w + x + fw].fill(0x20);
        }
    };
    fill(200, 300, 250, 1);
    // Printed words above, and a rule with a word on its left part.
    fill(60, 290, 30, 7);
    fill(200, 340, 250, 1);
    fill(202, 331, 60, 7);
    for y in [400, 420] {
        fill(200, y, 12, 1);
        fill(200, y + 11, 12, 1);
        fill(200, y, 1, 12);
        fill(211, y, 1, 12);
    }
    let hex: String = px.iter().map(|b| format!("{b:02X}")).collect();
    let stream = "612 0 0 792 0 0 cm /Im Do";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /Im 4 0 R >> >> /Contents 5 0 R >>".to_string(),
        format!("<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length {} >>\nstream\n{hex}>\nendstream", hex.len() + 1),
        format!("<< /Length {} >>\nstream\n{}\nendstream", stream.len() + 1, stream),
    ];
    let path = write_temp_pdf(&build_pdf_from_objects(&objects));
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&path, None).expect("open");
    let page = PageIndex::new(0);
    let read = |session: &dyn oxie_core::PdfDocumentSession| {
        let text = session.extract_page_text(page).unwrap();
        session.extract_page_form_layout(page, Some(&text)).unwrap().fields
    };
    let lines = |fields: &[oxie_core::FormField]| -> Vec<_> {
        fields.iter().filter(|f| matches!(f.kind, FormFieldKind::BlankLine { .. })).cloned().collect()
    };

    let fields = read(&*session);
    assert_eq!(fields.iter().filter(|f| f.kind.is_checkbox_like()).count(), 2, "{fields:#?}");
    let blank = lines(&fields);
    assert_eq!(blank.len(), 2, "{fields:#?}");
    assert!((blank[0].rect.bottom() - 300.0).abs() < 2.0);
    assert!(blank[1].rect.x > 262.0, "typing must start after the printed word");

    session
        .apply_command(&DocumentCommand::EditCellText {
            page,
            rect: blank[0].rect,
            new_text: "Utrecht".to_string(),
            font_size_pt: 11.0,
            color: [0, 0, 0, 255],
            clear_existing: false,
            clear_rect: None,
        })
        .expect("fill");
    let after = lines(&read(&*session));
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].kind.current_text(), "Utrecht");
}

#[test]
fn highlights_are_read_edited_and_removed_in_the_pdf_itself() {
    use oxie_core::{DocumentCommand, MarkupKind, SaveMode};

    let path = write_temp_pdf(&build_synthetic_pdf());

    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&path, None).expect("open pdf");
    let page = PageIndex::new(0);
    assert!(session.extract_page_markups(page).unwrap().is_empty());

    // Highlight the first word on the page.
    let text = session.extract_page_text(page).unwrap();
    let word_end = text.chars.iter().position(|c| c.ch.is_whitespace()).unwrap_or(text.chars.len());
    let word = text.raw_text(0, word_end);
    session
        .apply_command(&DocumentCommand::AddMarkup {
            page,
            kind: MarkupKind::Highlight,
            style: oxie_core::MarkStyle::Plain,
            rects: text.selection_rects(0, word_end),
            color: [250, 204, 26, 130],
            note: "first".to_string(),
        })
        .unwrap();
    let mut px = Vec::new();
    session.render_overview(page, 200, PageRotation::Deg0, &mut px).unwrap();

    let found = session.extract_page_markups(page).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].quote, word);
    assert_eq!(found[0].note, "first");
    assert_eq!(found[0].color, [250, 204, 26]);

    // Change the colour and clear the note; both must survive saving.
    session
        .apply_command(&DocumentCommand::UpdateMarkup {
            page,
            kind: found[0].kind,
            bounds: found[0].bounds,
            color: Some([36, 133, 255, 130]),
            note: String::new(),
        })
        .unwrap();
    let mut recolored = Vec::new();
    session.render_overview(page, 200, PageRotation::Deg0, &mut recolored).unwrap();
    assert_ne!(px, recolored, "the new colour must be painted");
    session.save_pdf(&SaveMode::SaveInPlace { path: path.clone() }).unwrap();
    let found = session.extract_page_markups(page).unwrap();
    assert_eq!((found[0].color, found[0].note.as_str()), ([36, 133, 255], ""));

    let remove = DocumentCommand::RemoveMarkup {
        page,
        kind: found[0].kind,
        bounds: found[0].bounds,
    };
    session.apply_command(&remove).unwrap();
    assert!(session.extract_page_markups(page).unwrap().is_empty());
    assert!(session.apply_command(&remove).is_err(), "it is already gone");
    session.undo().unwrap();
    assert_eq!(session.extract_page_markups(page).unwrap().len(), 1);
    let _ = fs::remove_file(&path);
}

#[test]
fn a_signature_can_be_moved_undone_and_found_again_after_saving() {
    use oxie_core::{DocumentCommand, SaveMode, SignatureArt};
    let engine = PdfiumEngine::load_default().unwrap();
    let art = std::sync::Arc::new(
        SignatureArt::from_strokes(&[vec![(0.0, 0.0), (60.0, 30.0), (120.0, 0.0)]], 8.0).unwrap(),
    );
    for turned in [false, true] {
        let path = write_temp_pdf(&build_synthetic_pdf());
        let mut session = engine.open_file(&path, None).unwrap();
        let page = PageIndex::new(1);
        if turned {
            session.apply_command(&DocumentCommand::RotatePage { page, quarter_turns_cw: 1 }).unwrap();
        }
        let found = |s: &dyn oxie_core::PdfDocumentSession| s.extract_page_form_layout(page, None).unwrap().signatures;
        let dark = |s: &dyn oxie_core::PdfDocumentSession, r: PageRect| {
            let mut px = Vec::new();
            s.render_overview(page, 200, PageRotation::Deg0, &mut px).unwrap();
            let mut n = 0;
            for y in r.y as usize..r.bottom() as usize {
                n += (r.x as usize..r.right() as usize).filter(|x| px[(y * 200 + x) * 4 + 2] < 60).count();
            }
            n
        };
        let first = PageRect::new(20.0, 120.0, 80.0, 80.0 / art.aspect());
        let second = PageRect::new(90.0, 150.0, 100.0, 100.0 / art.aspect());
        let put = |rect, degrees, lifted| DocumentCommand::PlaceSignature { page, rect, degrees, color: [0, 0, 160], art: art.clone(), lifted };

        session.apply_command(&put(first, 0.0, false)).unwrap();
        assert!(dark(&*session, first) > 50, "drawn where it was put, turned: {turned}");
        session.apply_command(&DocumentCommand::LiftSignature { page, rect: first }).unwrap();
        assert!(found(&*session).is_empty());
        session.apply_command(&put(second, 30.0, true)).unwrap();
        assert_eq!(dark(&*session, first), 0);
        assert!(dark(&*session, second) > 50);

        // One undo puts it back where it was.
        session.undo().unwrap();
        assert!((found(&*session)[0].rect.x - first.x).abs() < 0.5);
        session.redo().unwrap();

        session.save_pdf(&SaveMode::SaveInPlace { path: path.clone() }).unwrap();
        drop(session);
        let session = engine.open_file(&path, None).unwrap();
        let again = found(&*session);
        assert_eq!(again.len(), 1);
        assert_eq!((again[0].color, &again[0].art, again[0].degrees), ([0, 0, 160], &art, 30.0));
        assert!((again[0].rect.width - second.width).abs() < 0.5);
        assert!((again[0].rect.x - second.x).abs() < 0.5 && (again[0].rect.y - second.y).abs() < 0.5);
        let _ = fs::remove_file(&path);
    }
}

#[test]
fn shapes_are_drawn_changed_and_found_again_after_saving() {
    use oxie_core::{DocumentCommand, PagePoint, SaveMode, Shape, ShapeFill, ShapeKind, ShapeStyle};
    let engine = PdfiumEngine::load_default().unwrap();
    let path = write_temp_pdf(&build_synthetic_pdf());
    let page = PageIndex::new(1);
    let mut session = engine.open_file(&path, None).unwrap();
    let shapes = |s: &dyn oxie_core::PdfDocumentSession| s.extract_page_form_layout(page, None).unwrap().shapes;
    // Red pixels, and pale ones left by a see-through fill.
    let ink = |s: &dyn oxie_core::PdfDocumentSession, r: PageRect| {
        let mut px = Vec::new();
        s.render_overview(page, 200, PageRotation::Deg0, &mut px).unwrap();
        let (mut full, mut pale) = (0, 0);
        for y in r.y as usize..r.bottom() as usize {
            for x in r.x as usize..r.right() as usize {
                let p = &px[(y * 200 + x) * 4..][..3];
                let (low, high) = (p[0].min(p[2]), p[0].max(p[2]));
                full += usize::from(low < 60 && high > 200);
                pale += usize::from((150..230).contains(&low) && high > 240);
            }
        }
        (full, pale)
    };
    for turned in [false, true] {
        if turned {
            session.apply_command(&DocumentCommand::RotatePage { page, quarter_turns_cw: 1 }).unwrap();
        }
        for kind in ShapeKind::ALL {
            let mut shape = Shape {
                style: ShapeStyle { kind, width: 3.0, dashed: false, fill: ShapeFill::None },
                from: PagePoint::new(30.0, 110.0),
                to: PagePoint::new(130.0, 170.0),
                color: [255, 0, 0],
            };
            let put = |shape, lifted| DocumentCommand::PutShape { page, shape, lifted };
            session.apply_command(&put(shape, false)).unwrap();
            let solid = ink(&*session, shape.bounds());
            assert!(solid.0 > 100, "{kind:?} {solid:?} turned: {turned}");
            let back = shapes(&*session);
            assert_eq!(back.len(), 1);
            assert!(back[0].bounds().is_close_to(shape.bounds(), 0.1) && back[0].style == shape.style);

            session.apply_command(&DocumentCommand::LiftShape { page, bounds: shape.bounds() }).unwrap();
            assert_eq!(ink(&*session, shape.bounds()).0, 0);
            shape.style.dashed = true;
            shape.style.fill = ShapeFill::Light;
            session.apply_command(&put(shape, true)).unwrap();
            let dashed = ink(&*session, shape.bounds());
            assert!(dashed.0 < solid.0 * 9 / 10 && dashed.0 > solid.0 / 4, "{kind:?} dashes {solid:?} {dashed:?}");
            assert_eq!(dashed.1 > 500, !kind.is_line(), "{kind:?} fill {dashed:?}");

            // One undo brings back the solid line.
            session.undo().unwrap();
            assert!(!shapes(&*session)[0].style.dashed);
            session.undo().unwrap();
            assert!(shapes(&*session).is_empty());
        }
    }

    let small = Shape {
        style: ShapeStyle { kind: ShapeKind::Oval, ..ShapeStyle::default() },
        from: PagePoint::new(50.0, 50.0),
        to: PagePoint::new(80.0, 75.0),
        color: [0, 90, 200],
    };
    session.apply_command(&DocumentCommand::PutShape { page, shape: small, lifted: false }).unwrap();
    session.save_pdf(&SaveMode::SaveInPlace { path: path.clone() }).unwrap();
    drop(session);
    let mut session = engine.open_file(&path, None).unwrap();
    assert_eq!(shapes(&*session).len(), 1);
    // The eraser takes it by its line, not by its empty middle.
    let erase = |x, y| DocumentCommand::RemoveAnnotationAt { page, point: PagePoint::new(x, y) };
    let _ = session.apply_command(&erase(65.0, 62.0));
    assert_eq!(shapes(&*session).len(), 1);
    session.apply_command(&erase(50.0, 62.5)).unwrap();
    assert!(shapes(&*session).is_empty());
    let _ = fs::remove_file(&path);
}

#[test]
fn a_pen_stroke_is_curved_and_lands_where_it_was_drawn() {
    use oxie_core::{DocumentCommand, PagePoint, SaveMode};
    let engine = PdfiumEngine::load_default().unwrap();
    let path = write_temp_pdf(&build_synthetic_pdf());
    let page = PageIndex::new(1);
    let mut session = engine.open_file(&path, None).unwrap();
    let is_red = |s: &dyn oxie_core::PdfDocumentSession, x: usize, y: usize| {
        let mut px = Vec::new();
        s.render_overview(page, 200, PageRotation::Deg0, &mut px).unwrap();
        let p = &px[(y * 200 + x) * 4..][..3];
        p[0].min(p[2]) < 90 && p[0].max(p[2]) > 200
    };
    for turned in [false, true] {
        if turned {
            session.apply_command(&DocumentCommand::RotatePage { page, quarter_turns_cw: 1 }).unwrap();
        }
        // Half a circle around (80, 130), in only four pieces.
        let stroke = (0..=4)
            .map(|i| {
                let a = i as f32 * std::f32::consts::PI / 4.0;
                PagePoint::new(80.0 - a.cos() * 40.0, 130.0 - a.sin() * 40.0)
            })
            .collect();
        let ink = DocumentCommand::AddInk { page, strokes: vec![stroke], color: [255, 0, 0, 255], stroke_width_pt: 3.0 };
        session.apply_command(&ink).unwrap();
        // Between two points, a straight piece would run three points further in.
        assert!(is_red(&*session, 64, 93) && !is_red(&*session, 65, 96), "turned: {turned}");
        if !turned {
            session.undo().unwrap();
            assert!(!is_red(&*session, 64, 93));
        }
    }
    session.save_pdf(&SaveMode::SaveInPlace { path: path.clone() }).unwrap();
    drop(session);
    let session = engine.open_file(&path, None).unwrap();
    assert!(is_red(&*session, 64, 93));
    let _ = fs::remove_file(&path);
}

#[test]
fn pdfium_merge_split_insert_pages_and_images() {
    use oxie_core::{DocumentCommand, ImagePageData, PageIndex, PageSize, SaveMode};

    let make_text_pdf = |labels: &[&str]| -> std::path::PathBuf {
        let mut objects = Vec::new();
        objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
        let kids: Vec<String> = (0..labels.len()).map(|i| format!("{} 0 R", 4 + i * 2)).collect();
        objects.push(format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            labels.len()
        ));
        objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());
        for (i, label) in labels.iter().enumerate() {
            let content_obj = 5 + i * 2;
            let body = format!("BT /F1 14 Tf 50 720 Td ({label}) Tj ET");
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_obj} 0 R >>"
            ));
            objects.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
        }
        write_temp_pdf(&build_pdf_from_objects(&objects))
    };

    let pdf_a = make_text_pdf(&["AlphaOne", "AlphaTwo"]);
    let pdf_b = make_text_pdf(&["BetaOne", "BetaTwo", "BetaThree"]);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let merged_path = pdf_a.with_file_name(format!("oxie_merged_{n}.pdf"));
    let split_dir = pdf_a.with_file_name(format!("oxie_split_{n}"));

    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let merged_count = engine
        .merge_files(&[pdf_a.clone(), pdf_b.clone()], &merged_path)
        .expect("merge files");
    assert_eq!(merged_count, 5);

    let mut session = engine.open_file(&merged_path, None).expect("open merged");
    assert_eq!(session.page_count(), 5);

    // Insert 2 blank pages after page 1.
    session
        .apply_command(&DocumentCommand::InsertBlankPages {
            at_index: 1,
            count: 2,
            size: PageSize::new(595.28, 841.89),
        })
        .expect("insert blank pages");
    assert_eq!(session.page_count(), 7);

    // Insert only pages [0, 2] (BetaOne, BetaThree) from pdf_b at end.
    session
        .apply_command(&DocumentCommand::InsertPdfPagesRange {
            source_path: pdf_b.clone(),
            page_indices: Some(vec![0, 2]),
            at_index: 7,
        })
        .expect("insert range");
    assert_eq!(session.page_count(), 9);

    // Insert a solid red-tinted 16x16 image as a page at index 0.
    let mut bgra = Vec::with_capacity(16 * 16 * 4);
    for _ in 0..(16 * 16) {
        bgra.extend_from_slice(&[20, 40, 220, 255]);
    }
    session
        .apply_command(&DocumentCommand::InsertImagePages {
            images: vec![ImagePageData {
                width_px: 16,
                height_px: 16,
                bgra,
            }],
            at_index: 0,
        })
        .expect("insert image page");
    assert_eq!(session.page_count(), 10);

    // Verify rendered image page has red pixels.
    let mut ov = Vec::new();
    let sz = session
        .render_overview(PageIndex::new(0), 64, PageRotation::Deg0, &mut ov)
        .expect("render image page overview");
    let mid = ((sz.height / 2 * sz.width + sz.width / 2) * 4) as usize;
    assert!(ov[mid + 2] > 180 && ov[mid] < 80, "expected red image pixel, got {:?}", &ov[mid..mid + 4]);

    // Split into 2 files (pages 1-4 and 5-10).
    let g1: Vec<PageIndex> = (0..4).map(PageIndex::new).collect();
    let g2: Vec<PageIndex> = (4..10).map(PageIndex::new).collect();
    let outcome = session
        .save_pdf(&SaveMode::SplitIntoFiles {
            groups: vec![g1, g2],
            dest_dir: split_dir.clone(),
            base_name: "Bundle".to_string(),
        })
        .expect("split pdf");
    assert!(outcome.reveal_in_finder);

    let mut entries: Vec<_> = fs::read_dir(&split_dir)
        .expect("read split dir")
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    assert_eq!(entries.len(), 2, "expected 2 split PDFs, got {entries:?}");
    let s1 = engine.open_file(&entries[0], None).unwrap();
    let s2 = engine.open_file(&entries[1], None).unwrap();
    assert_eq!(s1.page_count(), 4);
    assert_eq!(s2.page_count(), 6);

    let _ = fs::remove_file(&pdf_a);
    let _ = fs::remove_file(&pdf_b);
    let _ = fs::remove_file(&merged_path);
    let _ = fs::remove_dir_all(&split_dir);
}

#[test]
fn pdfium_export_docx_and_plain_text() {
    use oxie_core::SaveMode;

    let p1 = concat!(
        "BT /F1 20 Tf 50 720 Td (Annual Report) Tj ET\n",
        "BT /F1 11 Tf 50 680 Td (Summary paragraph with clean text.) Tj ET\n",
        "0.5 w 0 0 0 RG 50 620 m 350 620 l S 50 595 m 350 595 l S\n",
        "50 595 m 50 620 l S 200 595 m 200 620 l S 350 595 m 350 620 l S\n",
        "BT /F1 10 Tf 58 604 Td (Metric) Tj ET\n",
        "BT /F1 10 Tf 208 604 Td (Value) Tj ET\n",
    );
    let p2 = "BT /F1 11 Tf 50 720 Td (Second page details.) Tj ET\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{p1}endstream", p1.len()),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{p2}endstream", p2.len()),
    ];
    let pdf_path = write_temp_pdf(&build_pdf_from_objects(&objects));
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let docx_path = pdf_path.with_file_name(format!("oxie_export_{n}.docx"));
    let txt_path = pdf_path.with_file_name(format!("oxie_export_{n}.txt"));

    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&pdf_path, None).expect("open pdf");

    let docx_out = session
        .save_pdf(&SaveMode::ExportDocx {
            dest_path: docx_path.clone(),
            title: "Annual Report".to_string(),
        })
        .expect("export docx");
    assert!(docx_out.reveal_in_finder);
    let docx_bytes = fs::read(&docx_path).expect("read docx");
    assert!(docx_bytes.starts_with(b"PK\x03\x04"));
    let raw = oxie_core::word::part_of(&docx_bytes, "word/document.xml").expect("document in docx");
    assert!(raw.contains("Annual Report"));
    assert!(raw.contains("Summary paragraph"));
    assert!(raw.contains("<w:tbl>"));
    assert!(raw.contains("<w:pageBreakBefore/>"));
    assert!(raw.contains("Second page details."));

    let txt_out = session
        .save_pdf(&SaveMode::ExportPlainText {
            dest_path: txt_path.clone(),
        })
        .expect("export txt");
    assert!(txt_out.reveal_in_finder);
    let txt = fs::read_to_string(&txt_path).expect("read txt");
    assert!(txt.contains("Annual Report"));
    assert!(txt.contains("Second page details."));

    // The same comes out of a copy, without the document it was made from.
    let aside = pdf_path.with_file_name(format!("oxie_export_{n}_aside.txt"));
    let export = session.begin_export(&SaveMode::ExportPlainText { dest_path: aside.clone() }).unwrap();
    drop(session);
    assert_eq!(export.expect("is done on the side")().unwrap().path, aside);
    assert_eq!(fs::read_to_string(&aside).unwrap(), txt);
    let _ = fs::remove_file(&aside);

    let _ = fs::remove_file(&pdf_path);
    let _ = fs::remove_file(&docx_path);
    let _ = fs::remove_file(&txt_path);
}

#[cfg(target_os = "macos")]
fn build_scanned_image_pdf(engine: &PdfiumEngine, content_stream: &str) -> PathBuf {
    use oxie_core::{
        DocumentCommand, ImagePageData, PageRect, PageSize, PixelSize, SaveMode, TileRenderRequest,
    };

    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_string(),
        format!(
            "<< /Length {} >>\nstream\n{content_stream}endstream",
            content_stream.len()
        ),
    ];
    let src_path = write_temp_pdf(&build_pdf_from_objects(&objects));
    let src_session = engine.open_file(&src_path, None).expect("open source pdf");

    // Render page 0 at 2x (144 DPI) to simulate a scanned image.
    let w = 1224_u32;
    let h = 1584_u32;
    let mut bgra = vec![255_u8; (w * h * 4) as usize];
    let req = TileRenderRequest {
        page: PageIndex::new(0),
        scale_px_per_pt: 2.0,
        page_clip_pt: PageRect::new(0.0, 0.0, 612.0, 792.0),
        pixel_size: PixelSize::new(w, h),
        tile_origin_px: (0.0, 0.0),
        rotation: PageRotation::Deg0,
    };
    src_session
        .render_tile(&req, &mut bgra, &|| false)
        .expect("render source page");
    drop(src_session);

    // Create a brand-new image-only PDF by replacing a blank page with the raster image.
    let blank_objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_string(),
    ];
    let scan_path = write_temp_pdf(&build_pdf_from_objects(&blank_objects));
    let mut scan_session = engine.open_file(&scan_path, None).expect("open blank pdf");
    scan_session
        .apply_command(&DocumentCommand::InsertImagePages {
            images: vec![ImagePageData {
                width_px: w,
                height_px: h,
                bgra,
            }],
            at_index: 1,
        })
        .expect("insert raster image page");
    scan_session
        .apply_command(&DocumentCommand::DeletePage {
            page: PageIndex::new(0),
        })
        .expect("delete initial blank page");
    let _ = PageSize::new(612.0, 792.0);
    scan_session
        .save_pdf(&SaveMode::SaveInPlace {
            path: scan_path.clone(),
        })
        .expect("save image-only pdf");
    drop(scan_session);
    let _ = fs::remove_file(&src_path);
    scan_path
}

#[cfg(target_os = "macos")]
#[test]
fn vision_ocr_recognizes_scanned_image_pdf() {
    use oxie_core::OcrMode;

    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let stream = concat!(
        "BT /F1 26 Tf 60 700 Td (Invoice Number 2026) Tj ET\n",
        "BT /F1 18 Tf 60 650 Td (Hello Oxie Vision OCR) Tj ET\n",
    );
    let scan_path = build_scanned_image_pdf(&engine, stream);
    let session = engine.open_file(&scan_path, None).expect("open scanned pdf");
    let page = PageIndex::new(0);

    // Without OCR, an image-only PDF has no embedded text.
    let raw = session
        .extract_page_text_with_options(page, false, OcrMode::Fast)
        .expect("raw text");
    assert!(raw.full_text.trim().is_empty(), "expected empty embedded text");
    assert!(!raw.from_ocr);

    // Automatic OCR detects the scan and returns accurate text + bounding boxes.
    let ocr_text = session.extract_page_text(page).expect("auto ocr text");
    assert!(ocr_text.from_ocr, "expected from_ocr=true");
    assert!(
        ocr_text.full_text.contains("Invoice") && ocr_text.full_text.contains("2026"),
        "OCR output missing expected text: {:?}",
        ocr_text.full_text
    );
    assert!(
        ocr_text.full_text.contains("Hello") && ocr_text.full_text.contains("Oxie"),
        "OCR output missing second line: {:?}",
        ocr_text.full_text
    );
    for ch in &ocr_text.chars {
        if !ch.ch.is_whitespace() {
            assert!(ch.rect.width > 0.0 && ch.rect.height > 0.0);
            assert!(ch.rect.x >= 0.0 && ch.rect.y >= 0.0);
            assert!(ch.rect.right() <= 612.5 && ch.rect.bottom() <= 792.5);
        }
    }

    let _ = fs::remove_file(&scan_path);
}

#[cfg(target_os = "macos")]
#[test]
fn apply_ocr_layer_embeds_invisible_searchable_text_without_visual_change() {
    use oxie_core::{DocumentCommand, OcrMode, SaveMode};

    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let stream = concat!(
        "BT /F1 26 Tf 60 700 Td (Contract Agreement) Tj ET\n",
        "BT /F1 18 Tf 60 650 Td (Searchable Layer Test) Tj ET\n",
    );
    let scan_path = build_scanned_image_pdf(&engine, stream);
    let mut session = engine.open_file(&scan_path, None).expect("open scanned pdf");
    let page = PageIndex::new(0);

    let mut before_px = Vec::new();
    session
        .render_overview(page, 240, PageRotation::Deg0, &mut before_px)
        .expect("render before");

    let summary = session
        .apply_command(&DocumentCommand::ApplyOcrLayer {
            pages: vec![page],
            mode: OcrMode::Accurate,
            only_scanned: true,
        })
        .expect("apply ocr layer");
    assert!(summary.label.contains("Recognized text"), "label: {}", summary.label);

    session
        .save_pdf(&SaveMode::SaveInPlace {
            path: scan_path.clone(),
        })
        .expect("save ocred pdf");

    // Verify undo works and restores image-only state before checking saved file.
    let mut after_px = Vec::new();
    session
        .render_overview(page, 240, PageRotation::Deg0, &mut after_px)
        .expect("render after");
    assert_eq!(
        before_px, after_px,
        "invisible OCR text layer must not alter rendered pixels"
    );

    assert!(session.undo().expect("undo").is_some());
    let undone_raw = session
        .extract_page_text_with_options(page, false, OcrMode::Fast)
        .expect("undone raw");
    assert!(
        undone_raw.full_text.trim().is_empty(),
        "undo should remove embedded OCR text"
    );
    drop(session);

    // Reopen saved file from disk: OCR DISABLED must now read the permanent embedded text!
    let reopened = engine.open_file(&scan_path, None).expect("reopen saved pdf");
    let embedded = reopened
        .extract_page_text_with_options(page, false, OcrMode::Fast)
        .expect("embedded text");
    assert!(!embedded.from_ocr, "expected native embedded text after reload");
    assert!(
        embedded.full_text.contains("Contract") && embedded.full_text.contains("Agreement"),
        "embedded text missing expected words: {:?}",
        embedded.full_text
    );
    assert!(
        embedded.full_text.contains("Searchable") && embedded.full_text.contains("Test"),
        "embedded text missing second line: {:?}",
        embedded.full_text
    );

    let _ = fs::remove_file(&scan_path);
}

#[cfg(target_os = "macos")]
#[test]
fn export_docx_uses_ocr_on_scanned_pdf() {
    use oxie_core::SaveMode;

    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let stream = concat!(
        "BT /F1 26 Tf 60 700 Td (Quarterly Summary) Tj ET\n",
        "BT /F1 18 Tf 60 650 Td (Revenue Growth Report) Tj ET\n",
    );
    let scan_path = build_scanned_image_pdf(&engine, stream);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let docx_path = scan_path.with_file_name(format!("oxie_ocr_export_{n}.docx"));

    let mut session = engine.open_file(&scan_path, None).expect("open scanned pdf");
    session
        .save_pdf(&SaveMode::ExportDocx {
            dest_path: docx_path.clone(),
            title: "Scanned Summary".to_string(),
        })
        .expect("export docx from scan");

    let docx_bytes = fs::read(&docx_path).expect("read docx");
    assert!(docx_bytes.starts_with(b"PK\x03\x04"));
    let raw = oxie_core::word::part_of(&docx_bytes, "word/document.xml").expect("document in docx");
    assert!(
        raw.contains("Quarterly") && raw.contains("Summary"),
        "docx missing OCR text"
    );
    assert!(
        raw.contains("Revenue") && raw.contains("Report"),
        "docx missing OCR second line"
    );

    let _ = fs::remove_file(&scan_path);
    let _ = fs::remove_file(&docx_path);
}

#[test]
fn batch_move_rotate_duplicate_and_delete_pages() {
    use oxie_core::{DocumentCommand, SaveMode};

    let page_stream = |label: &str| {
        format!("BT /F1 18 Tf 72 700 Td ({label}) Tj ET\n")
    };
    let s1 = page_stream("PageOne");
    let s2 = page_stream("PageTwo");
    let s3 = page_stream("PageThree");
    let s4 = page_stream("PageFour");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R 6 0 R 8 0 R 10 0 R] /Count 4 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{s1}endstream", s1.len()),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{s2}endstream", s2.len()),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 9 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{s3}endstream", s3.len()),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 11 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{s4}endstream", s4.len()),
    ];
    let path = write_temp_pdf(&build_pdf_from_objects(&objects));
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&path, None).expect("open pdf");

    let labels = |s: &dyn oxie_core::PdfDocumentSession| -> Vec<String> {
        (0..s.page_count())
            .map(|i| {
                s.extract_page_text_with_options(PageIndex::new(i), false, oxie_core::OcrMode::Fast)
                    .unwrap()
                    .full_text
                    .trim()
                    .to_string()
            })
            .collect()
    };

    assert_eq!(labels(&*session), vec!["PageOne", "PageTwo", "PageThree", "PageFour"]);

    // Move [0, 1] after page 4 (slot 4) => [PageThree, PageFour, PageOne, PageTwo]
    session
        .apply_command(&DocumentCommand::MovePages {
            pages: vec![PageIndex::new(0), PageIndex::new(1)],
            drop_slot: 4,
        })
        .expect("move pages forward");
    assert_eq!(labels(&*session), vec!["PageThree", "PageFour", "PageOne", "PageTwo"]);

    // Undo restores original order
    session.undo().expect("undo move");
    assert_eq!(labels(&*session), vec!["PageOne", "PageTwo", "PageThree", "PageFour"]);

    // Batch rotate pages 0 and 2 clockwise => landscape dimensions
    session
        .apply_command(&DocumentCommand::RotatePages {
            pages: vec![PageIndex::new(0), PageIndex::new(2)],
            quarter_turns_cw: 1,
        })
        .expect("rotate batch");
    assert!((session.page_sizes()[0].width_pt - 792.0).abs() < 1.0);
    assert!((session.page_sizes()[1].width_pt - 612.0).abs() < 1.0);
    assert!((session.page_sizes()[2].width_pt - 792.0).abs() < 1.0);

    // Duplicate pages 0 and 1 => 6 pages total
    session
        .apply_command(&DocumentCommand::DuplicatePages {
            pages: vec![PageIndex::new(0), PageIndex::new(1)],
        })
        .expect("duplicate pages");
    assert_eq!(session.page_count(), 6);
    assert_eq!(
        labels(&*session),
        vec!["PageOne", "PageTwo", "PageOne", "PageTwo", "PageThree", "PageFour"]
    );

    // Reject deleting all pages
    let all: Vec<PageIndex> = (0..session.page_count()).map(PageIndex::new).collect();
    assert!(session.apply_command(&DocumentCommand::DeletePages { pages: all }).is_err());

    // Delete 2 duplicated pages => 4 pages remaining and save persists
    session
        .apply_command(&DocumentCommand::DeletePages {
            pages: vec![PageIndex::new(2), PageIndex::new(3)],
        })
        .expect("delete batch");
    assert_eq!(labels(&*session), vec!["PageOne", "PageTwo", "PageThree", "PageFour"]);
    session
        .save_pdf(&SaveMode::SaveInPlace { path: path.clone() })
        .expect("save");
    drop(session);

    let reopened = engine.open_file(&path, None).expect("reopen");
    assert_eq!(reopened.page_count(), 4);
    assert!((reopened.page_sizes()[0].width_pt - 792.0).abs() < 1.0);
    let _ = fs::remove_file(&path);
}

#[test]
fn auto_crop_margins_trims_whitespace_and_resets_losslessly() {
    use oxie_core::{AutoCropMode, DocumentCommand, OcrMode, SaveMode};

    // Centered block inside wide white margins on 612x792 pages.
    let s1 = "BT /F1 20 Tf 180 420 Td (Centered Report Text) Tj ET\n0 0 0 rg 180 340 240 60 re f\n";
    let s2 = "BT /F1 20 Tf 200 400 Td (Rotated Margin Page) Tj ET\n0 0 0 rg 200 320 200 60 re f\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{s1}endstream", s1.len()),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Rotate 90 /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{s2}endstream", s2.len()),
    ];
    let path = write_temp_pdf(&build_pdf_from_objects(&objects));
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&path, None).expect("open pdf");

    assert!((session.page_sizes()[0].width_pt - 612.0).abs() < 1.0);
    assert!((session.page_sizes()[0].height_pt - 792.0).abs() < 1.0);

    session
        .apply_command(&DocumentCommand::AutoCropPages {
            pages: vec![PageIndex::new(0), PageIndex::new(1)],
            mode: AutoCropMode::PerPage,
            padding_pt: 12.0,
        })
        .expect("auto crop");

    let p0_cropped = session.page_sizes()[0];
    let p1_cropped = session.page_sizes()[1];
    assert!(p0_cropped.width_pt < 400.0, "expected trimmed width, got {}", p0_cropped.width_pt);
    assert!(p0_cropped.height_pt < 300.0, "expected trimmed height, got {}", p0_cropped.height_pt);
    assert!(p1_cropped.width_pt < 350.0, "expected trimmed rotated width, got {}", p1_cropped.width_pt);
    assert!(p1_cropped.height_pt < 400.0, "expected trimmed rotated height, got {}", p1_cropped.height_pt);

    let txt0 = session
        .extract_page_text_with_options(PageIndex::new(0), false, OcrMode::Fast)
        .unwrap();
    assert!(txt0.full_text.contains("Centered Report Text"));

    // Save and reopen confirms CropBox persists cleanly.
    session
        .save_pdf(&SaveMode::SaveInPlace { path: path.clone() })
        .expect("save cropped");
    drop(session);

    let mut reopened = engine.open_file(&path, None).expect("reopen cropped");
    assert!((reopened.page_sizes()[0].width_pt - p0_cropped.width_pt).abs() < 1.0);
    assert!((reopened.page_sizes()[1].width_pt - p1_cropped.width_pt).abs() < 1.0);

    // Lossless reset restores exact original MediaBox dimensions.
    reopened
        .apply_command(&DocumentCommand::ResetCropPages {
            pages: vec![PageIndex::new(0), PageIndex::new(1)],
        })
        .expect("reset crop");
    assert!((reopened.page_sizes()[0].width_pt - 612.0).abs() < 1.0);
    assert!((reopened.page_sizes()[0].height_pt - 792.0).abs() < 1.0);
    assert!((reopened.page_sizes()[1].width_pt - 792.0).abs() < 1.0);
    assert!((reopened.page_sizes()[1].height_pt - 612.0).abs() < 1.0);
    let _ = fs::remove_file(&path);
}

#[test]
fn manual_crop_margins_trims_exact_points() {
    use oxie_core::{DocumentCommand, PageMargins, SaveMode};

    let s = "BT /F1 14 Tf 100 400 Td (Manual Crop) Tj ET\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{s}endstream", s.len()),
    ];
    let path = write_temp_pdf(&build_pdf_from_objects(&objects));
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&path, None).expect("open pdf");

    session
        .apply_command(&DocumentCommand::CropPagesMargins {
            pages: vec![PageIndex::new(0)],
            margins: PageMargins {
                left_pt: 36.0,
                top_pt: 48.0,
                right_pt: 36.0,
                bottom_pt: 48.0,
            },
        })
        .expect("manual crop");
    assert!((session.page_sizes()[0].width_pt - 540.0).abs() < 0.5);
    assert!((session.page_sizes()[0].height_pt - 696.0).abs() < 0.5);

    session
        .save_pdf(&SaveMode::SaveInPlace { path: path.clone() })
        .expect("save manual crop");
    drop(session);

    let reopened = engine.open_file(&path, None).expect("reopen manual crop");
    assert!((reopened.page_sizes()[0].width_pt - 540.0).abs() < 0.5);
    assert!((reopened.page_sizes()[0].height_pt - 696.0).abs() < 0.5);
    let _ = fs::remove_file(&path);
}

#[test]
fn redact_regions_permanently_removes_digital_text_and_scanned_pixels() {
    use oxie_core::{DocumentCommand, OcrMode, RedactionRegion, SaveMode, find_text_redaction_rects};

    // 1. Digital PDF: redact "SECRET123", keep "Public Info"
    let stream = concat!(
        "BT /F1 18 Tf 60 700 Td (Public Info) Tj ET\n",
        "BT /F1 18 Tf 60 650 Td (SECRET123) Tj ET\n",
    );
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
    ];
    let path = write_temp_pdf(&build_pdf_from_objects(&objects));
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&path, None).expect("open digital pdf");
    let page = PageIndex::new(0);
    let pt = session
        .extract_page_text_with_options(page, false, OcrMode::Fast)
        .unwrap();
    let hits = find_text_redaction_rects(&pt, "SECRET123", true);
    assert_eq!(hits.len(), 1, "expected 1 hit for SECRET123");

    session
        .apply_command(&DocumentCommand::RedactRegions {
            regions: hits
                .into_iter()
                .map(|rect| RedactionRegion { page, rect })
                .collect(),
        })
        .expect("redact digital");
    session
        .save_pdf(&SaveMode::SaveInPlace { path: path.clone() })
        .expect("save redacted digital");
    drop(session);

    let reopened = engine.open_file(&path, None).expect("reopen redacted");
    let after = reopened
        .extract_page_text_with_options(page, false, OcrMode::Fast)
        .unwrap();
    assert!(
        !after.full_text.contains("SECRET123"),
        "SECRET123 must be permanently gone, got: {:?}",
        after.full_text
    );
    assert!(
        after.full_text.contains("Public Info"),
        "Public Info must remain, got: {:?}",
        after.full_text
    );
    let _ = fs::remove_file(&path);

    // 2. Scanned image-only PDF: pixels inside redaction box must become opaque black.
    #[cfg(target_os = "macos")]
    {
        let scan_path = build_scanned_image_pdf(&engine, stream);
        let mut scan_session = engine.open_file(&scan_path, None).expect("open scan");
        let rect = PageRect::new(50.0, 110.0, 160.0, 40.0);
        scan_session
            .apply_command(&DocumentCommand::RedactRegions {
                regions: vec![RedactionRegion { page, rect }],
            })
            .expect("redact scan");
        scan_session
            .save_pdf(&SaveMode::SaveInPlace {
                path: scan_path.clone(),
            })
            .expect("save redacted scan");
        drop(scan_session);

        let re_scan = engine.open_file(&scan_path, None).expect("reopen scan");
        let mut px = Vec::new();
        let sz = re_scan
            .render_overview(page, 200, PageRotation::Deg0, &mut px)
            .expect("render redacted scan");
        // Sample center of redacted box (130, 130 pt on 612x792 page).
        let sx = ((130.0 / 612.0) * sz.width as f32) as usize;
        let sy = ((130.0 / 792.0) * sz.height as f32) as usize;
        let off = (sy * sz.width as usize + sx) * 4;
        assert!(
            px[off] < 15 && px[off + 1] < 15 && px[off + 2] < 15,
            "expected black redacted pixel, got BGRA {:?}",
            &px[off..off + 4]
        );
        let _ = fs::remove_file(&scan_path);
    }
}

#[test]
fn scrub_metadata_strips_info_and_annotations() {
    use oxie_core::{DocumentCommand, MarkupKind, SaveMode, ScrubOptions};

    let s = "BT /F1 14 Tf 60 700 Td (Sensitive Report) Tj ET\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{s}endstream", s.len()),
        "<< /Title (Secret Title) /Author (Alice Smith) /Creator (Oxie Test) >>".to_string(),
    ];
    let mut pdf_bytes = build_pdf_from_objects(&objects);
    // Inject /Info 6 0 R into trailer.
    let trailer_pos = pdf_bytes
        .windows(b"/Root 1 0 R".len())
        .position(|w| w == b"/Root 1 0 R")
        .expect("trailer root");
    pdf_bytes.splice(
        trailer_pos + b"/Root 1 0 R".len()..trailer_pos + b"/Root 1 0 R".len(),
        b" /Info 6 0 R".iter().copied(),
    );
    let src_path = write_temp_pdf(&pdf_bytes);
    let clean_path = src_path.with_file_name("oxie_scrubbed_test.pdf");

    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&src_path, None).expect("open pdf");
    assert_eq!(session.metadata().author.as_deref(), Some("Alice Smith"));

    session
        .apply_command(&DocumentCommand::AddMarkup {
            page: PageIndex::new(0),
            kind: MarkupKind::Highlight,
            style: oxie_core::MarkStyle::Plain,
            rects: vec![PageRect::new(60.0, 80.0, 80.0, 14.0)],
            color: [255, 230, 0, 128],
            note: "Private note".to_string(),
        })
        .expect("add highlight");
    session
        .save_pdf(&SaveMode::ScrubMetadata {
            dest_path: clean_path.clone(),
            options: ScrubOptions::default(),
        })
        .expect("scrub pdf");
    drop(session);

    let file = lopdf::Document::load(&clean_path).expect("parse scrubbed");
    let everything = format!("{:?}", file.objects);
    assert!(!everything.contains("Subtype: /Highlight") && !everything.contains("/Highlight"), "the note is still in the file");
    let scrubbed = engine.open_file(&clean_path, None).expect("open scrubbed");
    assert!(scrubbed.metadata().title.is_none());
    assert!(scrubbed.metadata().author.is_none());
    assert!(scrubbed.metadata().creator.is_none());
    assert!(scrubbed.extract_page_markups(PageIndex::new(0)).unwrap().is_empty());

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&clean_path);
}

#[test]
fn encrypt_pdf_aes256_requires_password_and_opens_with_password() {
    use oxie_core::{EncryptOptions, EngineError, OcrMode, SaveMode};

    let s = "BT /F1 16 Tf 60 700 Td (Encrypted Vault Document) Tj ET\n";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{s}endstream", s.len()),
    ];
    let src_path = write_temp_pdf(&build_pdf_from_objects(&objects));
    let enc_path = src_path.with_file_name("oxie_encrypted_aes256_test.pdf");

    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&src_path, None).expect("open src");
    session
        .save_pdf(&SaveMode::EncryptPdf {
            dest_path: enc_path.clone(),
            options: EncryptOptions {
                user_password: "oxie-secret-user".to_string(),
                owner_password: "oxie-secret-owner".to_string(),
                allow_print: true,
                allow_copy: false,
                allow_modify: false,
                allow_annotate: false,
            },
        })
        .expect("encrypt pdf");
    drop(session);

    // Opening without password must fail with PasswordRequired.
    match engine.open_file(&enc_path, None) {
        Err(EngineError::PasswordRequired) => {}
        other => panic!("expected PasswordRequired, got {:?}", other.err()),
    }

    // Opening with the correct password succeeds and reads text.
    let mut unlocked = engine
        .open_file(&enc_path, Some("oxie-secret-user"))
        .expect("unlock with password");
    let text = unlocked
        .extract_page_text_with_options(PageIndex::new(0), false, OcrMode::Fast)
        .unwrap();
    assert!(text.full_text.contains("Encrypted Vault Document"));

    // Saving an edit keeps both the document and its password.
    let page = PageIndex::new(0);
    unlocked.apply_command(&oxie_core::DocumentCommand::RotatePage { page, quarter_turns_cw: 1 }).unwrap();
    unlocked.save_pdf(&SaveMode::SaveInPlace { path: enc_path.clone() }).expect("save unlocked");
    let text = unlocked.extract_page_text_with_options(page, false, OcrMode::Fast).unwrap();
    assert!(text.full_text.contains("Encrypted Vault Document"));
    drop(unlocked);
    assert!(matches!(engine.open_file(&enc_path, None), Err(EngineError::PasswordRequired)));
    let again = engine.open_file(&enc_path, Some("oxie-secret-user")).expect("open after saving");
    let text = again.extract_page_text_with_options(page, false, OcrMode::Fast).unwrap();
    assert!(text.full_text.contains("Encrypted Vault Document"));

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&enc_path);
}

#[test]
fn diff_documents_and_table_export_integration() {
    use oxie_core::{
        OcrMode, TableFormat, diff_documents, format_table,
    };

    let s1 = concat!(
        "0.5 w 0 0 0 RG 50 620 m 350 620 l S 50 595 m 350 595 l S 50 570 m 350 570 l S\n",
        "50 570 m 50 620 l S 200 570 m 200 620 l S 350 570 m 350 620 l S\n",
        "BT /F1 10 Tf 58 604 Td (Metric) Tj ET\n",
        "BT /F1 10 Tf 208 604 Td (Value) Tj ET\n",
        "BT /F1 10 Tf 58 579 Td (Revenue) Tj ET\n",
        "BT /F1 10 Tf 208 579 Td (100M) Tj ET\n",
    );
    let s2 = concat!(
        "0.5 w 0 0 0 RG 50 620 m 350 620 l S 50 595 m 350 595 l S 50 570 m 350 570 l S\n",
        "50 570 m 50 620 l S 200 570 m 200 620 l S 350 570 m 350 620 l S\n",
        "BT /F1 10 Tf 58 604 Td (Metric) Tj ET\n",
        "BT /F1 10 Tf 208 604 Td (Value) Tj ET\n",
        "BT /F1 10 Tf 58 579 Td (Revenue) Tj ET\n",
        "BT /F1 10 Tf 208 579 Td (145M) Tj ET\n",
    );
    let make_pdf = |s: &str| {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{s}endstream", s.len()),
        ];
        write_temp_pdf(&build_pdf_from_objects(&objects))
    };
    let p1 = make_pdf(s1);
    let p2 = make_pdf(s2);
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let d1 = engine.open_file(&p1, None).unwrap();
    let d2 = engine.open_file(&p2, None).unwrap();
    let t1 = d1.extract_page_text_with_options(PageIndex::new(0), false, OcrMode::Fast).unwrap();
    let t2 = d2.extract_page_text_with_options(PageIndex::new(0), false, OcrMode::Fast).unwrap();

    let diff = diff_documents(std::slice::from_ref(&t1), &[t2]);
    assert_eq!(diff.changed_page_indices, vec![0]);
    assert_eq!(diff.total_deletions, 1);
    assert_eq!(diff.total_insertions, 1);

    let layout = d1.extract_page_form_layout(PageIndex::new(0), Some(&t1)).unwrap();
    let tables = layout.tables;
    assert_eq!(tables.len(), 1);
    let csv = format_table(&tables[0], TableFormat::Csv);
    assert!(csv.contains("Metric,Value"), "csv={csv:?}");
    assert!(csv.contains("Revenue,100M"), "csv={csv:?}");
    let md = format_table(&tables[0], TableFormat::Markdown);
    assert!(md.contains("| Metric | Value |"), "md={md:?}");

    let _ = fs::remove_file(&p1);
    let _ = fs::remove_file(&p2);
}

/// One-page file with Helvetica as F1; `extra` is added to the page dictionary.
fn text_page_pdf(stream: &str, extra: &str) -> PathBuf {
    write_temp_pdf(&build_pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R {extra} >>"),
        format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
    ]))
}

fn redact_words(path: &std::path::Path, words: &[&str]) -> (oxie_core::PageText, oxie_core::PageText) {
    use oxie_core::{DocumentCommand, RedactionRegion, SaveMode, find_text_redaction_rects};
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let page = PageIndex::new(0);
    let mut session = engine.open_file(path, None).expect("open");
    let before = session.extract_page_text(page).expect("text");
    let regions: Vec<_> = words
        .iter()
        .flat_map(|w| find_text_redaction_rects(&before, w, true))
        .map(|rect| RedactionRegion { page, rect })
        .collect();
    assert!(regions.len() >= words.len(), "every word is found");
    session.apply_command(&DocumentCommand::RedactRegions { regions }).expect("redact");
    session.save_pdf(&SaveMode::SaveInPlace { path: path.to_path_buf() }).expect("save");
    drop(session);
    let after = engine.open_file(path, None).expect("reopen").extract_page_text(page).expect("text");
    (before, after)
}

#[test]
fn redaction_cuts_only_the_matched_letters_and_moves_nothing() {
    // Shared lines, kerning, scaled coordinates, spacing, line operators and an unclosed q.
    let stream = concat!(
        "q 0.5 0 0 0.5 0 0 cm BT /F1 36 Tf 2 Tc 5 Tw 120 1400 Td (Before SECRET after) Tj\n",
        "40 TL (Next line SECRET end) ' 1 1 (Third SECRET tail) \" ET Q\n",
        "BT /F1 12 Tf 90 Tz 60 500 Td [(Kern) -200 (ed SEC) 30 (RET wo) -50 (rds)] TJ ET\n",
        "/Span << /ActualText (SECRET) >> BDC BT /F1 12 Tf 60 450 Td (Tagged SECRET) Tj ET EMC\n",
        "q 1 0 0 1 10 0 cm BT /F1 12 Tf 60 400 Td (Last SECRET one) Tj ET\n",
    );
    let path = text_page_pdf(stream, "");
    let (before, after) = redact_words(&path, &["SECRET"]);
    let gone = |c: &&oxie_core::TextChar| !c.ch.is_whitespace() && !c.ch.is_control();
    let squash = |t: &oxie_core::PageText| t.chars.iter().filter(gone).map(|c| c.ch).collect::<String>();
    assert_eq!(squash(&after), squash(&before).replace("SECRET", ""));
    for c in after.chars.iter().filter(gone) {
        assert!(
            before.chars.iter().any(|b| b.ch == c.ch
                && (b.rect.x - c.rect.x).abs() < 0.1
                && (b.rect.y - c.rect.y).abs() < 0.1),
            "{:?} moved",
            c.ch
        );
    }

    let doc = lopdf::Document::load(&path).expect("parse");
    for object in doc.objects.values() {
        if let Ok(stream) = object.as_stream() {
            let data = stream.decompressed_content().unwrap_or_else(|_| stream.content.clone());
            assert!(!data.windows(6).any(|w| w == b"SECRET"), "a copy of the word is still in the file");
        }
    }
    let _ = fs::remove_file(&path);
}

#[test]
fn a_page_that_cannot_be_cut_is_flattened_the_right_way_round() {
    // The font has an encoding this code does not read, on a page turned sideways.
    let stream = "BT /F1 40 Tf 100 600 Td (SECRET) Tj ET\n0 0 1 rg 400 100 100 100 re f\nBI /W 1 /H 1 /BPC 8 /CS /G ID a EI\n";
    let stream = stream.replace("BI /W", "q 300 0 0 60 90 590 cm BI /W").replace(" EI\n", " EI Q\n");
    let path = text_page_pdf(&stream, "/Rotate 90");
    let (_, after) = redact_words(&path, &["SECRET"]);
    assert!(after.chars.is_empty(), "nothing readable is left");

    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let session = engine.open_file(&path, None).expect("reopen");
    let size = session.page_sizes()[0];
    assert!(size.width_pt > size.height_pt, "still turned");
    let mut px = Vec::new();
    let shot = session.render_overview(PageIndex::new(0), 396, PageRotation::Deg0, &mut px).expect("render");
    // A quarter turn clockwise sends (x, y) from the bottom left to (y, x) from the top left.
    let at = |x: usize, y: usize| {
        let i = (x / 2 * shot.width as usize + y / 2) * 4;
        [px[i], px[i + 1], px[i + 2]]
    };
    assert!(at(180, 612).iter().all(|&v| v < 20), "the word is black: {:?}", at(180, 612));
    let blue = at(450, 150);
    assert!(blue[0] > 200 && blue[2] < 40, "the square stayed put: {blue:?}");
    let doc = lopdf::Document::load(&path).expect("parse");
    let pictures = doc.objects.values().filter(|o| {
        o.as_stream().is_ok_and(|s| s.dict.get(b"Subtype").and_then(|n| n.as_name()).is_ok_and(|n| n == b"Image"))
    });
    assert!(pictures.count() <= 2, "only the flattened page (and its transparency) remains");
    let _ = fs::remove_file(&path);
}

/// Replace `word` and return what the page said before and after, letters with their places.
fn replace_word(path: &std::path::Path, page: PageIndex, word: &str, new_text: &str) -> (oxie_core::PageText, oxie_core::PageText, PageRect) {
    use oxie_core::{DocumentCommand, find_text_redaction_rects};
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(path, None).expect("open");
    let before = session.extract_page_text(page).expect("text");
    let rect = find_text_redaction_rects(&before, word, true)[0];
    session
        .apply_command(&DocumentCommand::EditCellText {
            page,
            rect,
            new_text: new_text.to_string(),
            font_size_pt: 9.0,
            color: [0, 0, 0, 255],
            clear_existing: true,
            clear_rect: None,
        })
        .expect("replace");
    let after = session.extract_page_text(page).expect("text");
    (before, after, rect)
}

/// How many letters away from `rect` are no longer where they were.
fn moved_letters(before: &oxie_core::PageText, after: &oxie_core::PageText, rect: PageRect) -> usize {
    let near = |a: f32, b: f32| (a - b).abs() < 0.3;
    let edited = PageRect::new(rect.x - 3.0, rect.y - 3.0, rect.width + 6.0, rect.height + 6.0);
    before
        .chars
        .iter()
        .filter(|c| !c.is_generated && !c.ch.is_whitespace() && !c.ch.is_control())
        .filter(|c| !edited.contains(oxie_core::PagePoint::new(c.rect.x + c.rect.width / 2.0, c.rect.y + c.rect.height / 2.0)))
        .filter(|c| !after.chars.iter().any(|a| a.ch == c.ch && near(a.rect.x, c.rect.x) && near(a.rect.y, c.rect.y)))
        .count()
}

#[test]
fn replacing_a_word_leaves_the_rest_of_the_line_and_page_in_place() {
    let stream = concat!(
        "BT /F1 12 Tf 90 Tz 0.4 Tc 60 700 Td [(Kern) -200 (ed line with OLD) 30 (WORD in) -50 ( it)] TJ\n",
        "14 TL T* (The line below) Tj T* (and one more) Tj ET\n",
        "q 0.5 0 0 0.5 20 0 cm BT /F1 30 Tf 80 1000 Td (Scaled text) Tj ET Q\n",
    );
    let path = text_page_pdf(stream, "");
    let (before, after, rect) = replace_word(&path, PageIndex::new(0), "OLDWORD", "FRESH");
    assert_eq!(moved_letters(&before, &after, rect), 0);
    let squash = |t: &oxie_core::PageText| t.full_text.replace(char::is_whitespace, "");
    assert!(squash(&after).contains("FRESH"), "{}", after.full_text);
    assert!(!squash(&after).contains("OLDWORD"));
    assert_eq!(squash(&before).len() - "OLDWORD".len(), squash(&after).len() - "FRESH".len());
    let _ = fs::remove_file(&path);
}

#[test]
fn text_that_cannot_be_cut_is_covered_and_nothing_moves() {
    // The word is inside a nested drawing, out of reach of both ways of deleting it.
    let form = "BT /F1 14 Tf 10 10 Td (NESTED) Tj ET\n";
    let page = "BT /F1 12 Tf 60 700 Td (Outside) Tj ET q 1 0 0 1 100 500 cm /Fx Do Q\n";
    let path = write_temp_pdf(&build_pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> /XObject << /Fx 6 0 R >> >> /Contents 5 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{page}endstream", page.len()),
        format!("<< /Type /XObject /Subtype /Form /BBox [0 0 200 50] /Resources << /Font << /F1 3 0 R >> >> /Length {} >>\nstream\n{form}endstream", form.len()),
    ]));
    let (before, after, rect) = replace_word(&path, PageIndex::new(0), "NESTED", "NEW");
    assert_eq!(moved_letters(&before, &after, rect), 0);
    assert!(after.full_text.contains("NEW"), "{}", after.full_text);
    let _ = fs::remove_file(&path);
}

#[test]
fn styled_marks_are_drawn_read_recolored_and_kept_in_the_file() {
    use oxie_core::{DocumentCommand, MarkStyle, MarkupKind, SaveMode, highlight_ink};

    let page = PageIndex::new(0);
    let choices = [
        (MarkupKind::Highlight, MarkStyle::Plain),
        (MarkupKind::Highlight, MarkStyle::Rounded),
        (MarkupKind::Highlight, MarkStyle::Brush),
        (MarkupKind::Highlight, MarkStyle::Low),
        (MarkupKind::Underline, MarkStyle::Wavy),
    ];
    for (kind, style) in choices {
        // The word is on white paper instead of red.
        let mut pdf = build_synthetic_pdf();
        let red = pdf.windows(8).position(|w| w == b"1 0 0 rg").unwrap();
        pdf[red..red + 8].copy_from_slice(b"1 1 1 rg");
        let path = write_temp_pdf(&pdf);
        let engine = PdfiumEngine::load_default().expect("load pdfium");
        let mut session = engine.open_file(&path, None).expect("open pdf");
        let text = session.extract_page_text(page).unwrap();
        let word_end = text.chars.iter().position(|c| c.ch.is_whitespace()).unwrap_or(text.chars.len());
        let render = |s: &mut dyn oxie_core::PdfDocumentSession| {
            let mut px = Vec::new();
            s.render_overview(page, 800, PageRotation::Deg0, &mut px).unwrap();
            px
        };
        // Pixels are blue, green, red, alpha.
        let black = |px: &[u8]| px.chunks(4).filter(|p| p[0] < 40 && p[1] < 40 && p[2] < 40).count();
        let painted = |px: &[u8], [r, g, b]: [u8; 3]| {
            px.chunks(4).filter(|p| p[2].abs_diff(r) < 6 && p[1].abs_diff(g) < 6 && p[0].abs_diff(b) < 6).count()
        };
        let before = render(session.as_mut());
        let [r, g, b] = highlight_ink([250, 204, 26]);
        session
            .apply_command(&DocumentCommand::AddMarkup {
                page,
                kind,
                style,
                rects: text.selection_rects(0, word_end),
                color: [r, g, b, 255],
                note: "why".to_string(),
            })
            .unwrap();
        let after = render(session.as_mut());
        assert!(painted(&after, [r, g, b]) > 20, "{style:?} is painted in its ink");
        if kind == MarkupKind::Highlight {
            assert_eq!(black(&after), black(&before), "{style:?} keeps the text black");
        }
        let found = session.extract_page_markups(page).unwrap();
        assert_eq!(found.len(), 1, "{style:?}");
        assert_eq!((found[0].kind, found[0].color), (oxie_core::NoteKind::Markup(kind), [r, g, b]), "{style:?}");
        assert_eq!((found[0].quote.as_str(), found[0].note.as_str()), (text.raw_text(0, word_end).as_str(), "why"));

        let [r, g, b] = highlight_ink([36, 133, 255]);
        session
            .apply_command(&DocumentCommand::UpdateMarkup {
                page,
                kind: found[0].kind,
                bounds: found[0].bounds,
                color: Some([r, g, b, 255]),
                note: "because".to_string(),
            })
            .unwrap();
        session.save_pdf(&SaveMode::SaveInPlace { path: path.clone() }).unwrap();
        drop(session);

        let mut session = engine.open_file(&path, None).expect("open again");
        let px = render(session.as_mut());
        assert!(painted(&px, [r, g, b]) > 20, "{style:?} is repainted");
        assert_eq!(painted(&px, highlight_ink([250, 204, 26])), 0, "{style:?} has none of the old color");
        let found = session.extract_page_markups(page).unwrap();
        assert_eq!((found[0].color, found[0].note.as_str()), ([r, g, b], "because"), "{style:?}");
        session
            .apply_command(&DocumentCommand::RemoveMarkup { page, kind: found[0].kind, bounds: found[0].bounds })
            .unwrap();
        assert_eq!(render(session.as_mut()), before, "{style:?} is gone without a trace");
    }
}

#[test]
fn reading_and_editing_land_in_the_right_place_on_turned_pages() {
    use oxie_core::{CheckStyle, DocumentCommand, MarkStyle, MarkupKind, PagePoint, RedactionRegion, find_text_redaction_rects};

    type Session = Box<dyn oxie_core::PdfDocumentSession>;
    let page = PageIndex::new(0);
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    /// How many of the pixels in `r` are of a kind, one per point. Pixels are blue, green, red.
    fn count(s: &Session, r: PageRect, is: impl Fn(&[u8]) -> bool) -> usize {
        let size = s.page_sizes()[0];
        let (w, h) = (size.width_pt as usize, size.height_pt as usize);
        let mut px = vec![0; w * h * 4];
        let request = TileRenderRequest {
            page: PageIndex::new(0),
            scale_px_per_pt: 1.0,
            rotation: PageRotation::Deg0,
            tile_origin_px: (0.0, 0.0),
            pixel_size: PixelSize::new(w as u32, h as u32),
            page_clip_pt: PageRect::new(0.0, 0.0, size.width_pt, size.height_pt),
        };
        s.render_tile(&request, &mut px, &|| false).unwrap();
        let rows = (r.y.max(0.0) as usize)..(r.bottom().ceil() as usize).min(h);
        rows.flat_map(|y| (r.x.max(0.0) as usize..(r.right().ceil() as usize).min(w)).map(move |x| (y * w + x) * 4))
            .filter(|&i| is(&px[i..i + 4]))
            .count()
    }
    let dark = |p: &[u8]| p[0] < 110 && p[1] < 110 && p[2] < 110;
    let red = |p: &[u8]| p[2] > 200 && p[1] < 150 && p[0] < 150;
    let find = |s: &Session, word: &str| find_text_redaction_rects(&s.extract_page_text(page).unwrap(), word, true);
    let whole = PageRect::new(0.0, 0.0, 800.0, 800.0);

    for turn in [0, 90, 180, 270] {
        // The box the page shows does not start at the corner of the paper either.
        let stream = "BT /F1 24 Tf 100 600 Td (SECRET) Tj 0 -30 Td (Second line) Tj ET\n";
        let path = text_page_pdf(stream, &format!("/Rotate {turn} /CropBox [20 40 592 752]"));
        let mut s: Session = engine.open_file(&path, None).expect("open");
        let found = find(&s, "SECRET");
        assert_eq!(found.len(), 1, "{turn}: a word is one strip");
        let ink: usize = found.iter().map(|r| count(&s, *r, dark)).sum();
        let ink = ink + find(&s, "Second line").iter().map(|r| count(&s, *r, dark)).sum::<usize>();
        assert_eq!((ink > 100, ink), (true, count(&s, whole, dark)), "{turn}: text is where it is drawn");
        let text = s.extract_page_text(page).unwrap();
        assert_eq!(text.selection_rects(0, text.chars.len()).len(), 2, "{turn}: lines stay apart");

        // New text stands upright where it was put, and can be found there.
        s.apply_command(&DocumentCommand::AddText {
            page,
            point: PagePoint::new(200.0, 300.0),
            text: "Marked".to_string(),
            font_size_pt: 20.0,
            color: [0, 0, 0, 255],
        })
        .unwrap();
        let word = find(&s, "Marked")[0];
        assert!(word.width > word.height * 2.0 && (word.x - 200.0).abs() < 3.0, "{turn}: {word:?}");
        assert!((298.0..312.0).contains(&word.y), "{turn}: {word:?}");
        assert!(count(&s, word, dark) > 50, "{turn}: the word is drawn there");

        let color = [255, 0, 0, 255];
        let lower = PageRect::new(word.x, word.y + word.height * 0.7, word.width, word.height * 0.5);
        for (kind, style) in [
            (MarkupKind::Highlight, MarkStyle::Plain),
            (MarkupKind::Highlight, MarkStyle::Low),
            (MarkupKind::Underline, MarkStyle::Plain),
            (MarkupKind::Underline, MarkStyle::Wavy),
            (MarkupKind::Strikeout, MarkStyle::Plain),
        ] {
            let what = format!("{turn} {kind:?} {style:?}");
            s.apply_command(&DocumentCommand::AddMarkup {
                page, kind, style, rects: vec![word], color, note: String::new(),
            })
            .unwrap();
            for again in [false, true] {
                let mark = s.extract_page_markups(page).unwrap().remove(0);
                assert!(mark.rects[0].is_close_to(word, 0.1) && mark.quote == "Marked", "{what}: {mark:?}");
                let (all, low) = (count(&s, whole, red), count(&s, lower, red));
                assert!(all > 30, "{what}: {all}");
                match (kind, style) {
                    (MarkupKind::Underline, _) | (_, MarkStyle::Low) => assert!(low * 10 >= all * 5, "{what}: {low} of {all}"),
                    (MarkupKind::Strikeout, _) => assert_eq!(low, 0, "{what}"),
                    _ => assert!(low < all, "{what}"),
                }
                let command = if again {
                    DocumentCommand::RemoveMarkup { page, kind: mark.kind, bounds: mark.bounds }
                } else {
                    DocumentCommand::UpdateMarkup { page, kind: mark.kind, bounds: mark.bounds, color: Some(color), note: String::new() }
                };
                s.apply_command(&command).unwrap();
            }
            assert_eq!(count(&s, whole, red), 0, "{what} is gone");
        }

        s.apply_command(&DocumentCommand::EditCellText {
            page,
            rect: word,
            new_text: "Changed".to_string(),
            font_size_pt: 20.0,
            color: [0, 0, 0, 255],
            clear_existing: true,
            clear_rect: None,
        })
        .unwrap();
        assert!(find(&s, "Marked").is_empty(), "{turn}: the old word is gone");
        let new = find(&s, "Changed")[0];
        assert!(new.width > new.height && (new.x - word.x).abs() < 4.0 && (new.y - word.y).abs() < 8.0, "{turn}: {new:?}");

        let cell = PageRect::new(60.0, 60.0, 16.0, 16.0);
        s.apply_command(&DocumentCommand::StampCheckmark { page, rect: cell, style: CheckStyle::Check, color }).unwrap();
        let tick = count(&s, whole, red);
        assert!(tick > 5 && count(&s, cell, red) == tick, "{turn}: the tick is in its box");
        let half = PageRect::new(60.0, 60.0, 5.0, 7.0);
        assert_eq!(count(&s, half, red), 0, "{turn}: the tick is upright");
        s.apply_command(&DocumentCommand::ClearCheckmark { page, rect: cell }).unwrap();
        assert_eq!(count(&s, whole, red), 0, "{turn}: the tick is gone");

        let regions = found.iter().map(|&rect| RedactionRegion { page, rect }).collect();
        s.apply_command(&DocumentCommand::RedactRegions { regions }).unwrap();
        assert!(find(&s, "SECRET").is_empty() && !find(&s, "Changed").is_empty(), "{turn}: only the covered text is cut");
        for r in &found {
            let inner = PageRect::new(r.x + 2.0, r.y + 2.0, r.width - 4.0, r.height - 4.0);
            assert!(count(&s, inner, dark) as f32 >= inner.width * inner.height, "{turn}: blacked out");
        }
        let _ = fs::remove_file(&path);
    }
}

/// Build a one-page PDF around the given extra objects, numbered from 5.
fn picture_pdf(content: &str, resources: &str, page_extra: &str, extra: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut at = Vec::new();
    let mut add = |out: &mut Vec<u8>, head: &str, body: Option<&[u8]>| {
        at.push(out.len());
        out.extend(format!("{} 0 obj\n{head}\n", at.len()).bytes());
        if let Some(body) = body {
            out.extend(b"stream\n");
            out.extend(body);
            out.extend(b"\nendstream\n");
        }
        out.extend(b"endobj\n");
    };
    add(&mut out, "<< /Type /Catalog /Pages 2 0 R >>", None);
    add(&mut out, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>", None);
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << {resources} >> /Contents 4 0 R {page_extra} >>"
    );
    add(&mut out, &page, None);
    add(&mut out, &format!("<< /Length {} >>", content.len()), Some(content.as_bytes()));
    for (dict, body) in extra {
        add(&mut out, &format!("<< {dict} /Length {} >>", body.len()), Some(body));
    }
    let start = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).bytes());
    for a in &at {
        out.extend(format!("{a:010} 00000 n \n").bytes());
    }
    out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF", at.len() + 1).bytes());
    out
}

/// A photo-like picture: red at the top left, blue at the bottom right, with grain.
fn photo(side: usize, channels: usize) -> Vec<u8> {
    let mut seed = 7_u32;
    let mut out = Vec::with_capacity(side * side * channels);
    for y in 0..side {
        for x in 0..side {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let grain = (seed >> 24) as i32 % 12;
            let part = ((x + y) * 200 / (side * 2)) as i32;
            let color = [220 - part + grain, 60 + grain, 20 + part + grain, 0];
            out.extend(color[..channels].iter().map(|c| *c as u8));
        }
    }
    out
}

fn image(side: usize, space: &str, more: &str) -> String {
    format!("/Type /XObject /Subtype /Image /Width {side} /Height {side} /BitsPerComponent 8 /ColorSpace {space} {more}")
}

fn shrunk(pdf: &[u8]) -> lopdf::Document {
    use oxie_pdfium::{Progress, Quality, compress_pdf};
    let small = compress_pdf(pdf, None, Quality::Balanced, &Progress::default()).unwrap().expect("smaller");
    assert!(small.len() < pdf.len());
    lopdf::Document::load_mem(&small).unwrap()
}

fn picture_widths(doc: &lopdf::Document) -> Vec<i64> {
    let is_image = |d: &lopdf::Dictionary| d.get(b"Subtype").and_then(|s| s.as_name()).is_ok_and(|n| n == b"Image");
    let streams = doc.objects.values().filter_map(|o| o.as_stream().ok());
    let mut widths: Vec<i64> =
        streams.filter(|s| is_image(&s.dict)).map(|s| s.dict.get(b"Width").unwrap().as_i64().unwrap()).collect();
    widths.sort_unstable();
    widths
}

#[test]
fn compressing_keeps_the_page_looking_the_same() {
    use oxie_pdfium::{Progress, Quality, compress_pdf};
    // Two inches on the page, drawn through a form, so 1200 pixels are far more than needed.
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Matrix [2 0 0 2 0 0] /Resources << /XObject << /Im 6 0 R >> >>";
    let pdf = picture_pdf(
        "0 0 1 rg 10 10 20 20 re f q 72 0 0 72 40 40 cm /Fm Do Q",
        "/XObject << /Fm 5 0 R >>",
        "",
        &[
            (form.into(), b"/Im Do".to_vec()),
            (image(1200, "/DeviceRGB", ""), photo(1200, 3)),
        ],
    );
    assert_eq!(picture_widths(&shrunk(&pdf)), [300]);

    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let look = |bytes: &[u8]| {
        let path = write_temp_pdf(bytes);
        let session = engine.open_file(&path, None).unwrap();
        let mut pixels = Vec::new();
        let size = session.render_overview(PageIndex::new(0), 200, PageRotation::Deg0, &mut pixels).unwrap();
        fs::remove_file(path).unwrap();
        (size, pixels)
    };
    let before = look(&pdf);
    for quality in Quality::ALL {
        let small = compress_pdf(&pdf, None, quality, &Progress::default()).unwrap().unwrap();
        let after = look(&small);
        assert_eq!(before.0, after.0);
        let far = before.1.iter().zip(&after.1).map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>();
        let mean = far as f64 / before.1.len() as f64;
        assert!(mean < 3.0, "{quality:?} differs by {mean}");
    }
}

#[test]
fn compressing_leaves_what_it_does_not_understand() {
    let draw = "q 72 0 0 72 40 40 cm /Im Do Q";
    let one = "/XObject << /Im 5 0 R >>";
    let widths = |space: &str, more: &str, channels: usize, page: &str, content: &str| {
        // Some padding that packs well, so that there is always something to gain.
        let padding = ("/Kind /Padding".to_string(), vec![b' '; 5000]);
        let page = format!("/Padding 6 0 R {page}");
        let pdf = picture_pdf(content, one, &page, &[(image(600, space, more), photo(600, channels)), padding]);
        picture_widths(&shrunk(&pdf))
    };
    assert_eq!(widths("/DeviceRGB", "", 3, "", draw), [150]);
    assert_eq!(widths("/DeviceGray", "/Decode [0 1]", 1, "", draw), [150]);
    // Inks, other meanings of the values, and colors that stand for see-through.
    assert_eq!(widths("/DeviceCMYK", "", 4, "", draw), [600]);
    assert_eq!(widths("[/Indexed /DeviceRGB 1 <000000FFFFFF>]", "", 1, "", draw), [600]);
    assert_eq!(widths("/DeviceGray", "/Decode [1 0]", 1, "", draw), [600]);
    assert_eq!(widths("/DeviceRGB", "/Mask [0 0 0 0 0 0]", 3, "", draw), [600]);
    // Used by a note, at a size that was not looked up.
    let note = "/Annots [<< /Type /Annot /Subtype /Stamp /Rect [0 0 200 200] /AP << /N 7 0 R >> >>]";
    let pdf = picture_pdf(
        draw,
        one,
        note,
        &[
            (image(600, "/DeviceRGB", ""), photo(600, 3)),
            ("/Kind /Padding".into(), vec![b' '; 5000]),
            (
                "/Type /XObject /Subtype /Form /BBox [0 0 200 200] /Resources << /XObject << /Im 5 0 R >> >>".into(),
                vec![b' '; 5000],
            ),
        ],
    );
    assert_eq!(picture_widths(&shrunk(&pdf)), [600]);
    // Instructions that cannot be read.
    assert_eq!(widths("/DeviceRGB", "", 3, "", "q 72 (a) cm /Im Do Q"), [600]);
}

#[test]
fn compressing_scales_masks_and_merges_copies() {
    let pdf = picture_pdf(
        "q 72 0 0 72 0 0 cm /A Do Q q 72 0 0 72 100 0 cm /B Do Q",
        "/XObject << /A 5 0 R /B 6 0 R >>",
        "",
        &[
            (image(600, "/DeviceRGB", "/SMask 7 0 R"), photo(600, 3)),
            (image(600, "/DeviceRGB", "/SMask 7 0 R"), photo(600, 3)),
            (image(600, "/DeviceGray", ""), photo(600, 1)),
        ],
    );
    let doc = shrunk(&pdf);
    assert_eq!(picture_widths(&doc), [150, 150]);
    let mask = doc.objects.values().filter_map(|o| o.as_stream().ok()).find(|s| {
        s.dict.get(b"ColorSpace").and_then(|c| c.as_name()).is_ok_and(|n| n == b"DeviceGray")
    });
    // JPEG would leave marks along see-through edges.
    assert_eq!(mask.unwrap().filters().unwrap(), [b"FlateDecode"]);
}

#[test]
fn compressing_keeps_the_password() {
    use oxie_pdfium::{Progress, Quality, compress_pdf, encrypt_pdf_bytes};
    let pdf = picture_pdf(
        "q 72 0 0 72 40 40 cm /Im Do Q",
        "/XObject << /Im 5 0 R >>",
        "",
        &[(image(600, "/DeviceRGB", ""), photo(600, 3))],
    );
    let options = oxie_core::EncryptOptions {
        user_password: "open sesame".into(),
        owner_password: "another one".into(),
        allow_print: false,
        allow_copy: false,
        allow_modify: false,
        allow_annotate: false,
    };
    let locked = encrypt_pdf_bytes(&pdf, &options).unwrap();
    assert!(compress_pdf(&locked, None, Quality::Balanced, &Progress::default()).is_err());
    let small = compress_pdf(&locked, Some("open sesame"), Quality::Balanced, &Progress::default()).unwrap().unwrap();
    assert!(small.len() * 5 < locked.len());
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let path = write_temp_pdf(&small);
    assert!(matches!(engine.open_file(&path, None), Err(EngineError::PasswordRequired)));
    for password in ["open sesame", "another one"] {
        assert_eq!(engine.open_file(&path, Some(password)).unwrap().page_count(), 1);
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn saving_keeps_what_finder_knows_about_a_file() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let path = write_temp_pdf(b"%PDF-1.4 first");
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    let tag = c"com.apple.metadata:_kMDItemUserTags";
    let set = unsafe { libc::setxattr(c_path.as_ptr(), tag.as_ptr(), b"Red".as_ptr().cast(), 3, 0, 0) };
    assert_eq!(set, 0);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let old = fs::metadata(&path).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));

    let link = path.with_extension("link.pdf");
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink(&path, &link).unwrap();
    oxie_pdfium::write_pdf(b"%PDF-1.4 second", &link).unwrap();

    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(fs::read(&path).unwrap(), b"%PDF-1.4 second");
    let new = fs::metadata(&path).unwrap();
    assert_eq!(new.permissions().mode() & 0o777, 0o640);
    assert_eq!(new.created().unwrap(), old.created().unwrap());
    assert!(new.modified().unwrap() > old.modified().unwrap());
    let mut value = [0_u8; 8];
    let len = unsafe { libc::getxattr(c_path.as_ptr(), tag.as_ptr(), value.as_mut_ptr().cast(), 8, 0, 0) };
    assert_eq!(&value[..len as usize], b"Red");

    // Locked in Finder: left alone, and nothing stays behind.
    unsafe { libc::chflags(c_path.as_ptr(), libc::UF_IMMUTABLE) };
    let refused = oxie_pdfium::write_pdf(b"%PDF-1.4 third", &path).unwrap_err().to_string();
    unsafe { libc::chflags(c_path.as_ptr(), 0) };
    assert!(refused.contains("read-only"), "{refused}");
    assert_eq!(fs::read(&path).unwrap(), b"%PDF-1.4 second");
    fs::remove_file(link).unwrap();
    fs::remove_file(path).unwrap();
}

#[test]
fn files_written_at_the_same_moment_do_not_get_in_each_others_way() {
    let paths: Vec<_> = (0..8).map(|_| write_temp_pdf(b"%PDF-1.4 old")).collect();
    let start = std::sync::Barrier::new(paths.len());
    std::thread::scope(|s| {
        for (i, path) in paths.iter().enumerate() {
            let start = &start;
            s.spawn(move || {
                for round in 0..40 {
                    let bytes = format!("%PDF-1.4 {i} {round}");
                    start.wait();
                    let written = oxie_pdfium::write_pdf(bytes.as_bytes(), path).map_err(|e| e.to_string());
                    let read = fs::read(path).unwrap();
                    // A panic would leave the others waiting for this thread.
                    if written.is_err() || read != bytes.as_bytes() {
                        eprintln!("{written:?}");
                        std::process::abort();
                    }
                }
            });
        }
    });
    paths.iter().for_each(|p| fs::remove_file(p).unwrap());
}

#[test]
fn edits_can_be_put_aside_brought_back_and_dropped() {
    use oxie_core::DocumentCommand;
    let page = PageIndex::new(0);
    let path = write_temp_pdf(&picture_pdf("0 0 1 rg 10 10 20 20 re f", "", "", &[]));
    let aside = path.with_extension("aside.pdf");
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let mut session = engine.open_file(&path, None).unwrap();
    session.apply_command(&DocumentCommand::InsertBlankPage { at_index: 1, size: PageSize::new(300.0, 100.0) }).unwrap();
    session.save_pdf(&SaveMode::WorkingCopy { path: aside.clone() }).unwrap();
    assert!(session.is_dirty());
    drop(session);

    let mut session = engine.open_file(&path, None).unwrap();
    assert_eq!(session.page_count(), 1);
    let back = session.apply_command(&DocumentCommand::ReplaceWith { path: aside.clone(), saved: false }).unwrap();
    assert!(back.dirty && back.can_undo);
    assert_eq!(back.page_sizes.len(), 2);
    let saved = session.apply_command(&DocumentCommand::ReplaceWith { path: path.clone(), saved: true }).unwrap();
    assert!(!saved.dirty);
    assert_eq!(saved.page_sizes.len(), 1);
    // Going back to the saved version can be undone, which brings the edits back again.
    let undone = session.undo().unwrap().unwrap();
    assert!(undone.dirty);
    assert_eq!(undone.page_sizes.len(), 2);
    assert!(session.redo().unwrap().unwrap().page_sizes.len() == 1 && !session.is_dirty());
    assert!(session.extract_page_text(page).is_ok());
    fs::remove_file(path).unwrap();
    fs::remove_file(aside).unwrap();
}
