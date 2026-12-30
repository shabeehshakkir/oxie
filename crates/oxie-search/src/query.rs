use oxie_core::{PageIndex, PageRect, expand_ligature, normalize_quote};
use regex::RegexBuilder;

use crate::index::DocumentSearchIndex;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchMatch {
    pub page: PageIndex,
    pub char_start: usize,
    pub char_end: usize,
    pub rects: Vec<PageRect>,
    pub snippet: String,
}

#[derive(Debug, Clone, Default)]
pub struct SearchResult {
    pub matches: Vec<SearchMatch>,
    pub error: Option<String>,
}

pub fn search_index(
    index: &DocumentSearchIndex,
    query: &str,
    options: SearchOptions,
) -> Vec<SearchMatch> {
    search_index_detailed(index, query, options).matches
}

pub fn search_index_detailed(
    index: &DocumentSearchIndex,
    query: &str,
    options: SearchOptions,
) -> SearchResult {
    if query.is_empty() {
        return SearchResult::default();
    }

    if options.regex {
        return search_regex(index, query, options);
    }

    let normalized_query = normalize_query(query, options.case_sensitive);
    let needle = normalized_query.as_str();
    let mut matches = Vec::new();

    // Small letters are on the page wherever the exact ones are.
    let folded: String = needle.chars().flat_map(char::to_lowercase).collect();
    for (page, indexed) in index.pages_with(Some(&folded)) {
        let haystack = if options.case_sensitive {
            indexed.norm_text.as_str()
        } else {
            indexed.norm_folded.as_str()
        };

        let mut search_from = 0usize;
        while let Some(rel) = haystack[search_from..].find(needle) {
            let start_byte = search_from + rel;
            let end_byte = start_byte + needle.len();
            search_from = start_byte + needle.chars().next().map_or(1, char::len_utf8);

            if options.whole_word && !is_word_boundary(haystack, start_byte, end_byte) {
                continue;
            }

            let cs = indexed.char_idx_for_byte(start_byte, options.case_sensitive);
            let ce = indexed
                .char_idx_for_byte(end_byte, options.case_sensitive)
                .max(cs + 1);
            matches.push(build_match(page, &indexed, cs, ce));
        }
    }

    SearchResult {
        matches,
        error: None,
    }
}

fn search_regex(
    index: &DocumentSearchIndex,
    query: &str,
    options: SearchOptions,
) -> SearchResult {
    let pattern = if options.whole_word {
        format!(r"\b(?:{query})\b")
    } else {
        query.to_string()
    };

    let re = match RegexBuilder::new(&pattern)
        .case_insensitive(!options.case_sensitive)
        .size_limit(1 << 20)
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            return SearchResult {
                matches: Vec::new(),
                error: Some(e.to_string()),
            };
        }
    };

    let mut matches = Vec::new();
    for (page, indexed) in index.pages_with(None) {
        let haystack = indexed.norm_text.as_str();
        for m in re.find_iter(haystack) {
            if m.start() == m.end() {
                continue;
            }
            let cs = indexed.char_idx_for_byte(m.start(), true);
            let ce = indexed.char_idx_for_byte(m.end(), true).max(cs + 1);
            matches.push(build_match(page, &indexed, cs, ce));
        }
    }

    SearchResult {
        matches,
        error: None,
    }
}

fn build_match(
    page: PageIndex,
    indexed: &crate::index::IndexedPage,
    char_start: usize,
    char_end: usize,
) -> SearchMatch {
    let rects = indexed.text.selection_rects(char_start, char_end);
    let chars = &indexed.text.chars;
    let mut snip_lo = char_start.saturating_sub(26);
    if snip_lo > 0 {
        // Begin with a whole word.
        snip_lo = (snip_lo..char_start)
            .find(|&i| chars[i - 1].ch.is_whitespace() && chars[i].ch.is_alphanumeric())
            .unwrap_or(char_start);
    }
    let snip_hi = (char_end + 26).min(chars.len());
    let snippet = indexed
        .text
        .clean_text(snip_lo, snip_hi)
        .replace(['\n', '\r'], " ");

    SearchMatch {
        page,
        char_start,
        char_end,
        rects,
        snippet,
    }
}

pub(crate) fn normalize_query(q: &str, case_sensitive: bool) -> String {
    let mut out = String::with_capacity(q.len());
    for raw in q.chars() {
        let ch = normalize_quote(raw);
        if ch.is_whitespace() {
            // The pages hold single spaces too.
            if !out.ends_with(' ') {
                out.push(' ');
            }
            continue;
        }
        if let Some(exp) = expand_ligature(ch) {
            for c in exp.chars() {
                if case_sensitive {
                    out.push(c);
                } else {
                    for lc in c.to_lowercase() {
                        out.push(lc);
                    }
                }
            }
        } else if case_sensitive {
            out.push(ch);
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

fn is_word_boundary(text: &str, start_byte: usize, end_byte: usize) -> bool {
    let before_ok = text[..start_byte]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric() && c != '_');
    let after_ok = text[end_byte..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric() && c != '_');
    before_ok && after_ok
}
