//! Picks the parts of a PDF that are likely to answer a question, for a language model that
//! can only read a few pages at once, and finds the pages its answer points to.

use std::collections::BTreeSet;
use std::ops::Range;

use oxie_core::PageIndex;
use regex::Regex;

use crate::index::DocumentSearchIndex;
use crate::query::normalize_query;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    pub page: PageIndex,
    pub text: String,
}

/// Letters in one passage, more or less.
const LENGTH: usize = 900;
/// Pages that are looked at closely.
const PAGES: usize = 12;

/// Words that say nothing about what is looked for.
const COMMON: &str = "a about all also am an and any are as at author authors be been between but by can could \
    brief briefly describe did do does document each entire everything explain few file find for from get give had has have how i if in into is it its \
    key list long main me more most my of on one or our overview paper pdf please point points say says sentence sentences short should show \
    simple so some summarise summarize summary tell than that the their them then there these they this those to us use used \
    was we were what when where which who whole whom why will with words would write you your";

struct Term {
    text: String,
    /// Chinese and the like have no spaces between words, so they are looked for anywhere.
    anywhere: bool,
}

fn is_unspaced(c: char) -> bool {
    matches!(c, '\u{0e00}'..='\u{0e7f}' | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

/// A word without the endings that change with the sentence.
fn stem(word: &str) -> &str {
    for ending in ["ings", "ing", "ies", "ed", "es", "s", "y", "e"] {
        if let Some(start) = word.strip_suffix(ending)
            && start.chars().count() >= 4
        {
            return start;
        }
    }
    word
}

fn terms(question: &str) -> Vec<Term> {
    // "How long" asks for a time, and PDFs seldom say it with these words.
    let question = normalize_query(question, false).replace("how long", "time duration seconds");
    let mut seen = BTreeSet::new();
    let mut terms = Vec::new();
    for word in question.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        if word.chars().any(is_unspaced) {
            let letters: Vec<char> = word.chars().collect();
            for pair in letters.chunks(2.min(letters.len())).chain(letters.windows(2.min(letters.len()))) {
                let text: String = pair.iter().collect();
                if pair.len() == 2 && seen.insert(text.clone()) {
                    terms.push(Term { text, anywhere: true });
                }
            }
        } else if !COMMON.split_whitespace().any(|c| c == word)
            && (word.len() > 1 || word.chars().all(char::is_numeric))
            && seen.insert(stem(word).to_string())
        {
            terms.push(Term { text: stem(word).to_string(), anywhere: false });
        }
    }
    terms
}

/// How often each term is in `text`, and how many words that has.
fn count(terms: &[Term], text: &str) -> (Vec<usize>, usize) {
    let mut found: Vec<usize> =
        terms.iter().map(|t| if t.anywhere { text.matches(t.text.as_str()).count() } else { 0 }).collect();
    let mut words = 0;
    for word in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        words += 1;
        for (term, n) in terms.iter().zip(&mut found) {
            // Short ones and numbers have to be the whole word.
            let whole = term.text.len() < 4 || term.text.as_bytes()[0].is_ascii_digit();
            if !term.anywhere && if whole { word == term.text } else { word.starts_with(&term.text) } {
                *n += 1;
            }
        }
    }
    (found, words)
}

/// The usual way (BM25) to rank texts: rare words count for more, long texts for less.
fn rank(terms: &[Term], texts: &[&str]) -> Vec<f32> {
    let counts: Vec<_> = texts.iter().map(|t| count(terms, t)).collect();
    let total = texts.len() as f32;
    let average = (counts.iter().map(|c| c.1).sum::<usize>() as f32 / total.max(1.0)).max(1.0);
    let weights: Vec<f32> = (0..terms.len())
        .map(|i| {
            let with = counts.iter().filter(|c| c.0[i] > 0).count() as f32;
            (1.0 + (total - with + 0.5) / (with + 0.5)).ln()
        })
        .collect();
    let score = |(found, words): &(Vec<usize>, usize)| {
        let length = 1.2 * (0.25 + 0.75 * *words as f32 / average);
        found.iter().zip(&weights).map(|(&n, w)| w * n as f32 * 2.2 / (n as f32 + length)).sum()
    };
    counts.iter().map(score).collect()
}

