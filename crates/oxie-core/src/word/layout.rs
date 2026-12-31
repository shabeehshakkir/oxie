//! Puts what is on the pages in reading order and makes paragraphs, lists and tables of it.

use std::collections::{HashMap, HashSet};

use super::read::{self, Grid, Letter, Piece, median, shade_behind, usual};
use super::*;
use crate::geometry::PagePoint;

/// Pieces that stand on one line.
#[derive(Debug, Clone)]
struct Line {
    parts: Vec<Piece>,
    rect: PageRect,
    base: f32,
    size: f32,
}

impl Line {
    fn new(mut parts: Vec<Piece>) -> Self {
        parts.sort_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
        let rect = parts.iter().map(|p| p.rect).reduce(PageRect::union).unwrap_or(PageRect::new(0.0, 0.0, 0.0, 0.0));
        let main = parts.iter().max_by_key(|p| p.letters.len());
        let (base, size) = main.map_or((rect.bottom(), rect.height), |p| (p.base, p.size));
        Self { parts, rect, base, size }
    }

    fn letters(&self) -> impl DoubleEndedIterator<Item = &Letter> {
        self.parts.iter().flat_map(|p| &p.letters)
    }

    fn text(&self) -> String {
        self.parts.iter().map(Piece::text).collect::<Vec<_>>().join("\t")
    }

    fn all(&self, is: impl Fn(&Look) -> bool) -> bool {
        self.letters().filter(|l| l.ch.is_alphanumeric()).all(|l| is(&l.look))
    }

    /// Whether this is a line of a program, perhaps with its number before it.
    fn is_code(&self) -> bool {
        let numbered = self.parts.len() > 1 && self.parts[0].letters.iter().all(|l| l.ch.is_ascii_digit());
        let mut rest = self.parts[usize::from(numbered)..].iter().flat_map(|p| &p.letters).filter(|l| l.ch != ' ').peekable();
        rest.peek().is_some() && rest.all(|l| l.look.mono)
    }

    fn first_word_width(&self) -> f32 {
        let start = self.letters().next().map_or(0.0, |l| l.x0);
        let end = self.letters().take_while(|l| l.ch != ' ').last().map_or(start, |l| l.x1);
        end - start
    }
}

#[derive(Debug, Clone)]
enum Item {
    Line(Line),
    Table(Table, PageRect),
    Picture(usize, PageRect),
    Rule(PageRect),
}

impl Item {
    fn rect(&self) -> PageRect {
        match self {
            Item::Line(l) => l.rect,
            Item::Table(_, r) | Item::Picture(_, r) | Item::Rule(r) => *r,
        }
    }
}

/// What has been found on a page.
struct Page {
    pieces: Vec<Piece>,
    rules: Vec<PageRect>,
    grids: Vec<Grid>,
    source: WordPage,
}

/// A stretch of a page with one or more columns.
struct Zone {
    /// Left and right edge.
    columns: Vec<(f32, f32)>,
    pieces: Vec<Vec<Piece>>,
}

/// Columns next to each other, from left to right, and what is in each.
type Band = (Vec<(f32, f32)>, Vec<Vec<Item>>);

/// A paragraph that is being put together, with where it stands.
#[derive(Debug, Clone)]
struct Draft {
    p: Paragraph,
    left: f32,
    first_base: f32,
    last_base: f32,
    /// How much more would have fitted in its last line.
    room: f32,
    is_code: bool,
    /// Letters of the marker at its start.
    marker_len: usize,
    /// Where the text after the marker begins.
    text_x: f32,
}

pub fn compose(mut pages: Vec<WordPage>, outline: &[OutlineItem]) -> Document {
    let mut doc = Document::default();
    let mut found = Vec::with_capacity(pages.len());
    let mut first_picture = Vec::new();
    for page in &mut pages {
        read::without_pictures(page);
        first_picture.push(doc.pictures.len());
        doc.pictures.extend(page.pictures.iter().cloned());
        for p in &mut page.pictures {
            p.data = Vec::new();
        }
    }
    for page in pages {
        found.push(find(page));
    }
    doc.body = body_look(&found);
    let words = words_of(&found);
    let running = take_running_lines(&mut found, &mut doc);

    let mut flow = Flow { doc, words, ended_early: false, last_x: None, landscape: false };
    let extents = extents(&found);
    for (index, page) in found.iter().enumerate() {
        let extent = extents[index];
        flow.add_page(page, index, first_picture[index], extent);
    }
    let mut doc = flow.doc;
    set_roles(&mut doc, outline);
    set_notes(&mut doc);
    set_lists(&mut doc);
    set_defaults(&mut doc);
    anchor_links(&mut doc);
    if let Some(number) = running {
        doc.first_page_number = Some(number).filter(|n| *n != 1);
    }
    doc
}

fn find(page: WordPage) -> Page {
    let mut pieces = read::pieces(&page);
    let mut rules = read::rules(&page);
    let grids = read::grids(&page, &rules, &pieces);
    let in_grid = |r: &PageRect| grids.iter().any(|g| g.rules.contains(r));
    let (_, mut free): (Vec<_>, Vec<_>) = rules.drain(..).partition(in_grid);
    read::underline(&mut pieces, &mut free, &page.marks);
    for p in &mut pieces {
        // White letters on something that is not in the document cannot be read there.
        if p.letters.iter().any(|l| is_pale(l.look.color)) && shade_behind(&page, p.rect).is_none() {
            p.letters.iter_mut().filter(|l| is_pale(l.look.color)).for_each(|l| l.look.color = [0; 3]);
        }
    }
    Page { pieces, rules: free, grids, source: page }
}

fn is_pale([r, g, b]: [u8; 3]) -> bool {
    0.3 * f32::from(r) + 0.59 * f32::from(g) + 0.11 * f32::from(b) > 215.0
}

fn body_look(pages: &[Page]) -> Look {
    let mut counts: HashMap<(String, i32, [u8; 3]), (usize, Look)> = HashMap::new();
    for l in pages.iter().flat_map(|p| &p.pieces).flat_map(|p| &p.letters).filter(|l| l.look.script == 0) {
        let key = (l.look.font.clone(), (l.look.size * 2.0).round() as i32, l.look.color);
        let entry = counts.entry(key).or_insert_with(|| (0, l.look.clone()));
        entry.0 += 1;
    }
    let most = counts.into_iter().max_by(|a, b| a.1.0.cmp(&b.1.0).then_with(|| b.0.cmp(&a.0)));
    let look = most.map(|m| m.1.1).unwrap_or(Look { size: 11.0, font: "Calibri".into(), ..Look::default() });
    Look { font: look.font, size: look.size, mono: look.mono, color: look.color, ..Look::default() }
}

/// Every word that is written in one line, to tell which hyphens at line ends belong to a word.
fn words_of(pages: &[Page]) -> HashSet<String> {
    let mut words = HashSet::new();
    for p in pages.iter().flat_map(|p| &p.pieces) {
        for w in p.text().split_whitespace() {
            words.insert(w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase());
        }
    }
    words
}

/// Join pieces that stand next to each other.
fn lines_of(pieces: Vec<Piece>) -> Vec<Line> {
    let mut pieces = pieces;
    pieces.sort_by(|a, b| a.base.total_cmp(&b.base));
    let mut rows: Vec<Vec<Piece>> = Vec::new();
    for p in pieces {
        let row = rows.iter_mut().rev().take(6).find(|row| {
            row.iter().all(|o| {
                let near = (o.base - p.base).abs() <= o.size.min(p.size) * 0.3;
                near && !p.turned && !o.turned && (p.rect.x >= o.rect.right() - 2.0 || o.rect.x >= p.rect.right() - 2.0)
            })
        });
        match row {
            Some(row) => row.push(p),
            None => rows.push(vec![p]),
        }
    }
    let mut lines: Vec<Line> = rows.into_iter().map(Line::new).collect();
    lines.sort_by(|a, b| a.base.total_cmp(&b.base));
    lines
}

/// The body of each page: left, top, right and bottom. Pages of the same size share theirs.
fn extents(pages: &[Page]) -> Vec<PageRect> {
    let mut by_size: HashMap<(i32, i32), PageRect> = HashMap::new();
    for page in pages {
        let key = key_of(page);
        if by_size.contains_key(&key) {
            continue;
        }
        let (mut left, mut right, mut top, mut bottom) = (vec![], vec![], vec![], vec![]);
        for p in pages.iter().filter(|p| key_of(p) == key) {
            let boxes = p.grids.iter().map(|g| g.rect).chain(p.source.pictures.iter().map(|i| i.area));
            let all: Vec<PageRect> = p.pieces.iter().filter(|p| !p.turned).map(|p| p.rect).chain(boxes).collect();
            left.extend(all.iter().map(|r| r.x));
            right.extend(all.iter().map(|r| r.right()));
            top.extend(all.iter().map(|r| r.y).reduce(f32::min));
            bottom.extend(all.iter().map(|r| r.bottom()).reduce(f32::max));
        }
        let at = |v: &mut Vec<f32>, part: f32, default: f32| {
            v.sort_by(f32::total_cmp);
            v.get(((v.len() as f32 - 1.0).max(0.0) * part).round() as usize).copied().unwrap_or(default)
        };
        let size = page.source.size;
        let few = left.len() < 60;
        let x = at(&mut left, if few { 0.0 } else { 0.01 }, 72.0).clamp(0.0, size.width_pt * 0.4);
        let r = at(&mut right, if few { 1.0 } else { 0.99 }, size.width_pt - 72.0).clamp(size.width_pt * 0.6, size.width_pt);
        let y = at(&mut top, 0.1, 72.0).clamp(0.0, size.height_pt * 0.3);
        let b = at(&mut bottom, 0.9, size.height_pt - 72.0).clamp(size.height_pt * 0.7, size.height_pt);
        by_size.insert(key, PageRect::new(x, y, r - x, b - y));
    }
    pages.iter().map(|p| by_size[&key_of(p)]).collect()
}

fn key_of(p: &Page) -> (i32, i32) {
    (p.source.size.width_pt.round() as i32, p.source.size.height_pt.round() as i32)
}

fn is_page_number(text: &str) -> bool {
    let t = text.trim_matches(|c: char| !c.is_alphanumeric());
    !t.is_empty() && (t.len() <= 4 && t.chars().all(|c| c.is_ascii_digit()) || t.len() <= 6 && t.chars().all(|c| "ivxl".contains(c)))
}

