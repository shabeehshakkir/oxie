use oxie_core::{
    AnnotationStore, DocPoint, DocRect, DocumentId, HighlightColor, LayoutConfig, LayoutEngine,
    LayoutMode, PageIndex, PagePoint, PageRect, PageRotation, PageSize, PageText, PageTurner, PdfPoint,
    PdfRect, ScrollPhase, TILE_SIZE_PX, TextChar, ViewportPoint, ViewportState, ZoomBucket, page_to_pdf_point,
    page_to_pdf_rect, paper_size_name, pdf_to_page_point, pdf_to_page_rect, plan_tiles,
};

#[test]
fn coordinate_roundtrip() {
    let h = 792.0;
    let pdf_pt = PdfPoint::new(72.0, 692.0);
    let page_pt = pdf_to_page_point(pdf_pt, h);
    assert!((page_pt.x - 72.0).abs() < 1e-4);
    assert!((page_pt.y - 100.0).abs() < 1e-4);
    assert_eq!(page_to_pdf_point(page_pt, h), pdf_pt);

    let pdf_rect = PdfRect::new(50.0, 600.0, 150.0, 700.0);
    let page_rect = pdf_to_page_rect(pdf_rect, h);
    assert!((page_rect.x - 50.0).abs() < 1e-4);
    assert!((page_rect.y - 92.0).abs() < 1e-4);
    assert!((page_rect.width - 100.0).abs() < 1e-4);
    assert!((page_rect.height - 100.0).abs() < 1e-4);
    assert_eq!(page_to_pdf_rect(page_rect, h), pdf_rect);
}

#[test]
fn layout_modes_and_visibility_5000_pages() {
    let sizes: Vec<PageSize> = (0..5000).map(|_| PageSize::new(612.0, 792.0)).collect();
    let cfg = LayoutConfig::default();

    let single = LayoutEngine::build(&sizes, LayoutMode::ContinuousSingle, cfg);
    assert_eq!(single.page_count(), 5000);
    let visible = single.visible_pages(DocRect::new(0.0, 200_000.0, 800.0, 900.0));
    assert!(!visible.is_empty());
    assert!(visible.len() <= 4);

    let p0 = single.page(PageIndex::new(0)).unwrap();
    let hit = single.page_at_point(DocPoint::new(p0.rect.x + 10.0, p0.rect.y + 20.0));
    assert_eq!(hit.unwrap().0, PageIndex::new(0));

    let spread_sizes = vec![PageSize::new(600.0, 800.0); 5];
    let spread = LayoutEngine::build(&spread_sizes, LayoutMode::TwoPageSpread, cfg);
    assert_eq!(spread.page(PageIndex::new(0)).unwrap().rect.y, spread.page(PageIndex::new(1)).unwrap().rect.y);
    assert!(spread.page(PageIndex::new(2)).unwrap().rect.y > spread.page(PageIndex::new(0)).unwrap().rect.bottom());

    let cover = LayoutEngine::build(&spread_sizes, LayoutMode::TwoPageCover, cfg);
    assert_eq!(cover.page(PageIndex::new(1)).unwrap().rect.y, cover.page(PageIndex::new(2)).unwrap().rect.y);
    assert!(cover.page(PageIndex::new(1)).unwrap().rect.y > cover.page(PageIndex::new(0)).unwrap().rect.bottom());
}

#[test]
fn zoom_at_cursor_invariant() {
    let sizes = vec![PageSize::new(612.0, 792.0); 3];
    let layout = LayoutEngine::build(&sizes, LayoutMode::ContinuousSingle, LayoutConfig::default());
    let mut vp = ViewportState::default();
    vp.viewport_width = 1200.0;
    vp.viewport_height = 800.0;
    vp.zoom = 1.5;
    vp.scroll_x = 0.0;
    vp.scroll_y = 400.0;
    vp.clamp_scroll(&layout);

    let cursor = ViewportPoint::new(420.0, 310.0);
    let before = vp.screen_to_doc(cursor);
    vp.zoom_at_screen_point(2.0, cursor, &layout);
    let after = vp.screen_to_doc(cursor);

    // Within clamping bounds, doc point under cursor stays identical.
    assert!((before.x - after.x).abs() < 0.01 || vp.scroll_x == 0.0);
    assert!((before.y - after.y).abs() < 0.01);
}

