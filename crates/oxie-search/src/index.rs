use std::collections::BTreeMap;

use oxie_core::{OutlineItem, PageIndex, PageText, expand_ligature, normalize_quote};

/// Indexed text for one PDF page with ligature/hyphen normalization and byte->char mapping
/// so normalized or regex matches map cleanly back to exact `PageRect` highlight strips.
pub struct IndexedPage {
    pub text: PageText,
    pub norm_text: String,
    pub norm_folded: String,
    /// `(byte_offset_in_norm, char_idx_in_page)` sorted by byte offset.
    pub norm_char_map: Vec<(usize, usize)>,
    pub folded_char_map: Vec<(usize, usize)>,
}

impl IndexedPage {
    pub fn build(text: PageText) -> Self {
        let len = text.chars.len();
        let mut norm_text = String::with_capacity(text.full_text.len());
        let mut norm_folded = String::with_capacity(text.full_text.len());
        let mut norm_char_map = Vec::with_capacity(len);
        let mut folded_char_map = Vec::with_capacity(len);

        let mut i = 0usize;
        while i < len {
            let tc = text.chars[i];
            // Collapse soft-hyphen + line break so wrapped words match seamlessly.
            if (tc.is_hyphen || tc.ch == '-' || tc.ch == '\u{00AD}')
                && let Some(next_idx) = next_after_newline(&text.chars, i + 1)
                && text.chars[next_idx].ch.is_alphabetic()
            {
                i = next_idx;
                continue;
            }

            // Line breaks count as spaces, so that a phrase is found across them.
            if tc.ch.is_whitespace() {
                if !norm_text.ends_with(' ') {
                    norm_char_map.push((norm_text.len(), i));
                    norm_text.push(' ');
                    folded_char_map.push((norm_folded.len(), i));
                    norm_folded.push(' ');
                }
                i += 1;
                continue;
            }

            // PDFium puts a control character where a word was split between lines.
            if tc.ch.is_control() {
                i += 1;
                continue;
            }

            let ch = normalize_quote(tc.ch);
            if let Some(exp) = expand_ligature(ch) {
                for c in exp.chars() {
                    norm_char_map.push((norm_text.len(), i));
                    norm_text.push(c);
                    for lc in c.to_lowercase() {
                        folded_char_map.push((norm_folded.len(), i));
                        norm_folded.push(lc);
                    }
                }
            } else {
                norm_char_map.push((norm_text.len(), i));
                norm_text.push(ch);
                for lc in ch.to_lowercase() {
                    folded_char_map.push((norm_folded.len(), i));
                    norm_folded.push(lc);
                }
            }
            i += 1;
        }

        Self {
            text,
            norm_text,
            norm_folded,
            norm_char_map,
            folded_char_map,
        }
    }

    pub fn char_idx_for_byte(&self, byte_pos: usize, case_sensitive: bool) -> usize {
        let map = if case_sensitive {
            &self.norm_char_map
        } else {
            &self.folded_char_map
        };
        match map.binary_search_by_key(&byte_pos, |(b, _)| *b) {
            Ok(i) => map[i].1,
            Err(i) => {
                if i < map.len() {
                    map[i].1
                } else {
                    self.text.chars.len()
                }
            }
        }
    }
}

fn next_after_newline(chars: &[oxie_core::TextChar], start: usize) -> Option<usize> {
    let mut j = start;
    let mut saw_newline = false;
    while j < chars.len() {
        let c = chars[j].ch;
        if c == '\r' || c == '\n' {
            saw_newline = true;
            j += 1;
        } else if saw_newline && c == ' ' {
            j += 1;
        } else {
            break;
        }
    }
    if saw_newline && j < chars.len() {
        Some(j)
    } else {
        None
    }
}

/// Incremental per-document full-text search index with reading stats and smart heading outline.
pub struct DocumentSearchIndex {
    total_pages: u32,
    pages: BTreeMap<PageIndex, IndexedPage>,
    total_words: usize,
}

impl DocumentSearchIndex {
    pub fn new(total_pages: u32) -> Self {
        Self {
            total_pages,
            pages: BTreeMap::new(),
            total_words: 0,
        }
    }

    pub fn insert_page(&mut self, page: PageIndex, text: PageText) {
        let words = text.word_count();
        if let Some(old) = self.pages.insert(page, IndexedPage::build(text)) {
            self.total_words = self.total_words.saturating_sub(old.text.word_count());
        }
        self.total_words += words;
    }

    pub fn page_text(&self, page: PageIndex) -> Option<&PageText> {
        self.pages.get(&page).map(|p| &p.text)
    }

    pub fn indexed_count(&self) -> u32 {
        self.pages.len() as u32
    }

    pub fn total_pages(&self) -> u32 {
        self.total_pages
    }

    pub fn is_complete(&self) -> bool {
        self.indexed_count() >= self.total_pages
    }

    pub fn total_words(&self) -> usize {
        self.total_words
    }

    /// Estimated reading time in minutes at ~230 words per minute.
    pub fn estimated_read_minutes(&self) -> u32 {
        if self.total_words == 0 {
            0
        } else {
            ((self.total_words as f32) / 230.0).ceil().max(1.0) as u32
        }
    }

    /// Collect auto-detected headings across indexed pages in page order.
    pub fn detected_outline(&self) -> Vec<OutlineItem> {
        let mut out = Vec::new();
        for (&page, indexed) in &self.pages {
            out.extend(indexed.text.detected_headings(page));
        }
        out
    }

    pub fn pages(&self) -> impl Iterator<Item = (&PageIndex, &IndexedPage)> {
        self.pages.iter()
    }
}
