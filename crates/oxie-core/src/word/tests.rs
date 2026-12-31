use super::*;

/// Pages written like on a typewriter: each letter is half as wide as it is high.
#[derive(Default)]
struct Sheet(WordPage);

impl Sheet {
    fn new() -> Self {
        let mut page = WordPage { size: PageSize { width_pt: 600.0, height_pt: 800.0 }, ..WordPage::default() };
        page.faces.push(Face { font: "Helvetica".into(), ..Face::default() });
        page.faces.push(Face { font: "Helvetica-Bold".into(), bold: true, ..Face::default() });
        page.faces.push(Face { font: "CMEX10".into(), ..Face::default() });
        Self(page)
    }

    fn put(&mut self, x: f32, base: f32, size: f32, face: u16, text: &str) -> &mut Self {
        for (i, ch) in text.chars().enumerate() {
            let rect = PageRect::new(x + i as f32 * size * 0.5, base - size * 0.8, size * 0.5, size);
            self.0.glyphs.push(Glyph { ch, rect, base, size, face, turned: false });
        }
        self
    }

    fn text(&mut self, x: f32, base: f32, text: &str) -> &mut Self {
        self.put(x, base, 10.0, 0, text)
    }

    fn shape(&mut self, kind: ShapeKind, x: f32, y: f32, width: f32, height: f32) -> &mut Self {
        self.0.shapes.push(Shape { kind, rect: PageRect::new(x, y, width, height), fill: None, stroked: true });
        self
    }
}

const LINE: &str = "Some words that go all the way over to the right side of a page, as they often do in a book";

fn body(pages: Vec<Sheet>) -> String {
    let docx = build_word("Test", None, pages.into_iter().map(|s| s.0).collect(), &[]);
    part_of(&docx, "word/document.xml").expect("document")
}

fn plain(pages: Vec<Sheet>) -> String {
    build_plain_text(pages.into_iter().map(|s| s.0).collect())
}

#[test]
fn lines_become_a_paragraph_and_split_words_are_whole_again() {
    let mut s = Sheet::new();
    s.text(72.0, 100.0, LINE).text(72.0, 114.0, "and here a word is in the middle of the line and one more is at the end which is infor\u{2}");
    s.text(72.0, 128.0, "mation.");
    let text = plain(vec![s]);
    assert!(text.contains("in a book and here a"), "{text}");
    assert!(text.contains("which is information."), "{text}");
    assert_eq!(text.lines().count(), 1, "{text}");
}

#[test]
fn raised_letters_stay_with_their_word() {
    let mut s = Sheet::new();
    s.text(72.0, 100.0, "Water is H").put(122.0, 102.5, 6.0, 0, "2").text(125.0, 100.0, "O and more of this line follows here");
    let xml = body(vec![s]);
    assert!(xml.contains("subscript"), "{xml}");
    assert_eq!(xml.matches("<w:p>").count(), 1, "{xml}");
}

#[test]
fn bullets_and_numbers_are_lists() {
    let mut s = Sheet::new();
    s.text(72.0, 100.0, LINE);
    for (i, t) in ["1. First thing", "2. Second thing", "3. Third thing"].iter().enumerate() {
        s.text(90.0, 130.0 + i as f32 * 14.0, t);
    }
    let docx = build_word("Test", None, vec![s.0], &[]);
    let xml = part_of(&docx, "word/document.xml").expect("document");
    assert_eq!(xml.matches("<w:numPr>").count(), 3, "{xml}");
    assert!(!xml.contains("2. Second"), "{xml}");
    assert!(part_of(&docx, "word/numbering.xml").expect("numbering").contains("%1."));
}

#[test]
fn columns_are_read_one_after_the_other() {
    let mut s = Sheet::new();
    for i in 0..12 {
        let y = 100.0 + i as f32 * 14.0;
        s.text(60.0, y, &format!("left {i} words that fill this column quite well"));
        s.text(320.0, y, &format!("right {i} words that fill this column quite well"));
    }
    let text = plain(vec![s]);
    assert!(text.find("left 11") < text.find("right 0"), "{text}");
}