#[test]
fn zoom_bucket_and_tile_coverage() {
    let b1 = ZoomBucket::from_scale(1.0);
    assert!((b1.scale() - 1.0).abs() < 1e-4);
    let b2 = ZoomBucket::from_scale(2.0);
    assert!((b2.scale() - 2.0).abs() < 1e-4);

    let sizes = vec![PageSize::new(612.0, 792.0)];
    let layout = LayoutEngine::build(&sizes, LayoutMode::ContinuousSingle, LayoutConfig::default());
    let vp_doc = DocRect::new(0.0, 0.0, 700.0, 900.0);
    let tiles = plan_tiles(
        DocumentId(1),
        &layout,
        vp_doc,
        1.0,
        2.0,
        PageRotation::Deg0,
        0.0,
    );

    // At 2.0x effective scale: 612*2=1224px (3 cols), 792*2=1584px (4 rows) => 12 tiles.
    assert_eq!(tiles.len(), 12);
    assert!(tiles.iter().all(|t| t.pixel_size.width <= TILE_SIZE_PX && t.pixel_size.height <= TILE_SIZE_PX));
    let total_area_pt: f32 = tiles.iter().map(|t| t.page_clip_pt.width * t.page_clip_pt.height).sum();
    let page_area_pt = 612.0 * 792.0;
    assert!((total_area_pt - page_area_pt).abs() < 1.0);
}

#[test]
fn text_selection_coalesces_line_rects() {
    let chars = vec![
        TextChar::simple('H', PageRect::new(10.0, 20.0, 8.0, 12.0)),
        TextChar::simple('i', PageRect::new(18.0, 20.0, 4.0, 12.0)),
        TextChar::simple('\n', PageRect::new(22.0, 20.0, 0.0, 0.0)),
        TextChar::simple('B', PageRect::new(10.0, 38.0, 8.0, 12.0)),
        TextChar::simple('y', PageRect::new(18.0, 38.0, 7.0, 12.0)),
    ];
    let pt = PageText::from_chars(chars);
    assert_eq!(pt.slice_text(0, 5), "Hi\nBy");
    let rects = pt.selection_rects(0, 5);
    assert_eq!(rects.len(), 2);
    assert!((rects[0].width - 12.0).abs() < 1e-4);
    assert!((rects[1].width - 15.0).abs() < 1e-4);
}

#[test]
fn text_structure_multicolumn_dehyphen_ligatures_and_headings() {
    let push_word = |out: &mut Vec<TextChar>, s: &str, x0: f32, y: f32, fs: f32, bold: bool| {
        let mut x = x0;
        for ch in s.chars() {
            out.push(TextChar {
                ch,
                rect: PageRect::new(x, y, fs * 0.5, fs),
                font_size: fs,
                font_weight: if bold { 700 } else { 400 },
                is_hyphen: ch == '-',
                is_generated: false,
            });
            x += fs * 0.5;
        }
    };

    let mut chars = Vec::new();
    // Prominent heading
    push_word(&mut chars, "Overview", 50.0, 40.0, 20.0, true);
    chars.push(TextChar::simple('\n', PageRect::new(130.0, 40.0, 0.0, 0.0)));
    // Soft-hyphenated wrapped paragraph with ligature
    push_word(&mut chars, "work\u{FB02}ow archi-", 50.0, 80.0, 11.0, false);
    chars.push(TextChar::simple('\n', PageRect::new(180.0, 80.0, 0.0, 0.0)));
    push_word(&mut chars, "tecture notes", 50.0, 95.0, 11.0, false);
    // Second column on the same Y baseline with a large horizontal gap
    push_word(&mut chars, "Sidebar", 350.0, 80.0, 11.0, false);

    let pt = PageText::from_chars(chars);
    let headings = pt.detected_headings(PageIndex::new(0));
    assert_eq!(headings.len(), 1);
    assert_eq!(headings[0].title, "Overview");
    assert!(pt.lines().len() >= 4, "expected column split, got {} lines", pt.lines().len());

    let clean = pt.clean_text(0, pt.chars.len());
    assert!(clean.contains("workflow architecture notes"), "clean={clean:?}");

    let (ws, we) = pt.word_range_at(2);
    assert_eq!(pt.raw_text(ws, we), "Overview");
    assert_eq!(pt.word_count(), 5);
}

