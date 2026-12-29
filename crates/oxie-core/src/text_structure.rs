//! Structural analysis of extracted page characters: multi-column aware lines,
//! paragraphs, headings, ligature expansion, and soft-hyphen de-hyphenation.

use crate::document::{OutlineItem, PageIndex, TextChar};
use crate::geometry::PageRect;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextLine {
    pub char_start: usize,
    pub char_end: usize,
    pub rect: PageRect,
    pub avg_font_size: f32,
    pub is_bold: bool,
    pub ends_with_soft_hyphen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Heading { level: u8 },
    Paragraph,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextBlock {
    pub line_start: usize,
    pub line_end: usize,
    pub char_start: usize,
    pub char_end: usize,
    pub rect: PageRect,
    pub kind: BlockKind,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageStructure {
    pub lines: Vec<TextLine>,
    pub blocks: Vec<TextBlock>,
    pub body_font_size: f32,
    pub word_count: usize,
}

/// Expand common PDF typographic ligatures into standard ASCII character sequences.
pub fn expand_ligature(ch: char) -> Option<&'static str> {
    match ch {
        '\u{FB00}' => Some("ff"),
        '\u{FB01}' => Some("fi"),
        '\u{FB02}' => Some("fl"),
        '\u{FB03}' => Some("ffi"),
        '\u{FB04}' => Some("ffl"),
        '\u{FB05}' => Some("st"),
        '\u{FB06}' => Some("st"),
        _ => None,
    }
}

/// Normalize a single character for clean reading/search output.
pub fn normalize_quote(ch: char) -> char {
    match ch {
        '\u{2018}' | '\u{2019}' | '\u{2032}' => '\'',
        '\u{201C}' | '\u{201D}' | '\u{2033}' => '"',
        '\u{00A0}' | '\u{2007}' | '\u{202F}' => ' ',
        other => other,
    }
}

impl PageStructure {
    pub fn analyze(chars: &[TextChar]) -> Self {
        if chars.is_empty() {
            return Self::default();
        }

        let lines = build_lines(chars);
        let body_font_size = compute_median_font_size(chars);
        let blocks = build_blocks(chars, &lines, body_font_size);
        let word_count = count_words(chars);

        Self {
            lines,
            blocks,
            body_font_size,
            word_count,
        }
    }

    pub fn detected_headings(&self, chars: &[TextChar], page: PageIndex) -> Vec<OutlineItem> {
        let mut out = Vec::new();
        for block in &self.blocks {
            if matches!(block.kind, BlockKind::Heading { .. }) {
                let raw = format_clean_range(chars, &self.lines, block.char_start, block.char_end);
                let title = raw.trim().to_string();
                if title.chars().count() >= 2 && title.chars().count() <= 140 {
                    out.push(OutlineItem {
                        title,
                        target_page: Some(page),
                        children: Vec::new(),
                    });
                }
            }
        }
        out
    }

    pub fn word_range_at(&self, chars: &[TextChar], idx: usize) -> (usize, usize) {
        if chars.is_empty() {
            return (0, 0);
        }
        let i = idx.min(chars.len() - 1);
        let is_word = |c: char| c.is_alphanumeric() || c == '\'' || c == '\u{2019}' || c == '_';
        if !is_word(chars[i].ch) {
            return (i, i + 1);
        }
        let mut lo = i;
        while lo > 0 && is_word(chars[lo - 1].ch) {
            lo -= 1;
        }
        let mut hi = i + 1;
        while hi < chars.len() && is_word(chars[hi].ch) {
            hi += 1;
        }
        (lo, hi)
    }

    pub fn line_range_at(&self, idx: usize) -> Option<(usize, usize)> {
        self.lines
            .iter()
            .find(|l| idx >= l.char_start && idx < l.char_end)
            .map(|l| (l.char_start, l.char_end))
    }

    pub fn block_range_at(&self, idx: usize) -> Option<(usize, usize)> {
        self.blocks
            .iter()
            .find(|b| idx >= b.char_start && idx < b.char_end)
            .map(|b| (b.char_start, b.char_end))
    }
}

/// Format a half-open character slice `[start, end)` into clean unwrapped text:
/// expands ligatures, replaces NBSP, joins soft-hyphenated wrapped words,
/// unwraps lines within the same paragraph, and separates blocks with `\n\n`.
pub fn format_clean_range(
    chars: &[TextChar],
    lines: &[TextLine],
    start: usize,
    end: usize,
) -> String {
    let lo = start.min(end).min(chars.len());
    let hi = start.max(end).min(chars.len());
    if lo >= hi {
        return String::new();
    }

    if lines.is_empty() {
        return expand_slice(&chars[lo..hi]);
    }

    let mut out = String::with_capacity(hi - lo);
    let mut prev_line: Option<&TextLine> = None;

    for line in lines {
        let seg_lo = line.char_start.max(lo);
        let seg_hi = line.char_end.min(hi);
        if seg_lo >= seg_hi {
            continue;
        }
        let raw_seg = trim_segment_slice(&chars[seg_lo..seg_hi]);
        if raw_seg.is_empty() {
            continue;
        }

        if let Some(prev) = prev_line {
            let gap_y = line.rect.y - prev.rect.bottom();
            let max_h = prev.rect.height.max(line.rect.height).max(8.0);
            let same_col = x_overlap_ratio(prev.rect, line.rect) > 0.15;
            let same_font = (prev.avg_font_size - line.avg_font_size).abs() <= max_h * 0.25;
            let is_new_para = !same_col || !same_font || gap_y > max_h * 1.15 || gap_y < -max_h * 2.0;

            if is_new_para {
                out.push_str("\n\n");
            } else if prev.ends_with_soft_hyphen && line.char_start >= lo {
                // Remove trailing hyphen before appending the wrapped word continuation.
                if out.ends_with('-') || out.ends_with('\u{00AD}') {
                    out.pop();
                }
            } else if !out.ends_with(' ') && !out.ends_with('\n') {
                out.push(' ');
            }
        }

        let expanded = expand_slice(raw_seg);
        out.push_str(expanded.trim_matches(|c: char| c == '\r' || c == '\n'));
        prev_line = Some(line);
    }

    out.trim().to_string()
}

fn expand_slice(chars: &[TextChar]) -> String {
    let mut s = String::with_capacity(chars.len());
    for tc in chars {
        if tc.ch == '\r' || tc.ch == '\n' {
            continue;
        }
        let ch = normalize_quote(tc.ch);
        if let Some(exp) = expand_ligature(ch) {
            s.push_str(exp);
        } else {
            s.push(ch);
        }
    }
    s
}

fn trim_segment_slice(chars: &[TextChar]) -> &[TextChar] {
    let mut s = 0usize;
    let mut e = chars.len();
    while s < e && (chars[s].ch == '\r' || chars[s].ch == '\n' || chars[s].ch == ' ') {
        s += 1;
    }
    while e > s && (chars[e - 1].ch == '\r' || chars[e - 1].ch == '\n' || chars[e - 1].ch == ' ') {
        e -= 1;
    }
    &chars[s..e]
}

fn build_lines(chars: &[TextChar]) -> Vec<TextLine> {
    let mut lines = Vec::new();
    let mut cur_start: Option<usize> = None;
    let mut cur_end = 0usize;
    let mut cur_rect = PageRect::new(0.0, 0.0, 0.0, 0.0);
    let mut font_sum = 0.0_f32;
    let mut weight_sum = 0_i64;
    let mut visible_count = 0_u32;

    let flush = |lines: &mut Vec<TextLine>,
                 start: usize,
                 end: usize,
                 rect: PageRect,
                 font_sum: f32,
                 weight_sum: i64,
                 count: u32| {
        if count == 0 {
            return;
        }
        let avg_font_size = font_sum / count as f32;
        let is_bold = (weight_sum / count as i64) >= 600;
        let ends_with_soft_hyphen = chars[start..end]
            .iter()
            .rev()
            .find(|c| !c.ch.is_whitespace())
            .is_some_and(|c| c.is_hyphen || c.ch == '\u{00AD}' || c.ch == '-');
        lines.push(TextLine {
            char_start: start,
            char_end: end,
            rect,
            avg_font_size,
            is_bold,
            ends_with_soft_hyphen,
        });
    };

    for (i, tc) in chars.iter().enumerate() {
        if tc.ch == '\n' || tc.ch == '\r' {
            if let Some(s) = cur_start.take() {
                flush(&mut lines, s, cur_end, cur_rect, font_sum, weight_sum, visible_count);
                font_sum = 0.0;
                weight_sum = 0;
                visible_count = 0;
            }
            continue;
        }

        let has_box = tc.rect.width > 0.0 && tc.rect.height > 0.0;
        if tc.ch.is_control() && !has_box {
            continue;
        }

        if let Some(s) = cur_start {
            if has_box && visible_count > 0 {
                let prev_mid_y = cur_rect.y + cur_rect.height * 0.5;
                let cur_mid_y = tc.rect.y + tc.rect.height * 0.5;
                let max_h = cur_rect.height.max(tc.rect.height).max(1.0);
                let vertical_break = (prev_mid_y - cur_mid_y).abs() > max_h * 0.6;
                let est_fs = (font_sum / visible_count as f32).max(max_h);
                let horiz_gap = tc.rect.x - cur_rect.right();
                // Column-aware split: large horizontal jump starts a separate column line.
                let column_break = horiz_gap > (est_fs * 3.5).max(28.0) || tc.rect.x < cur_rect.x - est_fs * 2.0;

                if vertical_break || column_break {
                    flush(&mut lines, s, cur_end, cur_rect, font_sum, weight_sum, visible_count);
                    cur_start = Some(i);
                    cur_end = i + 1;
                    cur_rect = tc.rect;
                    font_sum = if tc.font_size > 0.0 { tc.font_size } else { tc.rect.height };
                    weight_sum = tc.font_weight as i64;
                    visible_count = 1;
                    continue;
                }
            }

            cur_end = i + 1;
            if has_box {
                cur_rect = if visible_count == 0 {
                    tc.rect
                } else {
                    cur_rect.union(tc.rect)
                };
                if !tc.ch.is_whitespace() {
                    font_sum += if tc.font_size > 0.0 { tc.font_size } else { tc.rect.height };
                    weight_sum += tc.font_weight as i64;
                    visible_count += 1;
                }
            }
        } else if !tc.ch.is_whitespace() {
            cur_start = Some(i);
            cur_end = i + 1;
            cur_rect = tc.rect;
            if has_box {
                font_sum = if tc.font_size > 0.0 { tc.font_size } else { tc.rect.height };
                weight_sum = tc.font_weight as i64;
                visible_count = 1;
            }
        }
    }

    if let Some(s) = cur_start {
        flush(&mut lines, s, cur_end, cur_rect, font_sum, weight_sum, visible_count);
    }

    lines
}

fn compute_median_font_size(chars: &[TextChar]) -> f32 {
    let mut sizes: Vec<f32> = chars
        .iter()
        .filter(|c| !c.ch.is_whitespace() && !c.ch.is_control())
        .map(|c| {
            if c.font_size > 0.0 {
                c.font_size
            } else {
                c.rect.height
            }
        })
        .filter(|&s| s > 1.0 && s < 200.0)
        .collect();
    if sizes.is_empty() {
        return 12.0;
    }
    sizes.sort_by(f32::total_cmp);
    sizes[sizes.len() / 2]
}

fn build_blocks(chars: &[TextChar], lines: &[TextLine], body_font_size: f32) -> Vec<TextBlock> {
    let mut blocks = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = &lines[i];
        let text_len = chars[line.char_start..line.char_end]
            .iter()
            .filter(|c| !c.ch.is_whitespace())
            .count();
        let is_h1 = line.avg_font_size >= body_font_size * 1.32 && (2..=120).contains(&text_len);
        let is_h2 = !is_h1
            && (line.avg_font_size >= body_font_size * 1.16
                || (line.avg_font_size >= body_font_size * 1.06 && line.is_bold))
            && (2..=120).contains(&text_len);

        if is_h1 || is_h2 {
            blocks.push(TextBlock {
                line_start: i,
                line_end: i + 1,
                char_start: line.char_start,
                char_end: line.char_end,
                rect: line.rect,
                kind: BlockKind::Heading {
                    level: if is_h1 { 1 } else { 2 },
                },
            });
            i += 1;
            continue;
        }

        let start = i;
        let mut rect = line.rect;
        let mut char_end = line.char_end;
        i += 1;

        while i < lines.len() {
            let prev = &lines[i - 1];
            let next = &lines[i];
            let gap_y = next.rect.y - prev.rect.bottom();
            let max_h = prev.rect.height.max(next.rect.height).max(8.0);
            let same_col = x_overlap_ratio(prev.rect, next.rect) > 0.15;
            let same_font = (prev.avg_font_size - next.avg_font_size).abs() <= max_h * 0.25;
            let next_is_heading = next.avg_font_size >= body_font_size * 1.16;

            if !same_col || !same_font || next_is_heading || gap_y > max_h * 1.15 || gap_y < -max_h * 2.0 {
                break;
            }
            rect = rect.union(next.rect);
            char_end = next.char_end;
            i += 1;
        }

        blocks.push(TextBlock {
            line_start: start,
            line_end: i,
            char_start: line.char_start,
            char_end,
            rect,
            kind: BlockKind::Paragraph,
        });
    }

    blocks
}

fn x_overlap_ratio(a: PageRect, b: PageRect) -> f32 {
    let min_w = a.width.min(b.width);
    if min_w <= 0.0 {
        return 0.0;
    }
    let left = a.x.max(b.x);
    let right = a.right().min(b.right());
    (right - left).max(0.0) / min_w
}

fn count_words(chars: &[TextChar]) -> usize {
    let mut count = 0usize;
    let mut in_word = false;
    for tc in chars {
        let is_w = tc.ch.is_alphanumeric();
        if is_w && !in_word {
            count += 1;
            in_word = true;
        } else if !is_w {
            in_word = false;
        }
    }
    count
}
