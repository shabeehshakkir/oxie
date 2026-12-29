//! Shapes drawn on a page: boxes, ovals, lines, arrows and the like.

use crate::geometry::{PagePoint, PageRect};
use crate::signature::PathSeg;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShapeKind {
    #[default]
    Box,
    RoundBox,
    Oval,
    Triangle,
    Diamond,
    Star,
    Bubble,
    Line,
    Arrow,
    DoubleArrow,
}

impl ShapeKind {
    pub const ALL: [Self; 10] = [
        Self::Box,
        Self::RoundBox,
        Self::Oval,
        Self::Triangle,
        Self::Diamond,
        Self::Star,
        Self::Bubble,
        Self::Line,
        Self::Arrow,
        Self::DoubleArrow,
    ];

    /// Drawn between two points instead of inside a box.
    pub fn is_line(self) -> bool {
        matches!(self, Self::Line | Self::Arrow | Self::DoubleArrow)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShapeFill {
    #[default]
    None,
    /// See-through, so that what is beneath can still be read.
    Light,
    Solid,
}

impl ShapeFill {
    pub const ALL: [Self; 3] = [Self::None, Self::Light, Self::Solid];

    pub fn alpha(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Light => 0.25,
            Self::Solid => 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapeStyle {
    pub kind: ShapeKind,
    pub width: f32,
    pub dashed: bool,
    pub fill: ShapeFill,
}

impl Default for ShapeStyle {
    fn default() -> Self {
        Self { kind: ShapeKind::default(), width: 2.0, dashed: false, fill: ShapeFill::None }
    }
}

impl ShapeStyle {
    /// Lengths of dash and gap. Around a solid fill, gaps would only leave a ragged edge.
    pub fn dash(&self) -> Option<[f32; 2]> {
        let solid = self.fill == ShapeFill::Solid && !self.kind.is_line();
        (self.dashed && !solid).then_some([self.width * 2.0 + 3.0, self.width * 1.5 + 2.5])
    }
}

/// `from` and `to` are opposite corners, or the two ends of a line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub style: ShapeStyle,
    pub from: PagePoint,
    pub to: PagePoint,
    pub color: [u8; 3],
}

/// How close to a line counts as being on it.
const REACH: f32 = 5.0;

pub(crate) fn dist(a: PagePoint, b: PagePoint) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}

impl Shape {
    pub fn frame(&self) -> PageRect {
        let (a, b) = (self.from, self.to);
        PageRect::new(a.x.min(b.x), a.y.min(b.y), (a.x - b.x).abs(), (a.y - b.y).abs())
    }

    /// The room it takes up, line width and arrow heads included.
    pub fn bounds(&self) -> PageRect {
        let mut b = self.frame();
        let mut pad = self.style.width * 0.5 + 1.0;
        if self.style.kind.is_line() {
            pad += self.head_length() * 0.5;
        }
        b.x -= pad;
        b.y -= pad;
        b.width += pad * 2.0;
        b.height += pad * 2.0;
        b
    }

    /// Too small to have been meant.
    pub fn is_tiny(&self) -> bool {
        if self.style.kind.is_line() {
            dist(self.from, self.to) < 5.0
        } else {
            self.frame().width < 4.0 || self.frame().height < 4.0
        }
    }

    fn head_length(&self) -> f32 {
        let heads = match self.style.kind {
            ShapeKind::Arrow => 1.0,
            ShapeKind::DoubleArrow => 2.0,
            _ => return 0.0,
        };
        (self.style.width * 3.2 + 5.0).min(dist(self.from, self.to) * 0.8 / heads)
    }

    /// The line to draw.
    pub fn outline(&self) -> Vec<PathSeg> {
        use PathSeg::{Close, Curve, Line, Move};
        let f = self.frame();
        let (l, t, r, b) = (f.x, f.y, f.right(), f.bottom());
        let (cx, cy) = (l + f.width * 0.5, t + f.height * 0.5);
        let corners = |points: &[(f32, f32)]| {
            let mut segs = vec![Move(points[0].0, points[0].1)];
            segs.extend(points[1..].iter().map(|p| Line(p.0, p.1)));
            segs.push(Close);
            segs
        };
        // How far control points sit along a quarter of a circle.
        const K: f32 = 0.552_285;
        let radius = (f.width.min(f.height) * 0.25).min(14.0);
        let k = radius * (1.0 - K);
        match self.style.kind {
            ShapeKind::Box => corners(&[(l, t), (r, t), (r, b), (l, b)]),
            ShapeKind::RoundBox => vec![
                Move(l + radius, t),
                Line(r - radius, t),
                Curve([r - k, t, r, t + k, r, t + radius]),
                Line(r, b - radius),
                Curve([r, b - k, r - k, b, r - radius, b]),
                Line(l + radius, b),
                Curve([l + k, b, l, b - k, l, b - radius]),
                Line(l, t + radius),
                Curve([l, t + k, l + k, t, l + radius, t]),
                Close,
            ],
            ShapeKind::Bubble => {
                // The box stops short of the bottom, where the tail ends.
                let e = b - f.height * 0.22;
                let radius = (f.width.min(e - t) * 0.25).min(14.0);
                let k = radius * (1.0 - K);
                let tail = l + f.width * 0.2;
                vec![
                    Move(l + radius, t),
                    Line(r - radius, t),
                    Curve([r - k, t, r, t + k, r, t + radius]),
                    Line(r, e - radius),
                    Curve([r, e - k, r - k, e, r - radius, e]),
                    Line((tail + f.width * 0.16).max(l + radius), e),
                    Line(tail, b),
                    Line(tail.max(l + radius), e),
                    Line(l + radius, e),
                    Curve([l + k, e, l, e - k, l, e - radius]),
                    Line(l, t + radius),
                    Curve([l, t + k, l + k, t, l + radius, t]),
                    Close,
                ]
            }
            ShapeKind::Oval => {
                let (kx, ky) = (f.width * 0.5 * K, f.height * 0.5 * K);
                vec![
                    Move(r, cy),
                    Curve([r, cy + ky, cx + kx, b, cx, b]),
                    Curve([cx - kx, b, l, cy + ky, l, cy]),
                    Curve([l, cy - ky, cx - kx, t, cx, t]),
                    Curve([cx + kx, t, r, cy - ky, r, cy]),
                    Close,
                ]
            }
            ShapeKind::Triangle => corners(&[(cx, t), (r, b), (l, b)]),
            ShapeKind::Diamond => corners(&[(cx, t), (r, cy), (cx, b), (l, cy)]),
            ShapeKind::Star => {
                let raw: Vec<(f32, f32)> = (0..10)
                    .map(|i| {
                        let reach = if i % 2 == 0 { 1.0 } else { 0.4 };
                        let (sin, cos) = (i as f32 * std::f32::consts::PI / 5.0).sin_cos();
                        (sin * reach, -cos * reach)
                    })
                    .collect();
                // A star does not reach every side of its circle; make it fill the box.
                let side = (std::f32::consts::PI * 0.4).sin();
                let low = (std::f32::consts::PI * 0.8).cos().abs();
                let fit = |(x, y): (f32, f32)| (cx + x / side * f.width * 0.5, t + (y + 1.0) / (1.0 + low) * f.height);
                corners(&raw.into_iter().map(fit).collect::<Vec<_>>())
            }
            ShapeKind::Line | ShapeKind::Arrow | ShapeKind::DoubleArrow => {
                // Stop inside the heads, so that the line does not blunt their tips.
                let whole = dist(self.from, self.to).max(0.001);
                let inset = self.head_length() * 0.7 / whole;
                let at = |k: f32| (self.from.x + (self.to.x - self.from.x) * k, self.from.y + (self.to.y - self.from.y) * k);
                let start = if self.style.kind == ShapeKind::DoubleArrow { at(inset) } else { at(0.0) };
                let end = at(1.0 - inset);
                vec![Move(start.0, start.1), Line(end.0, end.1)]
            }
        }
    }

    /// Arrow heads, to be filled.
    pub fn heads(&self) -> Vec<PathSeg> {
        let mut segs = Vec::new();
        let long = self.head_length();
        let mut head = |tip: PagePoint, tail: PagePoint| {
            let whole = dist(tip, tail).max(0.001);
            let (ux, uy) = ((tail.x - tip.x) / whole * long, (tail.y - tip.y) / whole * long);
            let half = 0.45;
            segs.extend([
                PathSeg::Move(tip.x, tip.y),
                PathSeg::Line(tip.x + ux - uy * half, tip.y + uy + ux * half),
                PathSeg::Line(tip.x + ux + uy * half, tip.y + uy - ux * half),
                PathSeg::Close,
            ]);
        };
        if long > 0.0 {
            head(self.to, self.from);
            if self.style.kind == ShapeKind::DoubleArrow {
                head(self.from, self.to);
            }
        }
        segs
    }

    /// Whether `at` is on the shape: on its line, or anywhere inside if it is filled.
    pub fn is_hit(&self, at: PagePoint) -> bool {
        let points = flatten(&self.outline());
        let reach = REACH + self.style.width * 0.5 + self.head_length() * 0.3;
        if points.windows(2).any(|w| distance_to_line(at, w[0], w[1]) <= reach) {
            return true;
        }
        self.style.fill != ShapeFill::None && !self.style.kind.is_line() && is_inside(at, &points)
    }

    /// Where it can be grabbed to change its size.
    pub fn handles(&self) -> Vec<PagePoint> {
        if self.style.kind.is_line() {
            return vec![self.from, self.to];
        }
        let f = self.frame();
        SIDES.iter().map(|(x, y)| PagePoint::new(f.x + f.width * x, f.y + f.height * y)).collect()
    }

    /// The shape after dragging a handle to `to`. `even` keeps boxes square and lines at 45° steps.
    pub fn resized(&self, handle: usize, to: PagePoint, even: bool) -> Self {
        let mut s = *self;
        if self.style.kind.is_line() {
            let fixed = if handle == 0 { self.to } else { self.from };
            let to = if even { evened(fixed, to, true) } else { to };
            *(if handle == 0 { &mut s.from } else { &mut s.to }) = to;
            return s;
        }
        let f = self.frame();
        let Some(&(hx, hy)) = SIDES.get(handle) else {
            return s;
        };
        // The side across from the handle stays.
        s.from = PagePoint::new(if hx == 0.0 { f.right() } else { f.x }, if hy == 0.0 { f.bottom() } else { f.y });
        s.to = PagePoint::new(if hx == 0.0 { f.x } else { f.right() }, if hy == 0.0 { f.y } else { f.bottom() });
        if hx != 0.5 {
            s.to.x = to.x;
        }
        if hy != 0.5 {
            s.to.y = to.y;
        }
        if even && hx != 0.5 && hy != 0.5 {
            s.to = evened(s.from, s.to, false);
        }
        s
    }

    /// Moved, but not off the page.
    pub fn moved(&self, dx: f32, dy: f32, page: (f32, f32)) -> Self {
        let f = self.frame();
        let dx = dx.clamp((-f.x).min(0.0), (page.0 - f.right()).max(0.0));
        let dy = dy.clamp((-f.y).min(0.0), (page.1 - f.bottom()).max(0.0));
        let shift = |p: PagePoint| PagePoint::new(p.x + dx, p.y + dy);
        Self { from: shift(self.from), to: shift(self.to), ..*self }
    }

    /// Text to store with the mark. Places are given as shares of `area`, its box in the file,
    /// so that the shape is still right after another app has moved the mark.
    pub fn encode(&self, area: [f32; 4], to_pdf: impl Fn(f32, f32) -> (f32, f32)) -> String {
        let share = |p: PagePoint| {
            let (x, y) = to_pdf(p.x, p.y);
            ((x - area[0]) / (area[2] - area[0]).max(0.001), (y - area[1]) / (area[3] - area[1]).max(0.001))
        };
        let ((x0, y0), (x1, y1)) = (share(self.from), share(self.to));
        let kind = ShapeKind::ALL.iter().position(|k| *k == self.style.kind).unwrap_or(0);
        let fill = ShapeFill::ALL.iter().position(|k| *k == self.style.fill).unwrap_or(0);
        let [r, g, b] = self.color;
        let dashed = u8::from(self.style.dashed);
        format!("1 {kind} {} {dashed} {fill} {r} {g} {b} {x0} {y0} {x1} {y1}", self.style.width)
    }

    pub fn decode(text: &str, area: [f32; 4], from_pdf: impl Fn(f32, f32) -> (f32, f32)) -> Option<Self> {
        let n: Vec<f32> = text.split_ascii_whitespace().map(str::parse).collect::<Result<_, _>>().ok()?;
        let [version, kind, width, dashed, fill, r, g, b, x0, y0, x1, y1] = *<&[f32; 12]>::try_from(&n[..]).ok()?;
        if version != 1.0 || n.iter().any(|v| !v.is_finite()) || !(0.1..=100.0).contains(&width) {
            return None;
        }
        let place = |x: f32, y: f32| {
            let (x, y) = from_pdf(area[0] + x * (area[2] - area[0]), area[1] + y * (area[3] - area[1]));
            PagePoint::new(x, y)
        };
        Some(Self {
            style: ShapeStyle {
                kind: *ShapeKind::ALL.get(kind as usize)?,
                width,
                dashed: dashed != 0.0,
                fill: *ShapeFill::ALL.get(fill as usize)?,
            },
            from: place(x0, y0),
            to: place(x1, y1),
            color: [r as u8, g as u8, b as u8],
        })
    }
}

/// Corners and sides, as shares of the box.
const SIDES: [(f32, f32); 8] =
    [(0.0, 0.0), (0.5, 0.0), (1.0, 0.0), (1.0, 0.5), (1.0, 1.0), (0.5, 1.0), (0.0, 1.0), (0.0, 0.5)];

/// `to` moved so that a box from `from` is square, or a line lies at a multiple of 45°.
pub fn evened(from: PagePoint, to: PagePoint, line: bool) -> PagePoint {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    if line {
        let step = std::f32::consts::FRAC_PI_4;
        let angle = (dy.atan2(dx) / step).round() * step;
        let long = dx * angle.cos() + dy * angle.sin();
        return PagePoint::new(from.x + long * angle.cos(), from.y + long * angle.sin());
    }
    let side = dx.abs().max(dy.abs());
    PagePoint::new(from.x + side.copysign(dx), from.y + side.copysign(dy))
}

pub(crate) fn flatten(segs: &[PathSeg]) -> Vec<PagePoint> {
    let mut points: Vec<PagePoint> = Vec::new();
    for s in segs {
        match *s {
            PathSeg::Move(x, y) | PathSeg::Line(x, y) => points.push(PagePoint::new(x, y)),
            PathSeg::Curve([ax, ay, bx, by, x, y]) => {
                let Some(&p) = points.last() else { continue };
                points.extend((1..=8).map(|i| {
                    let t = i as f32 / 8.0;
                    let u = 1.0 - t;
                    let mix = |a: f32, b: f32, c: f32, d: f32| {
                        u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
                    };
                    PagePoint::new(mix(p.x, ax, bx, x), mix(p.y, ay, by, y))
                }));
            }
            PathSeg::Close => points.extend(points.first().copied()),
        }
    }
    points
}

fn distance_to_line(p: PagePoint, a: PagePoint, b: PagePoint) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let long = dx * dx + dy * dy;
    let t = if long > 0.0 { (((p.x - a.x) * dx + (p.y - a.y) * dy) / long).clamp(0.0, 1.0) } else { 0.0 };
    dist(p, PagePoint::new(a.x + dx * t, a.y + dy * t))
}

fn is_inside(p: PagePoint, points: &[PagePoint]) -> bool {
    points.windows(2).filter(|w| {
        let (a, b) = (w[0], w[1]);
        (a.y <= p.y) != (b.y <= p.y) && a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) > p.x
    }).count() % 2 == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(kind: ShapeKind) -> Shape {
        Shape {
            style: ShapeStyle { kind, ..ShapeStyle::default() },
            from: PagePoint::new(100.0, 100.0),
            to: PagePoint::new(200.0, 160.0),
            color: [200, 10, 20],
        }
    }