#[test]
fn rotation_swaps_layout_dimensions_and_detects_paper_size() {
    let letter = PageSize::new(612.0, 792.0);
    assert_eq!(paper_size_name(letter), Some("US Letter"));
    assert_eq!(paper_size_name(PageSize::new(595.0, 842.0)), Some("A4"));

    let rotated = LayoutEngine::build_with_rotation(
        &[letter],
        LayoutMode::ContinuousSingle,
        PageRotation::Deg90,
        LayoutConfig::default(),
    );
    let p = rotated.page(PageIndex::new(0)).unwrap();
    assert!((p.size_pt.width_pt - 792.0).abs() < 0.01);
    assert!((p.size_pt.height_pt - 612.0).abs() < 0.01);
}

#[test]
fn viewport_insets_allow_toolbar_and_hud_clearance() {
    let sizes = vec![PageSize::new(612.0, 792.0); 3];
    let layout = LayoutEngine::build(&sizes, LayoutMode::ContinuousSingle, LayoutConfig::default());
    let mut vp = ViewportState::default();
    vp.viewport_width = 1000.0;
    vp.viewport_height = 700.0;
    vp.zoom = 1.0;
    vp.top_inset_pt = 56.0;
    vp.bottom_inset_pt = 72.0;

    vp.jump_to_page(PageIndex::new(0), &layout, false);
    assert!((vp.scroll_y - (-56.0)).abs() < 0.01);

    vp.scroll_by(0.0, 100_000.0, &layout);
    let expected_max = layout.total_height() - vp.viewport_height + 72.0;
    assert!((vp.scroll_y - expected_max).abs() < 0.01);
}

#[test]
fn annotation_store_crud_hit_test_and_markdown() {
    let mut store = AnnotationStore::default();
    let id1 = store.add(
        PageIndex::new(2),
        vec![PageRect::new(10.0, 20.0, 100.0, 14.0)],
        "Entropy measures disorder.".to_string(),
        "Remember for chapter 3.".to_string(),
        HighlightColor::Yellow,
        100,
    );
    let id2 = store.add(
        PageIndex::new(0),
        vec![PageRect::new(20.0, 50.0, 80.0, 12.0)],
        "Key premise".to_string(),
        String::new(),
        HighlightColor::Blue,
        101,
    );
    assert_eq!(store.len(), 2);
    assert!(store.hit_test(PageIndex::new(2), PagePoint::new(40.0, 25.0)).is_some());
    assert!(store.hit_test(PageIndex::new(2), PagePoint::new(300.0, 300.0)).is_none());

    store.update_color(id1, HighlightColor::Green);
    store.update_note(id2, "Added later".to_string());

    let sorted = store.all_sorted();
    assert_eq!(sorted[0].page, PageIndex::new(0));
    assert_eq!(sorted[1].color, HighlightColor::Green);

    let md = store.export_markdown("Physics Notes", &[PageIndex::new(0), PageIndex::new(2)]);
    assert!(md.contains("# Physics Notes"));
    assert!(md.contains("Bookmarked pages: 1, 3"));
    assert!(md.contains("## Page 1"));
    assert!(md.contains("> Entropy measures disorder."));
    assert!(md.contains("Remember for chapter 3."));

    assert!(store.remove(id2));
    assert_eq!(store.len(), 1);
}

