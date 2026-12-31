//! Turns pages into a Word document that can be edited like one that was written there: text
//! flows in paragraphs, and lists, tables, footnotes and page headers are real ones.
//!
//! A PDF only says where each letter is. `read` finds lines, tables and pictures on a page,
//! `layout` puts them in reading order and makes paragraphs, and `write` makes the file.

mod layout;
mod loose;
mod read;
#[cfg(test)]
mod tests;
mod write;

use crate::document::{LinkTarget, OutlineItem, PageSize};
use crate::geometry::PageRect;
use crate::table_export::ExtractedTable;

pub use read::{area_of_picture, picture_areas};
pub(crate) use write::simple_document;
pub use write::{encode_png, part_of};

/// A letter as it stands on its page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    pub ch: char,
    pub rect: PageRect,
    /// Where the line it stands on is, from the top of the page.
    pub base: f32,
    pub size: f32,
    /// Its place in `WordPage::faces`.
    pub face: u16,
    /// It does not stand upright.
    pub turned: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Face {
    /// As named in the PDF.
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    pub serif: bool,
    pub color: [u8; 3],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ShapeKind {
    Image,
    /// A straight line, level or upright.
    Line,
    /// A rectangle with sides that are level and upright.
    Box,
    Drawing,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub kind: ShapeKind,
    pub rect: PageRect,
    pub fill: Option<[u8; 3]>,
    pub stroked: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub area: PageRect,
    pub data: Vec<u8>,
    pub is_jpeg: bool,
}

/// How the user marked text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TextMark {
    Highlight([u8; 3]),
    Underline,
    Strike,
}

#[derive(Debug, Clone, Default)]
pub struct WordPage {
    pub size: PageSize,
    pub glyphs: Vec<Glyph>,
    pub faces: Vec<Face>,
    pub shapes: Vec<Shape>,
    pub links: Vec<(PageRect, LinkTarget)>,
    pub marks: Vec<(PageRect, TextMark)>,
    pub pictures: Vec<Picture>,
    /// Its text was recognized in a picture, so sizes are not exact.
    pub scanned: bool,
}

/// Make a Word document out of `pages`.
pub fn build_word(title: &str, author: Option<&str>, pages: Vec<WordPage>, outline: &[OutlineItem]) -> Vec<u8> {
    write::write(title, author.unwrap_or(""), &layout::compose(pages, outline))
}

/// The text of `pages` in reading order, with a blank line between paragraphs.
pub fn build_plain_text(pages: Vec<WordPage>) -> String {
    write::plain_text(&layout::compose(pages, &[]))
}

/// The tables on a page. Boxes around text and lists of values in one line are not tables.
pub fn tables_on(mut page: WordPage) -> Vec<ExtractedTable> {
    let picture = |area| Picture { area, data: Vec::new(), is_jpeg: false };
    page.pictures = picture_areas(&page).into_iter().map(picture).collect();
    let doc = layout::compose(vec![page], &[]);
    let tables = doc.sections.into_iter().flat_map(|s| s.blocks).filter_map(|b| if let Block::Table(t) = b { Some(t) } else { None });
    tables.filter(|t| t.rows.len() > 1 && t.widths.len() > 1).map(|t| ExtractedTable { bounds: t.area, rows: layout::cells_of(&t) }).collect()
}

/// A paragraph as it is read on a page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageParagraph {
    pub text: String,
    pub areas: Vec<PageRect>,
    pub heading: bool,
    /// It is a row of cells or words set in columns.
    pub in_table: bool,
    /// Words by themselves, found where no paragraph is. What is `in_table` comes once more in
    /// these, each cell in its place.
    pub loose: bool,
    pub print: Print,
}

/// How a paragraph is printed, to put other words in its place.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Print {
    /// The name of the font on a computer. It may not be there.
    pub font: String,
    pub serif: bool,
    pub bold: bool,
    pub italic: bool,
    pub size: f32,
    /// From one line to the next.
    pub leading: f32,
    pub first_indent: f32,
    pub centered: bool,
    pub color: [u8; 3],
    /// Where the first line stands, from the top of the page. 0 if that is not known.
    pub base: f32,
    /// The space it has for longer words, if that is known.
    pub room: Option<PageRect>,
}