/// Take what is repeated at the top and bottom of the pages out of them. Returns the number of
/// the first page if the pages have numbers.
fn take_running_lines(pages: &mut [Page], doc: &mut Document) -> Option<i32> {
    let count = pages.len();
    if count < 2 {
        return None;
    }
    let pattern = |text: &str| {
        let mut out = String::new();
        for c in text.chars().filter(|c| !c.is_whitespace()) {
            if c.is_ascii_digit() {
                if !out.ends_with('#') {
                    out.push('#');
                }
            } else {
                out.push(c);
            }
        }
        if is_page_number(text) { "#".to_string() } else { out }
    };
    let mut first_number: Option<i32> = None;
    for top in [true, false] {
        // The outermost lines of each page.
        let edge: Vec<Vec<(String, f32, Line)>> = pages
            .iter()
            .map(|page| {
                let height = page.source.size.height_pt;
                let near = |p: &&Piece| !p.turned && if top { p.base < height * 0.14 } else { p.base > height * 0.86 };
                let mut lines = lines_of(page.pieces.iter().filter(near).cloned().collect());
                if !top {
                    lines.reverse();
                }
                lines.into_iter().take(3).map(|l| (pattern(&l.text()), l.base, l)).collect()
            })
            .collect();
        let repeated = |page: usize, line: usize| {
            let (text, base, _) = &edge[page][line];
            (page.saturating_sub(2)..(page + 3).min(count)).any(|other| {
                other != page && edge[other].iter().any(|(t, b, _)| t == text && (b - base).abs() < 4.0)
            })
        };
        let mut taken: Vec<Vec<usize>> = Vec::new();
        for (index, lines) in edge.iter().enumerate() {
            taken.push((0..lines.len()).take_while(|&l| repeated(index, l)).collect());
        }
        // The set of lines that most pages have goes on every page.
        let mut sets: HashMap<String, (usize, usize)> = HashMap::new();
        for (index, lines) in taken.iter().enumerate().filter(|(_, l)| !l.is_empty()) {
            let key: String = lines.iter().map(|&l| edge[index][l].0.as_str()).collect::<Vec<_>>().join("\n");
            sets.entry(key).or_insert((0, index)).0 += 1;
        }
        let Some((_, sample)) = sets.into_values().max_by_key(|(n, index)| (*n, usize::MAX - index)) else { continue };
        let mut order = taken[sample].clone();
        if !top {
            order.reverse();
        }
        let (left, right) = {
            let all = pages[sample].pieces.iter().filter(|p| !p.turned);
            let (l, r) = all.fold((f32::INFINITY, 0.0_f32), |(l, r), p| (l.min(p.rect.x), r.max(p.rect.right())));
            (l, r)
        };
        let mut lines = Vec::new();
        for l in order {
            let line = &edge[sample][l].2;
            let mut p = Paragraph { runs: line_runs(line, right).0, ..Paragraph::default() };
            place_line(&mut p, line, left, right);
            for run in std::mem::take(&mut p.runs) {
                let Inline::Text(text) = &run.what else {
                    p.runs.push(run);
                    continue;
                };
                number_fields(text, sample, count, &run.look, &mut first_number, &mut p.runs);
            }
            p.size = line.size;
            let below = |r: &PageRect| r.width > (right - left) * 0.3 && r.y > line.base && r.y < line.base + 14.0;
            p.line_below = top && pages[sample].rules.iter().any(below);
            lines.push(p);
        }
        doc.plain_first_page |= taken[0].is_empty() && taken.iter().skip(1).any(|t| !t.is_empty());
        if top { doc.header = lines } else { doc.footer = lines }
        for (index, lines) in taken.iter().enumerate() {
            let page = &mut pages[index];
            let height = page.source.size.height_pt;
            for &l in lines {
                let gone = &edge[index][l].2;
                page.pieces.retain(|p| !gone.parts.contains(p));
                let at = gone.base;
                page.rules.retain(|r| (r.y - at).abs() > 16.0 || (r.y > height * 0.15 && r.y < height * 0.85));
            }
        }
    }
    first_number
}

/// Put fields in place of the number of the page and of all pages.
fn number_fields(text: &str, page: usize, count: usize, look: &Look, first: &mut Option<i32>, out: &mut Vec<Run>) {
    let mut push = |what: Inline| out.push(Run { look: look.clone(), what });
    let mut plain = String::new();
    let mut digits = String::new();
    let mut had_number = false;
    for c in text.chars().chain(std::iter::once('\0')) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        if let Ok(n) = digits.parse::<i32>() {
            let start = n - page as i32;
            let is_first = !had_number && first.is_none_or(|f| f == start) && (start == 1 || (plain.trim().len() < 6 && n < 5000));
            let years = (1900..2100).contains(&n) && start != 1;
            if is_first && !years {
                push(Inline::Text(std::mem::take(&mut plain)));
                push(Inline::PageNumber);
                *first = Some(start);
                had_number = true;
            } else if had_number && n as usize == count {
                push(Inline::Text(std::mem::take(&mut plain)));
                push(Inline::PageCount);
            } else {
                plain.push_str(&digits);
            }
        }
        digits.clear();
        if c != '\0' {
            plain.push(c);
        }
    }
    push(Inline::Text(plain));
    out.retain(|r| r.what != Inline::Text(String::new()));
}

/// Set how a single line stands between `left` and `right`.
fn place_line(p: &mut Paragraph, line: &Line, left: f32, right: f32) {
    if line.parts.len() > 1 {
        p.tabs = tab_stops(line, left, right);
        p.indent = (line.rect.x - left).max(0.0);
        return;
    }
    let (before, after) = (line.rect.x - left, right - line.rect.right());
    if before > 12.0 && (before - after).abs() < 5.0 {
        p.align = Align::Center;
    } else if before > 24.0 && after < 3.0 {
        p.align = Align::Right;
    } else {
        p.indent = if before > 1.5 { before } else { 0.0 };
    }
}

fn tab_stops(line: &Line, left: f32, right: f32) -> Vec<TabStop> {
    line.parts
        .iter()
        .skip(1)
        .map(|p| {
            let middle = p.rect.x + p.rect.width * 0.5;
            if (p.rect.right() - right).abs() < 4.0 {
                TabStop { at: right - left, align: Align::Right, dots: false }
            } else if (middle - (left + right) * 0.5).abs() < 3.0 {
                TabStop { at: middle - left, align: Align::Center, dots: false }
            } else {
                TabStop { at: p.rect.x - left, align: Align::Left, dots: false }
            }
        })
        .collect()
}

fn push_letter(runs: &mut Vec<Run>, ch: char, look: &Look) {
    if let Some(Run { look: last, what: Inline::Text(text) }) = runs.last_mut()
        && (last == look || (ch == ' ' && !last.underline && last.link == look.link && !last.strike))
    {
        text.push(ch);
        return;
    }
    runs.push(Run { look: look.clone(), what: Inline::Text(ch.to_string()) });
}

/// The runs of a line, with tabs in its gaps and in place of rows of dots. Also tells where
/// such a row led to.
fn line_runs(line: &Line, right: f32) -> (Vec<Run>, Option<TabStop>) {
    let mut runs = Vec::new();
    let mut leader = None;
    let mut letters: Vec<Option<&Letter>> = Vec::new();
    for (i, p) in line.parts.iter().enumerate() {
        if i > 0 {
            letters.push(None);
        }
        letters.extend(p.letters.iter().map(Some));
    }
    let is_dot = |l: &Option<&Letter>| l.is_none_or(|l| matches!(l.ch, '.' | ' ' | '·' | '…' | '_'));
    let mut at = 0;
    while at < letters.len() {
        let end = letters[at..].iter().position(|l| !is_dot(l)).map_or(letters.len(), |n| at + n);
        let dots = letters[at..end].iter().flatten().filter(|l| matches!(l.ch, '.' | '·' | '…')).count();
        if dots >= 4 && end < letters.len() && at > 0 {
            while let Some(Run { what: Inline::Text(t), .. }) = runs.last_mut()
                && t.ends_with(' ')
            {
                t.pop();
            }
            let look = letters[end].map(|l| l.look.clone()).unwrap_or_default();
            runs.push(Run { look: Look { link: None, ..look }, what: Inline::Tab });
            leader = Some(TabStop { at: right.min(line.rect.right() + 1.0), align: Align::Right, dots: true });
            at = end;
            continue;
        }
        match letters[at] {
            Some(l) => push_letter(&mut runs, l.ch, &l.look),
            None => {
                let look = letters.get(at + 1).copied().flatten().map(|l| l.look.clone()).unwrap_or_default();
                runs.push(Run { look: Look { link: None, underline: false, ..look }, what: Inline::Tab });
            }
        }
        at += 1;
    }
    (runs, leader)
}

/// The stretches of a page with their columns, from top to bottom.
fn zones(pieces: Vec<Piece>, blocks: &[PageRect], left: f32, right: f32, depth: u8) -> Vec<Zone> {
    let one = |pieces: Vec<Piece>| vec![Zone { columns: vec![(left, right)], pieces: vec![pieces] }];
    if depth > 6 || pieces.len() < 8 {
        return one(pieces);
    }
    let width = right - left;
    let mut best: Option<(f32, f32, f32, f32)> = None;
    let mut x = left + width * 0.15;
    while x < left + width * 0.85 {
        let mut stops: Vec<(f32, f32)> = pieces
            .iter()
            .map(|p| p.rect)
            .chain(blocks.iter().copied())
            .filter(|r| r.x < x + 1.5 && r.right() > x - 1.5)
            .map(|r| (r.y, r.bottom()))
            .collect();
        stops.push((f32::MAX, f32::MAX));
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut from = 0.0_f32;
        for (y0, y1) in stops {
            if y0 > from + 30.0 {
                let inside = |p: &&Piece| p.base > from && p.base <= y0 + 1.0;
                let (l, r): (Vec<&Piece>, Vec<&Piece>) = pieces.iter().filter(inside).partition(|p| p.rect.right() < x);
                if are_columns(&l, &r, width) {
                    let height = |v: &[&Piece]| {
                        let (a, b) = v.iter().fold((f32::MAX, 0.0_f32), |(a, b), p| (a.min(p.rect.y), b.max(p.rect.bottom())));
                        b - a
                    };
                    let shared = height(&l).min(height(&r));
                    let gap = (r.iter().map(|p| p.rect.x).fold(f32::MAX, f32::min), l.iter().map(|p| p.rect.right()).fold(0.0, f32::max));
                    if best.is_none_or(|b| shared > b.0 + 1.0) {
                        best = Some((shared, (gap.0 + gap.1) * 0.5, from, y0));
                    }
                }
            }
            from = from.max(y1);
        }
        x += 1.0;
    }
    let Some((_, x, from, to)) = best else { return one(pieces) };
    let (above, rest): (Vec<Piece>, Vec<Piece>) = pieces.into_iter().partition(|p| p.base <= from);
    let (inside, below): (Vec<Piece>, Vec<Piece>) = rest.into_iter().partition(|p| p.base <= to + 1.0);
    let (l, r): (Vec<Piece>, Vec<Piece>) = inside.into_iter().partition(|p| p.rect.right() < x);
    let mut out = zones(above, blocks, left, right, depth + 1);
    let (mut columns, mut parts) = (Vec::new(), Vec::new());
    for (side, x0, x1) in [(l, left, x), (r, x, right)] {
        // Each may have columns of its own.
        let own: Vec<PageRect> = blocks.iter().copied().filter(|b| b.x >= x0 - 3.0 && b.right() <= x1 + 3.0 && b.y >= from && b.bottom() <= to).collect();
        let mut inner = zones(side, &own, x0, x1, depth + 3);
        if inner.len() == 1 {
            let zone = inner.remove(0);
            columns.extend(zone.columns);
            parts.extend(zone.pieces);
        } else {
            columns.push((x0, x1));
            parts.push(inner.into_iter().flat_map(|z| z.pieces).flatten().collect());
        }
    }
    for (column, pieces) in columns.iter_mut().zip(&parts) {
        let x0 = pieces.iter().map(|p| p.rect.x).fold(f32::MAX, f32::min);
        let x1 = pieces.iter().map(|p| p.rect.right()).fold(0.0, f32::max);
        if x0 < x1 {
            *column = (x0, x1);
        }
    }
    out.push(Zone { columns, pieces: parts });
    out.extend(zones(below, blocks, left, right, depth + 1));
    out.retain(|z| z.pieces.iter().any(|p| !p.is_empty()));
    out
}

