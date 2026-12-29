//! Pure-Rust redaction, metadata-scrubbing, and encryption descriptors and geometry helpers.

use crate::document::{PageIndex, PageText, TextChar, coalesce_line_rects};
use crate::geometry::PageRect;

/// A permanent redaction rectangle in top-down unrotated page space (72 DPI).
#[derive(Debug, Clone, PartialEq)]
pub struct RedactionRegion {
    pub page: PageIndex,
    pub rect: PageRect,
}

/// Controls which non-visual document metadata and active elements are stripped during sanitization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrubOptions {
    pub strip_info_dict: bool,
    pub strip_xmp_metadata: bool,
    pub strip_annotations: bool,
    pub strip_javascript: bool,
}

impl Default for ScrubOptions {
    fn default() -> Self {
        Self {
            strip_info_dict: true,
            strip_xmp_metadata: true,
            strip_annotations: true,
            strip_javascript: true,
        }
    }
}

/// Summary of items removed by metadata scrubbing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScrubReport {
    pub removed_info_entries: usize,
    pub removed_xmp_streams: usize,
    pub removed_annotations: usize,
    pub removed_js_entries: usize,
}

/// Password and permission configuration for AES-256 PDF encryption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptOptions {
    pub user_password: String,
    pub owner_password: String,
    pub allow_print: bool,
    pub allow_copy: bool,
    pub allow_modify: bool,
    pub allow_annotate: bool,
}

/// Returns `true` when two page-space rectangles have strictly overlapping interiors.
/// Edge-touching or corner-touching rectangles do not count as intersecting.
pub fn rects_intersect(a: PageRect, b: PageRect) -> bool {
    a.width > 0.0
        && a.height > 0.0
        && b.width > 0.0
        && b.height > 0.0
        && a.intersects(b)
}

/// Normalize a search query into folded characters, collapsing whitespace runs to a single `' '`.
fn normalize_query(query: &str, case_sensitive: bool) -> Vec<char> {
    let mut out = Vec::new();
    let mut pending_space = false;
    for ch in query.trim().chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        if case_sensitive {
            out.push(ch);
        } else {
            out.extend(ch.to_uppercase().flat_map(char::to_lowercase));
        }
    }
    out
}

/// Normalize page characters alongside their original index in `page_text.chars`.
fn normalize_page_chars(page_text: &PageText, case_sensitive: bool) -> Vec<(char, usize)> {
    let mut out = Vec::with_capacity(page_text.chars.len());
    let mut pending_space: Option<usize> = None;
    for (idx, tc) in page_text.chars.iter().enumerate() {
        if tc.ch.is_whitespace() {
            if !out.is_empty() && pending_space.is_none() {
                pending_space = Some(idx);
            }
            continue;
        }
        if let Some(space_idx) = pending_space.take() {
            out.push((' ', space_idx));
        }
        if case_sensitive {
            out.push((tc.ch, idx));
        } else {
            for folded in tc.ch.to_uppercase().flat_map(char::to_lowercase) {
                out.push((folded, idx));
            }
        }
    }
    out
}

/// One place where the searched text was found.
#[derive(Debug, Clone, PartialEq)]
pub struct RedactionMatch {
    /// Index of its first character on the page.
    pub start: usize,
    /// One rectangle for each line it covers.
    pub rects: Vec<PageRect>,
    /// A little of the text before it, the text itself, and a little after.
    pub before: String,
    pub text: String,
    pub after: String,
}

/// Page characters as one line of readable text.
fn flat_text(chars: &[TextChar]) -> String {
    let mut out = String::new();
    for c in chars {
        if c.ch.is_whitespace() || c.ch.is_control() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c.ch);
        }
    }
    out
}

