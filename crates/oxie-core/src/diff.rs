//! Pure-Rust word/line text diffing and BGRA bitmap pixel diffing.

use crate::document::PageText;
use crate::geometry::PageRect;

/// Maximum `left_len * right_len` cell count allowed for the word-level LCS DP table.
/// Beyond this threshold, diffing falls back to line-level LCS so huge pages stay fast.
const MAX_LCS_CELLS: usize = 2_500_000;

/// Minimum per-channel absolute difference (0..=255) for a pixel to be marked changed.
const PIXEL_DIFF_THRESHOLD: u8 = 20;

/// Vivid magenta/red highlight color (BGRA) written for changed pixels.
const DIFF_HIGHLIGHT_BGRA: [u8; 4] = [120, 40, 235, 255];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffOpKind {
    Equal,
    Delete,
    Insert,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSpan {
    pub kind: DiffOpKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageDiff {
    pub page_index: u32,
    pub has_changes: bool,
    pub insertions: usize,
    pub deletions: usize,
    pub spans: Vec<DiffSpan>,
    pub left_changed_rects: Vec<PageRect>,
    pub right_changed_rects: Vec<PageRect>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DocumentDiff {
    pub left_pages: u32,
    pub right_pages: u32,
    pub pages: Vec<PageDiff>,
    pub changed_page_indices: Vec<u32>,
    pub total_insertions: usize,
    pub total_deletions: usize,
}

#[derive(Debug, Clone)]
struct WordToken {
    text: String,
    rect: Option<PageRect>,
}

#[derive(Debug, Clone)]
struct LineToken {
    text: String,
    word_count: usize,
    rects: Vec<PageRect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

/// Compare two optional extracted page texts and produce coalesced diff spans
/// together with page-space bounding rects for deleted and inserted tokens.
pub fn diff_page_texts(
    page_index: u32,
    left: Option<&PageText>,
    right: Option<&PageText>,
) -> PageDiff {
    let left_words = left.map(tokenize_words).unwrap_or_default();
    let right_words = right.map(tokenize_words).unwrap_or_default();

    let fits_word_dp = left_words
        .len()
        .checked_mul(right_words.len())
        .is_some_and(|cells| cells <= MAX_LCS_CELLS);

    let (spans, insertions, deletions, left_changed_rects, right_changed_rects) = if fits_word_dp {
        let ops = diff_sequences(&left_words, &right_words, |a, b| a.text == b.text);
        build_word_diff_result(&ops, &left_words, &right_words)
    } else {
        let left_lines = left.map(tokenize_lines).unwrap_or_default();
        let right_lines = right.map(tokenize_lines).unwrap_or_default();
        let fits_line_dp = left_lines
            .len()
            .checked_mul(right_lines.len())
            .is_some_and(|cells| cells <= MAX_LCS_CELLS);

        let ops = if fits_line_dp {
            diff_sequences(&left_lines, &right_lines, |a, b| a.text == b.text)
        } else {
            diff_with_prefix_suffix_only(&left_lines, &right_lines, |a, b| a.text == b.text)
        };
        build_line_diff_result(&ops, &left_lines, &right_lines)
    };

    PageDiff {
        page_index,
        has_changes: insertions > 0 || deletions > 0,
        insertions,
        deletions,
        spans,
        left_changed_rects,
        right_changed_rects,
    }
}

/// Pair pages by index across two documents and aggregate diff statistics.
pub fn diff_documents(left_pages: &[PageText], right_pages: &[PageText]) -> DocumentDiff {
    let max_pages = left_pages.len().max(right_pages.len());
    let mut pages = Vec::with_capacity(max_pages);
    let mut changed_page_indices = Vec::new();
    let mut total_insertions = 0usize;
    let mut total_deletions = 0usize;

    for i in 0..max_pages {
        let page_diff = diff_page_texts(i as u32, left_pages.get(i), right_pages.get(i));
        if page_diff.has_changes {
            changed_page_indices.push(page_diff.page_index);
        }
        total_insertions += page_diff.insertions;
        total_deletions += page_diff.deletions;
        pages.push(page_diff);
    }

    DocumentDiff {
        left_pages: left_pages.len() as u32,
        right_pages: right_pages.len() as u32,
        pages,
        changed_page_indices,
        total_insertions,
        total_deletions,
    }
}

/// Compute a visual pixel-diff heatmap between two BGRA8 images.
///
/// Pixels outside the bounds of the smaller image are treated as solid white
/// `[255, 255, 255, 255]`. Returns `(heatmap_bgra, out_w, out_h, changed_pct)`.
pub fn compute_pixel_diff_bgra(
    a: &[u8],
    w_a: usize,
    h_a: usize,
    b: &[u8],
    w_b: usize,
    h_b: usize,
) -> (Vec<u8>, usize, usize, f32) {
    let out_w = w_a.max(w_b);
    let out_h = h_a.max(h_b);
    let total_pixels = out_w.saturating_mul(out_h);
    if total_pixels == 0 {
        return (Vec::new(), out_w, out_h, 0.0);
    }

    let mut out = vec![0u8; total_pixels * 4];
    let mut changed_pixels = 0usize;
    let (out_pixels, _) = out.as_chunks_mut::<4>();

    for y in 0..out_h {
        let row_offset = y * out_w;
        for x in 0..out_w {
            let pa = sample_bgra_or_white(a, w_a, h_a, x, y);
            let pb = sample_bgra_or_white(b, w_b, h_b, x, y);
            let diff = pa[0]
                .abs_diff(pb[0])
                .max(pa[1].abs_diff(pb[1]))
                .max(pa[2].abs_diff(pb[2]));

            let dst = &mut out_pixels[row_offset + x];
            if diff >= PIXEL_DIFF_THRESHOLD {
                changed_pixels += 1;
                *dst = DIFF_HIGHLIGHT_BGRA;
            } else {
                // Blend grayscale toward white so changed regions pop visually.
                let base = if x < w_b && y < h_b { pb } else { pa };
                let lum =
                    (u16::from(base[2]) * 77 + u16::from(base[1]) * 150 + u16::from(base[0]) * 29)
                        >> 8;
                let soft = ((lum * 35 + 255 * 65) / 100) as u8;
                *dst = [soft, soft, soft, 255];
            }
        }
    }

    let changed_pct = ((changed_pixels as f64 / total_pixels as f64) * 100.0).clamp(0.0, 100.0)
        as f32;
    (out, out_w, out_h, changed_pct)
}

#[inline]
fn sample_bgra_or_white(buf: &[u8], w: usize, h: usize, x: usize, y: usize) -> [u8; 4] {
    if x >= w || y >= h {
        return [255, 255, 255, 255];
    }
    let idx = (y * w + x) * 4;
    if idx + 4 <= buf.len() {
        [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
    } else {
        [255, 255, 255, 255]
    }
}

fn tokenize_words(page: &PageText) -> Vec<WordToken> {
    let mut words = Vec::new();
    let mut cur_text = String::new();
    let mut cur_rect: Option<PageRect> = None;

    for tc in &page.chars {
        if tc.ch.is_whitespace() || tc.ch.is_control() {
            if !cur_text.is_empty() {
                words.push(WordToken {
                    text: std::mem::take(&mut cur_text),
                    rect: cur_rect.take(),
                });
            }
            continue;
        }
        cur_text.push(tc.ch);
        if tc.rect.width > 0.0 || tc.rect.height > 0.0 {
            cur_rect = Some(match cur_rect {
                Some(r) => r.union(tc.rect),
                None => tc.rect,
            });
        }
    }

    if !cur_text.is_empty() {
        words.push(WordToken {
            text: cur_text,
            rect: cur_rect,
        });
    }

    words
}

fn tokenize_lines(page: &PageText) -> Vec<LineToken> {
    let lines = page.lines();
    if !lines.is_empty() {
        return lines
            .iter()
            .filter_map(|line| {
                let start = line.char_start.min(page.chars.len());
                let end = line.char_end.min(page.chars.len());
                if start >= end {
                    return None;
                }
                let mut text = String::with_capacity(end - start);
                let mut word_count = 0usize;
                let mut in_word = false;
                for tc in &page.chars[start..end] {
                    if tc.ch.is_whitespace() || tc.ch.is_control() {
                        if in_word {
                            text.push(' ');
                            in_word = false;
                        }
                    } else {
                        if !in_word {
                            word_count += 1;
                            in_word = true;
                        }
                        text.push(tc.ch);
                    }
                }
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let rects = if line.rect.width > 0.0 || line.rect.height > 0.0 {
                    vec![line.rect]
                } else {
                    Vec::new()
                };
                Some(LineToken {
                    text: trimmed.to_string(),
                    word_count,
                    rects,
                })
            })
            .collect();
    }

    // Fallback when structural lines are empty: treat all words as a single line.
    let words = tokenize_words(page);
    if words.is_empty() {
        return Vec::new();
    }
    let text = words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let rects = words.iter().filter_map(|w| w.rect).collect();
    vec![LineToken {
        text,
        word_count: words.len(),
        rects,
    }]
}

fn diff_sequences<T>(left: &[T], right: &[T], eq: impl Fn(&T, &T) -> bool) -> Vec<EditOp> {
    let mut prefix = 0usize;
    let min_len = left.len().min(right.len());
    while prefix < min_len && eq(&left[prefix], &right[prefix]) {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < min_len - prefix
        && eq(&left[left.len() - 1 - suffix], &right[right.len() - 1 - suffix])
    {
        suffix += 1;
    }

    let left_mid = &left[prefix..left.len() - suffix];
    let right_mid = &right[prefix..right.len() - suffix];

    let mut ops = Vec::with_capacity(left.len().max(right.len()));
    for i in 0..prefix {
        ops.push(EditOp::Equal(i, i));
    }

    let m = left_mid.len();
    let n = right_mid.len();
    if m == 0 {
        for j in 0..n {
            ops.push(EditOp::Insert(prefix + j));
        }
    } else if n == 0 {
        for i in 0..m {
            ops.push(EditOp::Delete(prefix + i));
        }
    } else {
        // Bottom-up LCS suffix-length table so forward backtracking emits ops in order.
        let stride = n + 1;
        let mut dp = vec![0u32; (m + 1) * stride];
        for i in (0..m).rev() {
            let row = i * stride;
            let next_row = (i + 1) * stride;
            for j in (0..n).rev() {
                dp[row + j] = if eq(&left_mid[i], &right_mid[j]) {
                    dp[next_row + j + 1] + 1
                } else {
                    dp[next_row + j].max(dp[row + j + 1])
                };
            }
        }

        let mut i = 0usize;
        let mut j = 0usize;
        while i < m && j < n {
            if eq(&left_mid[i], &right_mid[j]) {
                ops.push(EditOp::Equal(prefix + i, prefix + j));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * stride + j] >= dp[i * stride + (j + 1)] {
                // Prefer deletes before inserts on ties for natural replacement order.
                ops.push(EditOp::Delete(prefix + i));
                i += 1;
            } else {
                ops.push(EditOp::Insert(prefix + j));
                j += 1;
            }
        }
        while i < m {
            ops.push(EditOp::Delete(prefix + i));
            i += 1;
        }
        while j < n {
            ops.push(EditOp::Insert(prefix + j));
            j += 1;
        }
    }

    let left_tail = left.len() - suffix;
    let right_tail = right.len() - suffix;
    for k in 0..suffix {
        ops.push(EditOp::Equal(left_tail + k, right_tail + k));
    }

    ops
}

fn diff_with_prefix_suffix_only<T>(
    left: &[T],
    right: &[T],
    eq: impl Fn(&T, &T) -> bool,
) -> Vec<EditOp> {
    let mut prefix = 0usize;
    let min_len = left.len().min(right.len());
    while prefix < min_len && eq(&left[prefix], &right[prefix]) {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < min_len - prefix
        && eq(&left[left.len() - 1 - suffix], &right[right.len() - 1 - suffix])
    {
        suffix += 1;
    }

    let mut ops = Vec::with_capacity(left.len().max(right.len()));
    for i in 0..prefix {
        ops.push(EditOp::Equal(i, i));
    }
    for i in prefix..left.len() - suffix {
        ops.push(EditOp::Delete(i));
    }
    for j in prefix..right.len() - suffix {
        ops.push(EditOp::Insert(j));
    }
    let left_tail = left.len() - suffix;
    let right_tail = right.len() - suffix;
    for k in 0..suffix {
        ops.push(EditOp::Equal(left_tail + k, right_tail + k));
    }
    ops
}

fn push_span_token(spans: &mut Vec<DiffSpan>, kind: DiffOpKind, text: &str) {
    if let Some(last) = spans.last_mut()
        && last.kind == kind
    {
        last.text.push(' ');
        last.text.push_str(text);
        return;
    }
    spans.push(DiffSpan {
        kind,
        text: text.to_string(),
    });
}

fn build_word_diff_result(
    ops: &[EditOp],
    left: &[WordToken],
    right: &[WordToken],
) -> (Vec<DiffSpan>, usize, usize, Vec<PageRect>, Vec<PageRect>) {
    let mut spans = Vec::new();
    let mut insertions = 0usize;
    let mut deletions = 0usize;
    let mut left_changed_rects = Vec::new();
    let mut right_changed_rects = Vec::new();

    for &op in ops {
        match op {
            EditOp::Equal(li, _) => push_span_token(&mut spans, DiffOpKind::Equal, &left[li].text),
            EditOp::Delete(li) => {
                deletions += 1;
                push_span_token(&mut spans, DiffOpKind::Delete, &left[li].text);
                if let Some(r) = left[li].rect {
                    left_changed_rects.push(r);
                }
            }
            EditOp::Insert(ri) => {
                insertions += 1;
                push_span_token(&mut spans, DiffOpKind::Insert, &right[ri].text);
                if let Some(r) = right[ri].rect {
                    right_changed_rects.push(r);
                }
            }
        }
    }

    (spans, insertions, deletions, left_changed_rects, right_changed_rects)
}

fn build_line_diff_result(
    ops: &[EditOp],
    left: &[LineToken],
    right: &[LineToken],
) -> (Vec<DiffSpan>, usize, usize, Vec<PageRect>, Vec<PageRect>) {
    let mut spans = Vec::new();
    let mut insertions = 0usize;
    let mut deletions = 0usize;
    let mut left_changed_rects = Vec::new();
    let mut right_changed_rects = Vec::new();

    for &op in ops {
        match op {
            EditOp::Equal(li, _) => push_span_token(&mut spans, DiffOpKind::Equal, &left[li].text),
            EditOp::Delete(li) => {
                deletions += left[li].word_count;
                push_span_token(&mut spans, DiffOpKind::Delete, &left[li].text);
                left_changed_rects.extend_from_slice(&left[li].rects);
            }
            EditOp::Insert(ri) => {
                insertions += right[ri].word_count;
                push_span_token(&mut spans, DiffOpKind::Insert, &right[ri].text);
                right_changed_rects.extend_from_slice(&right[ri].rects);
            }
        }
    }

    (spans, insertions, deletions, left_changed_rects, right_changed_rects)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::TextChar;

    fn make_page(text: &str, start_x: f32, y: f32) -> PageText {
        let mut x = start_x;
        let mut cur_y = y;
        let mut chars = Vec::with_capacity(text.len());
        for ch in text.chars() {
            if ch == '\n' {
                chars.push(TextChar::simple(ch, PageRect::new(x, cur_y, 0.0, 12.0)));
                x = start_x;
                cur_y += 14.0;
                continue;
            }
            let w = if ch == ' ' { 4.0 } else { 6.0 };
            chars.push(TextChar::simple(ch, PageRect::new(x, cur_y, w, 12.0)));
            x += w;
        }
        PageText::from_chars(chars)
    }

    #[test]
    fn identical_pages_have_no_changes() {
        let left = make_page("Hello world from oxie", 10.0, 20.0);
        let right = make_page("Hello world from oxie", 10.0, 20.0);

        let diff = diff_page_texts(0, Some(&left), Some(&right));
        assert!(!diff.has_changes);
        assert_eq!(diff.insertions, 0);
        assert_eq!(diff.deletions, 0);
        assert!(diff.left_changed_rects.is_empty());
        assert!(diff.right_changed_rects.is_empty());
        assert_eq!(
            diff.spans,
            vec![DiffSpan {
                kind: DiffOpKind::Equal,
                text: "Hello world from oxie".into(),
            }]
        );
    }

    #[test]
    fn word_insert_delete_and_replace_emit_rects() {
        let left = make_page("The quick brown fox jumps", 10.0, 10.0);
        let right = make_page("The fast red brown fox", 10.0, 10.0);

        let diff = diff_page_texts(2, Some(&left), Some(&right));
        assert_eq!(diff.page_index, 2);
        assert!(diff.has_changes);
        assert_eq!(diff.deletions, 2); // "quick", "jumps"
        assert_eq!(diff.insertions, 2); // "fast", "red"
        assert_eq!(diff.left_changed_rects.len(), 2);
        assert_eq!(diff.right_changed_rects.len(), 2);

        // "quick" starts after "The " (3*6 + 4 = 22) -> x = 32, width = 5*6 = 30.
        assert_eq!(diff.left_changed_rects[0], PageRect::new(32.0, 10.0, 30.0, 12.0));
        // "fast" and "red" are coalesced into one Insert span.
        assert_eq!(
            diff.spans,
            vec![
                DiffSpan { kind: DiffOpKind::Equal, text: "The".into() },
                DiffSpan { kind: DiffOpKind::Delete, text: "quick".into() },
                DiffSpan { kind: DiffOpKind::Insert, text: "fast red".into() },
                DiffSpan { kind: DiffOpKind::Equal, text: "brown fox".into() },
                DiffSpan { kind: DiffOpKind::Delete, text: "jumps".into() },
            ]
        );
    }

    #[test]
    fn missing_page_on_either_side() {
        let page = make_page("Added content here", 0.0, 0.0);

        let inserted = diff_page_texts(1, None, Some(&page));
        assert!(inserted.has_changes);
        assert_eq!(inserted.insertions, 3);
        assert_eq!(inserted.deletions, 0);
        assert!(inserted.left_changed_rects.is_empty());
        assert_eq!(inserted.right_changed_rects.len(), 3);
        assert_eq!(
            inserted.spans,
            vec![DiffSpan {
                kind: DiffOpKind::Insert,
                text: "Added content here".into(),
            }]
        );

        let deleted = diff_page_texts(1, Some(&page), None);
        assert!(deleted.has_changes);
        assert_eq!(deleted.insertions, 0);
        assert_eq!(deleted.deletions, 3);
        assert_eq!(deleted.left_changed_rects.len(), 3);
        assert!(deleted.right_changed_rects.is_empty());
        assert_eq!(
            deleted.spans,
            vec![DiffSpan {
                kind: DiffOpKind::Delete,
                text: "Added content here".into(),
            }]
        );
    }

    #[test]
    fn diff_documents_aggregates_totals_and_indices() {
        let left = vec![
            make_page("same page", 0.0, 0.0),
            make_page("old value", 0.0, 0.0),
        ];
        let right = vec![
            make_page("same page", 0.0, 0.0),
            make_page("new updated value", 0.0, 0.0),
            make_page("extra page", 0.0, 0.0),
        ];

        let doc_diff = diff_documents(&left, &right);
        assert_eq!(doc_diff.left_pages, 2);
        assert_eq!(doc_diff.right_pages, 3);
        assert_eq!(doc_diff.pages.len(), 3);
        assert_eq!(doc_diff.changed_page_indices, vec![1, 2]);
        assert_eq!(doc_diff.total_deletions, 1);
        assert_eq!(doc_diff.total_insertions, 4);
    }

    #[test]
    fn pixel_diff_identical_is_zero_percent() {
        let img = vec![200u8; 4 * 4 * 4];
        let (heat, w, h, pct) = compute_pixel_diff_bgra(&img, 4, 4, &img, 4, 4);
        assert_eq!((w, h), (4, 4));
        assert_eq!(heat.len(), 4 * 4 * 4);
        assert_eq!(pct, 0.0);
        assert!(heat.as_chunks::<4>().0.iter().all(|p| *p != DIFF_HIGHLIGHT_BGRA));
    }

    #[test]
    fn pixel_diff_detects_modified_box() {
        let mut a = vec![255u8; 4 * 4 * 4];
        let b = a.clone();
        // Paint a 2x2 dark box at the top-left corner of image `a`.
        for y in 0..2 {
            for x in 0..2 {
                let idx = (y * 4 + x) * 4;
                a[idx] = 0;
                a[idx + 1] = 0;
                a[idx + 2] = 0;
                a[idx + 3] = 255;
            }
        }
        let (heat, w, h, pct) = compute_pixel_diff_bgra(&a, 4, 4, &b, 4, 4);
        assert_eq!((w, h), (4, 4));
        assert!((pct - 25.0).abs() < 1e-4);
        assert_eq!(&heat[0..4], &DIFF_HIGHLIGHT_BGRA);
        assert_ne!(&heat[(3 * 4 + 3) * 4..(3 * 4 + 3) * 4 + 4], &DIFF_HIGHLIGHT_BGRA);
    }

    #[test]
    fn pixel_diff_handles_different_sizes_with_white_padding() {
        // 2x2 white image vs 4x2 image where extra right half is black.
        let a = vec![255u8; 2 * 2 * 4];
        let mut b = vec![255u8; 4 * 2 * 4];
        for y in 0..2 {
            for x in 2..4 {
                let idx = (y * 4 + x) * 4;
                b[idx] = 10;
                b[idx + 1] = 10;
                b[idx + 2] = 10;
                b[idx + 3] = 255;
            }
        }
        let (heat, w, h, pct) = compute_pixel_diff_bgra(&a, 2, 2, &b, 4, 2);
        assert_eq!((w, h), (4, 2));
        assert_eq!(heat.len(), 4 * 2 * 4);
        assert!((pct - 50.0).abs() < 1e-4);
        // Left half matches white padding; right half is highlighted.
        assert_ne!(&heat[0..4], &DIFF_HIGHLIGHT_BGRA);
        assert_eq!(&heat[2 * 4..3 * 4], &DIFF_HIGHLIGHT_BGRA);
    }
}