/// Whether text on two sides of a gap is read one side after the other, unlike in a table.
fn are_columns(l: &[&Piece], r: &[&Piece], width: f32) -> bool {
    if l.len() < 4 || r.len() < 4 {
        return false;
    }
    let edges = |v: &[&Piece]| v.iter().fold((f32::MAX, 0.0_f32), |(a, b), p| (a.min(p.rect.x), b.max(p.rect.right())));
    let ((l0, l1), (r0, r1)) = (edges(l), edges(r));
    let size = median(l.iter().chain(r).map(|p| p.size).collect()).unwrap_or(10.0);
    if r0 - l1 < size * 0.75 || l1 - l0 < width * 0.14 || r1 - r0 < width * 0.14 {
        return false;
    }
    let rows = |v: &[&Piece]| {
        let mut bases: Vec<f32> = v.iter().map(|p| p.base).collect();
        bases.sort_by(f32::total_cmp);
        bases.dedup_by(|a, b| (*a - *b).abs() < 2.0);
        bases
    };
    let (a, b) = (rows(l), rows(r));
    if a.len() < 4 || b.len() < 4 {
        return false;
    }
    // Formulas between the lines are many short pieces, so letters are counted.
    let is_prose = |v: &[&Piece], w: f32| {
        let long = v.iter().filter(|p| p.rect.width > w * 0.72 && p.text().split(' ').count() >= 4);
        long.map(|p| p.letters.len()).sum::<usize>() * 10 >= v.iter().map(|p| p.letters.len()).sum::<usize>() * 6
    };
    let words = |v: &[&Piece]| median(v.iter().map(|p| p.text().split(' ').count() as f32).collect()).unwrap_or(0.0);
    let prose = is_prose(l, l1 - l0) && is_prose(r, r1 - r0);
    let (few, many) = if a.len() < b.len() { (&a, &b) } else { (&b, &a) };
    let shared = few.iter().filter(|y| many.iter().any(|o| (*o - **y).abs() < 1.2)).count();
    let apart = (shared as f32) < few.len() as f32 * 0.6;
    prose || (apart && words(l).max(words(r)) >= 3.0)
}

struct Flow {
    doc: Document,
    words: HashSet<String>,
    /// The last page was not full.
    ended_early: bool,
    /// The columns of the last section on the page.
    last_x: Option<Vec<(f32, f32)>>,
    landscape: bool,
}

impl Flow {
    fn add_page(&mut self, page: &Page, index: usize, first_picture: usize, extent: PageRect) {
        let size = page.source.size;
        let (left, right) = (extent.x, extent.right());
        let mut free: Vec<Piece> = Vec::new();
        let mut in_grid: Vec<Vec<Piece>> = vec![Vec::new(); page.grids.len()];
        for p in &page.pieces {
            let middle = PagePoint::new(p.rect.x + p.rect.width * 0.5, p.rect.y + p.rect.height * 0.5);
            let grid = page.grids.iter().position(|g| {
                let r = g.rect;
                r.contains(middle) || (p.base > r.y && p.base < r.bottom() && p.rect.x < r.right() && p.rect.right() > r.x)
            });
            match grid {
                Some(g) => in_grid[g].push(p.clone()),
                // Stamps along the side of the page.
                None if p.turned && (middle.x < size.width_pt * 0.1 || middle.x > size.width_pt * 0.9) => {}
                None => free.push(p.clone()),
            }
        }
        let mut blocks: Vec<Item> = Vec::new();
        for (g, pieces) in page.grids.iter().zip(in_grid) {
            blocks.push(Item::Table(self.ruled_table(page, g, pieces), g.rect));
        }
        for (i, p) in page.source.pictures.iter().enumerate() {
            blocks.push(Item::Picture(first_picture + i, p.area));
        }
        let rects: Vec<PageRect> = blocks.iter().map(Item::rect).collect();
        for r in &page.rules {
            if r.width > (right - left) * 0.25 && r.height < 4.0 {
                blocks.push(Item::Rule(*r));
            }
        }
        let mut zones = zones(free, &rects, left, right, 0);
        if zones.is_empty() {
            zones.push(Zone { columns: vec![(left, right)], pieces: vec![Vec::new()] });
        }
        // What is not text goes to the zone and column that it stands in.
        let ends: Vec<f32> = zones
            .iter()
            .map(|z| z.pieces.iter().flatten().map(|p| p.rect.bottom()).fold(0.0, f32::max))
            .collect();
        let mut others: Vec<Vec<Vec<Item>>> = zones.iter().map(|z| vec![Vec::new(); z.columns.len()]).collect();
        let mut between: Vec<(usize, Item)> = Vec::new();
        for item in blocks {
            let r = item.rect();
            let middle = r.y + r.height * 0.5;
            let zone = ends.iter().position(|e| middle < *e).unwrap_or(ends.len() - 1);
            let columns = &zones[zone].columns;
            let inside = columns.iter().position(|(x0, x1)| r.x > x0 - 14.0 && r.right() < x1 + 14.0);
            match inside {
                Some(c) => others[zone][c].push(item),
                None if columns.len() == 1 => others[zone][0].push(item),
                None => {
                    let top = zones[zone].pieces.iter().flatten().map(|p| p.rect.y).fold(f32::MAX, f32::min);
                    let before = middle < top + 20.0;
                    between.push((if before { zone } else { zone + 1 }, item));
                }
            }
        }

        let mut bottom = 0.0_f32;
        let mut is_first = true;
        let new_size = self.doc.sections.last().is_none_or(|s| s.size != size);
        let was_landscape = self.landscape;
        self.landscape = size.width_pt > size.height_pt;
        let count = zones.len();
        let margins = Margins {
            left,
            right: size.width_pt - right,
            top: extent.y,
            bottom: size.height_pt - extent.bottom(),
            header: (extent.y * 0.5).min(36.0),
            footer: ((size.height_pt - extent.bottom()) * 0.5).min(36.0),
        };
        let mut all: Vec<Band> = Vec::new();
        for (z, (zone, others)) in zones.into_iter().zip(others).enumerate() {
            self.wide_items(&mut between, z, &mut all, (left, right));
            let mut columns = Vec::new();
            for ((pieces, others), (x0, x1)) in zone.pieces.into_iter().zip(others).zip(&zone.columns) {
                columns.push(self.items(page, pieces, others, *x0, *x1));
            }
            all.push((zone.columns, columns));
        }
        self.wide_items(&mut between, count, &mut all, (left, right));

        for (columns, content) in all {
            if content.iter().all(Vec::is_empty) {
                continue;
            }
            let start_page = is_first && (new_size || self.doc.sections.is_empty());
            let columns = self.open_section(columns, size, margins, start_page);
            let zone_end = content.iter().flatten().map(|i| i.rect().bottom()).fold(0.0, f32::max);
            for (c, items) in content.into_iter().enumerate() {
                let end = items.iter().map(|i| i.rect().bottom()).fold(0.0, f32::max);
                bottom = bottom.max(end);
                let (x0, x1) = columns[c];
                let blocks = self.paragraphs(page, items, x0, x1);
                let break_page = is_first && !new_size && (self.ended_early || was_landscape);
                self.append(blocks, is_first.then_some(index as u32), break_page);
                if !(is_first && self.section().is_empty()) {
                    is_first = false;
                }
                if c + 1 < columns.len() && end < zone_end - size.height_pt * 0.12 {
                    self.section().push(Block::ColumnBreak);
                }
            }
        }
        if is_first {
            // A page with nothing on it.
            let p = Paragraph { anchors: vec![index as u32], page_break: !self.doc.sections.is_empty(), size: self.doc.body.size, ..Paragraph::default() };
            self.open_section(vec![(left, right)], size, margins, new_size);
            self.section().push(Block::Paragraph(p));
            bottom = 0.0;
        }
        self.ended_early = bottom < extent.bottom() - extent.height * 0.1;
    }

    /// Tables and pictures that are wider than a column.
    fn wide_items(&self, between: &mut Vec<(usize, Item)>, zone: usize, all: &mut Vec<Band>, edges: (f32, f32)) {
        let (mut now, later): (Vec<_>, Vec<_>) = between.drain(..).partition(|b| b.0 == zone);
        *between = later;
        now.sort_by(|a, b| a.1.rect().y.total_cmp(&b.1.rect().y));
        now.retain(|b| !matches!(b.1, Item::Rule(_)));
        if !now.is_empty() {
            all.push((vec![edges], vec![now.into_iter().map(|b| b.1).collect()]));
        }
    }

    fn section(&mut self) -> &mut Vec<Block> {
        if self.doc.sections.is_empty() {
            self.doc.sections.push(Section {
                blocks: Vec::new(),
                size: PageSize::new(595.0, 842.0),
                new_page: true,
                margins: Margins::default(),
                columns: vec![(451.0, 0.0)],
            });
        }
        let last = self.doc.sections.len() - 1;
        &mut self.doc.sections[last].blocks
    }

    /// Go on in the last section if it is like this, or begin one. Returns where its columns are.
    fn open_section(&mut self, columns: Vec<(f32, f32)>, size: PageSize, margins: Margins, new_page: bool) -> Vec<(f32, f32)> {
        if !new_page
            && let Some(last) = &self.last_x
            && last.len() == columns.len()
            && (columns.len() == 1 || last.iter().zip(&columns).all(|(a, b)| (a.0 - b.0).abs() < 9.0))
        {
            let same = last.iter().zip(&columns).map(|(a, b)| (a.0, a.1.max(b.1))).collect();
            return same;
        }
        let mut margins = margins;
        let widths = if columns.len() == 1 {
            vec![(columns[0].1 - columns[0].0, 0.0)]
        } else {
            margins.left = columns[0].0;
            margins.right = (size.width_pt - columns[columns.len() - 1].1).max(0.0);
            let next = columns.iter().skip(1).map(|c| c.0).chain(std::iter::once(columns[columns.len() - 1].1));
            columns.iter().zip(next).map(|(c, next)| (c.1 - c.0, (next - c.1).max(0.0))).collect()
        };
        self.doc.sections.push(Section { blocks: Vec::new(), size, new_page, margins, columns: widths });
        self.last_x = Some(columns.clone());
        columns
    }

