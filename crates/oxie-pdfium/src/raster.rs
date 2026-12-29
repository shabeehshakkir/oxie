//! Finds ruled lines, tick boxes, and printed marks in the pixels of a scanned page, so
//! the form analyzer can treat a scan like a page drawn with vectors.

use oxie_core::{PageRect, TextChar, VectorBox, VectorSegment};

/// Rendering scale for scan analysis: 200 dpi.
pub const SCAN_SCALE: f32 = 200.0 / 72.0;
/// Stands in for a printed character whose identity is unknown.
pub const INK_CHAR: char = '\u{E000}';

#[derive(Debug, Default)]
pub struct ScanGeometry {
    pub segments: Vec<VectorSegment>,
    pub boxes: Vec<VectorBox>,
    pub ink: Vec<TextChar>,
}

#[derive(Clone)]
struct Bitmap {
    w: usize,
    h: usize,
    dark: Vec<bool>,
}

#[derive(Clone, Copy)]
struct Run {
    y: usize,
    x0: usize,
    /// Exclusive.
    x1: usize,
}

struct Blob {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    pixels: usize,
    runs: Vec<Run>,
}

impl Bitmap {
    /// Dark pixels relative to the paper. `None` when the page has no light background.
    fn from_bgra(px: &[u8], w: usize, h: usize) -> Option<Self> {
        let luma: Vec<u8> = px
            .as_chunks::<4>()
            .0
            .iter()
            .take(w * h)
            .map(|p| ((u32::from(p[0]) * 29 + u32::from(p[1]) * 150 + u32::from(p[2]) * 77) >> 8) as u8)
            .collect();
        let mut histogram = [0usize; 256];
        for &l in &luma {
            histogram[l as usize] += 1;
        }
        let mut seen = 0;
        let paper = (0..256).find(|&l| {
            seen += histogram[l];
            seen * 2 >= luma.len()
        })?;
        if paper < 150 {
            return None;
        }
        let limit = (paper as f32 * 0.72) as u8;
        Some(Self { w, h, dark: luma.iter().map(|&l| l < limit).collect() })
    }

    fn transposed(&self) -> Self {
        let mut dark = vec![false; self.dark.len()];
        for y in 0..self.h {
            for x in 0..self.w {
                dark[x * self.h + y] = self.dark[y * self.w + x];
            }
        }
        Self { w: self.h, h: self.w, dark }
    }

    /// Horizontal dark runs of at least `min` pixels, bridging gaps up to `gap`.
    fn runs(&self, min: usize, gap: usize) -> Vec<Run> {
        let mut out = Vec::new();
        for y in 0..self.h {
            let row = &self.dark[y * self.w..(y + 1) * self.w];
            let mut open: Option<(usize, usize)> = None;
            for x in (0..self.w).filter(|&x| row[x]) {
                match &mut open {
                    Some((_, end)) if x - *end <= gap => *end = x + 1,
                    _ => {
                        if let Some((x0, x1)) = open.filter(|(a, b)| b - a >= min) {
                            out.push(Run { y, x0, x1 });
                        }
                        open = Some((x, x + 1));
                    }
                }
            }
            if let Some((x0, x1)) = open.filter(|(a, b)| b - a >= min) {
                out.push(Run { y, x0, x1 });
            }
        }
        out
    }

    fn erase(&mut self, blob: &Blob, grow: usize) {
        for r in &blob.runs {
            for y in r.y.saturating_sub(grow)..(r.y + grow + 1).min(self.h) {
                self.dark[y * self.w + r.x0..y * self.w + r.x1].fill(false);
            }
        }
    }

    fn any_dark(&self, xs: std::ops::Range<usize>, ys: std::ops::Range<usize>) -> bool {
        ys.into_iter().any(|y| self.dark[y * self.w + xs.start..y * self.w + xs.end].contains(&true))
    }
}

