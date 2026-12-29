//! The notes list: highlights and comments kept in the PDF, plus notes older versions of Oxie
//! kept beside it.

use oxie_core::{
    AnnotationStore, DocumentCommand, HighlightColor, MarkupKind, NoteKind, PageIndex, PageMarkup, highlight_ink,
    PagePoint, PageRect, StudyAnnotation,
};

use crate::library_text;
use crate::state::DocumentTabState;

/// Identifies one note.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NoteRef {
    /// In the PDF, found by its kind and place on the page.
    Pdf { page: PageIndex, kind: NoteKind, bounds: PageRect },
    /// Kept beside the PDF by an older version.
    Stored(u64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct NoteItem {
    pub source: NoteRef,
    pub page: PageIndex,
    pub kind: NoteKind,
    pub rects: Vec<PageRect>,
    pub quote: String,
    pub note: String,
    pub color: [u8; 3],
}

impl NoteItem {
    fn from_markup(page: PageIndex, m: &PageMarkup) -> Self {
        Self {
            source: NoteRef::Pdf { page, kind: m.kind, bounds: m.bounds },
            page,
            kind: m.kind,
            rects: m.rects.clone(),
            quote: m.quote.clone(),
            note: m.note.clone(),
            color: m.color,
        }
    }

    /// The form in which the library lists it.
    pub fn for_library(&self) -> library_text::Note {
        library_text::Note {
            page: self.page.0,
            at: self.rects.first().map_or((0.0, 0.0), |r| (r.x, r.y)),
            kind: self.kind.label().to_string(),
            color: self.color,
            quote: self.quote.split_whitespace().collect::<Vec<_>>().join(" "),
            note: self.note.clone(),
        }
    }

    fn from_stored(a: &StudyAnnotation) -> Self {
        Self {
            source: NoteRef::Stored(a.id),
            page: a.page,
            kind: NoteKind::Markup(MarkupKind::Highlight),
            rects: a.rects.clone(),
            quote: a.quote.clone(),
            note: a.note.clone(),
            color: a.color.rgb(),
        }
    }
}

/// What a mark of this color is painted with. Highlights get a bright, full ink, which leaves the
/// text under it black.
pub fn markup_color(kind: NoteKind, rgb: [u8; 3]) -> [u8; 4] {
    let ([r, g, b], alpha) = match kind {
        NoteKind::Markup(MarkupKind::Highlight) => (highlight_ink(rgb), 255),
        _ => (rgb, 235),
    };
    [r, g, b, alpha]
}

fn same_place(stored: &StudyAnnotation, m: &PageMarkup) -> bool {
    matches!((stored.rects.first(), m.rects.first()), (Some(a), Some(b)) if a.is_close_to(*b, 2.0))
}

/// Notes on one page, from top to bottom.
pub fn merge_notes(page: PageIndex, markups: &[PageMarkup], stored: &[&StudyAnnotation]) -> Vec<NoteItem> {
    let mut items: Vec<NoteItem> = markups.iter().map(|m| NoteItem::from_markup(page, m)).collect();
    items.extend(
        stored
            .iter()
            .filter(|a| !markups.iter().any(|m| same_place(a, m)))
            .map(|a| NoteItem::from_stored(a)),
    );
    let place = |i: &NoteItem| i.rects.first().map_or((0.0, 0.0), |r| (r.y, r.x));
    items.sort_by(|a, b| {
        let (a, b) = (place(a), place(b));
        a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
    });
    items
}

impl DocumentTabState {
    /// Notes on one page, from top to bottom.
    pub fn page_notes(&self, page: PageIndex) -> Vec<NoteItem> {
        let markups = self.markups.get(&page).map_or(&[][..], Vec::as_slice);
        let stored: Vec<_> = self.annotations.for_page(page).collect();
        merge_notes(page, markups, &stored)
    }

    pub fn all_notes(&self) -> Vec<NoteItem> {
        (0..self.page_count()).flat_map(|p| self.page_notes(PageIndex::new(p))).collect()
    }

    pub fn note(&self, source: NoteRef) -> Option<NoteItem> {
        let page = match source {
            NoteRef::Pdf { page, .. } => page,
            NoteRef::Stored(id) => self.annotations.get(id)?.page,
        };
        self.page_notes(page).into_iter().find(|n| n.source == source)
    }

    pub fn note_at(&self, page: PageIndex, pt: PagePoint) -> Option<NoteItem> {
        self.page_notes(page)
            .into_iter()
            .rev()
            .find(|n| n.rects.iter().any(|r| r.contains(pt)))
    }

    /// Change a note's text or colour. Does nothing when both are already as asked.
    pub fn update_note(&mut self, source: NoteRef, text: &str, color: HighlightColor) {
        let Some(item) = self.note(source) else {
            return;
        };
        let text = text.trim();
        let recolor = HighlightColor::nearest(item.color) != color;
        if !recolor && item.note == text {
            return;
        }
        match source {
            NoteRef::Stored(id) => self.update_annotation(id, text.to_string(), color),
            NoteRef::Pdf { page, kind, bounds } => {
                let [r, g, b, alpha] = markup_color(kind, color.rgb());
                if let Some(m) = self.markup_mut(page, kind, bounds) {
                    m.note = text.to_string();
                    if recolor {
                        m.color = [r, g, b];
                    }
                }
                self.submit_command(DocumentCommand::UpdateMarkup {
                    page,
                    kind,
                    bounds,
                    color: recolor.then_some([r, g, b, alpha]),
                    note: text.to_string(),
                });
                self.bookmarks_dirty = true;
            }
        }
    }

    pub fn remove_note(&mut self, source: NoteRef) {
        let Some(item) = self.note(source) else {
            return;
        };
        match source {
            NoteRef::Stored(id) => self.remove_annotation(id),
            NoteRef::Pdf { page, kind, bounds } => {
                // An older version's copy of the same highlight would otherwise reappear.
                let copies: Vec<u64> = self
                    .annotations
                    .for_page(page)
                    .filter(|a| {
                        matches!((a.rects.first(), item.rects.first()),
                            (Some(a), Some(b)) if a.is_close_to(*b, 2.0))
                    })
                    .map(|a| a.id)
                    .collect();
                for id in copies {
                    self.remove_annotation(id);
                }
                if let Some(list) = self.markups.get_mut(&page) {
                    list.retain(|m| !(m.kind == kind && m.bounds == bounds));
                }
                self.submit_command(DocumentCommand::RemoveMarkup { page, kind, bounds });
                self.bookmarks_dirty = true;
            }
        }
    }

    fn markup_mut(
        &mut self,
        page: PageIndex,
        kind: NoteKind,
        bounds: PageRect,
    ) -> Option<&mut PageMarkup> {
        self.markups
            .get_mut(&page)?
            .iter_mut()
            .find(|m| m.kind == kind && m.bounds == bounds)
    }

    pub fn export_notes_markdown(&self) -> String {
        let notes = self
            .all_notes()
            .into_iter()
            .zip(1..)
            .map(|(n, id)| StudyAnnotation {
                id,
                page: n.page,
                rects: n.rects,
                quote: n.quote,
                note: n.note,
                color: HighlightColor::nearest(n.color),
                created_unix: 0,
            })
            .collect();
        AnnotationStore::from_items(notes).export_markdown(&self.title, &self.bookmarks)
    }

    /// What a bookmarked page is about: its first heading, or failing that its first line.
    pub fn page_title(&self, page: PageIndex) -> Option<String> {
        fn find(items: &[oxie_core::OutlineItem], page: PageIndex) -> Option<&str> {
            items.iter().find_map(|i| {
                if i.target_page == Some(page) {
                    Some(i.title.as_str())
                } else {
                    find(&i.children, page)
                }
            })
        }
        let tidy = |s: &str| {
            let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
            (s.chars().filter(|c| c.is_alphabetic()).count() >= 3).then_some(s)
        };
        if let Some(title) = find(&self.outline, page).and_then(tidy) {
            return Some(title);
        }
        let text = self.search_index.page_text(page)?;
        text.detected_headings(page)
            .iter()
            .find_map(|h| tidy(&h.title))
            .or_else(|| text.full_text.lines().find_map(tidy))
            .map(|t| t.chars().take(80).collect())
    }
}