    #[test]
    fn every_shape_stays_within_its_bounds_and_fills_its_frame() {
        for kind in ShapeKind::ALL {
            let s = shape(kind);
            let b = s.bounds();
            let mut points = flatten(&s.outline());
            points.extend(flatten(&s.heads()));
            assert!(points.iter().all(|p| b.contains(*p)), "{kind:?}");
            let left = points.iter().map(|p| p.x).fold(f32::MAX, f32::min);
            let right = points.iter().map(|p| p.x).fold(f32::MIN, f32::max);
            let low = points.iter().map(|p| p.y).fold(f32::MIN, f32::max);
            assert!((left - 100.0).abs() < 0.6 && (right - 200.0).abs() < 0.6, "{kind:?} {left} {right}");
            assert!((low - 160.0).abs() < 5.0, "{kind:?} {low}");
        }
    }

    #[test]
    fn an_empty_shape_is_picked_up_by_its_line_and_a_filled_one_anywhere() {
        let middle = PagePoint::new(150.0, 130.0);
        let mut s = shape(ShapeKind::Oval);
        assert!(!s.is_hit(middle) && s.is_hit(PagePoint::new(100.0, 130.0)));
        assert!(!s.is_hit(PagePoint::new(100.0, 100.0)), "the corner of an oval is empty");
        s.style.fill = ShapeFill::Light;
        assert!(s.is_hit(middle));
        assert!(shape(ShapeKind::Arrow).is_hit(middle));
        assert!(!shape(ShapeKind::Arrow).is_hit(PagePoint::new(110.0, 150.0)));
    }

