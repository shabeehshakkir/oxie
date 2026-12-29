//! A person's signature as filled outlines, so it stays sharp at any size, and the geometry
//! needed to put one on a page.

use std::collections::HashMap;
use std::sync::Arc;

use crate::document::PageText;
use crate::form::FormField;
use crate::geometry::{PagePoint, PageRect};

/// Outlines are stored in whole units, this many across.
const UNITS: f32 = 10_000.0;

/// One step of an outline, in top-down coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathSeg {
    Move(f32, f32),
    Line(f32, f32),
    Curve([f32; 6]),
    Close,
}

impl PathSeg {
    pub fn map(self, f: impl Fn(f32, f32) -> (f32, f32)) -> Self {
        match self {
            Self::Move(x, y) => {
                let (x, y) = f(x, y);
                Self::Move(x, y)
            }
            Self::Line(x, y) => {
                let (x, y) = f(x, y);
                Self::Line(x, y)
            }
            Self::Curve([a, b, c, d, e, g]) => {
                let ((a, b), (c, d), (e, g)) = (f(a, b), f(c, d), f(e, g));
                Self::Curve([a, b, c, d, e, g])
            }
            Self::Close => Self::Close,
        }
    }

    pub(crate) fn points(&self) -> impl Iterator<Item = (f32, f32)> {
        let (all, n) = match *self {
            Self::Move(x, y) | Self::Line(x, y) => ([(x, y); 3], 1),
            Self::Curve([a, b, c, d, e, g]) => ([(a, b), (c, d), (e, g)], 3),
            Self::Close => ([(0.0, 0.0); 3], 0),
        };
        all.into_iter().take(n)
    }
}

/// Outlines filled in one color, placed on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct InkLayer {
    pub color: [u8; 3],
    pub segs: Vec<PathSeg>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignatureArt {
    pub width: f32,
    pub height: f32,
    pub segs: Vec<PathSeg>,
}

/// A signature already on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedSignature {
    /// Its box when straight.
    pub rect: PageRect,
    /// How far it is turned clockwise about the middle of that box.
    pub degrees: f32,
    pub color: [u8; 3],
    pub art: Arc<SignatureArt>,
}

