//! How highlights and underlines look: their shape and their ink.

use crate::engine::MarkupKind;
use crate::geometry::PageRect;
use crate::signature::PathSeg;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarkStyle {
    /// A straight block or line.
    #[default]
    Plain,
    /// A block with round ends.
    Rounded,
    /// Uneven, like a felt marker.
    Brush,
    /// Only the lower part of the line.
    Low,
    /// An underline in waves.
    Wavy,
}

impl MarkStyle {
    pub fn choices(kind: MarkupKind) -> &'static [Self] {
        match kind {
            MarkupKind::Highlight => &[Self::Plain, Self::Rounded, Self::Brush, Self::Low],
            MarkupKind::Underline => &[Self::Plain, Self::Wavy],
            MarkupKind::Strikeout => &[Self::Plain],
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Rounded => "rounded",
            Self::Brush => "brush",
            Self::Low => "low",
            Self::Wavy => "wavy",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        [Self::Plain, Self::Rounded, Self::Brush, Self::Low, Self::Wavy].into_iter().find(|s| s.code() == code)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Plain => "Plain",
            Self::Rounded => "Rounded",
            Self::Brush => "Marker",
            Self::Low => "Lower Half",
            Self::Wavy => "Wavy",
        }
    }

    /// The outline of a highlight over one line of text, with y pointing down.
    pub fn outline(self, r: PageRect) -> Vec<PathSeg> {
        let h = r.height;
        match self {
            // Text that runs up or down the page. Which side is its lower one is not known.
            Self::Low if h > r.width * 6.0 => round_box(r, 0.0),
            Self::Rounded | Self::Brush if h > r.width * 1.8 => {
                let level = self.outline(PageRect::new(r.y, r.x, h, r.width));
                level.into_iter().map(|s| s.map(|x, y| (y, x))).collect()
            }
            Self::Rounded => round_box(PageRect::new(r.x - h * 0.16, r.y, r.width + h * 0.32, h), h * 0.42),
            Self::Low => {
                let top = r.y + h * 0.54;
                round_box(PageRect::new(r.x - h * 0.06, top, r.width + h * 0.12, r.bottom() + h * 0.02 - top), h * 0.1)
            }
            Self::Brush => brush(r),
            Self::Plain | Self::Wavy => round_box(r, 0.0),
        }
    }
}

fn round_box(r: PageRect, radius: f32) -> Vec<PathSeg> {
    let c = radius.min(r.width * 0.5).min(r.height * 0.5).max(0.0);
    // Where the handles of a quarter circle end, measured from its corner.
    let k = c * 0.448;
    let (l, t, ri, b) = (r.x, r.y, r.right(), r.bottom());
    vec![
        PathSeg::Move(l + c, t),
        PathSeg::Line(ri - c, t),
        PathSeg::Curve([ri - k, t, ri, t + k, ri, t + c]),
        PathSeg::Line(ri, b - c),
        PathSeg::Curve([ri, b - k, ri - k, b, ri - c, b]),
        PathSeg::Line(l + c, b),
        PathSeg::Curve([l + k, b, l, b - k, l, b - c]),
        PathSeg::Line(l, t + c),
        PathSeg::Curve([l, t + k, l + k, t, l + c, t]),
        PathSeg::Close,
    ]
}