    /// Lines, tables without lines, and everything else in a column, from top to bottom.
    fn items(&mut self, page: &Page, pieces: Vec<Piece>, mut others: Vec<Item>, left: f32, right: f32) -> Vec<Item> {
        let lines = lines_of(pieces);
        let rules: Vec<PageRect> = others.iter().filter_map(|i| if let Item::Rule(r) = i { Some(*r) } else { None }).collect();
        let mut used: Vec<PageRect> = Vec::new();
        let mut at = 0;
        let mut out: Vec<Item> = Vec::new();
        while at < lines.len() {
            if let Some((count, table, rect)) = self.open_table(page, &lines[at..], &rules, left, right) {
                out.push(Item::Table(table, rect));
                used.push(PageRect::new(rect.x - 6.0, rect.y - 6.0, rect.width + 12.0, rect.height + 12.0));
                at += count;
            } else {
                out.push(Item::Line(lines[at].clone()));
                at += 1;
            }
        }
        others.retain(|i| !matches!(i, Item::Rule(r) if used.iter().any(|u| r.y >= u.y && r.y <= u.bottom())));
        out.extend(others);
        out.sort_by(|a, b| a.rect().y.total_cmp(&b.rect().y));
        out
    }

    /// Read a table whose cells are not divided by upright lines, beginning with the first of
    /// `lines`. Returns how many of them it has.
    fn open_table(&mut self, page: &Page, lines: &[Line], rules: &[PageRect], left: f32, right: f32) -> Option<(usize, Table, PageRect)> {
        let has_cells = |l: &Line| l.parts.len() >= 2 && !l.text().contains(". . .") && !l.text().contains(".....");
        if !has_cells(&lines[0]) {
            return None;
        }
        // Lines that follow each other closely and have gaps, or hang under a cell.
        let mut end = 1;
        while let Some(line) = lines.get(end) {
            let last = &lines[end - 1];
            let gap = line.base - last.base;
            let ruled = rules.iter().any(|r| r.y > last.base && r.y < line.base);
            let fits = has_cells(line) || (line.rect.width < (right - left) * 0.5 && gap < line.size * 1.45);
            if !fits || gap > line.size * if ruled { 3.4 } else { 2.6 } || line.size > last.size * 1.35 || line.size < last.size * 0.7 {
                break;
            }
            end += 1;
        }
        while end > 1 && !has_cells(&lines[end - 1]) && lines[end - 1].base - lines[end - 2].base > lines[end - 1].size * 1.3 {
            end -= 1;
        }
        let rows = &lines[..end];
        let full: Vec<&Line> = rows.iter().filter(|l| has_cells(l)).collect();
        let area = rows.iter().map(|l| l.rect).reduce(PageRect::union)?;
        let own_rules: Vec<PageRect> = rules
            .iter()
            .copied()
            .filter(|r| r.y > area.y - 9.0 && r.y < area.bottom() + 9.0 && r.x < area.right() && r.right() > area.x)
            .collect();
        if full.len() < if own_rules.len() >= 2 { 2 } else { 3 } {
            return None;
        }
        // The columns are where most lines have text.
        let mut counts: HashMap<usize, usize> = HashMap::new();
        full.iter().for_each(|l| *counts.entry(l.parts.len()).or_default() += 1);
        let usual_count = counts.into_iter().max_by_key(|(n, times)| (*times, *n))?.0;
        let mut spans: Vec<(f32, f32)> = Vec::new();
        let mut parts: Vec<(f32, f32)> =
            full.iter().filter(|l| l.parts.len() >= usual_count).flat_map(|l| &l.parts).map(|p| (p.rect.x, p.rect.right())).collect();
        parts.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (x0, x1) in parts {
            match spans.last_mut() {
                Some(last) if x0 < last.1 + 2.0 => last.1 = last.1.max(x1),
                _ => spans.push((x0, x1)),
            }
        }
        if spans.len() < 2 || spans.len() + 1 < usual_count {
            return None;
        }
        let first: Vec<String> = full.iter().filter(|l| l.parts[0].rect.x < spans[1].0).map(|l| l.parts[0].text()).collect();
        let numbers: Vec<u32> = first.iter().filter_map(|t| t.parse().ok()).collect();
        let in_order = numbers.len() == first.len() && numbers.windows(2).all(|w| w[1] > w[0] && w[1] - w[0] < 4);
        if in_order && full.iter().filter(|l| l.is_code()).count() * 2 > full.len() {
            return None;
        }
        let near = spans[1].0 - spans[0].1 < full[0].size * 2.6;
        if near && first.iter().all(|t| parse_marker(&format!("{t}\tx")).is_some_and(|m| m.1 > t.chars().count())) {
            return None;
        }
        // Lists of contents keep their dots and page numbers as text.
        let to_pages = full.iter().filter(|l| l.letters().any(|l| matches!(l.look.link, Some(LinkTarget::InternalPage(..))))).count();
        if to_pages * 2 > full.len() && full.iter().all(|l| l.parts.last().is_some_and(|p| is_page_number(&p.text()))) {
            return None;
        }
        // Columns of text, not of values.
        let both = |l: &&&Line| l.parts.len() == 2 && l.parts.iter().all(|p| p.letters.len() > 32);
        if spans.len() == 2 && full.iter().filter(both).count() * 2 >= full.len() {
            return None;
        }
        // Lines of prose that happen to have a wide gap.
        let long = full.iter().filter(|l| l.parts.iter().any(|p| p.letters.len() > 70)).count();
        if spans.len() == 2 && long * 2 > full.len() {
            return None;
        }

        let mut xs = vec![spans[0].0.min(area.x) - 4.0];
        xs.extend(spans.windows(2).map(|w| (w[0].1 + w[1].0) * 0.5));
        xs.push(spans[spans.len() - 1].1.max(area.right()) + 4.0);
        // A line without a first cell belongs to the row above it.
        let mut groups: Vec<Vec<&Line>> = Vec::new();
        for (i, line) in rows.iter().enumerate() {
            let tight = i > 0 && line.base - rows[i - 1].base < line.size * 1.45;
            let divided = i > 0 && own_rules.iter().any(|r| r.y > rows[i - 1].base && r.y < line.base);
            let hangs = line.parts[0].rect.x > xs[1] || (line.parts.len() == 1 && spans.len() > 2);
            match groups.last_mut() {
                Some(group) if tight && hangs && !divided => group.push(line),
                _ => groups.push(vec![line]),
            }
        }
        let mut ys = vec![area.y - 2.0];
        for w in groups.windows(2) {
            let (a, b) = (w[0][w[0].len() - 1], w[1][0]);
            ys.push((a.base + a.size * 0.25 + b.base - b.size * 0.8) * 0.5);
        }
        ys.push(area.bottom() + 2.0);
        for edges in [&mut xs, &mut ys] {
            for i in 1..edges.len() {
                edges[i] = edges[i].max(edges[i - 1] + 1.0);
            }
        }
        let snapped: Vec<PageRect> = own_rules
            .iter()
            .map(|r| {
                let near = ys.iter().copied().min_by(|a, b| (a - r.y).abs().total_cmp(&(b - r.y).abs())).unwrap_or(r.y);
                PageRect::new(r.x - 5.0, near, r.width + 10.0, 0.0)
            })
            .collect();
        let mut cells = Vec::new();
        for (r, group) in groups.iter().enumerate() {
            let mut c = 0;
            while c < spans.len() {
                // Text that goes across several columns.
                let across = group.iter().flat_map(|l| &l.parts).filter(|p| p.rect.x >= xs[c] && p.rect.x < xs[c + 1]);
                let to = across.map(|p| p.rect.right()).fold(0.0, f32::max);
                let mut last = c;
                while last + 1 < spans.len() && to > spans[last + 1].0 + 1.0 {
                    last += 1;
                }
                cells.push([r, r, c, last]);
                c = last + 1;
            }
        }
        let rect = PageRect::new(xs[0], ys[0], xs[xs.len() - 1] - xs[0], ys[ys.len() - 1] - ys[0]);
        let grid = Grid { rect, xs, ys, cells, rules: snapped };
        let pieces = rows.iter().flat_map(|l| l.parts.clone()).collect();
        Some((end, self.ruled_table(page, &grid, pieces), rect))
    }

