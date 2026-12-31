//! Finds lines of text, tables and pictures on a page.

use std::collections::HashMap;

use super::{Face, Glyph, Look, Shape, ShapeKind, TextMark, WordPage};
use crate::geometry::{PagePoint, PageRect};
use crate::text_structure::expand_ligature;

#[derive(Debug, Clone, PartialEq)]
pub struct Letter {
    pub ch: char,
    pub look: Look,
    pub x0: f32,
    pub x1: f32,
}

/// Text on one line without a wide gap in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub letters: Vec<Letter>,
    pub rect: PageRect,
    pub base: f32,
    pub size: f32,
    pub turned: bool,
}

impl Piece {
    pub fn text(&self) -> String {
        self.letters.iter().map(|l| l.ch).collect()
    }

    fn from_letters(mut letters: Vec<Letter>, top: f32, bottom: f32, base: f32, turned: bool) -> Option<Self> {
        while letters.last().is_some_and(|l| l.ch == ' ') {
            letters.pop();
        }
        let blank = letters.iter().take_while(|l| l.ch == ' ').count();
        letters.drain(..blank);
        if letters.is_empty() {
            return None;
        }
        let x0 = letters.iter().map(|l| l.x0).fold(f32::INFINITY, f32::min);
        let x1 = letters.iter().map(|l| l.x1).fold(f32::NEG_INFINITY, f32::max);
        let size = usual(letters.iter().filter(|l| l.look.script == 0).map(|l| (l.look.size, 1.0)))
            .unwrap_or(letters[0].look.size);
        Some(Self { letters, rect: PageRect::new(x0, top, x1 - x0, bottom - top), base, size, turned })
    }

    /// Cut it where a gap is wider than `gap` letters or goes across one of `at`.
    pub fn split(self, gap: f32, at: &[f32]) -> Vec<Piece> {
        let (top, bottom, base, turned, size) = (self.rect.y, self.rect.bottom(), self.base, self.turned, self.size);
        let mut out = Vec::new();
        let mut part: Vec<Letter> = Vec::new();
        for letter in self.letters {
            if let Some(last) = part.iter().rev().find(|l| l.ch != ' ')
                && letter.ch != ' '
            {
                let crosses = at.iter().any(|x| (last.x0 + last.x1) * 0.5 < *x && (letter.x0 + letter.x1) * 0.5 > *x);
                if letter.x0 - last.x1 > gap * size || crosses {
                    out.extend(Piece::from_letters(std::mem::take(&mut part), top, bottom, base, turned));
                }
            }
            part.push(letter);
        }
        out.extend(Piece::from_letters(part, top, bottom, base, turned));
        out
    }
}

/// The value that has the most weight, with those close to it.
pub fn usual(values: impl Iterator<Item = (f32, f32)>) -> Option<f32> {
    let mut sums: Vec<(i32, f32, f32)> = Vec::new();
    for (value, weight) in values {
        let key = (value * 2.0).round() as i32;
        match sums.iter_mut().find(|s| s.0 == key) {
            Some(s) => {
                s.1 += weight;
                s.2 += value * weight;
            }
            None => sums.push((key, weight, value * weight)),
        }
    }
    sums.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(|s| s.2 / s.1.max(f32::MIN_POSITIVE))
}

pub fn median(mut values: Vec<f32>) -> Option<f32> {
    values.sort_by(f32::total_cmp);
    values.get(values.len() / 2).copied()
}

fn is_right_to_left(ch: char) -> bool {
    matches!(ch, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}')
}

pub fn runs_right_to_left<'a>(letters: impl Iterator<Item = &'a Letter>) -> bool {
    let (mut right, mut left) = (0, 0);
    for l in letters {
        right += usize::from(is_right_to_left(l.ch));
        left += usize::from(l.ch.is_alphabetic() && !is_right_to_left(l.ch));
    }
    right > left
}

/// Many journals use fonts for signs whose letters say something else, such as "¼" for "=".
fn journal_sign(ch: char, font: &str) -> Option<char> {
    if !font.contains("AdvP") {
        return None;
    }
    let (from, to) = if font.contains("AdvP4C4E74") {
        ("!'0128[fgjk¼½Þðþ-\u{2}\u{3}\u{4}\u{5}\u{6}\u{7}", "→′′∞∈∀∪{}|‖=[)(+··•−×∼]")
    } else if font.contains("AdvP4C4E51") {
        (":;", ".,")
    } else if font.contains("AdvPSMP10") {
        ("abcdeghjklnpqrswx/", "αβγδεηθκλμξπρστψωφ")
    } else if font.contains("AdvPSMP4") {
        ("P", "≥")
    } else if font.contains("AdvPSMSAM10") {
        ("6", "≤")
    } else if font.contains("AdvPSUnvNCp") {
        ("U", "✓")
    } else {
        return None;
    };
    from.chars().zip(to.chars()).find(|(f, _)| *f == ch).map(|(_, t)| t)
}