/// A stroke of a felt marker: edges that wander a little and slanted, soft ends. The same line
/// always comes out the same.
fn brush(r: PageRect) -> Vec<PathSeg> {
    let h = r.height;
    let seed = r.x * 0.37 + r.y * 0.73;
    let steps = ((r.width / (h * 1.8)).round() as usize).clamp(1, 60);
    let drift = |x: f32, phase: f32| {
        let t = x / h.max(1.0);
        h * (0.045 * (t * 0.9 + seed + phase).sin() + 0.03 * (t * 2.1 + seed * 1.7 + phase * 2.0).sin())
    };
    let at = |i: usize| r.width * i as f32 / steps as f32;
    let (left, right) = (r.x - h * 0.1, r.x + h * 0.1);
    let mut edge: Vec<(f32, f32)> =
        (0..=steps).map(|i| (right + at(i), r.y + h * 0.05 + drift(at(i), 0.0))).collect();
    let bottom: Vec<(f32, f32)> =
        (0..=steps).rev().map(|i| (left + at(i), r.bottom() - h * 0.02 + drift(at(i), 2.6))).collect();
    let turn = edge.len();
    edge.extend(bottom);

    let mut segs = vec![PathSeg::Move(edge[0].0, edge[0].1)];
    let n = edge.len();
    for i in 0..n {
        let (a, b) = (edge[i], edge[(i + 1) % n]);
        if i + 1 == turn || i + 1 == n {
            // An end of the stroke, bulging a little.
            let out = if i + 1 == turn { h * 0.16 } else { -h * 0.16 };
            segs.push(PathSeg::Curve([
                a.0 + out,
                a.1 + (b.1 - a.1) * 0.2,
                b.0 + out,
                b.1 - (b.1 - a.1) * 0.2,
                b.0,
                b.1,
            ]));
            continue;
        }
        // Level where the points are, so that the pieces meet smoothly.
        let mid = (b.0 - a.0) * 0.5;
        segs.push(PathSeg::Curve([a.0 + mid, a.1, b.0 - mid, b.1, b.0, b.1]));
    }
    segs.push(PathSeg::Close);
    segs
}

/// The bright ink a highlighter of this color leaves. It is laid over the page like real ink, so
/// black text stays black.
pub fn highlight_ink(rgb: [u8; 3]) -> [u8; 3] {
    let far = |a: [u8; 3]| -> i32 { a.iter().zip(rgb).map(|(a, b)| (i32::from(*a) - i32::from(b)).pow(2)).sum() };
    INKS.iter().min_by_key(|(swatch, ink)| far(*swatch).min(far(*ink))).map_or(rgb, |(_, ink)| *ink)
}

/// Each color of the tools with its ink.
pub(crate) const INKS: [([u8; 3], [u8; 3]); 7] = [
    ([250, 204, 26], [255, 235, 59]),
    ([51, 199, 97], [140, 245, 140]),
    ([36, 133, 255], [128, 216, 255]),
    ([245, 87, 143], [255, 158, 196]),
    ([158, 97, 240], [206, 170, 255]),
    ([235, 56, 56], [255, 154, 140]),
    ([24, 24, 28], [205, 205, 210]),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HighlightColor;

    #[test]
    fn styles_stay_on_their_line() {
        for r in [PageRect::new(50.0, 100.0, 300.0, 14.0), PageRect::new(50.0, 100.0, 4.0, 14.0), PageRect::new(50.0, 100.0, 12.0, 300.0)] {
            for &style in MarkStyle::choices(MarkupKind::Highlight) {
                let segs = style.outline(r);
                assert!(matches!(segs[0], PathSeg::Move(..)) && segs.last() == Some(&PathSeg::Close));
                let (along, across) = if r.height > 100.0 { (2.0, 4.5) } else { (4.5, 2.0) };
                for (x, y) in segs.iter().flat_map(PathSeg::points) {
                    assert!((r.x - along..=r.right() + along).contains(&x), "{style:?} {x}");
                    assert!((r.y - across..=r.bottom() + across).contains(&y), "{style:?} {y}");
                }
                assert_eq!(MarkStyle::from_code(style.code()), Some(style));
            }
        }
    }

    #[test]
    fn inks_belong_to_the_color_they_come_from() {
        for color in HighlightColor::ALL {
            let ink = highlight_ink(color.rgb());
            assert_ne!(ink, color.rgb());
            assert_eq!(highlight_ink(ink), ink);
            assert_eq!(HighlightColor::nearest(ink), color);
        }
    }
}