fn single_page_view(count: usize, zoom: f32) -> (LayoutEngine, ViewportState) {
    let sizes = vec![PageSize::new(612.0, 792.0); count];
    let layout = LayoutEngine::build(&sizes, LayoutMode::SinglePage, LayoutConfig::default());
    let mut vp = ViewportState::default();
    vp.layout_mode = LayoutMode::SinglePage;
    vp.viewport_width = 1000.0;
    vp.viewport_height = 700.0;
    vp.top_inset_pt = 56.0;
    vp.bottom_inset_pt = 72.0;
    vp.zoom = zoom;
    vp.jump_to_page(PageIndex::new(0), &layout, false);
    (layout, vp)
}

#[test]
fn single_page_mode_shows_exactly_one_page_at_any_zoom_and_scroll() {
    for zoom in [0.1, 0.5, 0.65, 1.0, 1.54, 6.0] {
        let (layout, mut vp) = single_page_view(5, zoom);
        for page in 0..5 {
            let page = PageIndex::new(page);
            vp.jump_to_page(page, &layout, false);
            for dy in [0.0, 100.0, 1.0e6, -300.0, -1.0e6] {
                vp.scroll_by(0.0, dy, &layout);
                let vis = layout.visible_pages(vp.visible_doc_rect());
                assert_eq!(vis, page.as_usize()..page.as_usize() + 1, "zoom {zoom} dy {dy}");
                assert_eq!(layout.active_page(vp.visible_doc_rect()), Some(page));
            }
        }
    }
}

#[test]
fn single_page_steps_turn_pages_only_at_the_edge() {
    let (layout, mut vp) = single_page_view(2, 1.54);
    let page = |vp: &ViewportState| layout.active_page(vp.visible_doc_rect()).unwrap().0;
    let top = vp.scroll_y;
    vp.step_by(500.0, &layout);
    assert_eq!(page(&vp), 0);
    vp.step_by(5000.0, &layout);
    let bottom = vp.scroll_y;
    assert_eq!(page(&vp), 0);
    vp.step_by(500.0, &layout);
    assert_eq!(page(&vp), 1);
    let apart = layout.pages()[1].rect.y - layout.pages()[0].rect.y;
    assert!((vp.scroll_y - top - apart * 1.54).abs() < 0.1, "starts at the top");
    vp.step_by(-500.0, &layout);
    assert_eq!(page(&vp), 0);
    assert!((vp.scroll_y - bottom).abs() < 0.1, "comes back at the bottom");
    vp.jump_to_page(PageIndex::new(1), &layout, false);
    vp.step_by(5000.0, &layout);
    vp.step_by(500.0, &layout);
    assert_eq!(page(&vp), 1, "stays on the last page");
}

#[test]
fn a_trackpad_gesture_turns_one_page_and_its_glide_none() {
    let (layout, mut vp) = single_page_view(5, 0.5);
    let page = |vp: &ViewportState| layout.active_page(vp.visible_doc_rect()).unwrap().0;
    let mut t = PageTurner::default();
    t.scroll(&mut vp, (0.0, 5.0), ScrollPhase::Began, 10.0, &layout);
    t.scroll(&mut vp, (0.0, 10.0), ScrollPhase::Moving, 10.0, &layout);
    assert_eq!(page(&vp), 0, "a nudge does nothing");
    for _ in 0..40 {
        t.scroll(&mut vp, (0.0, 30.0), ScrollPhase::Moving, 10.1, &layout);
    }
    for _ in 0..40 {
        t.scroll(&mut vp, (0.0, 30.0), ScrollPhase::Momentum, 10.2, &layout);
    }
    assert_eq!(page(&vp), 1);
    t.scroll(&mut vp, (0.0, -30.0), ScrollPhase::Began, 11.0, &layout);
    t.scroll(&mut vp, (0.0, -30.0), ScrollPhase::Moving, 11.0, &layout);
    assert_eq!(page(&vp), 0);

    // Two wheel notches turn a page, but not again straight away.
    let mut t = PageTurner::default();
    for i in 0..6 {
        t.scroll(&mut vp, (0.0, 24.0), ScrollPhase::Wheel, i as f64 * 0.01, &layout);
    }
    assert_eq!(page(&vp), 1);
}