/// Group touching runs into connected blobs.
fn blobs(runs: Vec<Run>) -> Vec<Blob> {
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut parent: Vec<usize> = (0..runs.len()).collect();
    let mut above = 0;
    for i in 0..runs.len() {
        let r = runs[i];
        // Runs are sorted by row, then column.
        while runs[above].y + 1 < r.y || (runs[above].y + 1 == r.y && runs[above].x1 < r.x0) {
            above += 1;
        }
        for (j, a) in runs.iter().enumerate().take(i).skip(above) {
            if a.y + 1 != r.y || a.x0 > r.x1 {
                break;
            }
            let (ra, rb) = (root(&mut parent, i), root(&mut parent, j));
            parent[ra] = rb;
        }
    }
    let mut index = vec![usize::MAX; runs.len()];
    let mut out: Vec<Blob> = Vec::new();
    for (i, r) in runs.iter().enumerate() {
        let k = root(&mut parent, i);
        if index[k] == usize::MAX {
            index[k] = out.len();
            out.push(Blob { x0: r.x0, y0: r.y, x1: r.x1, y1: r.y + 1, pixels: 0, runs: Vec::new() });
        }
        let b = &mut out[index[k]];
        b.x0 = b.x0.min(r.x0);
        b.x1 = b.x1.max(r.x1);
        b.y1 = r.y + 1;
        b.pixels += r.x1 - r.x0;
        b.runs.push(*r);
    }
    out
}

/// Whether a blob is a square outline, and if so whether something is marked inside.
fn tick_box(map: &Bitmap, b: &Blob, scale: f32) -> Option<bool> {
    let (w, h) = (b.x1 - b.x0, b.y1 - b.y0);
    let size = (6.5 * scale) as usize..=(26.0 * scale) as usize;
    if !size.contains(&w) || !size.contains(&h) || w * 4 < h * 3 || h * 4 < w * 3 {
        return None;
    }
    let band = (w.min(h) * 14 / 100).max(2);
    let across = |ys: std::ops::Range<usize>| {
        (b.x0..b.x1).filter(|&x| map.any_dark(x..x + 1, ys.clone())).count() * 10 >= w * 9
    };
    let down = |xs: std::ops::Range<usize>| {
        (b.y0..b.y1).filter(|&y| map.any_dark(xs.clone(), y..y + 1)).count() * 10 >= h * 9
    };
    if !(across(b.y0..b.y0 + band)
        && across(b.y1 - band..b.y1)
        && down(b.x0..b.x0 + band)
        && down(b.x1 - band..b.x1))
    {
        return None;
    }
    let (ix, iy) = (w / 4, h / 4);
    let inner = (b.y0 + iy..b.y1 - iy)
        .flat_map(|y| (b.x0 + ix..b.x1 - ix).map(move |x| (x, y)))
        .filter(|&(x, y)| map.dark[y * map.w + x])
        .count();
    let share = inner as f32 / ((w - 2 * ix) * (h - 2 * iy)) as f32;
    (share <= 0.65).then_some(share > 0.06)
}

/// Thin, straight blobs made of long runs, allowing for a slightly crooked scan.
fn straight_lines(map: &Bitmap, min_len: usize, scale: f32) -> Vec<Blob> {
    blobs(map.runs(min_len, 2))
        .into_iter()
        .filter(|b| {
            let len = (b.x1 - b.x0) as f32;
            let thickness = b.pixels as f32 / len;
            thickness <= 3.5 * scale && (b.y1 - b.y0) as f32 <= thickness + 3.0 + len * 0.02
        })
        .collect()
}