    fn ruled_table(&mut self, page: &Page, grid: &Grid, pieces: Vec<Piece>) -> Table {
        let pieces: Vec<Piece> = pieces.into_iter().flat_map(|p| if p.turned { vec![p] } else { p.split(3.0, &grid.xs) }).collect();
        let mut contents: Vec<Vec<Piece>> = vec![Vec::new(); grid.cells.len()];
        for p in pieces {
            let at = PagePoint::new(p.rect.x + p.rect.width * 0.5, if p.turned { p.rect.y + p.rect.height * 0.5 } else { p.base - p.size * 0.3 });
            let rects = grid.cells.iter().map(|c| grid.cell_rect(*c));
            let distance = |r: PageRect| (at.x - at.x.clamp(r.x, r.right())).abs() + (at.y - at.y.clamp(r.y, r.bottom())).abs();
            let nearest = rects.enumerate().min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)));
            if let Some((i, _)) = nearest {
                contents[i].push(p);
            }
        }
        let rows = grid.ys.len() - 1;
        let mut out: Vec<(f32, Vec<(usize, Cell)>)> = (0..rows).map(|r| (grid.ys[r + 1] - grid.ys[r], Vec::new())).collect();
        for (cell, pieces) in grid.cells.iter().zip(contents) {
            let r = grid.cell_rect(*cell);
            let [r0, r1, c0, c1] = *cell;
            let area = pieces.iter().map(|p| p.rect).reduce(PageRect::union);
            let middle = area.is_some_and(|a| {
                let (above, below) = (a.y - r.y, r.bottom() - a.bottom());
                above > 5.0 && (above - below).abs() < above.max(below) * 0.5
            });
            let items = lines_of(pieces).into_iter().map(Item::Line).collect();
            let drafts = self.paragraphs(page, items, r.x + 2.0, r.right() - 2.0);
            let mut blocks: Vec<Paragraph> = drafts.into_iter().filter_map(|(b, _)| if let Block::Paragraph(p) = b { Some(p) } else { None }).collect();
            for p in &mut blocks {
                // Small insets are the margins of the cell.
                (p.shade, p.space_before) = (None, p.space_before.min(12.0));
                p.indent = if p.indent < 9.0 { 0.0 } else { p.indent - 4.0 };
            }
            if let Some(p) = blocks.first_mut() {
                p.space_before = 0.0;
            }
            let inner = PageRect::new(r.x + r.width * 0.25, r.y + r.height * 0.3, r.width * 0.5, r.height * 0.4);
            let whole = Cell {
                span: c1 - c0 + 1,
                rows: if r1 > r0 { RowSpan::First } else { RowSpan::One },
                blocks,
                shade: shade_behind(&page.source, inner),
                lines: [
                    grid.has_line(PageRect::new(r.x, r.y, r.width, 0.0)),
                    grid.has_line(PageRect::new(r.x, r.y, 0.0, r.height)),
                    grid.has_line(PageRect::new(r.x, r.bottom(), r.width, 0.0)),
                    grid.has_line(PageRect::new(r.right(), r.y, 0.0, r.height)),
                ],
                middle,
            };
            for row in &mut out[r0 + 1..=r1] {
                row.1.push((c0, Cell { rows: RowSpan::Rest, blocks: Vec::new(), ..whole.clone() }));
            }
            out[r0].1.push((c0, whole));
        }
        let widths: Vec<f32> = grid.xs.windows(2).map(|w| w[1] - w[0]).collect();
        let rows = out
            .into_iter()
            .map(|(height, mut cells)| {
                cells.sort_by_key(|c| c.0);
                (height, cells.into_iter().map(|c| c.1).collect())
            })
            .collect();
        Table { area: grid.rect, widths, rows, indent: grid.rect.x, centered: false }
    }

    /// Make paragraphs of the lines between `left` and `right`. Each comes with its draft.
    fn paragraphs(&mut self, page: &Page, items: Vec<Item>, left: f32, right: f32) -> Vec<(Block, Option<Draft>)> {
        let mut out: Vec<(Block, Option<Draft>)> = Vec::new();
        let mut open: Vec<Line> = Vec::new();
        let mut last_bottom: Option<f32> = None;
        let mut last_base: Option<f32> = None;
        let spacing = |d: &mut Draft, last_base: &mut Option<f32>, last_bottom: &mut Option<f32>| {
            let gap = match (*last_base, *last_bottom) {
                (Some(base), _) => d.first_base - base - d.p.leading,
                (None, Some(bottom)) => d.first_base - bottom - d.p.leading * 0.8,
                _ => 0.0,
            };
            d.p.space_before = if gap < 0.8 { 0.0 } else { gap.min(72.0) };
            (*last_base, *last_bottom) = (Some(d.last_base), None);
        };
        let items: Vec<Item> = items;
        for (i, item) in items.iter().enumerate() {
            if let Item::Line(line) = item {
                if !open.is_empty() && self.begins_paragraph(page, &open, line, items.get(i + 1), left, right) {
                    let mut d = self.draft(page, std::mem::take(&mut open), left, right);
                    spacing(&mut d, &mut last_base, &mut last_bottom);
                    out.push((Block::Paragraph(d.p.clone()), Some(d)));
                }
                open.push(line.clone());
                continue;
            }
            if !open.is_empty() {
                let mut d = self.draft(page, std::mem::take(&mut open), left, right);
                spacing(&mut d, &mut last_base, &mut last_bottom);
                out.push((Block::Paragraph(d.p.clone()), Some(d)));
            }
            match item {
                Item::Rule(r) => {
                    if let Some((Block::Paragraph(p), Some(d))) = out.last_mut()
                        && r.y - d.last_base < d.p.size * 2.5
                    {
                        p.line_below = true;
                        d.p.line_below = true;
                    }
                }
                Item::Table(t, r) => {
                    let mut t = t.clone();
                    let (before, after) = (r.x - left, right - r.right());
                    t.centered = before > 10.0 && (before - after).abs() < 8.0;
                    t.indent = if t.centered { 0.0 } else { before.max(0.0) };
                    out.push((Block::Table(t), None));
                    (last_base, last_bottom) = (None, Some(r.bottom()));
                }
                Item::Picture(which, r) => {
                    let (before, after) = (r.x - left, right - r.right());
                    let mut p = Paragraph { size: self.doc.body.size, ..Paragraph::default() };
                    if before > 8.0 && (before - after).abs() < 12.0 {
                        p.align = Align::Center;
                    } else if after < 6.0 && before > 30.0 {
                        p.align = Align::Right;
                    } else {
                        p.indent = if before > 2.0 { before } else { 0.0 };
                    }
                    let above = last_bottom.or(last_base.map(|b| b + 3.0));
                    p.space_before = above.map_or(0.0, |a| (r.y - a).clamp(0.0, 40.0));
                    let shrink = ((right - left) / r.width).min(1.0);
                    let (width, height) = (r.width * shrink, r.height * shrink);
                    out.push((Block::Picture { which: *which, width, height, paragraph: p }, None));
                    (last_base, last_bottom) = (None, Some(r.bottom()));
                }
                Item::Line(_) => {}
            }
        }
        if !open.is_empty() {
            let mut d = self.draft(page, open, left, right);
            spacing(&mut d, &mut last_base, &mut last_bottom);
            out.push((Block::Paragraph(d.p.clone()), Some(d)));
        }
        out
    }

    /// Whether `line` does not go on with the paragraph that `open` is.
    fn begins_paragraph(&self, page: &Page, open: &[Line], line: &Line, next: Option<&Item>, left: f32, right: f32) -> bool {
        let last = &open[open.len() - 1];
        let first = &open[0];
        let gap = line.base - last.base;
        let size = last.size.max(line.size);
        if last.parts[0].turned || line.parts[0].turned || gap < size * 0.4 {
            return true;
        }
        if (last.size - line.size).abs() > size * 0.09 && !(line.letters().count() < 4) {
            return true;
        }
        let code = Line::is_code;
        if code(last) != code(line) {
            return true;
        }
        // The usual distance is that of this paragraph, or else what follows.
        let pitch = if open.len() > 1 {
            (last.base - first.base) / (open.len() - 1) as f32
        } else {
            match next {
                Some(Item::Line(n)) if (n.size - line.size).abs() < 0.5 && n.base - line.base > size * 0.9 => (n.base - line.base).min(size * 1.8),
                _ => size * 1.5,
            }
        };
        if gap > (pitch * 1.22).max(size * 1.15) || gap > size * 2.4 {
            return true;
        }
        if code(line) {
            return false;
        }
        // Headings are broken by hand.
        let large = size > self.doc.body.size * 1.13 && was_same(last, line);
        let level = (last.rect.x - line.rect.x).abs() < 2.0 || ((last.rect.x + last.rect.right()) - (line.rect.x + line.rect.right())).abs() < 6.0;
        if large && level && gap < size * 1.4 && open.len() < 5 && self.doc.body.size > 0.0 && parse_marker(&line.text()).is_none() {
            return false;
        }
        let shade = |l: &Line| shade_behind(&page.source, l.rect);
        if shade(last) != shade(line) {
            return true;
        }
        let (was_bold, is_bold) = (last.all(|k| k.bold), line.all(|k| k.bold));
        if was_bold != is_bold && open.iter().all(|l| l.all(|k| k.bold)) && self.has_room(last, line, left, right) {
            return true;
        }
        if last.parts.len() > 1 || line.parts.len() > 1 {
            let tabbed = |l: &Line| l.parts.len() > 1 && !(l.parts.len() == 2 && marker_part(l));
            if tabbed(last) || tabbed(line) {
                return true;
            }
        }
        if line_runs(last, right).1.is_some() {
            return true;
        }
        if self.has_room(last, line, left, right) {
            return true;
        }
        let text = line.text();
        if let Some((marker, _)) = parse_marker(&text) {
            let indented = line.rect.x > last.rect.x + 1.0 || line.rect.x < last.rect.x - 5.0;
            let after = parse_marker(&first.text()).is_some_and(|(m, _)| follows(&m, &marker));
            if after || matches!(marker, Marker::Bullet(_)) || (indented && open.len() > 1) || last.rect.right() < right - size * 3.0 {
                return true;
            }
        }
        // No first line is set in this far.
        if open.len() == 1 && line.rect.x < last.rect.x - size * 5.0 {
            let middle = |l: &Line| l.rect.x + l.rect.width * 0.5;
            return (middle(last) - middle(line)).abs() > 4.0;
        }
        let centered = |l: &Line| ((l.rect.x - left) - (right - l.rect.right())).abs() < 4.0 && l.rect.x > left + size;
        if centered(last) && centered(line) {
            return false;
        }
        // A first line that is set in, or that hangs out.
        let body = if open.len() > 1 { open[1].rect.x } else { first.rect.x };
        let step = line.rect.x - body;
        if step > size * 0.7 && open.len() > 1 {
            return true;
        }
        if open.len() == 1 && step > size * 0.7 {
            // The second line of a hanging paragraph, unless the ones after it go back.
            return matches!(next, Some(Item::Line(n)) if n.rect.x < line.rect.x - size * 0.7 && (n.rect.x - first.rect.x).abs() < 3.0)
                && parse_marker(&first.text()).is_none();
        }
        if open.len() > 1 && step < -size * 0.7 && (line.rect.x - first.rect.x).abs() < 3.0 {
            return true;
        }
        false
    }

    /// The first word of `line` would have fitted at the end of `last`.
    fn has_room(&self, last: &Line, line: &Line, left: f32, right: f32) -> bool {
        let middle = (last.rect.x - left) - (right - last.rect.right());
        let room = if middle.abs() < 4.0 && last.rect.x > left + last.size { right - left - last.rect.width } else { right - last.rect.right() };
        if line.letters().next().is_some_and(|l| is_rtl(l.ch)) {
            return last.rect.x - left > line.rect.width.min(line.size * 6.0) + line.size;
        }
        room > line.first_word_width() + line.size * 0.9
    }

    fn draft(&mut self, page: &Page, lines: Vec<Line>, left: f32, right: f32) -> Draft {
        let n = lines.len();
        let (first, last) = (&lines[0], &lines[n - 1]);
        let size = usual(lines.iter().map(|l| (l.size, l.letters().count() as f32))).unwrap_or(first.size);
        let mut p = Paragraph { size, ..Paragraph::default() };
        p.leading = if n > 1 { ((last.base - first.base) / (n - 1) as f32).max(size) } else { size * 1.2 };
        let is_code = lines.iter().all(Line::is_code);
        let area = lines.iter().map(|l| l.rect).reduce(PageRect::union).unwrap_or(first.rect);
        p.areas = vec![area];
        p.base = first.base;
        p.shade = shade_behind(&page.source, area);
        p.right_to_left = read::runs_right_to_left(lines.iter().flat_map(Line::letters));
        let text = first.text();
        let marker = if is_code { None } else { parse_marker(&text) };
        let mut leader = None;
        for (i, line) in lines.iter().enumerate() {
            if is_code {
                if i > 0 {
                    p.runs.push(Run { look: line.parts[0].letters[0].look.clone(), what: Inline::Break });
                }
                let step = size * 0.6;
                for _ in 0..((line.rect.x - area.x) / step).round() as usize {
                    push_letter(&mut p.runs, ' ', &line.parts[0].letters[0].look);
                }
            }
            if is_code {
                // Everything stands in columns of the same width.
                let mut end: Option<f32> = None;
                for part in &line.parts {
                    let gap = end.map_or(0, |e| (((part.rect.x - e) / (size * 0.6)).round() as usize).max(1));
                    (0..gap.min(60)).for_each(|_| push_letter(&mut p.runs, ' ', &part.letters[0].look));
                    part.letters.iter().for_each(|l| push_letter(&mut p.runs, l.ch, &l.look));
                    end = Some(part.rect.right());
                }
                continue;
            }
            let (runs, dots) = line_runs(line, right);
            leader = leader.or(dots);
            if i > 0 {
                self.join(&mut p.runs, runs);
            } else {
                p.runs.extend(runs);
            }
        }
        let room = right - last.rect.right();
        let mut text_x = first.rect.x;
        let marker_len = marker.as_ref().map_or(0, |m| m.1);
        if marker.is_some() {
            text_x = if n > 1 {
                lines[1].rect.x
            } else {
                first.letters().skip(marker_len.saturating_sub(first.parts.len() - 1)).find(|l| l.ch != ' ').map_or(first.rect.x, |l| l.x0)
            };
        }
        p.marker = marker.map(|m| m.0);
        if p.right_to_left {
            p.align = Align::Left;
        } else if is_code {
            p.indent = (area.x - left).max(0.0);
        } else if first.parts.len() > 1 && p.marker.is_none() {
            place_line(&mut p, first, left, right);
        } else {
            self.set_align(&mut p, &lines, left, right);
        }
        if let Some(stop) = leader {
            p.tabs = vec![TabStop { at: stop.at - left, ..stop }];
            (p.align, p.indent) = (Align::Left, (first.rect.x - left).max(0.0));
        }
        Draft { left, first_base: first.base, last_base: last.base, room, is_code, marker_len, text_x, p }
    }

    fn set_align(&self, p: &mut Paragraph, lines: &[Line], left: f32, right: f32) {
        let n = lines.len();
        let size = p.size;
        let before = |l: &Line| l.rect.x - left;
        let after = |l: &Line| right - l.rect.right();
        let balanced = |l: &Line| (before(l) - after(l)).abs() < 4.0 + (right - left) * 0.012;
        let set_in = |l: &Line| before(l) > size.min(8.0);
        if p.marker.is_none() && lines.iter().all(balanced) && lines.iter().any(set_in) && !(n > 2 && lines.windows(2).all(|w| (w[0].rect.x - w[1].rect.x).abs() < 1.0)) {
            p.align = Align::Center;
            return;
        }
        let far = |l: &Line| before(l) > (right - left) * 0.12 + after(l) * 2.0;
        if p.marker.is_none() && lines.iter().all(|l| after(l) < 5.0 && far(l)) && (n == 1 || lines.windows(2).any(|w| (w[0].rect.x - w[1].rect.x).abs() > 2.0)) {
            p.align = Align::Right;
            return;
        }
        let rest = if n > 1 { lines[1..].iter().map(before).fold(f32::MAX, f32::min) } else { before(&lines[0]) };
        p.indent = if rest < 1.5 { 0.0 } else { rest };
        let step = before(&lines[0]) - rest;
        if step.abs() > 1.5 {
            p.first_indent = step;
        }
        if n > 2 {
            let ends: Vec<f32> = lines[..n - 1].iter().map(|l| l.rect.right()).collect();
            let far = ends.iter().copied().fold(0.0, f32::max);
            let even = ends.iter().filter(|e| far - **e < 1.6).count();
            if even * 10 >= ends.len() * 8 {
                p.align = Align::Justify;
                p.right_indent = if right - far > size * 1.5 { right - far } else { 0.0 };
            }
        }
    }

    /// Go on with `runs`, which begin a line, after those of the line before.
    fn join(&self, to: &mut Vec<Run>, runs: Vec<Run>) {
        let Some(Run { look, what: Inline::Text(text) }) = to.last_mut() else {
            to.extend(runs);
            return;
        };
        let next = match runs.first() {
            Some(Run { what: Inline::Text(t), .. }) => t.clone(),
            _ => String::new(),
        };
        let next_word = next.split(' ').next().unwrap_or("");
        let last_char = text.chars().next_back().unwrap_or(' ');
        if last_char == '\u{AD}' || last_char == '-' {
            text.pop();
            let word = text.rsplit(' ').next().unwrap_or("");
            let clean = |s: &str| s.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
            let (whole, split) = (clean(&format!("{word}{next_word}")), clean(&format!("{word}-{next_word}")));
            let small = word.chars().next_back().is_some_and(char::is_lowercase) && next_word.starts_with(char::is_lowercase);
            let keep = self.words.contains(&split) && !self.words.contains(&whole);
            if keep || !(small && last_char == '\u{AD}' || self.words.contains(&whole)) {
                text.push('-');
            }
        } else if !matches!(last_char, ' ' | '-' | '\u{2010}' | '—' | '/') && !(is_cjk(last_char) && next.starts_with(is_cjk)) {
            let same = runs.first().is_some_and(|r| r.look == *look);
            if same || !(look.underline || look.strike || look.link.is_some()) {
                text.push(' ');
            } else {
                let look = Look { underline: false, strike: false, link: None, ..look.clone() };
                to.push(Run { look, what: Inline::Text(" ".into()) });
            }
        } else if last_char == '-' && text.ends_with(" -") {
            text.push(' ');
        }
        for run in runs {
            match (to.last_mut(), &run.what) {
                (Some(Run { look, what: Inline::Text(a) }), Inline::Text(b)) if *look == run.look => a.push_str(b),
                _ => to.push(run),
            }
        }
    }

    /// Add what a column holds, going on with the paragraph before it if that was cut.
    fn append(&mut self, blocks: Vec<(Block, Option<Draft>)>, page: Option<u32>, page_break: bool) {
        let mut blocks = blocks.into_iter().peekable();
        let starts_break = page_break;
        if let Some((block, draft)) = blocks.peek().cloned() {
            let joined = match (&block, draft) {
                (Block::Paragraph(p), Some(d)) => !starts_break && self.continue_paragraph(p, &d, page),
                (Block::Table(t), _) if page.is_some() => self.continue_table(t),
                _ => false,
            };
            if joined {
                blocks.next();
            }
        }
        let mut anchor = page;
        for (i, (mut block, draft)) in blocks.enumerate() {
            let paragraph = match &mut block {
                Block::Paragraph(p) | Block::Picture { paragraph: p, .. } => Some(p),
                _ => None,
            };
            if i == 0 && starts_break && paragraph.is_none() {
                // Tables cannot begin a page themselves.
                let p = Paragraph { page_break: true, size: 1.0, leading: 1.0, anchors: anchor.take().into_iter().collect(), ..Paragraph::default() };
                self.section().push(Block::Paragraph(p));
            } else if let Some(p) = paragraph {
                p.anchors.extend(anchor.take());
                p.page_break |= i == 0 && starts_break;
            }
            if let (Block::Paragraph(p), Some(d)) = (&mut block, &draft) {
                p.space_after = if d.is_code { -1.0 } else { 0.0 };
                self.note_draft(p, d);
            }
            self.section().push(block);
        }
    }

    /// Keep what later steps need to know: how much the last line had room for, and whether all
    /// of it is bold.
    fn note_draft(&mut self, p: &mut Paragraph, d: &Draft) {
        p.space_after = 0.0;
        if p.marker.is_some() {
            // Where the text of the item stands, and how long its marker is.
            p.indent = d.text_x - d.left;
            p.first_indent = p.first_indent.min(0.0);
            p.tabs = vec![TabStop { at: d.marker_len as f32, align: Align::Left, dots: false }];
        }
        p.space_after = -(d.room.max(0.0) + 1.0);
    }

    fn continue_paragraph(&mut self, next: &Paragraph, d: &Draft, page: Option<u32>) -> bool {
        let mut runs = next.runs.clone();
        let sections = self.doc.sections.len();
        // The section that this goes to may have just begun.
        let last = self.doc.sections[..sections].iter_mut().rev().find_map(|s| s.blocks.last_mut());
        let Some(Block::Paragraph(last)) = last else { return false };
        let ended = -last.space_after - 1.0;
        let end = last.runs.iter().rev().find_map(|r| if let Inline::Text(t) = &r.what { t.trim_end().chars().next_back() } else { None });
        let start = next.runs.iter().find_map(|r| if let Inline::Text(t) = &r.what { t.chars().next() } else { None });
        let (Some(end), Some(start)) = (end, start) else { return false };
        let alike = (last.size - next.size).abs() < 0.6
            && last.shade == next.shade
            && next.marker.is_none()
            && !d.is_code
            && !last.line_below
            && last.align != Align::Center
            && next.align != Align::Center
            && next.align != Align::Right
            && next.first_indent < next.size * 0.7;
        let first_word: f32 = next.size * 2.0;
        let goes_on = start.is_lowercase() || (end == '\u{AD}' || end == ',') || !matches!(end, '.' | '!' | '?' | ':' | '”' | '"' | ';');
        let full = ended < first_word.max(last.size * 3.0);
        let bold = |p: &Paragraph| p.runs.iter().all(|r| r.look.bold);
        if !alike || !full || !goes_on || bold(last) != bold(next) {
            return false;
        }
        let mut to = std::mem::take(&mut last.runs);
        let anchors = page.into_iter().collect::<Vec<u32>>();
        let words = std::mem::take(&mut runs);
        self.join(&mut to, words);
        let last = self.doc.sections.iter_mut().rev().find_map(|s| s.blocks.last_mut());
        if let Some(Block::Paragraph(last)) = last {
            last.runs = to;
            last.areas.extend(&next.areas);
            last.anchors.extend(anchors);
            last.space_after = -(d.room.max(0.0) + 1.0);
        }
        true
    }

    fn continue_table(&mut self, next: &Table) -> bool {
        let Some(Block::Table(last)) = self.section().last_mut() else { return false };
        let same = last.widths.len() == next.widths.len() && last.widths.iter().zip(&next.widths).all(|(a, b)| (a - b).abs() < 4.0);
        if !same {
            return false;
        }
        let text = |row: &(f32, Vec<Cell>)| -> String {
            row.1.iter().flat_map(|c| &c.blocks).flat_map(|p| &p.runs).filter_map(|r| if let Inline::Text(t) = &r.what { Some(t.as_str()) } else { None }).collect()
        };
        let repeated = matches!((last.rows.first(), next.rows.first()), (Some(a), Some(b)) if text(a) == text(b));
        last.rows.extend(next.rows.iter().skip(usize::from(repeated)).cloned());
        true
    }
}