/// The last whole words of `chars`, from about `limit` characters.
fn words_before(chars: &[TextChar], limit: usize) -> String {
    let cut = chars.len().saturating_sub(limit);
    let text = flat_text(&chars[cut..]);
    let mid_word = cut > 0 && !chars[cut - 1].ch.is_whitespace();
    match text.split_once(' ') {
        Some((_, rest)) if mid_word => rest.to_string(),
        _ => text.trim_start().to_string(),
    }
}

/// The first whole words of `chars`, from about `limit` characters.
fn words_after(chars: &[TextChar], limit: usize) -> String {
    let text = flat_text(&chars[..limit.min(chars.len())]);
    let mid_word = chars.get(limit).is_some_and(|c| !c.ch.is_whitespace());
    match text.rsplit_once(' ') {
        Some((rest, _)) if mid_word => format!("{rest}…"),
        _ => text.trim_end().to_string(),
    }
}

/// Find all visual-line-coalesced rectangles matching `query` within `page_text`.
pub fn find_text_redaction_rects(
    page_text: &PageText,
    query: &str,
    case_sensitive: bool,
) -> Vec<PageRect> {
    find_redaction_matches(page_text, query, case_sensitive)
        .into_iter()
        .flat_map(|m| m.rects)
        .collect()
}