/// Letters that fonts of symbols use for bullets and ticks.
fn plain_symbol(ch: char, font: &str) -> char {
    if let Some(sign) = journal_sign(ch, font) {
        return sign;
    }
    match ch {
        '\u{2}' | '\u{AD}' => '\u{AD}',
        '\u{A0}' | '\u{2007}' | '\u{202F}' | '\t' => ' ',
        '\u{F0B7}' | '\u{F0A8}' | '\u{F06C}' | '\u{F09F}' => '•',
        '\u{F0A7}' | '\u{F06E}' => '▪',
        '\u{F0D8}' => '➢',
        '\u{F0FC}' => '✓',
        '\u{F0E0}' => '→',
        '\u{F02D}' => '–',
        '\u{F020}'..='\u{F07E}' if font.contains("Symbol") => char::from_u32(ch as u32 - 0xF000).unwrap_or(ch),
        c => c,
    }
}

/// Some files print a letter twice to make it bolder.
fn is_repeated(g: &Glyph, part: &[Letter], base: f32) -> bool {
    let mut last = part.iter().rev().take(3);
    last.any(|l| l.ch == g.ch && (l.x0 - g.rect.x).abs() < g.rect.width * 0.3 && (base - g.base).abs() < g.size * 0.12)
}

/// Others print whole lines on top of each other, not always in quite the same place.
fn without_copies(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut seen: HashMap<String, Vec<(f32, f32)>> = HashMap::new();
    let mut is_new = |p: &Piece| {
        let places = seen.entry(p.text()).or_default();
        let near = p.letters.len().min(6) as f32 / 6.0 * p.size * 0.7;
        let is_copy = places.iter().any(|(x, y)| (x - p.rect.x).abs() < near && (y - p.base).abs() < near);
        places.push((p.rect.x, p.base));
        !is_copy
    };
    let keep: Vec<bool> = pieces.iter().map(&mut is_new).collect();
    pieces.into_iter().zip(keep).filter_map(|(p, keep)| keep.then_some(p)).collect()
}

