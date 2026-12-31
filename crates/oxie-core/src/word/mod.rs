//! Turns pages into a Word document that can be edited like one that was written there: text
//! flows in paragraphs, and lists, tables, footnotes and page headers are real ones.
//!
//! A PDF only says where each letter is. `read` finds lines, tables and pictures on a page,
//! `layout` puts them in reading order and makes paragraphs, and `write` makes the file.

mod layout;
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
#[derive(Debug, Clone, PartialEq)]
pub struct PageParagraph {
    pub text: String,
    pub areas: Vec<PageRect>,
    pub heading: bool,
    pub in_table: bool,
}

/// The paragraphs on a page in reading order. A row of a table counts as one. Formulas, code and
/// what is only numbers are left out.
pub fn paragraphs_on(mut page: WordPage) -> Vec<PageParagraph> {
    let picture = |area| Picture { area, data: Vec::new(), is_jpeg: false };
    page.pictures = picture_areas(&page).into_iter().map(picture).collect();
    let doc = layout::compose(vec![page], &[]);
    let mut out = Vec::new();
    let mut add = |text: String, areas: Vec<PageRect>, heading: bool, in_table: bool| {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let has_words = text.split(|c: char| !c.is_alphabetic()).any(|w| w.chars().count() > 2 || w.chars().any(|c| c as u32 > 0x2E7F));
        if has_words {
            out.push(PageParagraph { text, areas, heading, in_table });
        }
    };
    for block in doc.sections.into_iter().flat_map(|s| s.blocks) {
        match block {
            Block::Paragraph(p) if !p.runs.iter().all(|r| r.look.mono) => {
                let mark = if p.list.is_some() { "• " } else { "" };
                add(format!("{mark}{}", layout::text_of(&p)), p.areas.clone(), p.role != Role::Body, false);
            }
            Block::Table(t) => {
                for row in layout::cells_of(&t) {
                    let cells: Vec<_> = row.into_iter().filter(|c| !c.is_empty()).collect();
                    add(cells.join(" · "), vec![t.area], false, true);
                }
            }
            _ => {}
        }
    }
    for note in doc.notes {
        add(layout::text_of(&Paragraph { runs: note, ..Paragraph::default() }), Vec::new(), false, false);
    }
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
