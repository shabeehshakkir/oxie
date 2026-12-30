//! Which part of a page to show in the preview of a link that leads there.

use crate::cited::{Cited, cited_at, find_cited};
use crate::document::{PageSize, PageText};
use crate::PageIndex;
use crate::geometry::{PagePoint, PageRect};

/// A link within a document: where it is, and where it says it leads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub page: PageIndex,
    pub rect: PageRect,
    pub to: PageIndex,
    pub at: Option<PagePoint>,
}

/// What the words of a link mean: the page and the part of it to show. `None` if the words do
/// not say, or it is not near where the link leads.
pub fn meant_by(
    spot: &Spot,
    pages: &[PageSize],
    mut text_of: impl FnMut(PageIndex) -> Option<PageText>,
) -> Option<(PageIndex, PageRect)> {
    let cited = cited_at(&text_of(spot.page)?, spot.rect)?;
    let near = [Some(spot.to.0), spot.to.0.checked_add(1), spot.to.0.checked_sub(1)];
    let (page, size, text, found) = near.into_iter().flatten().find_map(|p| {
        let size = *pages.get(p as usize)?;
        let text = text_of(PageIndex::new(p))?;
        let found = find_cited(&cited, &text)?;
        Some((PageIndex::new(p), size, text, found))
    })?;
    let area = match cited {
        Cited::Work { .. } | Cited::Number(_) => {
            let column = preview_area(Some(PagePoint::new(found.x, found.y)), Some(&text), size);
            // Not the letters of the column before.
            let left = (found.x - MARGIN).max(0.0);
            let top = (found.y - 2.5).max(0.0);
            let height = (found.height + 5.0).clamp(24.0, 150.0).min(size.height_pt - top);
            PageRect::new(left, top, column.right().max(found.right()) - left, height)
        }
        Cited::Figure(_) | Cited::Table(_) => {
            // It is as wide as the page, unless the caption keeps to one half of it.
            let middle = size.width_pt * 0.5;
            let (x, width) = if found.right() < middle + 4.0 {
                (0.0, middle)
            } else if found.x > middle - 4.0 {
                (middle, middle)
            } else {
                (0.0, size.width_pt)
            };
            let (top, bottom) = if matches!(cited, Cited::Figure(_)) {
                // Captions are below figures, and links lead to the top of them.
                let bottom = found.bottom() + 14.0;
                let above = spot.at.filter(|_| spot.to == page).map(|p| p.y - 6.0);
                let top = above.filter(|y| (60.0..420.0).contains(&(bottom - y)));
                (top.unwrap_or(bottom - 260.0), bottom)
            } else {
                (found.y - 6.0, found.y + 240.0)
            };
            let top = top.max(0.0);
            PageRect::new(x, top, width, bottom.min(size.height_pt) - top)
        }
    };
    Some((page, area))
}

const MARGIN: f32 = 8.0;
/// Words on one line are closer than this, columns are further apart.
const COLUMN_GAP: f32 = 11.0;

/// The part of a page that begins at `at`: the column of text there, or the width of the page
/// if there is no text. Links do not always say where on the page they lead.
pub fn preview_area(at: Option<PagePoint>, text: Option<&PageText>, page: PageSize) -> PageRect {
    let (page_w, page_h) = (page.width_pt, page.height_pt);
    let y = at.map_or(0.0, |p| p.y).clamp(0.0, (page_h - 60.0).max(0.0));
    let from = at.map_or(0.0, |p| p.x).clamp(0.0, page_w);
    let mut letters: Vec<PageRect> = text
        .into_iter()
        .flat_map(|t| &t.chars)
        .filter(|c| !c.ch.is_whitespace() && c.rect.width > 0.0)
        .map(|c| c.rect)
        // Links often point a little to the right of where the text begins.
        .filter(|r| r.y + r.height > y && r.y < y + 110.0 && r.right() > from - 24.0)
        .collect();
    letters.sort_by(|a, b| a.x.total_cmp(&b.x));
    // The empty strip beside the column runs through all of its lines.
    let mut column: Option<(f32, f32)> = None;
    for r in letters {
        match &mut column {
            None => column = Some((r.x, r.right())),
            Some((_, right)) if r.x - *right < COLUMN_GAP => *right = right.max(r.right()),
            Some((left, right)) if *right - *left < 60.0 => {
                // The number of a reference stands apart from its text.
                *right = r.right();
            }
            Some(_) => break,
        }
    }
    let (left, right) = column.filter(|(l, r)| r - l >= 100.0).unwrap_or((0.0, page_w));
    let left = (left - MARGIN).max(0.0);
    let width = (right + MARGIN).min(page_w) - left;
    let top = (y - MARGIN).max(0.0);
    let height = (width * 0.5).clamp(110.0, 230.0).min(page_h - top);
    PageRect::new(left, top, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::TextChar;

    const LETTER: PageSize = PageSize { width_pt: 612.0, height_pt: 792.0 };

    fn line(chars: &mut Vec<TextChar>, from: f32, to: f32, y: f32) {
        let mut x = from;
        while x < to {
            chars.push(TextChar {
                ch: 'a',
                rect: PageRect::new(x, y, 5.0, 8.0),
                font_size: 8.0,
                font_weight: 400,
                is_hyphen: false,
                is_generated: false,
            });
            x += 6.0;
        }
    }

    #[test]
    fn only_the_column_of_the_reference_is_shown() {
        let mut chars = Vec::new();
        for i in 0..12 {
            line(&mut chars, 50.0, 290.0, 100.0 + i as f32 * 10.0);
            line(&mut chars, 320.0, 560.0, 100.0 + i as f32 * 10.0);
        }
        let text = PageText::from_chars(chars);
        let left = preview_area(Some(PagePoint::new(50.0, 100.0)), Some(&text), LETTER);
        assert!((40.0..50.0).contains(&left.x) && left.right() < 310.0, "{left:?}");
        let right = preview_area(Some(PagePoint::new(325.0, 120.0)), Some(&text), LETTER);
        assert!((310.0..320.0).contains(&right.x) && right.right() > 560.0, "{right:?}");
    }

    #[test]
    fn the_number_of_a_reference_belongs_to_it() {
        let mut chars = Vec::new();
        line(&mut chars, 60.0, 72.0, 200.0);
        for i in 0..4 {
            line(&mut chars, 90.0, 500.0, 200.0 + i as f32 * 10.0);
        }
        let area = preview_area(Some(PagePoint::new(60.0, 200.0)), Some(&PageText::from_chars(chars)), LETTER);
        assert!(area.x < 60.0 && area.right() > 495.0, "{area:?}");
    }

    #[test]
    fn it_stays_on_the_page() {
        for at in [None, Some(PagePoint::new(-5.0, 9000.0)), Some(PagePoint::new(700.0, 780.0))] {
            let a = preview_area(at, None, LETTER);
            assert!(a.x >= 0.0 && a.y >= 0.0 && a.right() <= 612.0 && a.bottom() <= 792.0, "{a:?}");
            assert!(a.width > 100.0 && a.height > 50.0, "{a:?}");
        }
    }
}