    #[test]
    fn dragging_a_handle_leaves_the_far_side_alone() {
        let s = shape(ShapeKind::Box);
        let r = s.resized(4, PagePoint::new(300.0, 400.0), false).frame();
        assert_eq!((r.x, r.y, r.width, r.height), (100.0, 100.0, 200.0, 300.0));
        // The middle of the left side, dragged past the right one.
        let r = s.resized(7, PagePoint::new(250.0, 0.0), false).frame();
        assert_eq!((r.x, r.y, r.width, r.height), (200.0, 100.0, 50.0, 60.0));
        let r = s.resized(0, PagePoint::new(150.0, 40.0), true).frame();
        assert_eq!((r.right(), r.bottom(), r.width, r.height), (200.0, 160.0, 120.0, 120.0));
        let level = shape(ShapeKind::Arrow).resized(1, PagePoint::new(190.0, 108.0), true);
        assert!((level.to.y - 100.0).abs() < 0.01 && level.from == s.from);
        let m = s.moved(-500.0, 1000.0, (600.0, 800.0)).frame();
        assert_eq!((m.x, m.bottom()), (0.0, 800.0));
    }

    #[test]
    fn a_shape_comes_back_from_its_stored_text() {
        let mut s = shape(ShapeKind::DoubleArrow);
        s.style = ShapeStyle { width: 4.0, dashed: true, fill: ShapeFill::Solid, ..s.style };
        assert!(s.style.dash().is_some());
        assert!(ShapeStyle { kind: ShapeKind::Star, ..s.style }.dash().is_none(), "solid shapes have a clean edge");
        let area = [90.0, 80.0, 220.0, 190.0];
        let back = Shape::decode(&s.encode(area, |x, y| (x, y)), area, |x, y| (x, y)).unwrap();
        assert_eq!((back.style, back.color), (s.style, s.color));
        assert!(dist(back.from, s.from) < 0.01 && dist(back.to, s.to) < 0.01);
        for bad in ["", "1 2 3", "1 99 2 0 0 0 0 0 0 0 1 1", "1 0 NaN 0 0 0 0 0 0 0 1 1", "2 0 2 0 0 0 0 0 0 0 1 1"] {
            assert!(Shape::decode(bad, area, |x, y| (x, y)).is_none(), "{bad}");
        }
    }
}