/// Put the letters of a page together to pieces of lines.
pub fn pieces(page: &WordPage) -> Vec<Piece> {
    let nothing = Face::default();
    let mut out = Vec::new();
    let mut part: Vec<Letter> = Vec::new();
    let (mut top, mut bottom, mut base, mut size, mut turned) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32, false);
    // Marks of an accent and its letter are sometimes set on top of each other.
    let mut pending_space = false;
    for g in &page.glyphs {
        let is_end = g.ch == '\n' || g.ch == '\r';
        let face = page.faces.get(usize::from(g.face)).unwrap_or(&nothing);
        let ch = plain_symbol(g.ch, &face.font);
        if is_end || (ch.is_control() && ch != '\u{AD}') || ch == '\u{FFFE}' || ch == '\u{FFFF}' {
            pending_space |= is_end;
            continue;
        }
        if ch == ' ' {
            pending_space = true;
            continue;
        }
        if g.rect.width <= 0.0 && g.rect.height <= 0.0 {
            continue;
        }
        if is_repeated(g, &part, base) {
            continue;
        }
        let (x0, x1) = (g.rect.x, g.rect.right());
        let mut script = 0;
        let fits = part.last().is_some_and(|last| {
            let big = size.max(g.size);
            let backwards = is_right_to_left(ch) || is_right_to_left(last.ch);
            let gap = if backwards && x1 <= last.x0 + big * 0.5 { last.x0 - x1 } else { x0 - last.x1 };
            let shift = base - g.base;
            if g.turned != turned || gap > big * 1.6 || gap < -big * if backwards { 3.0 } else { 0.9 } {
                return false;
            }
            if shift.abs() <= big * 0.12 {
                return true;
            }
            // Small letters above or below the line.
            let small = g.size < size * 0.88 || (last.look.script != 0 && (last.look.size - g.size).abs() < 0.5);
            if small && shift.abs() < size * 0.65 && gap < size * 0.5 {
                script = if shift > 0.0 { 1 } else { -1 };
                return true;
            }
            // The line begins with them.
            if g.size > size * 1.14 && shift.abs() < g.size * 0.65 && part.len() <= 3 && gap < g.size * 0.5 {
                script = 2;
                return true;
            }
            false
        });
        if script == 2 {
            let raised = if base < g.base { 1 } else { -1 };
            part.iter_mut().for_each(|l| l.look.script = raised);
            (base, size, script) = (g.base, g.size, 0);
        }
        if !fits {
            out.extend(Piece::from_letters(std::mem::take(&mut part), top, bottom, base, turned));
            (top, bottom, base, size, turned) = (g.rect.y, g.rect.bottom(), g.base, g.size, g.turned);
            pending_space = false;
        }
        if script == 0 {
            size = size.max(g.size);
            (top, bottom) = (top.min(g.rect.y), bottom.max(g.rect.bottom()));
        }
        let middle = PagePoint::new((x0 + x1) * 0.5, g.base - g.size * 0.3);
        let look = Look {
            font: face.font.clone(),
            size: g.size,
            bold: face.bold,
            italic: face.italic,
            mono: face.mono,
            script,
            color: face.color,
            link: page.links.iter().find(|l| l.0.contains(middle)).map(|l| l.1.clone()),
            ..Look::default()
        };
        if let Some(last) = part.last() {
            let gap = x0 - last.x1;
            let wide = gap > size * if last.look.mono { 0.45 } else { 0.17 };
            // PDFs do not say where words end next to raised letters, so only the gap tells.
            pending_space &= last.look.script == script || gap > size * 0.1;
            if last.ch != ' ' && (wide || (pending_space && gap > -size * 0.3) || (pending_space && is_right_to_left(ch))) {
                let mut space = last.look.clone();
                space.script = if last.look.script == script { script } else { 0 };
                (space.underline, space.link) = (false, if last.look.link == look.link { look.link.clone() } else { None });
                let (a, b) = (last.x1, x0.max(last.x1));
                // Code is laid out with several.
                let width = g.size * 0.6;
                let count = if last.look.mono && look.mono { ((b - a) / width).round().max(1.0) as usize } else { 1 };
                for _ in 0..count.min(40) {
                    part.push(Letter { ch: ' ', look: space.clone(), x0: a, x1: b });
                }
            }
        }
        pending_space = false;
        match expand_ligature(ch) {
            Some(letters) => {
                let step = (x1 - x0) / letters.len() as f32;
                for (i, ch) in letters.chars().enumerate() {
                    let x = x0 + step * i as f32;
                    part.push(Letter { ch, look: look.clone(), x0: x, x1: x + step });
                }
            }
            None => part.push(Letter { ch, look, x0, x1 }),
        }
    }
    out.extend(Piece::from_letters(part, top, bottom, base, turned));
    without_copies(out)
}

/// Give letters the marks and lines that go through or under them. Takes these lines out of
/// `rules`.
pub fn underline(pieces: &mut [Piece], rules: &mut Vec<PageRect>, marks: &[(PageRect, TextMark)]) {
    rules.retain(|rule| {
        if rule.width < rule.height {
            return true;
        }
        let y = rule.y + rule.height * 0.5;
        let mut used = false;
        for p in pieces.iter_mut() {
            // Longer ones are not about the text.
            if p.turned || rule.x < p.rect.x - 4.0 || rule.right() > p.rect.right() + 4.0 {
                continue;
            }
            let below = (y - p.base) / p.size;
            let (under, through) = ((-0.02..0.25).contains(&below), (-0.42..-0.16).contains(&below));
            if !under && !through {
                continue;
            }
            for l in &mut p.letters {
                let x = (l.x0 + l.x1) * 0.5;
                if x > rule.x - 0.5 && x < rule.right() + 0.5 {
                    used = true;
                    l.look.underline |= under;
                    l.look.strike |= through;
                }
            }
        }
        !used
    });
    for (rect, mark) in marks {
        for p in pieces.iter_mut() {
            let y = p.base - p.size * 0.3;
            if y < rect.y || y > rect.bottom() {
                continue;
            }
            for l in &mut p.letters {
                let x = (l.x0 + l.x1) * 0.5;
                if x >= rect.x && x <= rect.right() {
                    match mark {
                        TextMark::Highlight(color) => l.look.highlight = Some(*color),
                        TextMark::Underline => l.look.underline = true,
                        TextMark::Strike => l.look.strike = true,
                    }
                }
            }
        }
    }
}