/// Cut a page into passages that end with a sentence where possible.
fn cut(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let Some((limit, _)) = rest.char_indices().nth(LENGTH) else {
            parts.push(rest);
            break;
        };
        let head = &rest[..limit];
        let half = limit / 2;
        let end = [". ", "? ", "! ", "。", " "]
            .iter()
            .find_map(|stop| head.rfind(stop).map(|at| at + stop.len()).filter(|at| *at > half))
            .unwrap_or(limit);
        parts.push(rest[..end].trim());
        rest = rest[end..].trim_start();
    }
    parts
}

fn start_of(text: &str, letters: usize) -> &str {
    text.char_indices().nth(letters).map_or(text, |(at, _)| &text[..at])
}

/// The passages that fit a question best, in the order of the pages and with no more than
/// `room` letters. A question about the whole PDF gets its beginning, its conclusion and a
/// taste of what is between them. `current` is the page on the screen, for "this page".
pub fn passages_for(index: &DocumentSearchIndex, question: &str, current: PageIndex, room: usize) -> Vec<Passage> {
    let mut chosen: Vec<(PageIndex, usize, String)> = Vec::new();
    let mut left = room;
    let mut take = |page: PageIndex, at: usize, text: &str| {
        let text = start_of(text, left);
        if !text.trim().is_empty() && !chosen.iter().any(|(p, a, _)| (*p, *a) == (page, at)) {
            left -= text.chars().count();
            chosen.push((page, at, text.to_string()));
        }
        left > 0
    };
    let of_page = |page: PageIndex| index.plain_text(page).unwrap_or_default();

    let asked = normalize_query(question, false);
    if ["this page", "current page", "diese seite", "dieser seite"].iter().any(|w| asked.contains(w)) {
        for (at, part) in cut(&of_page(current)).iter().enumerate() {
            take(current, at, part);
        }
    } else {
        let terms = terms(question);
        let pages: Vec<(PageIndex, &str)> = index.folded_pages().collect();
        let scores = rank(&terms, &pages.iter().map(|p| p.1).collect::<Vec<_>>());
        let mut best: Vec<usize> = (0..pages.len()).filter(|i| scores[*i] > 0.0).collect();
        best.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
        best.truncate(PAGES);

        if best.is_empty() {
            let mut beginning = 0;
            for (page, _) in pages.iter().take(3) {
                for (at, part) in cut(&of_page(*page)).iter().enumerate() {
                    if beginning < 4 {
                        take(*page, at, part);
                        beginning += 1;
                    }
                }
            }
            // The last mention is the section itself and not the table of contents.
            let last = pages.iter().rev().find_map(|(page, text)| {
                ["conclusion", "summary", "fazit", "zusammenfassung"].iter().any(|w| text.contains(w)).then_some(*page)
            });
            if let Some(page) = last {
                let text = of_page(page);
                let small = text.to_lowercase();
                let at = ["conclusion", "summary", "fazit", "zusammenfassung"].iter().find_map(|w| small.rfind(w));
                // Small letters can take another number of bytes.
                let from = at.filter(|a| text.is_char_boundary(*a)).unwrap_or(0);
                take(page, 100, start_of(&text[from..], LENGTH * 2));
            }
            let step = (pages.len() / 8).max(1);
            for (page, _) in pages.iter().skip(3).step_by(step) {
                if !take(*page, 0, start_of(&of_page(*page), 350)) {
                    break;
                }
            }
        } else {
            // The title and what it is about help with every question.
            if let Some((page, _)) = pages.first() {
                take(*page, 0, start_of(cut(&of_page(*page)).first().unwrap_or(&""), 500));
            }
            let texts: Vec<(PageIndex, String)> = best.iter().map(|i| (pages[*i].0, of_page(pages[*i].0))).collect();
            let parts: Vec<(PageIndex, usize, &str)> =
                texts.iter().flat_map(|(page, t)| cut(t).into_iter().enumerate().map(|(at, p)| (*page, at, p))).collect();
            let small: Vec<String> = parts.iter().map(|p| p.2.to_lowercase()).collect();
            let scores = rank(&terms, &small.iter().map(String::as_str).collect::<Vec<_>>());
            let mut order: Vec<usize> = (0..parts.len()).filter(|i| scores[*i] > 0.0).collect();
            order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
            for i in order {
                let (page, at, text) = parts[i];
                if !take(page, at, text) {
                    break;
                }
            }
        }
    }
    chosen.sort_by_key(|(page, at, _)| (*page, *at));
    chosen.into_iter().map(|(page, _, text)| Passage { page, text }).collect()
}