/// Analyze a BGRA rendering of a page made at `scale` pixels per point.
pub fn analyze_scan(px: &[u8], w: usize, h: usize, scale: f32) -> ScanGeometry {
    let mut out = ScanGeometry::default();
    let Some(mut map) = Bitmap::from_bgra(px, w, h) else {
        return out;
    };
    let rect = |b: &Blob| {
        PageRect::new(
            b.x0 as f32 / scale,
            b.y0 as f32 / scale,
            (b.x1 - b.x0) as f32 / scale,
            (b.y1 - b.y0) as f32 / scale,
        )
    };

    for b in blobs(map.runs(1, 1)) {
        let Some(marked) = tick_box(&map, &b, scale) else {
            continue;
        };
        let r = rect(&b);
        out.boxes.push(VectorBox::square(r));
        if marked {
            out.boxes.push(VectorBox {
                rect: PageRect::new(r.x + r.width * 0.3, r.y + r.height * 0.3, r.width * 0.4, r.height * 0.4),
                is_round: false,
                is_stroked: false,
                is_light_fill: false,
            });
        }
        for y in b.y0..b.y1 {
            map.dark[y * w + b.x0..y * w + b.x1].fill(false);
        }
    }

    let across = straight_lines(&map, (12.0 * scale) as usize, scale);
    let near = (3.0 * scale) as usize;
    let mut flipped = map.transposed();
    // Letter stems are upright strokes too; form dividers meet a horizontal rule.
    let down: Vec<Blob> = straight_lines(&flipped, (9.0 * scale) as usize, scale)
        .into_iter()
        .filter(|v| {
            across.iter().any(|a| {
                a.x0 <= v.y1 + near
                    && v.y0 <= a.x1 + near
                    && a.y0 <= v.x1 + near
                    && v.x0 <= a.y1 + near
            })
        })
        .collect();
    for b in &down {
        flipped.erase(b, 1);
        let x = (b.y0 + b.y1) as f32 * 0.5 / scale;
        out.segments.push(VectorSegment {
            x1: x,
            y1: b.x0 as f32 / scale,
            x2: x,
            y2: b.x1 as f32 / scale,
        });
    }
    map = flipped.transposed();
    for b in &across {
        map.erase(b, 1);
        let y = (b.y0 + b.y1) as f32 * 0.5 / scale;
        out.segments.push(VectorSegment {
            x1: b.x0 as f32 / scale,
            y1: y,
            x2: b.x1 as f32 / scale,
            y2: y,
        });
    }

    for b in blobs(map.runs(1, 1)) {
        let r = rect(&b);
        if r.width.max(r.height) >= 1.2 && r.height <= 40.0 && r.width <= 200.0 {
            let mut c = TextChar::simple(INK_CHAR, r);
            c.font_size = r.height.clamp(6.0, 24.0);
            out.ink.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Canvas(Vec<u8>, usize);

    impl Canvas {
        fn fill(&mut self, x: usize, y: usize, w: usize, h: usize) {
            for yy in y..y + h {
                self.0[(yy * self.1 + x) * 4..(yy * self.1 + x + w) * 4].fill(40);
            }
        }

        fn outline(&mut self, x: usize, y: usize, s: usize) {
            self.fill(x, y, s, 2);
            self.fill(x, y + s - 2, s, 2);
            self.fill(x, y, 2, s);
            self.fill(x + s - 2, y, 2, s);
        }
    }

    #[test]
    fn finds_lines_boxes_and_ticks_but_not_letter_stems() {
        let (w, h) = (900, 400);
        let mut c = Canvas(vec![235; w * h * 4], w);
        // A slightly crooked writing line.
        for x in 100..700 {
            c.fill(x, 100 + x / 200, 1, 3);
        }
        c.outline(100, 200, 30);
        c.outline(200, 200, 30);
        c.fill(210, 210, 10, 10);
        // A free-standing stem, as in a capital I.
        c.fill(400, 200, 4, 30);
        let found = analyze_scan(&c.0, w, h, SCAN_SCALE);
        assert_eq!(found.segments.len(), 1, "{:?}", found.segments);
        assert!((found.segments[0].x2 - found.segments[0].x1) * SCAN_SCALE > 590.0);
        assert_eq!(found.boxes.iter().filter(|b| b.is_stroked).count(), 2);
        assert_eq!(found.boxes.iter().filter(|b| !b.is_stroked).count(), 1, "one tick");
        assert_eq!(found.ink.len(), 1);
    }

    #[test]
    fn dark_photos_are_ignored() {
        let found = analyze_scan(&vec![60; 200 * 200 * 4], 200, 200, SCAN_SCALE);
        assert!(found.segments.is_empty() && found.boxes.is_empty() && found.ink.is_empty());
    }
}