/// The straight lines on a page: those that are drawn as such, and the sides of boxes.
pub fn rules(page: &WordPage) -> Vec<PageRect> {
    let mut out: Vec<PageRect> = Vec::new();
    let height = page.size.height_pt;
    for s in &page.shapes {
        let r = s.rect;
        match s.kind {
            ShapeKind::Line => out.push(r),
            // A frame around the page says nothing about what is in it.
            ShapeKind::Box if s.stroked && r.height < height * 0.85 => out.extend([
                PageRect::new(r.x, r.y, r.width, 0.0),
                PageRect::new(r.x, r.bottom(), r.width, 0.0),
                PageRect::new(r.x, r.y, 0.0, r.height),
                PageRect::new(r.right(), r.y, 0.0, r.height),
            ]),
            _ => {}
        }
    }
    join(out)
}

/// Join lines that go on in each other.
fn join(rules: Vec<PageRect>) -> Vec<PageRect> {
    let (level, upright): (Vec<_>, Vec<_>) = rules.into_iter().partition(|r| r.width >= r.height);
    let flip = |r: PageRect| PageRect::new(r.y, r.x, r.height, r.width);
    let along = |mut rules: Vec<PageRect>| {
        rules.sort_by(|a, b| ((a.y / 1.5).round(), a.x).partial_cmp(&((b.y / 1.5).round(), b.x)).unwrap_or(std::cmp::Ordering::Equal));
        let mut out: Vec<PageRect> = Vec::new();
        for r in rules {
            match out.last_mut() {
                Some(last) if (last.y - r.y).abs() <= 1.5 && r.x <= last.right() + 2.5 => {
                    last.width = last.width.max(r.right() - last.x);
                }
                _ => out.push(r),
            }
        }
        out
    };
    let mut out = along(level);
    out.extend(along(upright.into_iter().map(flip).collect()).into_iter().map(flip));
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub rect: PageRect,
    pub xs: Vec<f32>,
    pub ys: Vec<f32>,
    /// The first and last row and column of each cell.
    pub cells: Vec<[usize; 4]>,
    /// The lines that are drawn.
    pub rules: Vec<PageRect>,
}

impl Grid {
    pub fn cell_rect(&self, [r0, r1, c0, c1]: [usize; 4]) -> PageRect {
        PageRect::new(self.xs[c0], self.ys[r0], self.xs[c1 + 1] - self.xs[c0], self.ys[r1 + 1] - self.ys[r0])
    }

    /// Whether a line is drawn along this side.
    pub fn has_line(&self, side: PageRect) -> bool {
        covered(&self.rules, side)
    }
}

fn covered(rules: &[PageRect], side: PageRect) -> bool {
    let level = side.width >= side.height;
    let length = side.width.max(side.height);
    let part = |r: &PageRect| {
        if (r.width >= r.height) != level {
            return 0.0;
        }
        if level {
            if (r.y + r.height * 0.5 - side.y).abs() > 2.6 { 0.0 } else { r.right().min(side.right()) - r.x.max(side.x) }
        } else if (r.x + r.width * 0.5 - side.x).abs() > 2.6 {
            0.0
        } else {
            r.bottom().min(side.bottom()) - r.y.max(side.y)
        }
    };
    rules.iter().map(|r| part(r).max(0.0)).sum::<f32>() > length * 0.6
}

fn distinct(mut values: Vec<f32>) -> Vec<f32> {
    values.sort_by(f32::total_cmp);
    let mut out: Vec<f32> = Vec::new();
    for v in values {
        if out.last().is_none_or(|last| v - last > 3.5) {
            out.push(v);
        }
    }
    out
}

fn grown(r: PageRect, by: f32) -> PageRect {
    PageRect::new(r.x - by, r.y - by, r.width + by * 2.0, r.height + by * 2.0)
}

fn center(r: PageRect) -> PagePoint {
    PagePoint::new(r.x + r.width * 0.5, r.y + r.height * 0.5)
}

