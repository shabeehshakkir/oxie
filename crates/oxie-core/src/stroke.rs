//! Turning the points of a hand-drawn line into a smooth curve.

use crate::geometry::PagePoint;
use crate::shape::{dist, flatten};
use crate::signature::PathSeg;

/// How far each point is evened out with its neighbors, in samples to either side.
const SPREAD: usize = 12;
const SOFTNESS: f32 = 4.0;
/// Every how many samples one is kept.
const KEEP: usize = 2;

/// Take the shake out of a line drawn by hand. `pixel` is the size of a screen pixel on the page:
/// what is smoothed is the unsteadiness of the hand and mouse, which depends on the zoom.
/// Both ends stay where they are, and adding a point changes only the last bit of the line.
pub fn smooth_stroke(raw: &[PagePoint], pixel: f32) -> Vec<PagePoint> {
    let even = resample(&flatten(&stroke_curve(raw)), pixel.max(0.001) * 1.5);
    let soft = blur(&even);
    // Blurring alone also flattens small letters. Give back what it took, less the shake.
    let lost: Vec<PagePoint> = even.iter().zip(&soft).map(|(a, b)| PagePoint::new(a.x - b.x, a.y - b.y)).collect();
    let last = even.len().saturating_sub(1);
    soft.iter()
        .zip(blur(&lost))
        .enumerate()
        .filter(|(i, _)| i % KEEP == 0 || *i == last)
        .map(|(_, (a, b))| PagePoint::new(a.x + b.x, a.y + b.y))
        .collect()
}

fn blur(points: &[PagePoint]) -> Vec<PagePoint> {
    let Some(last) = points.len().checked_sub(1) else {
        return Vec::new();
    };
    // Past an end the line goes on as its own mirror image, which keeps the end where it is.
    let at = |i: isize| {
        let end = if i < 0 { 0 } else { last };
        if i >= 0 && i as usize <= last {
            return points[i as usize];
        }
        let (e, p) = (points[end], points[(2 * end as isize - i).clamp(0, last as isize) as usize]);
        PagePoint::new(2.0 * e.x - p.x, 2.0 * e.y - p.y)
    };
    let weights: Vec<f32> = (0..=SPREAD).map(|k| (-0.5 * (k as f32 / SOFTNESS).powi(2)).exp()).collect();
    let total = weights[0] + 2.0 * weights[1..].iter().sum::<f32>();
    (0..=last as isize)
        .map(|i| {
            let (mut x, mut y) = (points[i as usize].x * weights[0], points[i as usize].y * weights[0]);
            for (k, weight) in weights.iter().enumerate().skip(1) {
                let (a, b) = (at(i - k as isize), at(i + k as isize));
                x += (a.x + b.x) * weight;
                y += (a.y + b.y) * weight;
            }
            PagePoint::new(x / total, y / total)
        })
        .collect()
}

/// A curve through all the points.
pub fn stroke_curve(points: &[PagePoint]) -> Vec<PathSeg> {
    let mut p: Vec<PagePoint> = points.to_vec();
    p.dedup_by(|a, b| dist(*a, *b) < 1e-4);
    let Some(first) = p.first() else {
        return Vec::new();
    };
    let mut segs = vec![PathSeg::Move(first.x, first.y)];
    let gaps: Vec<f32> = p.windows(2).map(|w| dist(w[0], w[1])).collect();
    // The direction at each point, weighted by how close its neighbors are.
    let slope = |i: usize| {
        let pace = |k: usize| ((p[k + 1].x - p[k].x) / gaps[k], (p[k + 1].y - p[k].y) / gaps[k]);
        if i == 0 {
            return pace(0);
        }
        if i == gaps.len() {
            return pace(i - 1);
        }
        let (a, b, before, after) = (pace(i - 1), pace(i), gaps[i - 1], gaps[i]);
        let mix = |a: f32, b: f32| (a * after + b * before) / (before + after);
        (mix(a.0, b.0), mix(a.1, b.1))
    };
    for (i, gap) in gaps.iter().enumerate() {
        let (from, to, a, b, third) = (p[i], p[i + 1], slope(i), slope(i + 1), gap / 3.0);
        segs.push(PathSeg::Curve([
            from.x + a.0 * third,
            from.y + a.1 * third,
            to.x - b.0 * third,
            to.y - b.1 * third,
            to.x,
            to.y,
        ]));
    }
    segs
}

