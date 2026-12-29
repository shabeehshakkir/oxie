//! Pure-Rust margin detection, PDF crop box geometry, batch page-move math,
//! and visual split-divider partitioning.

use std::collections::BTreeSet;

use crate::document::{PageIndex, PageRotation, PageSize};
use crate::geometry::PageRect;

/// Margins or trim amounts in PDF points (1/72 inch) in displayed top-down page space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageMargins {
    pub left_pt: f32,
    pub top_pt: f32,
    pub right_pt: f32,
    pub bottom_pt: f32,
}

impl PageMargins {
    pub const ZERO: Self = Self {
        left_pt: 0.0,
        top_pt: 0.0,
        right_pt: 0.0,
        bottom_pt: 0.0,
    };

    pub const fn uniform(pt: f32) -> Self {
        Self {
            left_pt: pt,
            top_pt: pt,
            right_pt: pt,
            bottom_pt: pt,
        }
    }
}

/// Strategy for automatic whitespace margin cropping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoCropMode {
    /// Compute the union content box across pages of matching size so page widths stay consistent.
    UniformAcrossPages,
    /// Crop each page tightly to its own detected content bounds.
    PerPage,
}

/// Parse either a single value (`"36"` -> all 4 sides) or 4 values (`"36, 24, 36, 24"` -> L, T, R, B).
pub fn parse_margin_spec(spec: &str) -> Result<PageMargins, String> {
    let parts: Vec<&str> = spec
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    let parse_one = |s: &str| -> Result<f32, String> {
        let v = s
            .parse::<f32>()
            .map_err(|_| format!("Invalid margin value: '{s}'"))?;
        if !v.is_finite() || !(0.0..=300.0).contains(&v) {
            return Err(format!("Margin '{s}' must be between 0 and 300 pt."));
        }
        Ok(v)
    };
    match parts.as_slice() {
        [all] => Ok(PageMargins::uniform(parse_one(all)?)),
        [l, t, r, b] => Ok(PageMargins {
            left_pt: parse_one(l)?,
            top_pt: parse_one(t)?,
            right_pt: parse_one(r)?,
            bottom_pt: parse_one(b)?,
        }),
        _ => Err("Enter one number (all sides) or four numbers: left, top, right, bottom.".into()),
    }
}

/// Map a rectangle from rotated top-down display page space back to unrotated top-down page space.
/// Exact inverse of `crate::document::rotate_page_rect`.
pub fn unrotate_page_rect(rect: PageRect, orig_size: PageSize, rot: PageRotation) -> PageRect {
    let w = orig_size.width_pt;
    let h = orig_size.height_pt;
    match rot {
        PageRotation::Deg0 => rect,
        PageRotation::Deg90 => PageRect::new(
            rect.y,
            h - rect.x - rect.width,
            rect.height,
            rect.width,
        ),
        PageRotation::Deg180 => PageRect::new(
            w - rect.x - rect.width,
            h - rect.y - rect.height,
            rect.width,
            rect.height,
        ),
        PageRotation::Deg270 => PageRect::new(
            w - rect.y - rect.height,
            rect.x,
            rect.height,
            rect.width,
        ),
    }
}