/// Groups of rectangles that touch when each is grown by `by`.
fn groups(rects: &[PageRect], by: f32) -> Vec<Vec<usize>> {
    let mut left: Vec<usize> = (0..rects.len()).collect();
    let mut out = Vec::new();
    while let Some(first) = left.pop() {
        let mut group = vec![first];
        let mut at = 0;
        while at < group.len() {
            let r = grown(rects[group[at]], by);
            let (near, far) = left.into_iter().partition(|&i| {
                let o = rects[i];
                o.x <= r.right() && o.right() >= r.x && o.y <= r.bottom() && o.bottom() >= r.y
            });
            left = far;
            group.extend::<Vec<usize>>(near);
            at += 1;
        }
        out.push(group);
    }
    out
}

fn bounds(rects: impl Iterator<Item = PageRect>) -> Option<PageRect> {
    rects.reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        PageRect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
    })
}

/// Tables with lines between their cells, and boxes around text.
pub fn grids(page: &WordPage, rules: &[PageRect], pieces: &[Piece]) -> Vec<Grid> {
    let mut out = Vec::new();
    for group in groups(rules, 2.0) {
        let own: Vec<PageRect> = group.into_iter().map(|i| rules[i]).collect();
        let (level, upright): (Vec<PageRect>, Vec<PageRect>) = own.iter().copied().partition(|r| r.width >= r.height);
        let Some(rect) = bounds(own.iter().copied()) else { continue };
        if level.len() < 2 || upright.is_empty() || rect.width < 24.0 || rect.height < 10.0 {
            continue;
        }
        let mut xs: Vec<f32> = upright.iter().map(|r| r.x + r.width * 0.5).collect();
        xs.extend([rect.x, rect.right()]);
        let mut ys: Vec<f32> = level.iter().map(|r| r.y + r.height * 0.5).collect();
        ys.extend([rect.y, rect.bottom()]);
        let (xs, ys) = (distinct(xs), distinct(ys));
        if xs.len() < 2 || ys.len() < 2 || xs.len() > 64 {
            continue;
        }
        let cells = cells_of(&xs, &ys, &own);
        let grid = Grid { rect, xs, ys, cells, rules: own };
        let inside: Vec<&Piece> = pieces.iter().filter(|p| !p.turned && rect.contains(center(p.rect))).collect();
        let with_text = grid.cells.iter().filter(|c| {
            let r = grid.cell_rect(**c);
            inside.iter().any(|p| p.letters.iter().any(|l| r.contains(PagePoint::new((l.x0 + l.x1) * 0.5, p.base - p.size * 0.3))))
        });
        let with_text = with_text.count();
        // Bars, curves and photos make it a chart or a drawing.
        let is_drawing = page.shapes.iter().any(|s| {
            let r = s.rect;
            let fits = |r: PageRect| {
                let near = |at: f32, list: &[f32]| list.iter().any(|v| (v - at).abs() < 4.0);
                near(r.x, &grid.xs) && near(r.right(), &grid.xs) && near(r.y, &grid.ys) && near(r.bottom(), &grid.ys)
            };
            match s.kind {
                ShapeKind::Drawing => r.width > 14.0 && r.height > 14.0 && rect.contains(center(r)),
                ShapeKind::Box => {
                    s.fill.is_some_and(|c| c != [255; 3]) && r.width > 14.0 && r.height > 14.0 && rect.contains(center(r)) && !fits(r)
                }
                _ => false,
            }
        });
        let enough = match grid.cells.len() {
            1 => with_text == 1 && rect.width > 60.0 && level.len() >= 2 && upright.len() >= 2,
            n => with_text >= 2 && with_text * 8 >= n,
        };
        // A line of text wider than its cell does not belong to a table.
        if enough && !is_drawing {
            out.push(grid);
        }
    }
    // One inside another is part of that.
    let all = out.clone();
    out.retain(|g| !all.iter().any(|o| o.rect != g.rect && grown(o.rect, 1.0).contains_rect(g.rect)));
    out
}