/// Points every `step` along a line, and its end.
fn resample(line: &[PagePoint], step: f32) -> Vec<PagePoint> {
    let mut out: Vec<PagePoint> = line.first().copied().into_iter().collect();
    // How far along the current piece the next point is.
    let mut next = step;
    for w in line.windows(2) {
        let long = dist(w[0], w[1]);
        while next <= long {
            let t = next / long;
            out.push(PagePoint::new(w[0].x + (w[1].x - w[0].x) * t, w[0].y + (w[1].y - w[0].y) * t));
            next += step;
        }
        next -= long;
    }
    if let (Some(end), Some(last)) = (line.last(), out.last())
        && dist(*end, *last) > step * 0.01
    {
        out.push(*end);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sharpest turn between neighboring pieces, in degrees.
    fn sharpest(points: &[PagePoint]) -> f32 {
        let line = flatten(&stroke_curve(points));
        let heading: Vec<f32> = line.windows(2).map(|w| (w[1].y - w[0].y).atan2(w[1].x - w[0].x)).collect();
        heading.windows(2).map(|h| (h[1] - h[0]).sin().asin().abs().to_degrees()).fold(0.0, f32::max)
    }

    #[test]
    fn a_shaky_circle_comes_out_round_and_the_same_size() {
        // Whole pixels, and a hand that is off by one now and then.
        let raw: Vec<PagePoint> = (0..=90)
            .map(|i| {
                let a = i as f32 * std::f32::consts::TAU / 90.0;
                let r = 60.0 + (i * 7 % 5) as f32 * 0.5 - 1.0;
                PagePoint::new((200.0 + a.cos() * r).round(), (200.0 + a.sin() * r).round())
            })
            .collect();
        let smooth = smooth_stroke(&raw, 1.0);
        assert!(sharpest(&smooth) < 4.0 && sharpest(&smooth) * 4.0 < sharpest(&raw), "{} {}", sharpest(&smooth), sharpest(&raw));
        assert!(smooth.iter().all(|p| (dist(*p, PagePoint::new(200.0, 200.0)) - 60.0).abs() < 2.0));
        assert!(dist(smooth[0], raw[0]) < 0.01 && dist(*smooth.last().unwrap(), raw[90]) < 0.01);
    }

    #[test]
    fn a_quick_line_with_few_points_has_no_corners() {
        let raw: Vec<PagePoint> = (0..=8)
            .map(|i| {
                let a = i as f32 * std::f32::consts::PI / 8.0;
                PagePoint::new(100.0 - a.cos() * 80.0, 100.0 - a.sin() * 80.0)
            })
            .collect();
        assert!(sharpest(&smooth_stroke(&raw, 1.0)) < 3.0);
    }

    #[test]
    fn drawing_on_leaves_the_start_of_the_line_alone() {
        let raw: Vec<PagePoint> = (0..60).map(|i| PagePoint::new(i as f32 * 5.0, (i * i % 11) as f32)).collect();
        let (short, long) = (smooth_stroke(&raw[..50], 1.0), smooth_stroke(&raw, 1.0));
        let same = short.iter().zip(&long).take_while(|(a, b)| dist(**a, **b) < 0.01).count();
        assert!(short[same - 1].x > raw[40].x, "{}", short[same - 1].x);
    }

    #[test]
    fn small_letters_keep_their_height() {
        // Waves 14 pixels high and 16 wide, about the size of small writing.
        let raw: Vec<PagePoint> = (0..=96)
            .map(|i| PagePoint::new(i as f32, (7.0 * (i as f32 * std::f32::consts::TAU / 16.0).sin()).round()))
            .collect();
        let middle: Vec<f32> = smooth_stroke(&raw, 1.0).iter().filter(|p| (24.0..72.0).contains(&p.x)).map(|p| p.y).collect();
        let high = middle.iter().copied().fold(f32::MIN, f32::max) - middle.iter().copied().fold(f32::MAX, f32::min);
        assert!(high > 9.0, "{high}");
    }

    #[test]
    fn very_short_lines_are_safe() {
        let p = PagePoint::new(5.0, 5.0);
        assert!(smooth_stroke(&[], 1.0).is_empty());
        assert_eq!(smooth_stroke(&[p, p], 1.0).len(), 1);
        assert_eq!(smooth_stroke(&[p, PagePoint::new(5.4, 5.0)], 1.0).len(), 2);
    }
}