impl SignatureArt {
    /// Trim the empty space around `segs`. `None` if nothing is drawn.
    pub fn new(segs: &[PathSeg]) -> Option<Self> {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in segs.iter().flat_map(PathSeg::points) {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let (w, h) = (x1 - x0, y1 - y0);
        if !(w.is_finite() && h.is_finite()) || w.max(h) < 1.0 {
            return None;
        }
        let k = UNITS / w.max(h);
        Some(Self {
            width: (w * k).max(1.0).round(),
            height: (h * k).max(1.0).round(),
            segs: segs
                .iter()
                .map(|s| s.map(|x, y| (((x - x0) * k).round(), ((y - y0) * k).round())))
                .collect(),
        })
    }

    /// Outline pen strokes. Quick parts come out thinner, as with a real pen.
    pub fn from_strokes(strokes: &[Vec<(f32, f32)>], pen: f32) -> Option<Self> {
        let mut segs = Vec::new();
        for stroke in strokes {
            outline_stroke(stroke, pen, &mut segs);
        }
        Self::new(&segs)
    }

    /// The outline of one pen stroke where it was drawn.
    pub fn stroke_outline(points: &[(f32, f32)], pen: f32) -> Vec<PathSeg> {
        let mut segs = Vec::new();
        outline_stroke(points, pen, &mut segs);
        segs
    }

    /// Trace the ink in a picture of a signature. Paper and shadows are left out.
    pub fn from_picture(gray: &[u8], width: usize, height: usize) -> Option<Self> {
        if width < 8 || height < 8 || gray.len() < width * height {
            return None;
        }
        Self::new(&trace(&ink_mask(gray, width, height), width, height))
    }

    pub fn aspect(&self) -> f32 {
        self.width / self.height.max(1.0)
    }

    /// The outlines scaled to fill `rect`.
    pub fn placed(&self, rect: PageRect) -> Vec<PathSeg> {
        let (kx, ky) = (rect.width / self.width, rect.height / self.height);
        self.segs.iter().map(|s| s.map(|x, y| (rect.x + x * kx, rect.y + y * ky))).collect()
    }

    /// The largest rect of this shape inside `area`, centered.
    pub fn fit(&self, area: PageRect) -> PageRect {
        let w = area.width.min(area.height * self.aspect());
        let h = w / self.aspect();
        PageRect::new(area.x + (area.width - w) * 0.5, area.y + (area.height - h) * 0.5, w, h)
    }

    /// One line of text.
    pub fn encode(&self) -> String {
        let mut out = format!("{} {}", self.width, self.height);
        for s in &self.segs {
            out.push_str(match s {
                PathSeg::Move(..) => " M",
                PathSeg::Line(..) => " L",
                PathSeg::Curve(_) => " C",
                PathSeg::Close => " Z",
            });
            for (x, y) in s.points() {
                out.push_str(&format!(" {} {}", x.round(), y.round()));
            }
        }
        out
    }

    pub fn decode(text: &str) -> Option<Self> {
        let mut words = text.split_ascii_whitespace();
        let width = number(words.next())?;
        let height = number(words.next())?;
        if width < 1.0 || height < 1.0 {
            return None;
        }
        let mut segs = Vec::new();
        while let Some(op) = words.next() {
            let mut n = || number(words.next());
            segs.push(match op {
                "M" => PathSeg::Move(n()?, n()?),
                "L" => PathSeg::Line(n()?, n()?),
                "C" => PathSeg::Curve([n()?, n()?, n()?, n()?, n()?, n()?]),
                "Z" => PathSeg::Close,
                _ => return None,
            });
        }
        matches!(segs.first(), Some(PathSeg::Move(..))).then_some(Self { width, height, segs })
    }
}

fn number(word: Option<&str>) -> Option<f32> {
    word?.parse::<f32>().ok().filter(|v| v.is_finite() && v.abs() <= 1.0e6)
}

/// Turn a point clockwise about the middle of `rect`.
pub fn turned(rect: PageRect, degrees: f32, (x, y): (f32, f32)) -> (f32, f32) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (cx, cy) = (rect.x + rect.width * 0.5, rect.y + rect.height * 0.5);
    let (dx, dy) = (x - cx, y - cy);
    (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
}

/// The upright box around `rect` turned about its middle.
pub fn turned_bounds(rect: PageRect, degrees: f32) -> PageRect {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let width = rect.width * cos.abs() + rect.height * sin.abs();
    let height = rect.width * sin.abs() + rect.height * cos.abs();
    let (cx, cy) = (rect.x + rect.width * 0.5, rect.y + rect.height * 0.5);
    PageRect::new(cx - width * 0.5, cy - height * 0.5, width, height)
}

impl PlacedSignature {
    /// What is stored with the mark, so it can be picked up again later.
    pub fn encode(color: [u8; 3], degrees: f32, art: &SignatureArt) -> String {
        format!("{} {} {} {degrees} {}", color[0], color[1], color[2], art.encode())
    }