#[test]
fn switching_to_two_pages_shows_both_whole_and_switching_back_restores_the_fit() {
    let sizes = vec![PageSize::new(595.0, 842.0); 5];
    let build = |mode| LayoutEngine::build(&sizes, mode, LayoutConfig::default());
    let one = build(LayoutMode::ContinuousSingle);
    let two = build(LayoutMode::TwoPageSpread);
    let mut vp = ViewportState::default();
    vp.viewport_width = 990.0;
    vp.viewport_height = 820.0;
    vp.top_inset_pt = 56.0;
    vp.bottom_inset_pt = 72.0;
    vp.fit_width(&one);
    let fitted = vp.zoom;
    vp.jump_to_page(PageIndex::new(3), &one, false);

    vp.change_layout(&one, &two);
    let left = vp.doc_rect_to_screen(two.page(PageIndex::new(2)).unwrap().rect);
    let right = vp.doc_rect_to_screen(two.page(PageIndex::new(3)).unwrap().rect);
    assert!(left[0] >= 0.0 && right[0] + right[2] <= vp.viewport_width);
    assert!(left[1] >= vp.top_inset_pt, "top of the page clears the toolbar");
    assert_eq!(vp.active_page(&two), Some(PageIndex::new(3)), "stays on the right-hand page");

    vp.fit_page(&two);
    for p in [2, 3] {
        let [x, y, w, h] = vp.doc_rect_to_screen(two.page(PageIndex::new(p)).unwrap().rect);
        assert!(x >= 0.0 && x + w <= vp.viewport_width);
        assert!(y >= 0.0 && y + h <= vp.viewport_height);
    }

    vp.fit_width(&two);
    vp.change_layout(&two, &one);
    assert!((vp.zoom - fitted).abs() < 0.01);
    assert_eq!(vp.active_page(&one), Some(PageIndex::new(3)));
}

#[test]
fn next_and_previous_move_by_a_whole_row() {
    let sizes = vec![PageSize::new(595.0, 842.0); 5];
    let next = |mode, from, forward| {
        let layout = LayoutEngine::build(&sizes, mode, LayoutConfig::default());
        layout.adjacent_row(PageIndex::new(from), forward).map(|p| p.0)
    };
    let spread = LayoutMode::TwoPageSpread;
    assert_eq!(next(spread, 0, true), Some(2));
    assert_eq!(next(spread, 1, true), Some(2));
    assert_eq!(next(spread, 3, false), Some(0));
    assert_eq!(next(spread, 4, true), None);
    let cover = LayoutMode::TwoPageCover;
    assert_eq!(next(cover, 0, true), Some(1));
    assert_eq!(next(cover, 2, true), Some(3));
    assert_eq!(next(cover, 1, false), Some(0));
    assert_eq!(next(LayoutMode::ContinuousSingle, 1, true), Some(2));
    assert_eq!(next(LayoutMode::ContinuousSingle, 0, false), None);
}