/// Where an answer points to pages, such as "(p. 3)" or "pages 4 and 7", as bytes of the text,
/// with the page as people count it.
pub fn page_mentions(answer: &str) -> Vec<(Range<usize>, u32)> {
    let numbers = Regex::new(r"\d+").expect("a fixed pattern");
    Regex::new(r"(?i)\b(?:pages?|pp?\.|pp?)\s*\d+(?:\s*(?:,|;|and|&|–|-)\s*(?:and\s+)?(?:pages?|pp?\.)?\s*\d+)*")
        .expect("a fixed pattern")
        .find_iter(answer)
        .flat_map(|m| {
            numbers.find_iter(m.as_str()).filter_map(move |n| {
                Some((m.start() + n.start()..m.start() + n.end(), n.as_str().parse().ok()?))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxie_core::{PageRect, PageText, TextChar};

    fn index(pages: &[&str]) -> DocumentSearchIndex {
        let mut index = DocumentSearchIndex::new(pages.len() as u32);
        for (i, text) in pages.iter().enumerate() {
            let at = PageRect::new(0.0, 0.0, 5.0, 10.0);
            let chars = text.chars().map(|c| TextChar::simple(c, at)).collect();
            index.insert_page(PageIndex::new(i as u32), PageText::from_chars(chars));
        }
        index
    }

    fn pages(found: &[Passage]) -> Vec<u32> {
        found.iter().map(|p| p.page.0).collect()
    }

    #[test]
    fn the_page_with_the_answer_is_chosen() {
        let filler = "The retailer sells goods to customers in every season. ".repeat(20);
        let answer = format!("{filler} The solver was stopped after 3600 seconds.");
        let index = index(&["A title about supply chains", &filler, &answer, &filler, "量子計算の結果を示す"]);
        let first = PageIndex::new(0);
        let found = passages_for(&index, "When was the solver stopped?", first, 1500);
        assert_eq!(pages(&found), [0, 2]);
        assert!(found[1].text.contains("3600"));
        let found = passages_for(&index, "And how long did it run?", first, 1500);
        assert!(found[1].text.contains("3600"));
        assert_eq!(pages(&passages_for(&index, "計算の結果は?", first, 1500)), [0, 4]);
        assert_eq!(pages(&passages_for(&index, "Explain this page", PageIndex::new(4), 1500)), [4]);
    }

    #[test]
    fn a_question_about_everything_gets_beginning_and_end() {
        let filler = "Some words about nothing much. ".repeat(60);
        let end = format!("{filler} Conclusion We found that it works.");
        let all: Vec<&str> = std::iter::repeat_n(filler.as_str(), 30).chain([end.as_str(), "References"]).collect();
        let found = passages_for(&index(&all), "Summarize this paper", PageIndex::new(5), 7000);
        assert_eq!(found[0].page.0, 0);
        assert!(found.iter().any(|p| p.page.0 == 30 && p.text.contains("it works")));
        assert!(found.iter().map(|p| p.text.chars().count()).sum::<usize>() <= 7000);
        assert!(found.len() > 8);
        assert!(passages_for(&index(&[]), "Summarize", PageIndex::new(0), 7000).is_empty());
    }

    #[test]
    fn pages_in_an_answer_are_found() {
        let text = "It works (p. 3), as pages 4, 5 and 17 show. See p 2. In 2020, 14 people; page 8–9.";
        let found = page_mentions(text);
        assert_eq!(found.iter().map(|m| m.1).collect::<Vec<_>>(), [3, 4, 5, 17, 2, 8, 9]);
        assert!(found.iter().all(|(r, n)| text[r.clone()] == n.to_string()));
    }

    #[test]
    fn long_pages_are_cut_at_sentences() {
        let text = "Ünïcode words are here too. ".repeat(100);
        let parts = cut(&text);
        assert!(parts.iter().all(|p| p.ends_with('.') && p.chars().count() <= LENGTH));
        assert_eq!(cut(&"é".repeat(2000)).len(), 3);
    }
}