    /// `bounds` is the upright box around the mark.
    pub fn decode(bounds: PageRect, text: &str) -> Option<Self> {
        let mut parts = text.splitn(5, ' ');
        let mut channel = || parts.next()?.parse::<u8>().ok();
        let color = [channel()?, channel()?, channel()?];
        let degrees = parts.next()?.parse::<f32>().ok().filter(|d| d.is_finite())?;
        let art = Arc::new(SignatureArt::decode(parts.next()?)?);
        let mut rect = bounds;
        if degrees != 0.0 {
            // The straight box has the same middle and the shape of the drawing.
            let (sin, cos) = degrees.to_radians().sin_cos();
            rect.height = bounds.width / (art.aspect() * cos.abs() + sin.abs());
            rect.width = rect.height * art.aspect();
            rect.x += (bounds.width - rect.width) * 0.5;
            rect.y += (bounds.height - rect.height) * 0.5;
        }
        Some(Self { rect, degrees, color, art })
    }
}

fn outline_stroke(points: &[(f32, f32)], pen: f32, out: &mut Vec<PathSeg>) {
    let mut pts: Vec<(f32, f32)> = Vec::new();
    for &p in points {
        if pts.last().is_none_or(|q| dist(*q, p) > pen * 0.3) {
            pts.push(p);
        }
    }
    let Some(&first) = pts.first() else {
        return;
    };
    if pts.len() == 1 {
        disc(first, pen * 0.65, out);
        return;
    }
    // Round the corners between samples.
    let mut line = vec![first];
    for i in 0..pts.len() - 1 {
        let p = [pts[i.saturating_sub(1)], pts[i], pts[i + 1], pts[(i + 2).min(pts.len() - 1)]];
        for step in 1..=4 {
            let t = step as f32 / 4.0;
            line.push((
                catmull(p.map(|v| v.0), t),
                catmull(p.map(|v| v.1), t),
            ));
        }
    }
    let mut half = pen * 0.5;
    let mut left = Vec::with_capacity(line.len());
    let mut right = Vec::with_capacity(line.len());
    for i in 0..line.len() {
        let (a, b) = (line[i.saturating_sub(1)], line[(i + 1).min(line.len() - 1)]);
        let len = dist(a, b).max(1.0e-3);
        let target = pen * (0.72 - (len / (pen * 6.0)).min(0.4));
        half += (target - half) * 0.15;
        let (nx, ny) = (-(b.1 - a.1) / len * half, (b.0 - a.0) / len * half);
        left.push((line[i].0 + nx, line[i].1 + ny));
        right.push((line[i].0 - nx, line[i].1 - ny));
        // Fill the outside of a sharp turn.
        if i > 0 && i + 1 < line.len() {
            let (u, v) = (sub(line[i], a), sub(b, line[i]));
            if u.0 * v.0 + u.1 * v.1 < 0.7 * u.0.hypot(u.1) * v.0.hypot(v.1) {
                disc(line[i], half, out);
            }
        }
    }
    disc(first, dist(left[0], right[0]) * 0.5, out);
    disc(line[line.len() - 1], half, out);
    right.reverse();
    left.extend(right);
    // Same direction as the discs, so overlaps add up instead of cancelling.
    left.reverse();
    polygon(&simplify(&left, pen * 0.02), out);
}

fn catmull([a, b, c, d]: [f32; 4], t: f32) -> f32 {
    0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * b - a - 3.0 * c + d) * t * t * t)
}

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn sub(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    (a.0 - b.0, a.1 - b.1)
}

fn disc((x, y): (f32, f32), r: f32, out: &mut Vec<PathSeg>) {
    let k = r * 0.552_284_8;
    out.extend([
        PathSeg::Move(x + r, y),
        PathSeg::Curve([x + r, y + k, x + k, y + r, x, y + r]),
        PathSeg::Curve([x - k, y + r, x - r, y + k, x - r, y]),
        PathSeg::Curve([x - r, y - k, x - k, y - r, x, y - r]),
        PathSeg::Curve([x + k, y - r, x + r, y - k, x + r, y]),
        PathSeg::Close,
    ]);
}

fn polygon(pts: &[(f32, f32)], out: &mut Vec<PathSeg>) {
    if pts.len() < 3 {
        return;
    }
    out.push(PathSeg::Move(pts[0].0, pts[0].1));
    out.extend(pts[1..].iter().map(|p| PathSeg::Line(p.0, p.1)));
    out.push(PathSeg::Close);
}

