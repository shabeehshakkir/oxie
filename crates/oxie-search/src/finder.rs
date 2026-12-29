//! Finds words in pages of plain text, for searching many documents at once.

use std::ops::Range;

use regex::{Regex, RegexBuilder};

use crate::query::normalize_query;

const BEFORE: usize = 70;
const AFTER: usize = 150;

/// What a page has to offer for a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageHit {
    /// The words are there in this order, side by side.
    pub exact: bool,
    pub count: usize,
    pub snippet: String,
    /// The found words in `snippet`, as byte ranges.
    pub marks: Vec<Range<usize>>,
}

/// Looks for the words of a query next to each other, or else all on the same page.
pub struct Finder {
    phrase: Regex,
    words: Vec<Regex>,
    any_word: Regex,
}

impl Finder {
    /// `None` when there is nothing to look for.
    pub fn new(query: &str) -> Option<Self> {
        let query = normalize_query(query, true);
        let words: Vec<String> = query.split_whitespace().map(regex::escape).collect();
        if words.is_empty() {
            return None;
        }
        let regex = |pattern: &str| RegexBuilder::new(pattern).case_insensitive(true).build().ok();
        Some(Self {
            phrase: regex(&words.join(" "))?,
            any_word: regex(&words.join("|"))?,
            words: if words.len() > 1 { words.iter().map(|w| regex(w)).collect::<Option<_>>()? } else { Vec::new() },
        })
    }

    /// `page` has its words separated by single spaces.
    pub fn find(&self, page: &str) -> Option<PageHit> {
        if let Some(first) = self.phrase.find(page) {
            let count = self.phrase.find_iter(page).count();
            return Some(self.hit(page, first.range(), true, count));
        }
        if self.words.is_empty() || !self.words.iter().all(|w| w.is_match(page)) {
            return None;
        }
        let first = self.any_word.find(page)?.range();
        Some(self.hit(page, first, false, 1))
    }

    fn hit(&self, page: &str, at: Range<usize>, exact: bool, count: usize) -> PageHit {
        let mut start = page.floor_char_boundary(at.start.saturating_sub(BEFORE));
        if start > 0 {
            // Begin with a whole word.
            start = page[start..at.start].find(' ').map_or(at.start, |i| start + i + 1);
        }
        let mut end = page.ceil_char_boundary((at.end + AFTER).min(page.len()));
        if end < page.len() {
            end = page[at.end..end].rfind(' ').map_or(at.end, |i| at.end + i);
        }
        let mut snippet = String::new();
        if start > 0 {
            snippet.push('…');
        }
        snippet.push_str(&page[start..end]);
        if end < page.len() {
            snippet.push('…');
        }
        let look = if exact { &self.phrase } else { &self.any_word };
        let marks = look.find_iter(&snippet).map(|m| m.range()).collect();
        PageHit { exact, count, snippet, marks }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phrase_is_preferred_to_scattered_words() {
        let f = Finder::new("  Flow  shop ").unwrap();
        let hit = f.find("The flow shop problem. A FLOW SHOP is a line.").unwrap();
        assert!(hit.exact);
        assert_eq!(hit.count, 2);
        assert_eq!(hit.marks.iter().map(|m| &hit.snippet[m.clone()]).collect::<Vec<_>>(), ["flow shop", "FLOW SHOP"]);

        let hit = f.find("A shop with a steady flow").unwrap();
        assert!(!hit.exact);
        assert_eq!(hit.marks.len(), 2);
        assert_eq!(f.find("Only the flow"), None);
        assert!(Finder::new("  ").is_none());
    }

    #[test]
    fn snippets_are_cut_between_words_and_queries_are_plain_text() {
        let page = format!("{} c++ (fast) {}", "éa ".repeat(60), "wörd ".repeat(80));
        let hit = Finder::new("C++ (").unwrap().find(&page).unwrap();
        assert!(hit.snippet.starts_with("…éa ") && hit.snippet.ends_with(" wörd…"), "{}", hit.snippet);
        assert_eq!(&hit.snippet[hit.marks[0].clone()], "c++ (");
    }
}