#[test]
fn a_table_with_lines_is_a_table() {
    let mut s = Sheet::new();
    s.text(72.0, 80.0, LINE);
    for y in [100.0, 120.0, 140.0] {
        s.shape(ShapeKind::Line, 72.0, y, 200.0, 0.0);
    }
    for x in [72.0, 172.0, 272.0] {
        s.shape(ShapeKind::Line, x, 100.0, 0.0, 40.0);
    }
    s.text(80.0, 114.0, "Name").text(180.0, 114.0, "Age").text(80.0, 134.0, "Ann").text(180.0, 134.0, "41");
    let xml = body(vec![s]);
    assert_eq!(xml.matches("<w:tr>").count(), 2, "{xml}");
    assert_eq!(xml.matches("<w:tc>").count(), 4, "{xml}");
}

#[test]
fn repeated_lines_become_the_page_header_and_number() {
    let pages = (1..=4).map(|n| {
        let mut s = Sheet::new();
        s.text(72.0, 40.0, "My Report").text(290.0, 770.0, &n.to_string());
        for i in 0..30 {
            s.text(72.0, 100.0 + i as f32 * 14.0, LINE);
        }
        s.0
    });
    let docx = build_word("Test", None, pages.collect(), &[]);
    assert!(!part_of(&docx, "word/document.xml").expect("document").contains("My Report"));
    assert!(part_of(&docx, "word/header1.xml").expect("header").contains("My Report"));
    assert!(part_of(&docx, "word/footer1.xml").expect("footer").contains("PAGE"));
}

#[test]
fn numbered_lines_of_a_program_are_not_a_table() {
    let mut s = Sheet::new();
    s.0.faces.push(Face { font: "Courier".into(), mono: true, ..Face::default() });
    for (i, code) in ["def add(a, b):", "    c = a + b", "    return c", "print(add(1, 2))"].iter().enumerate() {
        let y = 100.0 + i as f32 * 12.0;
        s.put(72.0, y, 10.0, 0, &(i + 1).to_string()).put(100.0, y, 10.0, 3, code);
    }
    let xml = body(vec![s]);
    assert!(!xml.contains("<w:tbl>"), "{xml}");
    assert!(xml.contains("return c"), "{xml}");
}

#[test]
fn a_formula_of_several_lines_is_a_picture() {
    let mut s = Sheet::new();
    s.text(72.0, 80.0, LINE).put(200.0, 130.0, 10.0, 2, "[").text(210.0, 122.0, "1 0").text(210.0, 134.0, "0 1").put(232.0, 130.0, 10.0, 2, "]");
    s.text(72.0, 170.0, LINE);
    let areas = picture_areas(&s.0);
    assert_eq!(areas.len(), 1, "{areas:?}");
    assert!(areas[0].y > 100.0 && areas[0].bottom() < 150.0, "{areas:?}");
}

#[test]
fn text_printed_twice_is_there_once() {
    let mut s = Sheet::new();
    s.text(72.0, 100.0, "All of this is bookkeeping").text(72.4, 100.2, "All of this is bookkeeping");
    assert_eq!(plain(vec![s]).trim(), "All of this is bookkeeping");
}

#[test]
fn tables_can_be_copied_and_columns_of_text_are_not_tables() {
    let mut s = Sheet::new();
    for (i, row) in [["Car", "Floor", "Way"], ["One", "5", "Up"], ["Two", "17", "Down"], ["Three", "3", "Up"]].iter().enumerate() {
        for (c, t) in row.iter().enumerate() {
            s.text(80.0 + c as f32 * 120.0, 100.0 + i as f32 * 14.0, t);
        }
    }
    let tables = tables_on(s.0);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].rows[2], ["Two", "17", "Down"]);
    let mut s = Sheet::new();
    for i in 0..9 {
        let y = 100.0 + i as f32 * 14.0;
        s.text(60.0, y, "words that fill this left column quite well").text(290.0, y, "words that fill this other column as well");
    }
    assert!(tables_on(s.0).is_empty());
}