/// Cells between lines that are not drawn belong together.
fn cells_of(xs: &[f32], ys: &[f32], rules: &[PageRect]) -> Vec<[usize; 4]> {
    let (rows, cols) = (ys.len() - 1, xs.len() - 1);
    let mut taken = vec![false; rows * cols];
    let mut out = Vec::new();
    let line_right = |r: usize, c: usize| covered(rules, PageRect::new(xs[c + 1], ys[r], 0.0, ys[r + 1] - ys[r]));
    let line_below = |r: usize, c: usize| covered(rules, PageRect::new(xs[c], ys[r + 1], xs[c + 1] - xs[c], 0.0));
    for r0 in 0..rows {
        for c0 in 0..cols {
            if taken[r0 * cols + c0] {
                continue;
            }
            let mut c1 = c0;
            while c1 + 1 < cols && !taken[r0 * cols + c1 + 1] && !line_right(r0, c1) {
                c1 += 1;
            }
            let mut r1 = r0;
            while r1 + 1 < rows
                && (c0..=c1).all(|c| !line_below(r1, c) && !taken[(r1 + 1) * cols + c])
                && (c0..c1).all(|c| !line_right(r1 + 1, c))
            {
                r1 += 1;
            }
            for r in r0..=r1 {
                for c in c0..=c1 {
                    taken[r * cols + c] = true;
                }
            }
            out.push([r0, r1, c0, c1]);
        }
    }
    out
}

/// Whether a line of text says what a picture shows.
pub fn is_caption(text: &str) -> bool {
    let text = text.trim_start().to_lowercase();
    ["figure ", "fig. ", "fig ", "table ", "chart ", "abb. ", "abbildung ", "tabelle ", "scheme ", "plate "]
        .iter()
        .any(|w| text.strip_prefix(w).is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit() || "ivx".contains(c))))
}

/// The part of a page that is shown for a picture in `area`.
pub fn area_of_picture(area: PageRect, page: &WordPage) -> PageRect {
    // A little room keeps soft edges, unless there is text right there.
    let near = grown(area, 1.0);
    let touches = |g: &Glyph| g.ch > ' ' && g.rect.intersects(near) && !grown(area, 0.3).contains(center(g.rect));
    let r = if page.glyphs.iter().any(touches) { grown(area, -0.3) } else { near };
    let (x, y) = (r.x.max(0.0), r.y.max(0.0));
    PageRect::new(x, y, r.right().min(page.size.width_pt) - x, r.bottom().min(page.size.height_pt) - y)
}

/// Fonts that only have signs for formulas.
pub(super) fn is_math_font(font: &str) -> bool {
    const PARTS: [&str; 26] = [
        "CMEX", "CMSY", "CMMI", "CMBSY", "MSAM", "MSBM", "MTSY", "MTEX", "MTMI", "Math", "Symbol", "StandardSym", "AdvP4C", "AdvPSMP",
        "AdvPSMSAM", "AdvPSSym", "EUSM", "EUFM", "rsfs", "txsy", "txex", "txmi", "pxsy", "pxex", "stmary", "Extra",
    ];
    PARTS.iter().any(|p| font.contains(p))
}

/// Fonts with parts of large brackets and signs, whose letters mean something else.
fn is_unreadable(l: &Letter) -> bool {
    ["CMEX", "MTEX", "txex", "pxex", "AdvP4C4E46"].iter().any(|p| l.look.font.contains(p)) || ('\u{E000}'..='\u{F8FF}').contains(&l.ch)
}

fn count_words(p: &Piece) -> usize {
    const NAMES: [&str; 22] = [
        "max", "min", "log", "exp", "sin", "cos", "tan", "lim", "sup", "inf", "arg", "for", "all", "and", "det", "mod", "gcd", "var", "otherwise",
        "where", "with", "sgn",
    ];
    let mut text = String::new();
    for l in &p.letters {
        text.push(if l.ch.is_alphabetic() && !is_math_font(&l.look.font) { l.ch } else { ' ' });
    }
    text.split(' ').filter(|w| w.chars().count() >= 3 && !NAMES.contains(&w.to_lowercase().as_str())).count()
}

fn is_formula_number(p: &Piece) -> bool {
    let text = p.text();
    text.len() < 12 && text.starts_with(['(', '[']) && text.ends_with([')', ']']) && text.contains(|c: char| c.is_ascii_digit())
}