/// Detect the content bounding box inside a rendered BGRA8 page bitmap, returning a top-down
/// `PageRect` padded by `padding_pt` and clamped to `page_size`.
///
/// Uses the median RGB of the outer 3% border band as the paper background (so cream or slightly
/// tinted scans work cleanly), skips outer 2 px edge noise, and filters isolated dust specks.
/// Returns `None` for blank or nearly empty pages (< 48 x 48 pt).
pub fn detect_content_bounds_bgra(
    bgra: &[u8],
    w: usize,
    h: usize,
    page_size: PageSize,
    padding_pt: f32,
) -> Option<PageRect> {
    let expected = w.checked_mul(h)?.checked_mul(4)?;
    if w < 16 || h < 16 || bgra.len() < expected || page_size.width_pt <= 0.0 || page_size.height_pt <= 0.0 {
        return None;
    }

    let edge_skip = 2usize.min(w / 10).min(h / 10);
    let band_x = ((w as f32 * 0.03).round() as usize).max(2);
    let band_y = ((h as f32 * 0.03).round() as usize).max(2);

    // Sample outer border band for paper color median.
    let mut b_hist = [0u32; 256];
    let mut g_hist = [0u32; 256];
    let mut r_hist = [0u32; 256];
    let mut sample_count = 0u32;
    let step = ((w.max(h)) / 200).max(1);

    for y in (edge_skip..(h - edge_skip)).step_by(step) {
        let in_y_band = y < edge_skip + band_y || y >= h - edge_skip - band_y;
        let x_step = if in_y_band { step } else { w.saturating_sub(edge_skip * 2 + 1).max(1) };
        let mut x = edge_skip;
        while x < w - edge_skip {
            let in_x_band = x < edge_skip + band_x || x >= w - edge_skip - band_x;
            if in_y_band || in_x_band {
                let off = (y * w + x) * 4;
                b_hist[bgra[off] as usize] += 1;
                g_hist[bgra[off + 1] as usize] += 1;
                r_hist[bgra[off + 2] as usize] += 1;
                sample_count += 1;
            }
            if in_y_band {
                x += x_step;
            } else if x < edge_skip + band_x {
                x += step;
                if x >= edge_skip + band_x {
                    x = (w - edge_skip - band_x).max(x);
                }
            } else {
                x += step;
            }
        }
    }
    if sample_count == 0 {
        return None;
    }

    let median = |hist: &[u32; 256]| -> i16 {
        let target = sample_count / 2;
        let mut acc = 0u32;
        for (idx, &c) in hist.iter().enumerate() {
            acc += c;
            if acc >= target {
                return idx as i16;
            }
        }
        255
    };
    let (bg_b, bg_g, bg_r) = (median(&b_hist), median(&g_hist), median(&r_hist));
    let threshold = 24i16;

    let mut row_hits = vec![0usize; h];
    let mut col_hits = vec![0usize; w];
    for (y, row_hit) in row_hits
        .iter_mut()
        .enumerate()
        .take(h - edge_skip)
        .skip(edge_skip)
    {
        let row_off = y * w * 4;
        for (x, col_hit) in col_hits
            .iter_mut()
            .enumerate()
            .take(w - edge_skip)
            .skip(edge_skip)
        {
            let off = row_off + x * 4;
            let db = (bgra[off] as i16 - bg_b).abs();
            let dg = (bgra[off + 1] as i16 - bg_g).abs();
            let dr = (bgra[off + 2] as i16 - bg_r).abs();
            if db.max(dg).max(dr) >= threshold {
                *row_hit += 1;
                *col_hit += 1;
            }
        }
    }

    let min_row_px = (w / 400).clamp(2, 6);
    let min_col_px = (h / 400).clamp(2, 6);
    let active_band = |hits: &[usize], idx: usize, min_px: usize| -> bool {
        let lo = idx.saturating_sub(1);
        let hi = (idx + 2).min(hits.len());
        hits[lo..hi].iter().filter(|&&c| c >= min_px).count() >= 2
    };

    let top_px = (edge_skip..(h - edge_skip)).find(|&y| active_band(&row_hits, y, min_row_px))?;
    let bottom_px =
        ((edge_skip..(h - edge_skip)).rev()).find(|&y| active_band(&row_hits, y, min_row_px))? + 1;
    let left_px = (edge_skip..(w - edge_skip)).find(|&x| active_band(&col_hits, x, min_col_px))?;
    let right_px =
        ((edge_skip..(w - edge_skip)).rev()).find(|&x| active_band(&col_hits, x, min_col_px))? + 1;

    if right_px <= left_px || bottom_px <= top_px {
        return None;
    }

    let sx = page_size.width_pt / w as f32;
    let sy = page_size.height_pt / h as f32;
    let pad = padding_pt.clamp(0.0, 96.0);

    let x0 = (left_px as f32 * sx - pad).clamp(0.0, page_size.width_pt);
    let y0 = (top_px as f32 * sy - pad).clamp(0.0, page_size.height_pt);
    let x1 = (right_px as f32 * sx + pad).clamp(0.0, page_size.width_pt);
    let y1 = (bottom_px as f32 * sy + pad).clamp(0.0, page_size.height_pt);
    let rect = PageRect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0));

    // Guard against collapsing nearly blank pages into a postage stamp.
    if rect.width < 48.0 || rect.height < 48.0 {
        return None;
    }
    Some(rect)
}

