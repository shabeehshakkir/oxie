//! Finds the words on a page that belong to no paragraph: cells of tables, labels in figures,
//! footnotes and the like. Each piece keeps its own place.

use super::read::is_math_font;
use super::{Glyph, PageParagraph, Print, ShapeKind, WordPage, write};
use crate::geometry::PageRect;

/// Letters in one line without a wide gap between them.
struct Piece {
    text: String,
    rect: PageRect,
    base: f32,
    size: f32,
    face: u16,
    /// From the first line to the last, and how many lines there are.
    first_base: f32,
    lines: usize,
    centered: bool,
    /// It is long enough to be a line of running text.
    prose: bool,
}

/// What of the page is not in one of the areas `taken`.
pub(super) fn pieces(page: &WordPage, taken: &[PageRect]) -> Vec<PageParagraph> {
    let is_free = |g: &&Glyph| {
        let (x, y) = (g.rect.x + g.rect.width * 0.5, g.rect.y + g.rect.height * 0.5);
        !g.turned && !g.ch.is_whitespace() && !g.ch.is_control() && !taken.iter().any(|a| x >= a.x && x <= a.right() && y >= a.y && y <= a.bottom())
    };
    let mut free: Vec<&Glyph> = page.glyphs.iter().filter(is_free).collect();
    free.sort_by(|a, b| a.base.total_cmp(&b.base));
    let spaces: Vec<&Glyph> = page.glyphs.iter().filter(|g| !g.turned && matches!(g.ch, ' ' | '\u{A0}')).collect();
    let mut lines: Vec<Vec<&Glyph>> = Vec::new();
    for g in free {
        match lines.last_mut() {
            Some(l) if g.base - l[0].base <= g.size.max(l[0].size) * 0.3 => l.push(g),
            _ => lines.push(vec![g]),
        }
    }
    let mut found: Vec<Piece> = Vec::new();
    for mut line in lines {
        line.sort_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
        // The dots that lead to a page number are no words.
        let mut parts: Vec<Vec<&Glyph>> = vec![Vec::new()];
        for run in line.chunk_by(|a, b| (a.ch == '.') == (b.ch == '.')) {
            if run.len() > 2 && run[0].ch == '.' {
                parts.push(Vec::new());
            } else if let Some(part) = parts.last_mut() {
                part.extend(run);
            }
        }
        for part in parts.iter().filter(|p| !p.is_empty()).flat_map(|p| split(p)) {
            found.push(piece(part, &spaces));
        }
    }
    let mut all = join_lines(found, page);
    all.retain(|p| is_worth_it(p, page) && stands_alone(p, page));
    let areas: Vec<PageRect> = all.iter().map(|p| p.rect).collect();
    all.into_iter()
        .enumerate()
        .map(|(i, p)| {
            let face = page.faces.get(usize::from(p.face)).cloned().unwrap_or_default();
            let centered = p.centered || (p.lines == 1 && stands_in_the_middle(i, &areas));
            let print = Print {
                font: write::font_name(&super::Look { font: face.font.clone(), ..Default::default() }, ""),
                serif: face.serif,
                bold: face.bold,
                italic: face.italic,
                size: p.size,
                leading: if p.lines > 1 { (p.base - p.first_base) / (p.lines - 1) as f32 } else { p.size * 1.2 },
                first_indent: 0.0,
                centered,
                color: face.color,
                base: p.first_base,
                room: Some(room(p.rect, p.size, centered, page)),
            };
            PageParagraph { text: p.text, areas: vec![p.rect], print, loose: true, ..PageParagraph::default() }
        })
        .collect()
}

fn gap(a: &Glyph, b: &Glyph) -> f32 {
    b.rect.x - a.rect.right()
}

/// The space between two letters of a word, which is wide in headings that are spaced out.
fn usual_gap(line: &[&Glyph]) -> f32 {
    let mut gaps: Vec<f32> = line.windows(2).map(|w| gap(w[0], w[1])).filter(|g| *g < w_size(line)).collect();
    gaps.sort_by(f32::total_cmp);
    gaps.get(gaps.len() / 2).copied().unwrap_or(0.0).max(0.0)
}

fn w_size(line: &[&Glyph]) -> f32 {
    line.iter().map(|g| g.size).fold(1.0, f32::max)
}

fn split<'a, 'b>(line: &'b [&'a Glyph]) -> Vec<&'b [&'a Glyph]> {
    let size = w_size(line);
    let mut most = (size * 0.9).max(usual_gap(line) * 3.5);
    // In a line that is stretched to the width of its column all words are as far apart.
    let wide: Vec<f32> = line.windows(2).map(|w| gap(w[0], w[1])).filter(|g| *g > size * 0.4).collect();
    let (least, widest) = wide.iter().fold((f32::MAX, 0.0_f32), |(l, w), g| (l.min(*g), w.max(*g)));
    if wide.len() > 2 && widest < least * 1.4 && widest < size * 2.5 {
        most = widest + 0.1;
    }
    line.chunk_by(|a, b| gap(a, b) < most).collect()
}