/// Formulas that stand by themselves and are more than one line high, such as fractions, sums
/// and matrices. Text cannot show these.
fn formulas(all: &[Piece], tables: &[Grid]) -> Vec<PageRect> {
    let is_part = |p: &&Piece| !p.turned && count_words(p) <= 1 && p.letters.len() < 90 && !is_formula_number(p);
    let parts: Vec<&Piece> = all.iter().filter(is_part).collect();
    let prose: Vec<&Piece> = all.iter().filter(|p| count_words(p) >= 2).collect();
    let is_short = |p: &Piece| count_words(p) <= 3 && p.letters.len() < 40;
    // Parts next to each other are further apart than those above each other.
    let flat: Vec<PageRect> = parts.iter().map(|p| PageRect::new(p.rect.x * 0.25, p.rect.y, p.rect.width * 0.25, p.rect.height)).collect();
    let mut out = Vec::new();
    for group in groups(&flat, 2.5) {
        let members: Vec<&Piece> = group.into_iter().map(|i| parts[i]).collect();
        let Some(mut area) = bounds(members.iter().map(|p| p.rect)) else { continue };
        let letters = || members.iter().flat_map(|p| &p.letters);
        let brackets = letters().any(is_unreadable);
        let signs = letters().filter(|l| is_math_font(&l.look.font)).count();
        // Limits and fractions are closer together than lines.
        let stacked = members.iter().any(|a| {
            members.iter().any(|b| {
                let (step, big) = (b.base - a.base, a.size.max(b.size));
                step > big * 0.3 && step < big * 1.08 && a.rect.x < b.rect.right() + big && b.rect.x < a.rect.right() + big
            })
        });
        if signs == 0 || letters().count() < 3 || !(brackets || stacked) || area.height > 330.0 {
            continue;
        }
        if tables.iter().any(|t| t.cells.len() > 1 && t.rect.intersects(area)) {
            continue;
        }
        // Numbers in rows and columns are a table.
        let mut rows: Vec<(f32, usize)> = Vec::new();
        for p in &members {
            match rows.iter_mut().find(|r| (r.0 - p.base).abs() < 1.5) {
                Some(r) => r.1 += 1,
                None => rows.push((p.base, 1)),
            }
        }
        if !brackets && rows.iter().filter(|r| r.1 >= 3).count() >= 3 {
            continue;
        }
        let inner = PageRect::new(area.x, area.y + 1.5, area.width, (area.height - 3.0).max(1.0));
        // A few words in the same line, such as the name of the formula, are part of it.
        let (inside, around): (Vec<&Piece>, Vec<&Piece>) =
            prose.iter().filter(|p| PageRect::new(p.rect.x, p.base - p.size * 0.7, p.rect.width, p.size * 0.7).intersects(inner)).partition(|p| is_short(p));
        if !around.is_empty() {
            continue;
        }
        area = inside.iter().fold(area, |a, p| a.union(p.rect));
        // Parts that are cut by the edge, such as what is under a fraction.
        let mut left = parts.clone();
        while let Some(i) = left.iter().position(|p| p.rect.intersects(area) && !area.contains_rect(p.rect)) {
            area = area.union(left.swap_remove(i).rect);
        }
        // The number of the formula, at the end of its line.
        let number = all.iter().find(|p| {
            is_formula_number(p) && p.base > area.y && p.base < area.bottom() + 2.0 && p.rect.x > area.right() && p.rect.x < area.right() + 260.0
        });
        out.push(number.map_or(area, |n| area.union(n.rect)));
    }
    out
}

