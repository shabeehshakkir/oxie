//! Text-fitting rules shared by the on-screen form editor and the PDF writer, so
//! what the user sees while typing matches what is written to the page.

use crate::geometry::PageRect;

/// Horizontal gap between a field's edge and its text.
pub const FILL_INSET_PT: f32 = 3.0;
/// Distance from the vertical centre of a line to its baseline, in font sizes.
pub const BASELINE_DROP: f32 = 0.34;
/// Line spacing of wrapped text, in font sizes.
pub const FILL_LINE_HEIGHT: f32 = 1.2;

const MIN_FILL_SIZE: f32 = 5.0;

/// Helvetica advance widths for ASCII 32..=126, in 1/1000 em.
const HELVETICA_WIDTHS: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, // space../
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, // 0..?
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, // @..O
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, // P.._
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, // `..o
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584, // p..~
];

/// Width of `text` set in Helvetica at `size` points.
pub fn helvetica_width(text: &str, size: f32) -> f32 {
    let units: u32 = text
        .chars()
        .map(|c| {
            (c as usize)
                .checked_sub(32)
                .and_then(|i| HELVETICA_WIDTHS.get(i))
                .map_or(600, |w| u32::from(*w))
        })
        .sum();
    units as f32 * size / 1000.0
}

#[derive(Debug, Clone, PartialEq)]
pub struct FittedText {
    pub size: f32,
    pub lines: Vec<String>,
    /// Distance from the field's top edge to the vertical centre of the first line.
    pub first_line_center: f32,
}

/// Fit `text` into a `width` x `height` field: short fields stay on one line and
/// shrink, tall fields wrap first and shrink only when the lines overflow.
pub fn fit_text(text: &str, width: f32, height: f32, preferred_size: f32) -> FittedText {
    let avail_w = (width - FILL_INSET_PT * 2.0).max(8.0);
    let mut size = preferred_size
        .min(height * 0.9)
        .clamp(MIN_FILL_SIZE, 36.0);
    let text = text.trim_end();

    if height < size * 2.2 {
        let natural = helvetica_width(text, size);
        if natural > avail_w {
            size = (size * avail_w / natural).max(MIN_FILL_SIZE);
        }
        return FittedText {
            size,
            lines: vec![text.replace('\n', " ")],
            first_line_center: height * 0.5,
        };
    }

    let mut lines = wrap(text, avail_w, size);
    while size > MIN_FILL_SIZE && lines.len() as f32 * size * FILL_LINE_HEIGHT > height {
        size = (size - 0.5).max(MIN_FILL_SIZE);
        lines = wrap(text, avail_w, size);
    }
    let first_line_center = if lines.len() <= 1 {
        height * 0.5
    } else {
        let line_h = size * FILL_LINE_HEIGHT;
        ((height - line_h * lines.len() as f32) * 0.5).max(0.0) + line_h * 0.5
    };
    FittedText {
        size,
        lines,
        first_line_center,
    }
}

/// Height of a free text entry: one line, growing as the text wraps. The first line stays
/// where it is, `FREE_LINE_CENTER` font sizes below the top.
pub fn free_text_height(text: &str, width: f32, size: f32) -> f32 {
    let avail_w = (width - FILL_INSET_PT * 2.0).max(8.0);
    // A trailing line break has already started a new line.
    let lines = wrap(text, avail_w, size).len() + usize::from(text.ends_with('\n'));
    size * (FILL_LINE_HEIGHT * lines as f32 + 0.25)
}

/// Distance from the top of a free text entry to the centre of its first line, in font sizes.
pub const FREE_LINE_CENTER: f32 = 0.725;

/// `rect` resized for text of size `to`, keeping the baseline of its first line.
pub fn resize_free_rect(rect: PageRect, first_center: f32, from: f32, to: f32, text: &str) -> PageRect {
    let baseline = rect.y + first_center + BASELINE_DROP * from;
    let y = baseline - (BASELINE_DROP + FREE_LINE_CENTER) * to;
    PageRect::new(rect.x, y, rect.width, free_text_height(text, rect.width, to))
}