fn is_rtl(ch: char) -> bool {
    matches!(ch, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}')
}

fn is_cjk(ch: char) -> bool {
    matches!(ch, '\u{3000}'..='\u{9FFF}' | '\u{FF00}'..='\u{FFEF}')
}

fn was_same(a: &Line, b: &Line) -> bool {
    a.parts.len() == 1 && b.parts.len() == 1 && a.all(|k| k.bold) == b.all(|k| k.bold) && a.parts[0].letters[0].look.color == b.parts[0].letters[0].look.color
}

fn marker_part(l: &Line) -> bool {
    let t = l.parts[0].text();
    parse_marker(&format!("{t}\tx")).is_some_and(|m| m.1 > t.chars().count())
}

/// Read a bullet or number at the start of a line. Also tells how many letters it has with the
/// space after it.
fn parse_marker(text: &str) -> Option<(Marker, usize)> {
    let (head, rest) = text.split_once([' ', '\t'])?;
    if rest.trim().is_empty() {
        return None;
    }
    let len = head.chars().count() + 1;
    let first = head.chars().next()?;
    if len == 2 && "•◦▪▫●○■□‣⁃–—-*·➢➤►▶✓✔❖◆◇→∙⦁".contains(first) {
        return Some((Marker::Bullet(first), len));
    }
    let before = if matches!(first, '(' | '[') { first.to_string() } else { String::new() };
    let core = &head[before.len()..];
    // A number without anything after it needs a wide gap.
    if text[head.len()..].starts_with('\t') && head.len() <= 2 && head.chars().all(|c| c.is_ascii_digit()) {
        return Some((Marker::Number { counting: Counting::Digits, value: head.parse().ok()?, before, after: String::new() }, len));
    }
    let end = core.find(|c: char| !c.is_ascii_alphanumeric())?;
    let (value, after) = core.split_at(end);
    let closes = match before.as_str() {
        "(" => after == ")",
        "[" => after == "]",
        _ => after == "." || after == ")" || (after == ":" && value.chars().all(|c| c.is_ascii_digit())),
    };
    if !closes || value.is_empty() {
        return None;
    }
    let (counting, value) = if value.chars().all(|c| c.is_ascii_digit()) && value.len() <= 3 {
        (Counting::Digits, value.parse().ok()?)
    } else if value.chars().all(|c| "ivx".contains(c)) {
        (Counting::LowerRoman, roman(value)?)
    } else if value.len() == 1 && first_is(value, char::is_lowercase) {
        (Counting::LowerLetters, u32::from(value.as_bytes()[0] - b'a') + 1)
    } else if value.len() == 1 && (before == "(" || after == ".") && first_is(value, char::is_uppercase) {
        (Counting::UpperLetters, u32::from(value.as_bytes()[0] - b'A') + 1)
    } else if value.chars().all(|c| "IVX".contains(c)) {
        (Counting::UpperRoman, roman(&value.to_lowercase())?)
    } else {
        return None;
    };
    Some((Marker::Number { counting, value, before, after: after.to_string() }, len))
}

