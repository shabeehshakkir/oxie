use oxie_core::{PageIndex, PageRect, PageText, TextChar};
use oxie_search::{DocumentSearchIndex, SearchOptions, search_index, search_index_detailed};

fn make_page_text(s: &str) -> PageText {
    let mut x = 0.0_f32;
    let mut y = 20.0_f32;
    let chars = s
        .chars()
        .map(|ch| {
            if ch == '\n' {
                x = 0.0;
                y += 14.0;
                return TextChar::simple('\n', PageRect::new(0.0, y, 0.0, 0.0));
            }
            let tc = TextChar {
                ch,
                rect: PageRect::new(x, y, 8.0, 12.0),
                font_size: 12.0,
                font_weight: 400,
                is_hyphen: ch == '-',
                is_generated: false,
            };
            x += 8.0;
            tc
        })
        .collect();
    PageText::from_chars(chars)
}

#[test]
fn search_modes_and_highlight_rects() {
    let mut index = DocumentSearchIndex::new(2);
    index.insert_page(PageIndex::new(0), make_page_text("Oxie views oxiebox PDFs"));
    index.insert_page(PageIndex::new(1), make_page_text("Another OXIE mention"));

    let ci = search_index(&index, "oxie", SearchOptions::default());
    assert_eq!(ci.len(), 3);
    assert_eq!(ci[0].page, PageIndex::new(0));
    assert_eq!(ci[2].page, PageIndex::new(1));
    assert!(!ci[0].rects.is_empty());

    let cs = search_index(
        &index,
        "Oxie",
        SearchOptions {
            case_sensitive: true,
            whole_word: false,
            regex: false,
        },
    );
    assert_eq!(cs.len(), 1);
    assert_eq!(cs[0].char_start, 0);
    assert_eq!(cs[0].char_end, 4);

    let ww = search_index(
        &index,
        "oxie",
        SearchOptions {
            case_sensitive: false,
            whole_word: true,
            regex: false,
        },
    );
    assert_eq!(ww.len(), 2);
}

#[test]
fn search_normalizes_ligatures_hyphens_and_supports_regex() {
    let mut index = DocumentSearchIndex::new(1);
    index.insert_page(
        PageIndex::new(0),
        make_page_text("Smooth work\u{FB02}ow and archi-\ntecture on page 42"),
    );

    let lig = search_index(&index, "workflow", SearchOptions::default());
    assert_eq!(lig.len(), 1);

    let hyph = search_index(&index, "architecture", SearchOptions::default());
    assert_eq!(hyph.len(), 1);
    assert_eq!(hyph[0].rects.len(), 2, "expected highlight rects across wrapped line");

    let rx = search_index_detailed(
        &index,
        r"page\s+\d+",
        SearchOptions {
            regex: true,
            ..Default::default()
        },
    );
    assert!(rx.error.is_none());
    assert_eq!(rx.matches.len(), 1);

    let bad_rx = search_index_detailed(
        &index,
        "[unclosed",
        SearchOptions {
            regex: true,
            ..Default::default()
        },
    );
    assert!(bad_rx.error.is_some());
    assert!(index.total_words() >= 6);
    assert_eq!(index.estimated_read_minutes(), 1);
}