/// Drop points that lie within `tolerance` of the line through their neighbours.
fn simplify(pts: &[(f32, f32)], tolerance: f32) -> Vec<(f32, f32)> {
    if pts.len() < 4 {
        return pts.to_vec();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[pts.len() - 1] = true;
    let mut spans = vec![(0, pts.len() - 1)];
    while let Some((from, to)) = spans.pop() {
        let (a, b) = (pts[from], pts[to]);
        let len = dist(a, b);
        let mut worst = (0.0, 0);
        for (i, p) in pts.iter().enumerate().take(to).skip(from + 1) {
            let off = if len < 1.0e-3 {
                dist(a, *p)
            } else {
                ((b.0 - a.0) * (a.1 - p.1) - (a.0 - p.0) * (b.1 - a.1)).abs() / len
            };
            if off > worst.0 {
                worst = (off, i);
            }
        }
        if worst.0 > tolerance {
            keep[worst.1] = true;
            spans.extend([(from, worst.1), (worst.1, to)]);
        }
    }
    pts.iter().zip(keep).filter_map(|(p, k)| k.then_some(*p)).collect()
}

/// How much each pixel is ink: above 128 where it is clearly darker than its surroundings.
fn ink_mask(gray: &[u8], w: usize, h: usize) -> Vec<f32> {
    let mut sums = vec![0_u64; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = 0;
        for x in 0..w {
            row += u64::from(gray[y * w + x]);
            sums[(y + 1) * (w + 1) + x + 1] = sums[y * (w + 1) + x + 1] + row;
        }
    }
    let reach = (w.max(h) / 8).max(8);
    let mut mask = vec![0.0; w * h];
    for y in 0..h {
        let (y0, y1) = (y.saturating_sub(reach), (y + reach).min(h));
        for x in 0..w {
            let (x0, x1) = (x.saturating_sub(reach), (x + reach).min(w));
            let sum = sums[y1 * (w + 1) + x1] + sums[y0 * (w + 1) + x0]
                - sums[y0 * (w + 1) + x1]
                - sums[y1 * (w + 1) + x0];
            let around = sum as f32 / ((x1 - x0) * (y1 - y0)) as f32;
            let limit = (around * 0.82).min(around - 14.0);
            mask[y * w + x] = 128.0 + (limit - f32::from(gray[y * w + x])) * 4.0;
        }
    }
    mask
}

/// Outline the areas of `mask` above 128. Holes run the other way round.
fn trace(mask: &[f32], w: usize, h: usize) -> Vec<PathSeg> {
    // A pixel outside the picture is empty.
    let at = |x: usize, y: usize| {
        if x == 0 || y == 0 || x > w || y > h { 0.0 } else { mask[(y - 1) * w + x - 1].clamp(0.0, 255.0) }
    };
    // An edge between two neighbouring pixels: its first pixel, and whether it runs down.
    type Edge = (usize, usize, bool);
    let mut next: HashMap<Edge, Edge> = HashMap::new();
    for y in 0..=h {
        for x in 0..=w {
            let corner = [at(x, y), at(x + 1, y), at(x + 1, y + 1), at(x, y + 1)].map(|v| v > 128.0);
            let edges = [(x, y, false), (x + 1, y, true), (x, y + 1, false), (x, y, true)];
            for i in 0..4 {
                // Ink starts at this edge: follow it to where it ends.
                if !corner[i] && corner[(i + 1) % 4] {
                    let end = (1..4).map(|n| (i + n) % 4).find(|&j| corner[j] && !corner[(j + 1) % 4]);
                    if let Some(end) = end {
                        next.insert(edges[i], edges[end]);
                    }
                }
            }
        }
    }
    let point = |(x, y, down): Edge| {
        let (a, b) = (at(x, y), if down { at(x, y + 1) } else { at(x + 1, y) });
        let t = ((128.0 - a) / (b - a)).clamp(0.0, 1.0);
        if down { (x as f32, y as f32 + t) } else { (x as f32 + t, y as f32) }
    };
    let mut starts: Vec<Edge> = next.keys().copied().collect();
    starts.sort_unstable();
    let mut out = Vec::new();
    for start in starts {
        let mut ring = Vec::new();
        let mut edge = start;
        while let Some(to) = next.remove(&edge) {
            ring.push(point(edge));
            edge = to;
        }
        let area: f32 = ring
            .iter()
            .zip(ring.iter().cycle().skip(1))
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum::<f32>()
            * 0.5;
        // Smaller specks are dust.
        if area.abs() >= 12.0 {
            polygon(&simplify(&ring, 0.2), &mut out);
        }
    }
    out
}

/// How a page as shown relates to the coordinates inside the PDF.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageFrame {
    pub left: f32,
    pub bottom: f32,
    /// Size before the page's own rotation.
    pub width: f32,
    pub height: f32,
    pub quarter_turns: u8,
}