fn wrap(text: &str, max_w: f32, size: f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines() {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            if !cur.is_empty() && helvetica_width(&format!("{cur} {word}"), size) > max_w {
                out.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(word);
        }
        out.push(cur);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Font size for one character per slot in a comb field.
pub fn comb_font_size(preferred: f32, slot_w: f32, slot_h: f32) -> f32 {
    preferred
        .max(12.0)
        .min(slot_h * 0.78)
        .min(slot_w * 0.92)
        .clamp(6.0, 22.0)
}

/// The characters that go in a comb field's slots. A space leaves a slot empty.
/// Separators are dropped from numbers (`29-12-1998` fills eight slots), and from
/// anything else only when it would not fit otherwise.
pub fn comb_characters(text: &str, slots: usize) -> Vec<char> {
    let is_sep = |c: &char| matches!(c, '-' | '/' | '.');
    let raw: Vec<char> = text
        .trim_end()
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let numeric = raw.iter().any(char::is_ascii_digit)
        && raw
            .iter()
            .all(|c| c.is_ascii_digit() || is_sep(c) || *c == ' ');
    let mut chars: Vec<char> = if numeric || raw.len() > slots {
        raw.into_iter().filter(|c| !is_sep(c)).collect()
    } else {
        raw
    };
    if chars.len() > slots {
        chars.retain(|c| *c != ' ');
    }
    chars.truncate(slots);
    chars
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comb(text: &str, slots: usize) -> String {
        comb_characters(text, slots).into_iter().collect()
    }

    #[test]
    fn free_text_grows_downwards_and_resizes_on_its_baseline() {
        let first_center = |text: &str, size: f32| {
            fit_text(text, 200.0, free_text_height(text, 200.0, size), size).first_line_center
        };
        let long = "several words that will not fit on one line of this width";
        assert!((first_center("one", 12.0) - 12.0 * FREE_LINE_CENTER).abs() < 0.01);
        assert!((first_center(long, 12.0) - 12.0 * FREE_LINE_CENTER).abs() < 0.01);
        assert_eq!(fit_text(long, 200.0, free_text_height(long, 200.0, 12.0), 12.0).size, 12.0);

        let rect = PageRect::new(10.0, 100.0, 200.0, free_text_height("one", 200.0, 12.0));
        let bigger = resize_free_rect(rect, 12.0 * FREE_LINE_CENTER, 12.0, 24.0, "one");
        let baseline = |r: PageRect, size: f32| r.y + (FREE_LINE_CENTER + BASELINE_DROP) * size;
        assert!((baseline(rect, 12.0) - baseline(bigger, 24.0)).abs() < 0.01);
    }

    #[test]
    fn comb_drops_date_separators_and_caps_length() {
        assert_eq!(comb("29-12-1998", 8), "29121998");
        assert_eq!(comb("29-12", 8), "2912");
        assert_eq!(comb("29 12 1998", 8), "29121998");
        assert_eq!(comb("123456789", 8), "12345678");
        assert_eq!(comb("AB-12", 8), "AB-12");
        assert_eq!(comb("  12", 8), "  12", "leading spaces skip slots");
    }

    #[test]
    fn long_single_line_text_shrinks_to_fit() {
        let text = "WWWWWWWWWWWWWWWWWWWW";
        let fit = fit_text(text, 200.0, 16.0, 11.0);
        assert_eq!(fit.lines.len(), 1);
        assert!(fit.size < 11.0);
        assert!(helvetica_width(text, fit.size) <= 194.5);
        assert_eq!(fit_text("Short", 200.0, 16.0, 11.0).size, 11.0);
    }

    #[test]
    fn tall_fields_wrap_inside_their_height() {
        let fit = fit_text(&"word ".repeat(30), 120.0, 60.0, 11.0);
        assert!(fit.lines.len() > 1);
        assert!(fit.lines.len() as f32 * fit.size * FILL_LINE_HEIGHT <= 60.0);
    }
}