#[test]
fn zoom_stops_where_the_page_has_nothing_more_to_show() {
    let layout = LayoutEngine::build(
        &[PageSize::new(612.0, 792.0); 3],
        LayoutMode::ContinuousSingle,
        LayoutConfig::default(),
    );
    let mut vp = ViewportState::default();
    let far = 1000.0;

    // Text and drawings can go far in, and out to half the size that fits the window.
    vp.set_zoom_centered(far, &layout);
    assert_eq!(vp.zoom, 16.0);
    assert!(!vp.can_zoom_in(&layout) && vp.can_zoom_out(&layout));
    vp.fit_page(&layout);
    let fit = vp.zoom;
    vp.set_zoom_centered(0.0, &layout);
    assert!((vp.zoom - fit * 0.5).abs() < 0.01, "{} vs {fit}", vp.zoom);
    assert!(vp.can_zoom_in(&layout) && !vp.can_zoom_out(&layout));

    // A 200 dpi scan stops soon after its own pixels are visible, a coarse one at 400%.
    vp.set_image_resolution(Some(200.0 / 72.0));
    vp.set_zoom_centered(far, &layout);
    assert!((vp.zoom - 5.56).abs() < 0.01);
    vp.set_image_resolution(Some(0.5));
    // Arriving there already closer in changes nothing until zooming out.
    vp.set_zoom_centered(far, &layout);
    assert!((vp.zoom - 5.56).abs() < 0.01);
    vp.set_zoom_centered(1.0, &layout);
    vp.set_zoom_centered(far, &layout);
    assert_eq!(vp.zoom, 4.0);
}

#[test]
fn zooming_stays_on_the_page_in_the_middle_of_the_window() {
    let layout = LayoutEngine::build(
        &[PageSize::new(595.0, 794.0); 14],
        LayoutMode::ContinuousSingle,
        LayoutConfig::default(),
    );
    let mut vp = ViewportState::default();
    vp.jump_to_page(PageIndex::new(8), &layout, false);
    for _ in 0..20 {
        vp.set_zoom_centered(vp.zoom * 1.25, &layout);
    }
    assert_eq!(vp.active_page(&layout), Some(PageIndex::new(8)));
}

#[test]
fn a_fitted_page_follows_the_window_and_a_chosen_zoom_does_not() {
    let sizes = vec![PageSize::new(595.0, 842.0); 5];
    let layout = LayoutEngine::build(&sizes, LayoutMode::ContinuousSingle, LayoutConfig::default());
    let mut vp = ViewportState::default();
    vp.resize(990.0, 820.0, &layout);
    vp.top_inset_pt = 56.0;
    vp.fit_width(&layout);
    vp.jump_to_page(PageIndex::new(2), &layout, false);
    let top = |vp: &ViewportState| (vp.scroll_y + vp.top_inset_pt) / vp.zoom;
    let before = top(&vp);
    for (w, h) in [(1700.0, 1000.0), (700.0, 500.0), (2300.0, 1300.0)] {
        vp.resize(w, h, &layout);
        assert!((vp.zoom * layout.total_width() - w).abs() < 0.5, "fills {w}");
        assert!((top(&vp) - before).abs() < 0.1, "stays at the same line");
    }

    vp.fit_page(&layout);
    vp.resize(1200.0, 700.0, &layout);
    let [x, y, w, h] = vp.doc_rect_to_screen(layout.page(PageIndex::new(2)).unwrap().rect);
    assert!(x >= 0.0 && x + w <= 1200.0 && y >= 56.0 - 0.5 && y + h <= 700.5, "{y} {h}");

    vp.set_zoom_centered(1.3, &layout);
    vp.resize(900.0, 900.0, &layout);
    assert_eq!(vp.zoom, 1.3);
}

#[test]
fn page_edges_are_on_whole_pixels_and_all_gaps_look_the_same() {
    let sizes = vec![PageSize::new(612.0, 792.0); 6];
    let layout = LayoutEngine::build(&sizes, LayoutMode::ContinuousSingle, LayoutConfig::default());
    for scale in [1.0, 2.0] {
        let mut vp = ViewportState::default();
        vp.backing_scale = scale;
        vp.zoom = 1.537;
        vp.scroll_by(0.0, 333.3, &layout);
        let rects: Vec<[f32; 4]> = layout.pages().iter().map(|p| vp.doc_rect_to_pixels(p.rect)).collect();
        let whole = |v: f32| (v * scale - (v * scale).round()).abs() < 0.01;
        assert!(rects.iter().flatten().all(|v| whole(*v)));
        for w in rects.windows(2) {
            let gap = (w[1][1] - w[0][1] - w[0][3]) * scale;
            assert!((gap - 15.37 * scale).abs() <= 1.0, "{gap}");
        }
    }
}