fn first_is(text: &str, is: impl Fn(char) -> bool) -> bool {
    text.chars().next().is_some_and(is)
}

fn roman(text: &str) -> Option<u32> {
    let value = |c| match c {
        'i' => 1,
        'v' => 5,
        _ => 10,
    };
    let digits: Vec<i32> = text.chars().map(value).collect();
    let sum: i32 = digits.iter().enumerate().map(|(i, d)| if digits.get(i + 1).is_some_and(|n| n > d) { -d } else { *d }).sum();
    u32::try_from(sum).ok().filter(|n| *n > 0 && *n < 40)
}

/// Whether `b` is the item after `a`.
fn follows(a: &Marker, b: &Marker) -> bool {
    match (a, b) {
        (Marker::Bullet(a), Marker::Bullet(b)) => a == b,
        (
            Marker::Number { value: v, before: x, after: y, counting: a },
            Marker::Number { value: w, before: p, after: q, counting: b },
        ) => *w == v + 1 && x == p && y == q && a == b,
        _ => false,
    }
}

pub fn text_of(p: &Paragraph) -> String {
    p.runs
        .iter()
        .map(|r| match &r.what {
            Inline::Text(t) => t.as_str(),
            Inline::Break => "\n",
            Inline::Tab => "\t",
            _ => "",
        })
        .collect()
}

/// The text in each cell. One that goes over several columns fills the first of them.
pub fn cells_of(t: &Table) -> Vec<Vec<String>> {
    let texts = |c: &Cell| {
        let text = c.blocks.iter().map(text_of).collect::<Vec<_>>().join(" ");
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        std::iter::once(text).chain(std::iter::repeat_n(String::new(), c.span.max(1) - 1))
    };
    t.rows.iter().map(|(_, cells)| cells.iter().flat_map(texts).collect()).collect()
}

fn paragraphs_mut(doc: &mut Document) -> impl Iterator<Item = &mut Paragraph> {
    doc.sections.iter_mut().flat_map(|s| &mut s.blocks).filter_map(|b| if let Block::Paragraph(p) = b { Some(p) } else { None })
}

/// Tell headings from text by their size, weight and the PDF's own list of contents.
fn set_roles(doc: &mut Document, outline: &[OutlineItem]) {
    fn walk(items: &[OutlineItem], level: u8, out: &mut HashMap<String, u8>) {
        for i in items {
            out.entry(plain(&i.title)).or_insert(level);
            walk(&i.children, (level + 1).min(6), out);
        }
    }
    fn plain(text: &str) -> String {
        text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    }
    let mut listed = HashMap::new();
    walk(outline, 1, &mut listed);
    let body = doc.body.size;
    let bold_body = {
        let (mut bold, mut all) = (0, 0);
        for r in paragraphs_mut(doc).flat_map(|p| &p.runs) {
            if let Inline::Text(t) = &r.what {
                all += t.len();
                bold += if r.look.bold { t.len() } else { 0 };
            }
        }
        bold * 2 > all
    };
    // How each heading looks: its size, and whether it is bold.
    let look = |p: &Paragraph| {
        let bold = p.runs.iter().filter(|r| matches!(&r.what, Inline::Text(t) if t.chars().any(char::is_alphanumeric))).all(|r| r.look.bold);
        ((p.size * 2.0).round() as i32, bold)
    };
    let mut centered: Vec<bool> = Vec::new();
    let mut kinds: Vec<(i32, bool)> = Vec::new();
    let mut marked: Vec<Option<Option<u8>>> = Vec::new();
    let count = paragraphs_mut(doc).count();
    for (i, p) in paragraphs_mut(doc).enumerate() {
        let text = text_of(p);
        let words = text.split_whitespace().count();
        let has_letters = text.chars().filter(|c| c.is_alphabetic()).count() >= 2;
        let by_outline = listed.get(&plain(&text)).copied().filter(|_| has_letters);
        let (_, bold) = look(p);
        let mono = p.runs.iter().all(|r| r.look.mono) && !doc_mono(p);
        let end = text.trim_end().chars().next_back().unwrap_or(' ');
        let bullet = matches!(p.marker, Some(Marker::Bullet(_)));
        let large = p.size > body * 1.13;
        let is_heading = has_letters
            && !mono
            && !bullet
            && p.tabs.iter().all(|t| !t.dots)
            && words <= 22
            && i + 1 < count.max(2)
            && !read::is_caption(&text)
            && (large || (bold && !bold_body && words <= 14 && !matches!(end, '.' | ',' | ';' | ':') && p.size > body * 0.95));
        centered.push(p.align == Align::Center);
        marked.push(match by_outline {
            Some(level) => Some(Some(level)),
            None if is_heading => Some(None),
            None => None,
        });
        if is_heading && !kinds.contains(&look(p)) {
            kinds.push(look(p));
        }
    }
    kinds.sort_by(|a, b| b.cmp(a));
    // The largest text at the start is the title.
    let first = marked.iter().position(Option::is_some);
    let largest = kinds.first().copied();
    let mut has_title = false;
    let mut title_place = None;
    let title = paragraphs_mut(doc).enumerate().find(|(i, _)| Some(*i) == first).map(|(_, p)| look(p));
    if let (Some(title), Some(largest)) = (title, largest)
        && title.0 == largest.0
        && title.0 as f32 > body * 2.0 * 1.25
    {
        let place = first.is_some_and(|i| centered[i]);
        let same = paragraphs_mut(doc).zip(&marked).filter(|(p, m)| m.is_some() && look(p) == title).count();
        let alike = paragraphs_mut(doc).zip(&marked).zip(&centered).filter(|((p, m), c)| m.is_some() && look(p) == title && **c == place).count();
        has_title = alike <= 2 && marked.iter().flatten().count() > 1 || alike == 1;
        title_place = has_title.then_some(place);
        if has_title && same == alike && marked.iter().flatten().count() > same {
            kinds.retain(|k| *k != title);
        }
    }
    for (p, mark) in paragraphs_mut(doc).zip(marked) {
        let Some(level) = mark else { continue };
        if has_title && Some(look(p)) == title && Some(p.align == Align::Center) == title_place {
            (p.role, p.marker) = (Role::Title, None);
            continue;
        }
        let by_kind = kinds.iter().position(|k| *k == look(p)).map_or(1, |n| n as u8 + 1);
        p.role = Role::Heading(level.unwrap_or(by_kind).clamp(1, 6));
        if p.marker.take().is_some() {
            // The number stays part of the heading's text.
            p.indent = 0.0;
            p.first_indent = 0.0;
            p.tabs.clear();
        }
    }
}

fn doc_mono(p: &Paragraph) -> bool {
    p.size > 16.0
}

/// Make footnotes of small text at the end of pages whose number stands in the text.
fn set_notes(doc: &mut Document) {
    let body = doc.body.size;
    let number = |p: &Paragraph| -> Option<(u32, usize)> {
        let Some(Run { look, what: Inline::Text(t) }) = p.runs.first() else { return None };
        if p.size > body * 0.93 || look.script != 1 {
            return None;
        }
        let digits: String = t.trim_start().chars().take_while(char::is_ascii_digit).collect();
        (digits.len() == t.trim().len()).then_some(())?;
        Some((digits.parse().ok()?, t.len()))
    };
    let mut notes: Vec<(usize, usize, u32)> = Vec::new();
    for (s, section) in doc.sections.iter().enumerate() {
        for (b, block) in section.blocks.iter().enumerate() {
            if let Block::Paragraph(p) = block
                && let Some((n, _)) = number(p)
            {
                notes.push((s, b, n));
            }
        }
    }
    // Word counts them itself, so this only works if they are counted from 1 in the PDF.
    if notes.is_empty() || !notes.iter().enumerate().all(|(i, n)| n.2 as usize == i + 1) {
        return;
    }
    let mut marks: Vec<(usize, usize, usize)> = Vec::new();
    for (s, section) in doc.sections.iter().enumerate() {
        for (b, block) in section.blocks.iter().enumerate() {
            let Block::Paragraph(p) = block else { continue };
            for (r, run) in p.runs.iter().enumerate() {
                if let Inline::Text(t) = &run.what
                    && run.look.script == 1
                    && !(r == 0 && number(p).is_some())
                    && t.trim().parse::<usize>().ok() == Some(marks.len() + 1)
                {
                    marks.push((s, b, r));
                }
            }
        }
    }
    if marks.len() != notes.len() {
        return;
    }
    for (i, (s, b, r)) in marks.into_iter().enumerate() {
        if let Block::Paragraph(p) = &mut doc.sections[s].blocks[b] {
            p.runs[r].what = Inline::Note(i);
        }
    }
    for (s, b, _) in notes.into_iter().rev() {
        let Block::Paragraph(mut p) = doc.sections[s].blocks.remove(b) else { continue };
        p.runs.remove(0);
        if let Some(Run { what: Inline::Text(t), .. }) = p.runs.first_mut() {
            *t = t.trim_start().to_string();
        }
        doc.notes.insert(0, p.runs);
        // The text around it goes on.
        join_neighbors(&mut doc.sections[s].blocks, b);
    }
}