impl Print {
    /// As most of the letters are.
    fn of(p: &Paragraph, serifs: &std::collections::HashMap<String, bool>) -> Self {
        let mut looks: Vec<(&Look, usize)> = Vec::new();
        for run in &p.runs {
            let Inline::Text(text) = &run.what else { continue };
            let count = text.chars().filter(|c| !c.is_whitespace()).count();
            let same = |l: &Look| (&l.font, l.bold, l.italic, l.color) == (&run.look.font, run.look.bold, run.look.italic, run.look.color);
            match looks.iter_mut().find(|l| same(l.0)) {
                Some(l) => l.1 += count,
                None => looks.push((&run.look, count)),
            }
        }
        let Some((look, _)) = looks.into_iter().max_by_key(|l| l.1) else { return Self::default() };
        let size = if p.size > 0.0 { p.size } else { look.size };
        Self {
            font: write::font_name(look, ""),
            serif: serifs.get(&look.font).copied().unwrap_or_default(),
            bold: look.bold,
            italic: look.italic,
            size,
            leading: if p.leading > 0.0 { p.leading } else { size * 1.2 },
            first_indent: p.first_indent.max(0.0),
            centered: p.align == Align::Center,
            color: look.color,
            base: p.base,
            room: None,
        }
    }
}

/// Areas right below each other as one, without the small gap between them.
fn joined(areas: &[PageRect], leading: f32) -> Vec<PageRect> {
    let mut out: Vec<PageRect> = Vec::new();
    for a in areas {
        match out.last_mut() {
            Some(l) if (-2.0..leading.max(4.0) * 0.8).contains(&(a.y - l.bottom())) && a.x < l.right() && l.x < a.right() => {
                let (x, right) = (l.x.min(a.x), l.right().max(a.right()));
                *l = PageRect::new(x, l.y, right - x, a.bottom().max(l.bottom()) - l.y);
            }
            _ => out.push(*a),
        }
    }
    out
}

/// The paragraphs on a page in reading order, and then all other words. A row of a table counts
/// as one. Formulas, code and what is only numbers are left out.
pub fn paragraphs_on(mut page: WordPage) -> Vec<PageParagraph> {
    let picture = |area| Picture { area, data: Vec::new(), is_jpeg: false };
    page.pictures = picture_areas(&page).into_iter().map(picture).collect();
    let serifs = page.faces.iter().map(|f| (f.font.clone(), f.serif)).collect();
    let doc = layout::compose(vec![page.clone()], &[]);
    let mut out: Vec<PageParagraph> = Vec::new();
    let mut add = |text: String, areas: Vec<PageRect>, heading: bool, in_table: bool, print: Print| {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let has_words = text.split(|c: char| !c.is_alphabetic()).any(|w| w.chars().count() > 2 || w.chars().any(|c| c as u32 > 0x2E7F));
        if has_words {
            out.push(PageParagraph { text, areas, heading, in_table, loose: false, print });
        }
    };
    for block in doc.sections.into_iter().flat_map(|s| s.blocks) {
        match block {
            Block::Paragraph(p) if !p.runs.iter().all(|r| r.look.mono) => {
                // Words that stand far apart in a line, like the heads of a table without lines.
                let in_columns = p.runs.iter().any(|r| r.what == Inline::Tab);
                let mark = match (&p.list, &p.marker) {
                    (Some(_), Some(Marker::Number { counting: Counting::Digits, value, before, after })) => format!("{before}{value}{after} "),
                    (Some(_), _) => "• ".to_string(),
                    _ => String::new(),
                };
                add(format!("{mark}{}", layout::text_of(&p)), joined(&p.areas, p.leading), p.role != Role::Body, in_columns, Print::of(&p, &serifs));
            }
            Block::Table(t) => {
                for row in layout::cells_of(&t) {
                    let cells: Vec<_> = row.into_iter().filter(|c| !c.is_empty()).collect();
                    add(cells.join(" · "), vec![t.area], false, true, Print::default());
                }
            }
            _ => {}
        }
    }
    for note in doc.notes {
        add(layout::text_of(&Paragraph { runs: note, ..Paragraph::default() }), Vec::new(), false, false, Print::default());
    }
    let taken: Vec<PageRect> = out.iter().filter(|p| !p.in_table).flat_map(|p| p.areas.clone()).collect();
    out.extend(loose::pieces(&page, &taken));
    out
}