/// Union multiple detected content bounds clamped to `ref_size`.
pub fn union_content_bounds(rects: &[Option<PageRect>], ref_size: PageSize) -> Option<PageRect> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut found = false;

    for r in rects.iter().flatten() {
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
        max_x = max_x.max(r.right());
        max_y = max_y.max(r.bottom());
        found = true;
    }
    if !found {
        return None;
    }
    let x0 = min_x.clamp(0.0, ref_size.width_pt);
    let y0 = min_y.clamp(0.0, ref_size.height_pt);
    let x1 = max_x.clamp(x0, ref_size.width_pt);
    let y1 = max_y.clamp(y0, ref_size.height_pt);
    let rect = PageRect::new(x0, y0, x1 - x0, y1 - y0);
    (rect.width >= 48.0 && rect.height >= 48.0).then_some(rect)
}

/// Convert a user drop gap index (`0..=page_count`) into `(sorted_indices, dest_index)` as
/// expected by PDFium's `FPDF_MovePages`.
///
/// Returns `None` if the move is invalid or leaves page order unchanged.
pub fn compute_move_pages_dest(
    page_count: u32,
    selected: &[PageIndex],
    drop_slot: u32,
) -> Option<(Vec<i32>, i32)> {
    if page_count == 0 || selected.is_empty() {
        return None;
    }
    let mut unique = BTreeSet::new();
    for &p in selected {
        if p.0 < page_count {
            unique.insert(p.0);
        }
    }
    if unique.is_empty() || unique.len() >= page_count as usize {
        return None;
    }

    let sorted: Vec<u32> = unique.into_iter().collect();
    let clamped_slot = drop_slot.min(page_count);
    let before = sorted.iter().filter(|&&p| p < clamped_slot).count() as u32;
    let max_dest = page_count.saturating_sub(sorted.len() as u32);
    let dest = clamped_slot.saturating_sub(before).min(max_dest);

    let already_there = sorted
        .iter()
        .enumerate()
        .all(|(offset, &p)| p == dest + offset as u32);
    if already_there {
        return None;
    }

    let indices = sorted.into_iter().map(|p| p as i32).collect();
    Some((indices, dest as i32))
}