/// Where photos, charts and drawings are on a page. What is written in them belongs to them.
pub fn picture_areas(page: &WordPage) -> Vec<PageRect> {
    let whole = PageRect::new(0.0, 0.0, page.size.width_pt, page.size.height_pt);
    let area = |r: PageRect| r.width * r.height;
    let clip = |r: PageRect| {
        let (x, y) = (r.x.max(0.0), r.y.max(0.0));
        PageRect::new(x, y, (r.right().min(whole.width) - x).max(0.0), (r.bottom().min(whole.height) - y).max(0.0))
    };
    let all = pieces(page);
    let lines = rules(page);
    let tables = grids(page, &lines, &all);
    let in_table = |r: PageRect| tables.iter().any(|t| grown(t.rect, 2.0).contains_rect(r) && t.cells.len() > 1);
    let letters_in = |r: PageRect| all.iter().filter(|p| r.contains(center(p.rect))).map(|p| p.letters.len()).sum::<usize>();

    let mut parts: Vec<Shape> = Vec::new();
    for s in &page.shapes {
        let r = clip(s.rect);
        if (r.width < 0.5 && r.height < 0.5) || (r.width <= 0.0 && s.rect.width > 0.0) {
            continue;
        }
        let covers = area(r) / area(whole);
        let keep = match s.kind {
            // What lies behind the whole page is not a picture in it.
            ShapeKind::Image => (covers < 0.6 || letters_in(r) < 40) && !(page.scanned && covers > 0.25),
            ShapeKind::Drawing => covers < 0.6 && !in_table(r),
            // Boxes with text in them are shades of it, and white ones cannot be seen.
            ShapeKind::Box => {
                let shows = s.stroked || s.fill.is_some_and(|c| c.iter().any(|v| *v < 250));
                shows && covers < 0.5 && !in_table(r)
            }
            ShapeKind::Line => !in_table(r),
        };
        if keep {
            parts.push(Shape { rect: r, ..*s });
        }
    }
    let rects: Vec<PageRect> = parts.iter().map(|p| p.rect).collect();
    let mut out: Vec<PageRect> = Vec::new();
    for group in groups(&rects, 4.0) {
        let members: Vec<&Shape> = group.iter().map(|&i| &parts[i]).collect();
        let Some(mut area_now) = bounds(members.iter().map(|s| s.rect)) else { continue };
        let has_image = members.iter().any(|s| s.kind == ShapeKind::Image);
        let drawn = members.iter().filter(|s| s.kind == ShapeKind::Drawing).count();
        let boxes: Vec<&&Shape> = members.iter().filter(|s| s.kind == ShapeKind::Box).collect();
        if has_image {
            if area_now.width < 6.0 || area_now.height < 6.0 {
                continue;
            }
        } else {
            let lines = members.len() - drawn - boxes.len();
            // Letters per area tell text with lines around it from a drawing with labels.
            let written = letters_in(area_now) as f32 * 40.0 / area(area_now).max(1.0);
            let is_chart = boxes.len() >= 2 && (lines >= 2 || drawn > 0 || boxes.len() >= 3) && written < 0.35;
            let is_drawing = drawn >= 1 && (drawn + boxes.len() + lines >= 3 || area(area_now) > 900.0) && written < 0.45;
            let is_plot = lines >= 6 && written < 0.12 && drawn == 0;
            if area_now.width < 18.0 || area_now.height < 18.0 || !(is_chart || is_drawing || is_plot) {
                continue;
            }
        }
        // Numbers along the sides of a chart belong to it, but not the text around it.
        if !has_image || members.len() > 3 {
            let limit = (area_now.width * 0.5).max(40.0);
            let mut used = vec![false; all.len()];
            loop {
                let near = grown(area_now, 11.0);
                let label = all.iter().enumerate().position(|(i, p)| {
                    let r = p.rect;
                    let touches = r.x < near.right() && r.right() > near.x && r.y < near.bottom() && r.bottom() > near.y;
                    let out = !area_now.contains_rect(r);
                    let alone = !all.iter().any(|o| {
                        !std::ptr::eq(p, o) && (o.base - p.base).abs() < 1.0 && o.rect.width > limit && !near.contains(center(o.rect))
                    });
                    !used[i] && touches && out && r.width < limit && p.letters.len() < 30 && alone && !is_caption(&p.text())
                });
                let Some(label) = label else { break };
                used[label] = true;
                area_now = area_now.union(all[label].rect);
            }
        }
        out.push(clip(area_now));
    }
    if !page.scanned {
        out.extend(formulas(&all, &tables).into_iter().map(clip));
    }
    // Pictures that lie over each other are one.
    loop {
        let list = groups(&out, 0.0);
        if list.len() == out.len() {
            break;
        }
        out = list.into_iter().filter_map(|g| bounds(g.into_iter().map(|i| out[i]))).collect();
    }
    out.sort_by(|a, b| a.y.total_cmp(&b.y));
    out
}

/// The color behind a part of a page, if it is not white.
pub fn shade_behind(page: &WordPage, r: PageRect) -> Option<[u8; 3]> {
    let whole = page.size.width_pt * page.size.height_pt;
    let behind = page.shapes.iter().filter(|s| s.kind == ShapeKind::Box && s.fill.is_some());
    let mut behind = behind.filter(|s| s.rect.width * s.rect.height < whole * 0.7 && grown(s.rect, 1.5).contains_rect(r));
    // The last one drawn is on top.
    behind.next_back().and_then(|s| s.fill).filter(|c| c.iter().any(|v| *v < 250))
}

/// Letters that lie in one of the pictures are shown by it.
pub fn without_pictures(page: &mut WordPage) {
    let areas: Vec<PageRect> = page.pictures.iter().map(|p| p.area).collect();
    let inside = |r: PageRect| areas.iter().any(|a| a.contains(center(r)));
    page.glyphs.retain(|g: &Glyph| g.ch == '\n' || g.ch == '\r' || !inside(g.rect));
    page.shapes.retain(|s| !inside(s.rect));
}
