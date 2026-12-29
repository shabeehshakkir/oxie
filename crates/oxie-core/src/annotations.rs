//! Highlight and study-note annotations designed to persist cleanly and export to Markdown.

use std::fmt::Write as _;

use crate::document::PageIndex;
use crate::engine::MarkupKind;
use crate::geometry::{PagePoint, PageRect};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum HighlightColor {
    #[default]
    Yellow = 0,
    Green = 1,
    Blue = 2,
    Pink = 3,
    Purple = 4,
}

impl HighlightColor {
    pub const ALL: [Self; 5] = [
        Self::Yellow,
        Self::Green,
        Self::Blue,
        Self::Pink,
        Self::Purple,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Pink => "Pink",
            Self::Purple => "Purple",
        }
    }

    /// Translucent overlay RGBA for Metal rendering.
    pub fn rgba(self) -> [f32; 4] {
        match self {
            Self::Yellow => [1.0, 0.88, 0.18, 0.36],
            Self::Green => [0.22, 0.82, 0.42, 0.30],
            Self::Blue => [0.16, 0.56, 1.0, 0.28],
            Self::Pink => [1.0, 0.36, 0.58, 0.30],
            Self::Purple => [0.64, 0.40, 0.96, 0.30],
        }
    }

    /// Solid accent RGBA for note-indicator strips and sidebar badges.
    pub fn accent_rgba(self) -> [f32; 4] {
        match self {
            Self::Yellow => [0.92, 0.68, 0.0, 0.95],
            Self::Green => [0.12, 0.68, 0.30, 0.95],
            Self::Blue => [0.0, 0.38, 1.0, 0.95],
            Self::Pink => [0.92, 0.22, 0.45, 0.95],
            Self::Purple => [0.52, 0.28, 0.88, 0.95],
        }
    }

    /// Solid sRGB color tuple for AppKit swatch buttons.
    pub fn swatch_rgb(self) -> (f64, f64, f64) {
        match self {
            Self::Yellow => (0.98, 0.80, 0.10),
            Self::Green => (0.20, 0.78, 0.38),
            Self::Blue => (0.14, 0.52, 1.0),
            Self::Pink => (0.96, 0.34, 0.56),
            Self::Purple => (0.62, 0.38, 0.94),
        }
    }

    /// The palette colour closest to an RGB value.
    pub fn nearest([r, g, b]: [u8; 3]) -> Self {
        let distance = |c: &Self| {
            let (cr, cg, cb) = c.swatch_rgb();
            [(r, cr), (g, cg), (b, cb)]
                .into_iter()
                .map(|(a, b)| (f64::from(a) - b * 255.0).powi(2))
                .sum::<f64>()
        };
        Self::ALL
            .into_iter()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .unwrap_or_default()
    }

    pub fn rgb(self) -> [u8; 3] {
        let (r, g, b) = self.swatch_rgb();
        [r, g, b].map(|v| (v * 255.0).round() as u8)
    }

    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Green,
            2 => Self::Blue,
            3 => Self::Pink,
            4 => Self::Purple,
            _ => Self::Yellow,
        }
    }
}

/// What a note in the PDF is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteKind {
    Markup(MarkupKind),
    /// A comment pinned to the page, without text under it.
    Comment,
}

impl NoteKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Markup(kind) => kind.label(),
            Self::Comment => "Comment",
        }
    }
}

/// A highlight, underline, strikeout or comment stored in the PDF itself.
#[derive(Debug, Clone, PartialEq)]
pub struct PageMarkup {
    pub kind: NoteKind,
    /// The annotation's own rectangle, which identifies it on its page.
    pub bounds: PageRect,
    pub rects: Vec<PageRect>,
    pub color: [u8; 3],
    pub note: String,
    /// The text it covers.
    pub quote: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StudyAnnotation {
    pub id: u64,
    pub page: PageIndex,
    pub rects: Vec<PageRect>,
    pub quote: String,
    pub note: String,
    pub color: HighlightColor,
    pub created_unix: u64,
}

#[derive(Debug, Default)]
pub struct AnnotationStore {
    next_id: u64,
    items: Vec<StudyAnnotation>,
}

impl AnnotationStore {
    pub fn from_items(items: Vec<StudyAnnotation>) -> Self {
        let next_id = items.iter().map(|a| a.id).max().unwrap_or(0) + 1;
        Self { next_id, items }
    }

    pub fn add(
        &mut self,
        page: PageIndex,
        rects: Vec<PageRect>,
        quote: String,
        note: String,
        color: HighlightColor,
        created_unix: u64,
    ) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        self.items.push(StudyAnnotation {
            id,
            page,
            rects,
            quote,
            note,
            color,
            created_unix,
        });
        id
    }

    pub fn get(&self, id: u64) -> Option<&StudyAnnotation> {
        self.items.iter().find(|a| a.id == id)
    }

    pub fn update_note(&mut self, id: u64, note: String) -> bool {
        if let Some(a) = self.items.iter_mut().find(|a| a.id == id) {
            a.note = note;
            true
        } else {
            false
        }
    }

    pub fn update_color(&mut self, id: u64, color: HighlightColor) -> bool {
        if let Some(a) = self.items.iter_mut().find(|a| a.id == id) {
            a.color = color;
            true
        } else {
            false
        }
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|a| a.id != id);
        self.items.len() < before
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn for_page(&self, page: PageIndex) -> impl Iterator<Item = &StudyAnnotation> {
        self.items.iter().filter(move |a| a.page == page)
    }

    pub fn hit_test(&self, page: PageIndex, pt: PagePoint) -> Option<&StudyAnnotation> {
        self.items
            .iter()
            .rev()
            .find(|a| a.page == page && a.rects.iter().any(|r| r.contains(pt)))
    }

    pub fn all_sorted(&self) -> Vec<StudyAnnotation> {
        let mut sorted = self.items.clone();
        sorted.sort_by_key(|a| (a.page.0, a.created_unix, a.id));
        sorted
    }

    /// Export highlights, study notes, and bookmarked pages as a clean Markdown study sheet.
    pub fn export_markdown(&self, doc_title: &str, bookmarks: &[PageIndex]) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "# {doc_title}\n");

        if !bookmarks.is_empty() {
            let pages = bookmarks
                .iter()
                .map(|p| (p.0 + 1).to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "Bookmarked pages: {pages}\n");
        }

        let sorted = self.all_sorted();
        if sorted.is_empty() {
            let _ = writeln!(out, "No highlights or notes saved yet.");
            return out;
        }

        let mut current_page: Option<u32> = None;
        for a in &sorted {
            if current_page != Some(a.page.0) {
                current_page = Some(a.page.0);
                let _ = writeln!(out, "## Page {}\n", a.page.0 + 1);
            }
            let _ = writeln!(out, "- **{}**", a.color.label());
            if !a.quote.trim().is_empty() {
                for line in a.quote.trim().lines() {
                    let _ = writeln!(out, "  > {line}");
                }
            }
            if !a.note.trim().is_empty() {
                let _ = writeln!(out, "\n  Note: {}", a.note.trim().replace('\n', "\n  "));
            }
            out.push('\n');
        }
        out
    }
}