/// Partition `0..page_count` into contiguous groups separated by visual split dividers placed
/// immediately after each 0-based page index in `dividers_after`.
pub fn split_groups_from_dividers(page_count: u32, dividers_after: &[u32]) -> Vec<Vec<PageIndex>> {
    if page_count == 0 {
        return Vec::new();
    }
    let cuts: BTreeSet<u32> = dividers_after
        .iter()
        .copied()
        .filter(|&d| d + 1 < page_count)
        .collect();
    let mut groups = Vec::with_capacity(cuts.len() + 1);
    let mut current = Vec::new();
    for p in 0..page_count {
        current.push(PageIndex::new(p));
        if cuts.contains(&p) {
            groups.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::rotate_page_rect;

    fn solid_bgra(w: usize, h: usize, b: u8, g: u8, r: u8) -> Vec<u8> {
        let mut buf = vec![255u8; w * h * 4];
        for px in buf.as_chunks_mut::<4>().0 {
            px[0] = b;
            px[1] = g;
            px[2] = r;
            px[3] = 255;
        }
        buf
    }

    fn fill_rect(buf: &mut [u8], w: usize, x0: usize, y0: usize, x1: usize, y1: usize, color: [u8; 3]) {
        for y in y0..y1 {
            for x in x0..x1 {
                let off = (y * w + x) * 4;
                buf[off] = color[0];
                buf[off + 1] = color[1];
                buf[off + 2] = color[2];
            }
        }
    }

    #[test]
    fn detect_content_bounds_trims_margins_and_ignores_dust() {
        let (w, h) = (306, 396);
        let size = PageSize::new(612.0, 792.0);
        let mut buf = solid_bgra(w, h, 244, 248, 250); // slightly cream paper
        // Content block at (60..240, 80..300) => (120..480, 160..600) pt
        fill_rect(&mut buf, w, 60, 80, 240, 300, [20, 20, 20]);
        // Isolated 1px dust speck in top-left margin
        fill_rect(&mut buf, w, 12, 12, 13, 13, [0, 0, 0]);

        let rect = detect_content_bounds_bgra(&buf, w, h, size, 10.0).expect("content rect");
        assert!((rect.x - 110.0).abs() <= 3.0, "x={}", rect.x);
        assert!((rect.y - 150.0).abs() <= 3.0, "y={}", rect.y);
        assert!((rect.right() - 490.0).abs() <= 3.0, "right={}", rect.right());
        assert!((rect.bottom() - 610.0).abs() <= 3.0, "bottom={}", rect.bottom());
    }

    #[test]
    fn detect_content_bounds_returns_none_for_blank_page() {
        let (w, h) = (200, 260);
        let buf = solid_bgra(w, h, 255, 255, 255);
        assert!(detect_content_bounds_bgra(&buf, w, h, PageSize::new(612.0, 792.0), 12.0).is_none());
    }

    #[test]
    fn unrotate_page_rect_round_trips_all_rotations() {
        let orig = PageSize::new(612.0, 792.0);
        let rect = PageRect::new(45.0, 80.0, 220.0, 140.0);
        for rot in [
            PageRotation::Deg0,
            PageRotation::Deg90,
            PageRotation::Deg180,
            PageRotation::Deg270,
        ] {
            let rotated = rotate_page_rect(rect, orig, rot);
            let back = unrotate_page_rect(rotated, orig, rot);
            assert!((back.x - rect.x).abs() < 0.01);
            assert!((back.y - rect.y).abs() < 0.01);
            assert!((back.width - rect.width).abs() < 0.01);
            assert!((back.height - rect.height).abs() < 0.01);
        }
    }

    #[test]
    fn move_pages_handles_forward_backward_multi_and_noop() {
        // Move [0, 1] after page 3 (slot 4) => dest = 2 => [2, 3, 0, 1]
        assert_eq!(
            compute_move_pages_dest(4, &[PageIndex::new(1), PageIndex::new(0)], 4),
            Some((vec![0, 1], 2))
        );
        // Move [3] to front (slot 0) => dest = 0
        assert_eq!(
            compute_move_pages_dest(4, &[PageIndex::new(3)], 0),
            Some((vec![3], 0))
        );
        // Dropping [1, 2] at slot 1, 2, or 3 is a no-op.
        assert_eq!(
            compute_move_pages_dest(4, &[PageIndex::new(1), PageIndex::new(2)], 1),
            None
        );
        assert_eq!(
            compute_move_pages_dest(4, &[PageIndex::new(1), PageIndex::new(2)], 2),
            None
        );
        assert_eq!(
            compute_move_pages_dest(4, &[PageIndex::new(1), PageIndex::new(2)], 3),
            None
        );
    }

    #[test]
    fn parse_margin_spec_accepts_one_or_four_values() {
        assert_eq!(parse_margin_spec("24"), Ok(PageMargins::uniform(24.0)));
        assert_eq!(
            parse_margin_spec("10, 20 30, 40"),
            Ok(PageMargins {
                left_pt: 10.0,
                top_pt: 20.0,
                right_pt: 30.0,
                bottom_pt: 40.0,
            })
        );
        assert!(parse_margin_spec("10, 20").is_err());
        assert!(parse_margin_spec("-5").is_err());
        assert!(parse_margin_spec("450").is_err());
    }

    #[test]
    fn split_groups_from_dividers_partitions_correctly() {
        let groups = split_groups_from_dividers(6, &[4, 1, 1, 5, 99]);
        assert_eq!(
            groups,
            vec![
                vec![PageIndex::new(0), PageIndex::new(1)],
                vec![PageIndex::new(2), PageIndex::new(3), PageIndex::new(4)],
                vec![PageIndex::new(5)],
            ]
        );
    }
}