/// A label that is only partly in a chart was found again and again.
#[test]
fn labels_around_a_chart_are_each_taken_once() {
    let mut s = Sheet::new();
    s.shape(ShapeKind::Drawing, 100.0, 100.0, 200.0, 150.0).shape(ShapeKind::Drawing, 120.0, 120.0, 80.0, 60.0);
    s.shape(ShapeKind::Drawing, 150.0, 130.0, 80.0, 60.0).text(296.0, 180.0, "0.5").text(180.0, 262.0, "Time");
    s.0.glyphs[0].rect.width = f32::NAN;
    assert!(picture_areas(&s.0).len() <= 1);
}

#[test]
fn an_empty_page_still_makes_a_document() {
    assert!(body(vec![Sheet::new()]).contains("<w:sectPr"));
    assert!(!build_word("Test", None, Vec::new(), &[]).is_empty());
}

#[test]
fn a_page_is_read_by_the_paragraph_with_its_places() {
    let mut s = Sheet::new();
    s.put(72.0, 80.0, 16.0, 1, "A Heading").text(72.0, 110.0, LINE).text(72.0, 124.0, "and the end of it.");
    s.text(72.0, 160.0, "Another one that is short.").text(300.0, 780.0, "12");
    let all = paragraphs_on(s.0);
    let texts: Vec<_> = all.iter().map(|p| p.text.as_str()).collect();
    assert_eq!(texts, ["A Heading", &format!("{LINE} and the end of it."), "Another one that is short."]);
    let area = all[1].areas[0];
    assert!(area.y < 110.0 && area.bottom() > 120.0 && area.bottom() < 150.0, "{area:?}");
}

#[test]
fn parts_of_a_paragraph_are_one_area_unless_a_column_ends() {
    let r = PageRect::new;
    let parts = [r(50.0, 100.0, 200.0, 40.0), r(48.0, 141.5, 190.0, 30.0), r(300.0, 60.0, 200.0, 30.0)];
    assert_eq!(super::joined(&parts, 12.0), [r(48.0, 100.0, 202.0, 71.5), r(300.0, 60.0, 200.0, 30.0)]);
}

#[test]
fn words_outside_of_paragraphs_are_found_each_in_its_place() {
    let mut s = Sheet::new();
    for (i, y) in [100.0, 114.0, 128.0, 142.0].into_iter().enumerate() {
        s.text(72.0, y, ["Method", "Search", "Sorting", "Li et al. (2015)"][i]).text(250.0, y, ["Duration", "short", "very long", "12"][i]);
        s.text(420.0, y, ["Result", "good", "bad", "good"][i]);
    }
    s.text(72.0, 300.0, "Introduction . . . . . . . . . . . . . . . . . . 12");
    let all = paragraphs_on(s.0);
    let on_page: Vec<_> = all.iter().filter(|p| !p.in_table).collect();
    let texts: Vec<_> = on_page.iter().map(|p| p.text.as_str()).collect();
    for word in ["Method", "Duration", "Result", "Search", "short", "Sorting", "very long", "bad"] {
        assert_eq!(texts.iter().filter(|t| **t == word).count(), 1, "{word} in {texts:?}");
    }
    assert!(!texts.iter().any(|t| t.contains("2015")), "{texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("Introduction")), "{texts:?}");
    let duration = on_page.iter().find(|p| p.text == "Duration").unwrap();
    let room = duration.print.room.unwrap();
    assert!((duration.areas[0].x - 250.0).abs() < 2.0 && room.right() > duration.areas[0].right() + 20.0 && room.right() < 420.0, "{duration:?}");
}