impl PageFrame {
    pub fn to_pdf(&self, x: f32, y: f32) -> (f32, f32) {
        let (u, v) = match self.quarter_turns % 4 {
            0 => (x, self.height - y),
            1 => (y, x),
            2 => (self.width - x, y),
            _ => (self.width - y, self.height - x),
        };
        (self.left + u, self.bottom + v)
    }

    pub fn from_pdf(&self, x: f32, y: f32) -> (f32, f32) {
        let (u, v) = (x - self.left, y - self.bottom);
        match self.quarter_turns % 4 {
            0 => (u, self.height - v),
            1 => (v, u),
            2 => (self.width - u, v),
            _ => (self.height - v, self.width - u),
        }
    }

    /// Matrix `[a, b, c, d, e, f]` that takes the page as shown, measured from its lower left
    /// corner with y pointing up, into the PDF. What is drawn through it stands upright.
    pub fn upright(&self) -> [f32; 6] {
        let (a, b) = [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)][usize::from(self.quarter_turns % 4)];
        let (e, f) = self.to_pdf(0.0, self.shown_height());
        [a, b, -b, a, e, f]
    }

    /// The edges `(left, bottom, right, top)` of a rectangle, for use with `upright`.
    pub fn upright_rect(&self, r: PageRect) -> (f32, f32, f32, f32) {
        let height = self.shown_height();
        (r.x, height - r.bottom(), r.right(), height - r.y)
    }

    fn shown_height(&self) -> f32 {
        if self.quarter_turns.is_multiple_of(2) { self.height } else { self.width }
    }

    /// `[left, bottom, right, top]` inside the PDF.
    pub fn rect_to_pdf(&self, r: PageRect) -> [f32; 4] {
        let (a, b) = (self.to_pdf(r.x, r.y), self.to_pdf(r.right(), r.bottom()));
        [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)]
    }

    pub fn rect_from_pdf(&self, [l, b, r, t]: [f32; 4]) -> PageRect {
        let (p, q) = (self.from_pdf(l, b), self.from_pdf(r, t));
        PageRect::new(p.0.min(q.0), p.1.min(q.1), (p.0 - q.0).abs(), (p.1 - q.1).abs())
    }
}