/// Find every place `query` appears within `page_text`.
///
/// Empty or whitespace-only queries return an empty vector. Whitespace runs match flexibly
/// across spaces and line breaks, and Unicode case-folding expansions (such as `'İ'` or `'ß'`)
/// are handled without byte-index slicing.
pub fn find_redaction_matches(
    page_text: &PageText,
    query: &str,
    case_sensitive: bool,
) -> Vec<RedactionMatch> {
    const BEFORE: usize = 24;
    const AFTER: usize = 60;
    let needle = normalize_query(query, case_sensitive);
    if needle.is_empty() {
        return Vec::new();
    }

    let haystack = normalize_page_chars(page_text, case_sensitive);
    if needle.len() > haystack.len() {
        return Vec::new();
    }

    let mut result = Vec::new();
    let mut i = 0;
    let max_start = haystack.len() - needle.len();
    while i <= max_start {
        let matched = needle
            .iter()
            .enumerate()
            .all(|(offset, &expected)| haystack[i + offset].0 == expected);
        if matched {
            let start_src = haystack[i].1;
            let end_src = haystack[i + needle.len() - 1].1;
            let raw_rects: Vec<PageRect> = page_text.chars[start_src..=end_src]
                .iter()
                .filter(|tc| !tc.ch.is_control() && tc.rect.width > 0.0 && tc.rect.height > 0.0)
                .map(|tc| tc.rect)
                .collect();
            let chars = &page_text.chars;
            let end = end_src + 1;
            result.push(RedactionMatch {
                start: start_src,
                rects: coalesce_line_rects(&raw_rects),
                before: words_before(&chars[..start_src], BEFORE),
                text: flat_text(&chars[start_src..end]),
                after: words_after(&chars[end..], AFTER),
            });
            i += needle.len();
        } else {
            i += 1;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a synthetic `PageText` laying out lines horizontally starting at `(10, 20)`.
    fn make_page_text(text: &str) -> PageText {
        let mut chars = Vec::with_capacity(text.len());
        let mut x = 10.0_f32;
        let mut y = 20.0_f32;
        let char_w = 6.0_f32;
        let line_h = 12.0_f32;
        let line_step = 16.0_f32;
        for ch in text.chars() {
            if ch == '\n' {
                chars.push(TextChar::simple('\n', PageRect::new(x, y, 0.0, 0.0)));
                x = 10.0;
                y += line_step;
            } else {
                chars.push(TextChar::simple(ch, PageRect::new(x, y, char_w, line_h)));
                x += char_w;
            }
        }
        PageText::from_chars(chars)
    }

    #[test]
    fn rects_intersect_cases() {
        let a = PageRect::new(10.0, 10.0, 20.0, 20.0);
        // Overlapping interiors.
        assert!(rects_intersect(a, PageRect::new(20.0, 20.0, 20.0, 20.0)));
        assert!(rects_intersect(a, PageRect::new(12.0, 12.0, 5.0, 5.0)));
        // Edge-touching and corner-touching should not intersect.
        assert!(!rects_intersect(a, PageRect::new(30.0, 10.0, 10.0, 20.0)));
        assert!(!rects_intersect(a, PageRect::new(10.0, 30.0, 20.0, 10.0)));
        assert!(!rects_intersect(a, PageRect::new(30.0, 30.0, 10.0, 10.0)));
        // Disjoint.
        assert!(!rects_intersect(a, PageRect::new(50.0, 50.0, 10.0, 10.0)));
        // Zero-area rect strictly inside `a`.
        assert!(!rects_intersect(a, PageRect::new(15.0, 15.0, 0.0, 5.0)));
    }

    #[test]
    fn find_text_empty_and_no_hit() {
        let pt = make_page_text("Confidential report");
        assert!(find_text_redaction_rects(&pt, "", false).is_empty());
        assert!(find_text_redaction_rects(&pt, "   \t\n ", true).is_empty());
        assert!(find_text_redaction_rects(&pt, "Missing", false).is_empty());
        assert!(find_text_redaction_rects(&pt, "Confidential report extra", false).is_empty());
    }

    #[test]
    fn find_text_case_sensitivity_and_unicode() {
        let pt = make_page_text("Secret secret Café Straße");
        let sensitive = find_text_redaction_rects(&pt, "Secret", true);
        assert_eq!(sensitive.len(), 1);
        assert!((sensitive[0].x - 10.0).abs() < 0.01);
        assert!((sensitive[0].width - 36.0).abs() < 0.01);

        let insensitive = find_text_redaction_rects(&pt, "secret", false);
        assert_eq!(insensitive.len(), 2);

        let unicode_accent = find_text_redaction_rects(&pt, "café", false);
        assert_eq!(unicode_accent.len(), 1);
        assert!((unicode_accent[0].width - 24.0).abs() < 0.01);

        let unicode_sharp_s = find_text_redaction_rects(&pt, "STRASSE", false);
        assert_eq!(unicode_sharp_s.len(), 1);
        assert!((unicode_sharp_s[0].width - 36.0).abs() < 0.01);
    }

    #[test]
    fn matches_are_separate_and_show_their_surroundings() {
        let pt = make_page_text("Dear John Doe, hello\nJohn\nDoe again");
        let found = find_redaction_matches(&pt, "john doe", false);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].before.as_str(), found[0].text.as_str()), ("Dear ", "John Doe"));
        assert_eq!(found[0].after, ", hello John Doe again");
        assert_eq!((found[1].text.as_str(), found[1].rects.len()), ("John Doe", 2));
        assert_eq!(found[1].start, 21);

        let pt = make_page_text(&format!("extraordinarily long opening for Bob {}", "words ".repeat(20)));
        let found = find_redaction_matches(&pt, "bob", false);
        assert_eq!(found[0].before, "long opening for ");
        assert!(found[0].after.trim_end_matches('…').ends_with(" words"), "{}", found[0].after);
    }

    #[test]
    fn find_text_multiple_hits_and_multiline_coalescing() {
        let pt = make_page_text("John Doe signed\nJohn\nDoe here");
        let hits = find_text_redaction_rects(&pt, "John  Doe", false);
        // First hit coalesces onto 1 line; second hit spans 2 lines -> 3 total rects.
        assert_eq!(hits.len(), 3);
        assert!((hits[0].y - 20.0).abs() < 0.01);
        assert!((hits[0].width - 48.0).abs() < 0.01);
        assert!((hits[1].y - 36.0).abs() < 0.01);
        assert!((hits[1].width - 24.0).abs() < 0.01);
        assert!((hits[2].y - 52.0).abs() < 0.01);
        assert!((hits[2].width - 18.0).abs() < 0.01);
    }
}