/// Join the paragraphs before and at `at` if the first one stops in the middle of a sentence.
fn join_neighbors(blocks: &mut Vec<Block>, at: usize) {
    if at == 0 || at >= blocks.len() {
        return;
    }
    let (Block::Paragraph(a), Block::Paragraph(b)) = (&blocks[at - 1], &blocks[at]) else { return };
    let goes_on = !text_of(a).trim_end().ends_with(['.', '!', '?', ':']) && text_of(b).starts_with(char::is_lowercase);
    if !goes_on || (a.size - b.size).abs() > 0.6 || a.role != b.role || b.marker.is_some() {
        return;
    }
    let Block::Paragraph(b) = blocks.remove(at) else { return };
    if let Block::Paragraph(a) = &mut blocks[at - 1] {
        match a.runs.last_mut() {
            Some(Run { what: Inline::Text(t), .. }) if t.ends_with('\u{AD}') => {
                t.pop();
            }
            Some(Run { what: Inline::Text(t), .. }) => t.push(' '),
            _ => {}
        }
        a.runs.extend(b.runs);
        a.areas.extend(b.areas);
        a.anchors.extend(b.anchors);
    }
}

/// Make lists of paragraphs with bullets and numbers.
fn set_lists(doc: &mut Document) {
    let mut lists: Vec<Vec<ListLevel>> = Vec::new();
    let markers: Vec<Option<(Marker, f32)>> =
        paragraphs_mut(doc).map(|p| p.marker.clone().map(|m| (m, p.indent + p.first_indent))).collect();
    let is_item = |i: usize| -> bool {
        let Some((marker, x)) = &markers[i] else { return false };
        match marker {
            Marker::Bullet('-' | '–' | '—' | '*' | '·' | '→') => {
                // These also begin lines of other text.
                let near = [i.checked_sub(1), Some(i + 1)].into_iter().flatten().filter_map(|n| markers.get(n)?.as_ref());
                near.into_iter().any(|(m, y)| m == marker && (x - y).abs() < 4.0)
            }
            Marker::Bullet(_) => true,
            Marker::Number { value, counting, .. } => {
                let around = i.saturating_sub(12)..(i + 13).min(markers.len());
                let has_next = around.clone().any(|n| n != i && markers[n].as_ref().is_some_and(|(m, _)| follows(marker, m) || follows(m, marker)));
                has_next || (*value == 1 && *counting == Counting::Digits)
            }
        }
    };
    let items: Vec<bool> = (0..markers.len()).map(is_item).collect();
    // Open levels: where they stand, their list and depth, and the last number.
    let mut open: Vec<(f32, usize, u8, Marker)> = Vec::new();
    for (p, item) in paragraphs_mut(doc).zip(items) {
        let Some(marker) = p.marker.clone() else {
            if p.role != Role::Body {
                open.clear();
            }
            continue;
        };
        let cut = p.tabs.first().map_or(0, |t| t.at as usize);
        p.tabs.clear();
        if !item {
            p.marker = None;
            if p.runs.iter().any(|r| r.what == Inline::Tab) {
                p.tabs.push(TabStop { at: p.indent, align: Align::Left, dots: false });
            }
            continue;
        }
        let x = p.indent + p.first_indent.min(0.0);
        let at = if p.first_indent < 0.0 { x } else { (p.indent - p.size * 1.2).max(0.0) };
        remove_letters(&mut p.runs, cut);
        while open.last().is_some_and(|o| o.0 > at + 4.0) {
            open.pop();
        }
        let (list, depth) = match open.last().cloned() {
            Some((o, list, depth, last)) if (o - at).abs() <= 4.0 && follows(&last, &marker) => {
                open.pop();
                (list, depth)
            }
            Some((o, list, depth, _)) if at > o + 4.0 && depth < 8 && starts_list(&marker) => {
                let levels = &mut lists[list];
                let fits = levels.get(depth as usize + 1).is_none_or(|l| same_kind(&l.marker, &marker));
                if fits {
                    if levels.len() == depth as usize + 1 {
                        levels.push(ListLevel { marker: marker.clone(), indent: p.indent, hanging: p.indent - at });
                    }
                    (list, depth + 1)
                } else {
                    lists.push(vec![ListLevel { marker: marker.clone(), indent: p.indent, hanging: p.indent - at }]);
                    (lists.len() - 1, 0)
                }
            }
            other => {
                if other.is_some_and(|o| (o.0 - at).abs() <= 4.0) {
                    open.pop();
                }
                lists.push(vec![ListLevel { marker: marker.clone(), indent: p.indent, hanging: p.indent - at }]);
                (lists.len() - 1, 0)
            }
        };
        open.push((at, list, depth, marker));
        p.list = Some((list, depth));
        p.first_indent = 0.0;
    }
    doc.lists = lists;
}

fn starts_list(m: &Marker) -> bool {
    matches!(m, Marker::Bullet(_) | Marker::Number { value: 1, .. })
}

fn same_kind(a: &Marker, b: &Marker) -> bool {
    match (a, b) {
        (Marker::Bullet(a), Marker::Bullet(b)) => a == b,
        (Marker::Number { counting: a, before: x, after: y, .. }, Marker::Number { counting: b, before: p, after: q, .. }) => {
            a == b && x == p && y == q
        }
        _ => false,
    }
}

fn remove_letters(runs: &mut Vec<Run>, mut count: usize) {
    while count > 0 && !runs.is_empty() {
        match &mut runs[0].what {
            Inline::Text(t) if t.chars().count() > count => {
                *t = t.chars().skip(count).collect::<String>().trim_start().to_string();
                return;
            }
            Inline::Text(t) => {
                count -= t.chars().count();
                runs.remove(0);
            }
            _ => {
                count = count.saturating_sub(1);
                runs.remove(0);
            }
        }
    }
    if let Some(Run { what: Inline::Text(t), .. }) = runs.first_mut() {
        *t = t.trim_start().to_string();
    }
}

/// Settle how most paragraphs are, and set the space between them.
fn set_defaults(doc: &mut Document) {
    let body = doc.body.size;
    let mut leadings = Vec::new();
    let (mut even, mut ragged) = (0, 0);
    for p in paragraphs_mut(doc) {
        let letters = text_of(p).len();
        if p.role == Role::Body && (p.size - body).abs() < 0.6 && p.leading > 0.0 && letters > 100 {
            leadings.push((p.leading, letters as f32));
            if p.align == Align::Justify { even += letters } else { ragged += letters }
        }
    }
    doc.body_leading = usual(leadings.into_iter()).unwrap_or(body * 1.2);
    doc.body_align = if even > ragged { Align::Justify } else { Align::Left };
    let (align, leading) = (doc.body_align, doc.body_leading);
    for p in paragraphs_mut(doc) {
        p.space_after = 0.0;
        let single = (p.leading - p.size * 1.2).abs() < 0.01;
        if single && p.role == Role::Body && (p.size - body).abs() < 0.6 {
            // A single line stands where it would with others around it.
            p.space_before = (p.space_before - (leading - p.leading)).max(0.0);
            p.leading = leading;
        }
        if p.role == Role::Body && p.align == Align::Left && align == Align::Justify && !p.right_to_left && p.tabs.is_empty() && text_of(p).len() > 60 && !text_of(p).contains('\n') {
            p.align = align;
        }
        // Lines that are set in at both sides.
        for r in &mut p.runs {
            if let Inline::Text(t) = &mut r.what
                && t.contains('\u{AD}')
            {
                *t = t.replace('\u{AD}', "-");
            }
        }
        while let Some(Run { what: Inline::Text(t), .. }) = p.runs.last_mut()
            && t.ends_with(' ')
        {
            t.pop();
            if t.is_empty() {
                p.runs.pop();
            }
        }
    }
    for b in doc.sections.iter_mut().flat_map(|s| &mut s.blocks) {
        let Block::Table(t) = b else { continue };
        for p in t.rows.iter_mut().flat_map(|r| &mut r.1).flat_map(|c| &mut c.blocks) {
            (p.marker, p.space_after) = (None, 0.0);
            for r in &mut p.runs {
                if let Inline::Text(t) = &mut r.what {
                    *t = t.replace('\u{AD}', "-");
                }
            }
        }
    }
}

/// Links can only lead to pages that begin somewhere in the text.
fn anchor_links(doc: &mut Document) {
    let mut wanted = HashSet::new();
    let mut anchored = HashSet::new();
    for s in &doc.sections {
        for b in &s.blocks {
            let list: Vec<&Paragraph> = match b {
                Block::Paragraph(p) | Block::Picture { paragraph: p, .. } => vec![p],
                Block::Table(t) => t.rows.iter().flat_map(|r| &r.1).flat_map(|c| &c.blocks).collect(),
                Block::ColumnBreak => Vec::new(),
            };
            for p in list {
                anchored.extend(p.anchors.iter().copied());
                wanted.extend(p.runs.iter().filter_map(|r| match r.look.link {
                    Some(LinkTarget::InternalPage(page, _)) => Some(page.0),
                    _ => None,
                }));
            }
        }
    }
    let keep = |link: &Option<LinkTarget>| !matches!(link, Some(LinkTarget::InternalPage(page, _)) if !anchored.contains(&page.0));
    for s in &mut doc.sections {
        for b in &mut s.blocks {
            let list: Vec<&mut Paragraph> = match b {
                Block::Paragraph(p) | Block::Picture { paragraph: p, .. } => vec![p],
                Block::Table(t) => t.rows.iter_mut().flat_map(|r| &mut r.1).flat_map(|c| &mut c.blocks).collect(),
                Block::ColumnBreak => Vec::new(),
            };
            for p in list {
                p.anchors.retain(|a| wanted.contains(a));
                p.runs.iter_mut().filter(|r| !keep(&r.look.link)).for_each(|r| r.look.link = None);
            }
        }
    }
}