/// The blank that a "Signature" label on the page belongs to.
pub fn signature_spot(text: &PageText, fields: &[FormField]) -> Option<PageRect> {
    const LABELS: [&str; 5] = ["signature", "sign here", "signed by", "handtekening", "unterschrift"];
    let letters: Vec<char> = text.chars.iter().map(|c| c.ch.to_ascii_lowercase()).collect();
    // A line under a heading is not a blank: nothing may be printed where the signature goes.
    let printed = |r: PageRect| {
        text.chars.iter().any(|c| {
            let (x, y) = (c.rect.x + c.rect.width * 0.5, c.rect.y + c.rect.height * 0.5);
            !c.ch.is_whitespace() && c.ch != '_' && c.ch != '.' && r.contains(PagePoint::new(x, y))
        })
    };
    let blanks: Vec<PageRect> = fields
        .iter()
        .filter(|f| f.kind.is_text_editable() && f.rect.width >= 60.0 && !printed(f.rect))
        .map(|f| f.rect)
        .collect();
    let mut best: Option<(f32, PageRect)> = None;
    for label in LABELS {
        let label: Vec<char> = label.chars().collect();
        for at in letters.windows(label.len()).enumerate().filter(|(_, w)| **w == *label).map(|(i, _)| i) {
            let (first, last) = (text.chars[at].rect, text.chars[at + label.len() - 1].rect);
            let middle = PagePoint::new((first.x + last.right()) * 0.5, first.y + first.height * 0.5);
            for &r in &blanks {
                let beside = r.right() > last.right() && middle.y > r.y - 10.0 && middle.y < r.bottom() + 10.0;
                let level = middle.x > r.x - 30.0 && middle.x < r.right() + 30.0;
                let score = if beside {
                    (r.x - last.right()).max(0.0)
                } else if level && r.bottom() <= middle.y {
                    (middle.y - r.bottom()) * 2.0
                } else if level && r.y >= middle.y {
                    (r.y - middle.y) * 4.0
                } else {
                    continue;
                };
                if score < 120.0 && best.is_none_or(|(s, _)| score < s) {
                    best = Some((score, r));
                }
            }
        }
    }
    best.map(|(_, r)| r)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Filled-in test by winding number, sampling curves at their ends.
    fn covers(segs: &[PathSeg], x: f32, y: f32) -> bool {
        let mut winding = 0;
        let (mut start, mut at) = ((0.0, 0.0), (0.0, 0.0));
        let mut edge = |a: (f32, f32), b: (f32, f32)| {
            if (a.1 <= y) != (b.1 <= y) {
                let cross = a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0);
                if cross > x {
                    winding += if b.1 > a.1 { 1 } else { -1 };
                }
            }
        };
        for s in segs {
            match *s {
                PathSeg::Move(x, y) => {
                    start = (x, y);
                    at = start;
                }
                PathSeg::Line(x, y) | PathSeg::Curve([_, _, _, _, x, y]) => {
                    edge(at, (x, y));
                    at = (x, y);
                }
                PathSeg::Close => edge(at, start),
            }
        }
        winding != 0
    }

    #[test]
    fn strokes_that_cross_themselves_stay_filled() {
        let cross = [
            vec![(0.0, 0.0), (50.0, 50.0), (100.0, 100.0)],
            vec![(100.0, 0.0), (50.0, 50.0), (0.0, 100.0)],
        ];
        let art = SignatureArt::from_strokes(&cross, 4.0).unwrap();
        let mid = art.width * 0.5;
        assert!(covers(&art.segs, mid + 7.0, mid + 3.0), "the crossing is ink");
        assert!(!covers(&art.segs, mid, art.height * 0.1), "between the strokes is paper");
        assert!(SignatureArt::from_strokes(&[], 4.0).is_none());
    }

    #[test]
    fn a_turned_signature_finds_its_straight_box_again() {
        let art = SignatureArt::from_strokes(&[vec![(0.0, 0.0), (90.0, 20.0)]], 4.0).unwrap();
        let rect = PageRect::new(50.0, 60.0, 30.0 * art.aspect(), 30.0);
        for degrees in [-90.0, -30.0, 12.5, 45.0, 90.0, 180.0] {
            let bounds = turned_bounds(rect, degrees);
            let back = PlacedSignature::decode(bounds, &PlacedSignature::encode([0; 3], degrees, &art)).unwrap();
            assert_eq!(back.degrees, degrees);
            assert!((back.rect.x - rect.x).abs() < 0.01 && (back.rect.width - rect.width).abs() < 0.01);
            for s in art.placed(rect) {
                if let PathSeg::Move(x, y) | PathSeg::Line(x, y) = s {
                    let (x, y) = turned(rect, degrees, (x, y));
                    assert!(x > bounds.x - 0.01 && x < bounds.right() + 0.01 && y > bounds.y - 0.01 && y < bounds.bottom() + 0.01);
                }
            }
        }
        // Clockwise on a page that is read from the top.
        let (x, y) = turned(PageRect::new(0.0, 0.0, 2.0, 2.0), 90.0, (2.0, 1.0));
        assert!((x - 1.0).abs() < 1e-5 && (y - 2.0).abs() < 1e-5);
    }

    #[test]
    fn the_signature_goes_on_the_line_not_under_a_heading() {
        use crate::{FormFieldKind, FormFieldSource, PageIndex, TextChar};
        let mut chars = Vec::new();
        let mut write = |words: &str, x: f32, y: f32| {
            for (i, ch) in words.chars().enumerate() {
                chars.push(TextChar::simple(ch, PageRect::new(x + i as f32 * 6.0, y, 6.0, 10.0)));
            }
        };
        write("Signature of the applicant", 90.0, 60.0);
        write("Name", 90.0, 200.0);
        write("Signature", 90.0, 400.0);
        let text = PageText::from_chars(chars);
        let line = |id, x, y, width| FormField {
            id,
            page: PageIndex::new(0),
            rect: PageRect::new(x, y, width, 18.0),
            source: FormFieldSource::DetectedFlat,
            kind: FormFieldKind::TextField { value: String::new(), multiline: false },
            name: String::new(),
            font_size_pt: 11.0,
            read_only: false,
        };
        let fields = [line(0, 90.0, 56.0, 400.0), line(1, 230.0, 194.0, 260.0), line(2, 230.0, 394.0, 260.0)];
        assert_eq!(signature_spot(&text, &fields), Some(fields[2].rect));
        assert_eq!(signature_spot(&text, &fields[..2]), None);
    }

    #[test]
    fn a_photo_becomes_ink_without_paper_or_shadow() {
        // A ring on paper that gets darker toward the right.
        let (w, h) = (200, 100);
        let gray: Vec<u8> = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                let paper = 230.0 - x * 0.5;
                let r = (x - 100.0).hypot(y - 50.0);
                (if (24.0..30.0).contains(&r) { paper * 0.25 } else { paper }) as u8
            })
            .collect();
        let art = SignatureArt::from_picture(&gray, w, h).unwrap();
        assert!((art.aspect() - 1.0).abs() < 0.05, "only the ring is left: {}", art.aspect());
        assert!(!covers(&art.segs, art.width * 0.5 + 3.0, art.height * 0.5 + 3.0), "its middle is empty");
        assert!(covers(&art.segs, art.width * 0.05, art.height * 0.5 + 3.0));
        assert!(SignatureArt::from_picture(&vec![220; w * h], w, h).is_none(), "blank paper");
    }

    #[test]
    fn a_signature_survives_being_stored() {
        let art = SignatureArt::from_strokes(&[vec![(0.0, 0.0), (40.0, 10.0), (90.0, 0.0)]], 3.0).unwrap();
        assert_eq!(SignatureArt::decode(&art.encode()).as_ref(), Some(&art));
        let rect = PageRect::new(1.0, 2.0, 3.0, 4.0);
        let back = PlacedSignature::decode(rect, &PlacedSignature::encode([1, 2, 3], 0.0, &art)).unwrap();
        assert_eq!((back.color, &*back.art), ([1, 2, 3], &art));
        for bad in ["", "10 10", "10 10 L 1 1", "10 10 M 1", "10 10 M nan 1", "0 10 M 1 1"] {
            assert!(SignatureArt::decode(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn page_coordinates_follow_the_pages_own_rotation() {
        for turns in 0..4 {
            let f = PageFrame { left: 10.0, bottom: 20.0, width: 600.0, height: 800.0, quarter_turns: turns };
            let (x, y) = f.to_pdf(30.0, 40.0);
            let back = f.from_pdf(x, y);
            assert!((back.0 - 30.0).abs() < 0.01 && (back.1 - 40.0).abs() < 0.01);
            let r = PageRect::new(5.0, 6.0, 70.0, 20.0);
            let again = f.rect_from_pdf(f.rect_to_pdf(r));
            assert!((again.x - r.x).abs() < 0.01 && (again.width - r.width).abs() < 0.01);
        }
        // Turned clockwise, the bottom left corner is shown at the top left.
        let f = PageFrame { left: 0.0, bottom: 0.0, width: 600.0, height: 800.0, quarter_turns: 1 };
        assert_eq!(f.to_pdf(0.0, 0.0), (0.0, 0.0));
        assert_eq!(f.to_pdf(800.0, 0.0), (0.0, 800.0));
    }
}