/// How letters look. Runs of text with the same look are written together.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Look {
    pub font: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    pub underline: bool,
    pub strike: bool,
    /// 1 for raised letters, -1 for lowered ones.
    pub script: i8,
    pub color: [u8; 3],
    pub highlight: Option<[u8; 3]>,
    pub link: Option<LinkTarget>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Inline {
    Text(String),
    Tab,
    Break,
    /// Its number in `Document::notes`.
    Note(usize),
    PageNumber,
    PageCount,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Run {
    pub look: Look,
    pub what: Inline,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) enum Align {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) enum Role {
    #[default]
    Body,
    Title,
    /// From 1.
    Heading(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Counting {
    Digits,
    LowerLetters,
    UpperLetters,
    LowerRoman,
    UpperRoman,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Marker {
    Bullet(char),
    Number { counting: Counting, value: u32, before: String, after: String },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TabStop {
    pub at: f32,
    pub align: Align,
    pub dots: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Paragraph {
    pub runs: Vec<Run>,
    pub role: Role,
    pub align: Align,
    pub indent: f32,
    pub right_indent: f32,
    /// Added to `indent` in the first line. Below zero if that hangs out.
    pub first_indent: f32,
    pub space_before: f32,
    pub space_after: f32,
    /// From one line to the next.
    pub leading: f32,
    pub size: f32,
    pub marker: Option<Marker>,
    /// The list it belongs to, in `Document::lists`, and how deep it is in there.
    pub list: Option<(usize, u8)>,
    pub tabs: Vec<TabStop>,
    pub shade: Option<[u8; 3]>,
    pub line_below: bool,
    pub page_break: bool,
    pub right_to_left: bool,
    /// Where its first line stands, from the top of the page.
    pub base: f32,
    /// Where it is on its page, in each column that it goes through.
    pub areas: Vec<PageRect>,
    /// Pages that begin here, for links that lead to them.
    pub anchors: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cell {
    pub span: usize,
    /// How it goes on in the rows below, if at all.
    pub rows: RowSpan,
    pub blocks: Vec<Paragraph>,
    pub shade: Option<[u8; 3]>,
    /// Lines at the top, left, bottom and right.
    pub lines: [bool; 4],
    pub middle: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowSpan {
    One,
    First,
    Rest,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Table {
    /// Where it is on its page.
    pub area: PageRect,
    pub widths: Vec<f32>,
    pub rows: Vec<(f32, Vec<Cell>)>,
    pub indent: f32,
    pub centered: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Block {
    Paragraph(Paragraph),
    Table(Table),
    /// Its number in `Document::pictures`, and its size on the page.
    Picture { which: usize, width: f32, height: f32, paragraph: Paragraph },
    ColumnBreak,
}

/// Pages, or a part of one, with the same number of columns.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Section {
    pub blocks: Vec<Block>,
    pub size: PageSize,
    pub new_page: bool,
    pub margins: Margins,
    /// The width of each column and of the gap after it.
    pub columns: Vec<(f32, f32)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Margins {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub header: f32,
    pub footer: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Document {
    pub sections: Vec<Section>,
    pub pictures: Vec<Picture>,
    pub notes: Vec<Vec<Run>>,
    /// The kinds of markers in each list, by depth, with their indents.
    pub lists: Vec<Vec<ListLevel>>,
    pub header: Vec<Paragraph>,
    pub footer: Vec<Paragraph>,
    /// The first page has none of these.
    pub plain_first_page: bool,
    pub first_page_number: Option<i32>,
    pub body: Look,
    pub body_align: Align,
    pub body_leading: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ListLevel {
    pub marker: Marker,
    pub indent: f32,
    pub hanging: f32,
}