fn piece(part: &[&Glyph], spaces: &[&Glyph]) -> Piece {
    let size = w_size(part);
    let usual = usual_gap(part);
    let space = if usual > size * 0.2 { usual * 1.7 } else { size * 0.16 };
    let mut text = String::new();
    for (i, g) in part.iter().enumerate() {
        let written = |a: &Glyph| {
            gap(a, g) > size * 0.04
                && usual <= size * 0.2
                && spaces.iter().any(|s| {
                    let x = s.rect.x + s.rect.width * 0.5;
                    (s.base - g.base).abs() < size * 0.3 && x > a.rect.x + a.rect.width * 0.5 && x < g.rect.x + g.rect.width * 0.5
                })
        };
        if i > 0 && (gap(part[i - 1], g) > space || written(part[i - 1])) {
            text.push(' ');
        }
        text.push(g.ch);
    }
    let rect = part.iter().skip(1).fold(part[0].rect, |r, g| r.union(g.rect));
    let main = part.iter().max_by_key(|g| part.iter().filter(|o| o.face == g.face).count()).map_or(0, |g| g.face);
    let base = part[part.len() / 2].base;
    Piece { prose: text.chars().count() > 45, text, rect, base, size, face: main, first_base: base, lines: 1, centered: false }
}

/// Put lines together that go on in the next one. Rows of a table do not.
fn join_lines(found: Vec<Piece>, page: &WordPage) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    for p in found {
        let goes_on = |q: &Piece| {
            let step = p.base - q.base;
            let (size, left) = (q.size, p.rect.x - q.rect.x);
            let middle = (p.rect.x + p.rect.width * 0.5) - (q.rect.x + q.rect.width * 0.5);
            let aligned = left.abs() < size * 0.3 || middle.abs() < size * 0.4 || (q.prose && q.lines == 1 && left < 0.0 && left > -size * 2.5);
            let ruled = page.shapes.iter().any(|s| {
                matches!(s.kind, ShapeKind::Line | ShapeKind::Box) && s.rect.height < 2.0 && s.rect.y > q.base && s.rect.y < p.base - size * 0.5
                    && s.rect.x < p.rect.right() && s.rect.right() > p.rect.x
            });
            let small = p.text.chars().next().is_some_and(char::is_lowercase);
            let ended = q.text.ends_with(['.', ':', ';', '?', '!']);
            step > size * 0.7 && step < size * 1.45 && (p.size / size - 1.0).abs() < 0.12 && aligned && !ruled
                && match (q.prose, small) {
                    (true, true) => true,
                    // A new sentence, unless it is a list of long lines.
                    (true, false) => q.lines > 1 || q.text.ends_with(['.', ',']),
                    (false, small) => small && !ended && step < size * 1.35,
                }
        };
        match out.iter_mut().rev().find(|q| goes_on(q)) {
            Some(q) => {
                let same_left = (p.rect.x - q.rect.x).abs() < q.size * 0.3;
                q.centered = !same_left && !q.prose;
                if q.text.ends_with('-') && p.text.starts_with(char::is_lowercase) {
                    q.text.pop();
                } else {
                    q.text.push(' ');
                }
                q.text.push_str(&p.text);
                q.rect = q.rect.union(p.rect);
                q.base = p.base;
                q.lines += 1;
                q.prose |= p.prose;
            }
            None => out.push(p),
        }
    }
    out
}

/// Words, and not a formula, code, an address or who wrote something.
fn is_worth_it(p: &Piece, page: &WordPage) -> bool {
    let is_wide = |c: char| c as u32 > 0x2E7F && c.is_alphabetic();
    let letters: usize = p.text.split(|c: char| !c.is_alphabetic()).filter(|w| w.chars().count() > 2 || w.chars().any(is_wide)).map(|w| w.chars().count()).sum();
    let all = p.text.chars().filter(|c| !c.is_whitespace()).count();
    let is_math = (p.text.contains('=') && !is_phrase(&p.text)) || p.text.chars().any(|c| matches!(c, '¼' | '∑' | '∫' | '≤' | '≥' | '∈' | '∀'));
    // How fonts for formulas in some papers spell a bracket.
    let is_math = is_math || p.text.match_indices('Þ').any(|(i, _)| !p.text[i + 2..].starts_with(char::is_lowercase));
    let is_code = page.faces.get(usize::from(p.face)).is_some_and(|f| f.mono || is_math_font(&f.font));
    let is_address = ["@", "://", "www.", "doi.org"].iter().any(|a| p.text.contains(a)) && !p.text.contains(' ');
    letters * 2 >= all && !is_math && !is_code && !is_address && !(all < 60 && is_reference(&p.text))
}

fn is_phrase(text: &str) -> bool {
    text.split_whitespace().filter(|w| w.chars().filter(|c| c.is_alphabetic()).count() > 2).count() > 1
}

/// Whether it is a phrase, or nothing else is right next to it, as there is around words in the middle of a formula.
fn stands_alone(p: &Piece, page: &WordPage) -> bool {
    if is_phrase(&p.text) {
        return true;
    }
    let (r, near) = (p.rect, p.size * 0.7);
    !page.glyphs.iter().any(|g| {
        let o = g.rect;
        let beside = (o.right() > r.x - near && o.right() <= r.x + 0.5) || (o.x < r.right() + near && o.x >= r.right() - 0.5);
        beside && g.ch != '.' && !g.ch.is_whitespace() && !g.ch.is_control() && o.y < r.bottom() - 1.0 && o.bottom() > r.y + 1.0
    })
}

/// Like "Li et al. (2015)" and "Chen and Pundoor (2006)".
fn is_reference(text: &str) -> bool {
    let year = text.rsplit(['(', ' ']).next().unwrap_or("").trim_end_matches([')', '.', ',']);
    let year = year.trim_end_matches(|c: char| c.is_ascii_lowercase());
    let names = text.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty());
    let small = names.clone().filter(|w| w.starts_with(char::is_lowercase)).all(|w| matches!(w, "et" | "al" | "and" | "von" | "van" | "der" | "de"));
    year.len() == 4 && year.starts_with(['1', '2']) && year.bytes().all(|b| b.is_ascii_digit()) && small && names.count() > 0
}

/// Whether what is above or below it has the same middle, but begins elsewhere.
fn stands_in_the_middle(at: usize, areas: &[PageRect]) -> bool {
    let r = areas[at];
    let near = areas.iter().enumerate().filter(|(i, a)| *i != at && a.x < r.right() && a.right() > r.x);
    let near = near.map(|(_, a)| (a, (a.y - r.y).abs())).filter(|(_, d)| *d > r.height * 0.5 && *d < r.height * 4.0);
    let Some((a, _)) = near.min_by(|a, b| a.1.total_cmp(&b.1)) else { return false };
    (a.x - r.x).abs() > 1.5 && ((a.x + a.width * 0.5) - (r.x + r.width * 0.5)).abs() < 1.5
}

/// How wide longer words can be before they reach something else.
fn room(r: PageRect, size: f32, centered: bool, page: &WordPage) -> PageRect {
    let most = (r.width * 0.9).max(size * 5.0);
    let (mut left, mut right) = (r.x - most, r.right() + most);
    // Other words may need some of the space between them as well.
    let mut meet = |o: PageRect, shared: bool| {
        let part = if shared { 0.5 } else { 1.0 };
        if o.y < r.bottom() - 0.5 && o.bottom() > r.y + 0.5 {
            if o.x >= r.right() - 0.5 {
                right = right.min(r.right() + ((o.x - r.right()) * part - size * 0.2).max(0.0));
            } else if o.x > r.x && o.right() >= r.right() {
                right = r.right();
            }
            if o.right() <= r.x + 0.5 {
                left = left.max(r.x - ((r.x - o.right()) * part - size * 0.2).max(0.0));
            }
        }
    };
    for g in page.glyphs.iter().filter(|g| !g.ch.is_whitespace()) {
        let inside = g.rect.x >= r.x - 0.5 && g.rect.right() <= r.right() + 0.5;
        if !inside {
            meet(g.rect, g.ch.is_alphabetic());
        }
    }
    for s in &page.shapes {
        let s = s.rect;
        if s.width < 2.0 {
            meet(s, false);
        } else if s.x <= r.x + 1.0 && s.right() >= r.right() - 1.0 && s.height > r.height {
            // The box that it stands in.
            meet(PageRect::new(s.x - 1.0, s.y, 1.0, s.height), false);
            meet(PageRect::new(s.right(), s.y, 1.0, s.height), false);
        } else if s.height > 2.0 {
            meet(s, false);
        }
    }
    let (left, right) = (left.max(8.0).min(r.x), right.min(page.size.width_pt - 8.0).max(r.right()));
    if centered {
        let more = (r.x - left).min(right - r.right());
        PageRect::new(r.x - more, r.y, r.width + more * 2.0, r.height)
    } else {
        PageRect::new(r.x, r.y, right - r.x, r.height)
    }
}
