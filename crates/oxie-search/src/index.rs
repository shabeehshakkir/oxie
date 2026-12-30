use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, VecDeque};

use oxie_core::{OutlineItem, PageIndex, PageText, expand_ligature, normalize_quote};

use crate::packed::{PackedPage, Reader, squeeze, stretch};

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

/// A page with fewer letters may be a scan whose words were not recognized.
const FEW_LETTERS: usize = 15;
/// More than the text of any PDF takes, whatever a file says.
const MOST_BYTES: usize = 1 << 29;

/// Pages kept open at once. The ones on the screen and around them fit in.
const OPEN_PAGES: usize = 24;

/// Notices damage, not malice.
fn checksum(bytes: &[u8]) -> u64 {
    let words = bytes.chunks(8).map(|c| {
        let mut word = [0; 8];
        word[..c.len()].copy_from_slice(c);
        u64::from_le_bytes(word)
    });
    words.fold(bytes.len() as u64, |h, w| (h.rotate_left(5) ^ w).wrapping_mul(0x517c_c1b7_2722_0a95))
}

struct Slot {
    packed: PackedPage,
    /// The words in small letters, enough to tell whether a search has to look closer.
    folded: Box<str>,
    words: usize,
    headings: Vec<OutlineItem>,
    open: OnceCell<Box<PageText>>,
}

/// Incremental per-document full-text search index with reading stats and smart heading outline.
/// Pages are kept packed and opened when they are used.
pub struct DocumentSearchIndex {
    total_pages: u32,
    pages: BTreeMap<PageIndex, Slot>,
    total_words: usize,
    opened: RefCell<VecDeque<PageIndex>>,
}

impl DocumentSearchIndex {
    pub fn new(total_pages: u32) -> Self {
        Self { total_pages, pages: BTreeMap::new(), total_words: 0, opened: RefCell::default() }
    }

    pub fn insert_page(&mut self, page: PageIndex, text: PageText) {
        let packed = PackedPage::new(&text);
        let words = text.word_count();
        let headings = text.detected_headings(page);
        let folded = IndexedPage::build(text).norm_folded.into();
        let slot = Slot { packed, folded, words, headings, open: OnceCell::new() };
        if let Some(old) = self.pages.insert(page, slot) {
            self.total_words = self.total_words.saturating_sub(old.words);
        }
        self.total_words += words;
    }

    /// Everything that was read, for a file. What is returned finishes the work, on any thread.
    pub fn to_file(&self) -> impl FnOnce() -> Vec<u8> + Send + use<> {
        fn put(out: &mut Vec<u8>, bytes: &[u8]) {
            out.extend((bytes.len() as u32).to_le_bytes());
            out.extend(bytes);
        }
        // The pages are packed already, but their words are not.
        let (mut pages, mut words) = (Vec::new(), Vec::new());
        pages.extend(self.total_pages.to_le_bytes());
        pages.extend((self.pages.len() as u32).to_le_bytes());
        for (page, s) in &self.pages {
            let (full, packed) = s.packed.parts();
            for n in [page.0, s.words as u32, full, s.headings.len() as u32] {
                pages.extend(n.to_le_bytes());
            }
            put(&mut pages, packed);
            put(&mut words, s.folded.as_bytes());
            for h in &s.headings {
                put(&mut words, h.title.as_bytes());
            }
        }
        move || {
            let mut body = (words.len() as u32).to_le_bytes().to_vec();
            put(&mut body, &squeeze(&words).unwrap_or(words));
            body.append(&mut pages);
            let mut file = checksum(&body).to_le_bytes().to_vec();
            file.append(&mut body);
            file
        }
    }

    /// What `to_file` made, if it is for a PDF with this many pages. Pages that may be scans are
    /// left out, so that they are looked at again.
    pub fn from_file(bytes: &[u8], total_pages: u32) -> Option<Self> {
        let mut pages = Reader(bytes);
        if u64::from_le_bytes(pages.take(8)?.try_into().ok()?) != checksum(pages.0) {
            return None;
        }
        let full = u32::from_le_bytes(pages.word()?) as usize;
        let len = u32::from_le_bytes(pages.word()?) as usize;
        let words = pages.take(len)?;
        if full > MOST_BYTES {
            return None;
        }
        let stretched;
        let mut words = Reader(if len == full {
            words
        } else {
            stretched = stretch(words, full)?;
            &stretched[..]
        });
        let mut index = Self::new(total_pages);
        if u32::from_le_bytes(pages.word()?) != total_pages {
            return None;
        }
        for _ in 0..pages.count()? {
            let page = PageIndex::new(u32::from_le_bytes(pages.word()?));
            let word_count = pages.count()?;
            let full = u32::from_le_bytes(pages.word()?);
            let headings = pages.count()?;
            let len = pages.count()?;
            let packed = PackedPage::from_parts(full, pages.take(len)?)?;
            let folded: Box<str> = words.text()?.into();
            let headings = (0..headings)
                .map(|_| Some(OutlineItem { title: words.text()?.to_string(), target_page: Some(page), children: Vec::new() }))
                .collect::<Option<Vec<_>>>()?;
            let letters = folded.chars().filter(|c| !c.is_whitespace()).take(FEW_LETTERS).count();
            if page.0 >= total_pages || letters < FEW_LETTERS {
                continue;
            }
            index.total_words += word_count;
            index.pages.insert(page, Slot { packed, folded, words: word_count, headings, open: OnceCell::new() });
        }
        Some(index)
    }

    pub fn page_text(&self, page: PageIndex) -> Option<&PageText> {
        let slot = self.pages.get(&page)?;
        Some(slot.open.get_or_init(|| {
            self.opened.borrow_mut().push_back(page);
            Box::new(slot.packed.open())
        }))
    }

    /// Whether a page has been read, without opening it.
    pub fn has_page(&self, page: PageIndex) -> bool {
        self.pages.contains_key(&page)
    }

    /// Close the pages that were opened first, if there are many.
    pub fn close_old_pages(&mut self) {
        self.close_pages_beyond(OPEN_PAGES);
    }

    pub fn close_all_pages(&mut self) {
        self.close_pages_beyond(0);
    }

    fn close_pages_beyond(&mut self, keep: usize) {
        let opened = self.opened.get_mut();
        while opened.len() > keep {
            if let Some(slot) = opened.pop_front().and_then(|p| self.pages.get_mut(&p)) {
                slot.open.take();
            }
        }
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
        self.pages.values().flat_map(|s| s.headings.iter().cloned()).collect()
    }

    /// The words of a page as running text.
    pub fn plain_text(&self, page: PageIndex) -> Option<String> {
        self.pages.get(&page).map(|s| IndexedPage::build(s.packed.open()).norm_text)
    }

    /// Every page's words in small letters.
    pub(crate) fn folded_pages(&self) -> impl Iterator<Item = (PageIndex, &str)> {
        self.pages.iter().map(|(page, s)| (*page, &*s.folded))
    }

    /// The pages with `folded`, some words in small letters, or all of them without it.
    pub(crate) fn pages_with(&self, folded: Option<&str>) -> impl Iterator<Item = (PageIndex, IndexedPage)> {
        self.pages
            .iter()
            .filter(move |(_, s)| folded.is_none_or(|f| s.folded.contains(f)))
            .map(|(page, s)| (*page, IndexedPage::build(s.packed.open())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxie_core::{PageRect, TextChar};

    fn page(text: &str) -> PageText {
        let at = |i: usize| PageRect::new(i as f32 * 6.0, 700.0, 5.5, 11.0);
        PageText::from_chars(text.chars().enumerate().map(|(i, c)| TextChar::simple(c, at(i))).collect())
    }

    #[test]
    fn what_was_read_comes_back_from_a_file() {
        let mut index = DocumentSearchIndex::new(4);
        index.insert_page(PageIndex::new(0), page("Die Zürcher Straße is long and Wide"));
        index.insert_page(PageIndex::new(1), page("12"));
        index.insert_page(PageIndex::new(3), page("The last page of this little document"));
        let file = index.to_file()();
        let back = DocumentSearchIndex::from_file(&file, 4).unwrap();
        // The page with next to nothing on it is looked at again.
        assert_eq!(back.indexed_count(), 2);
        assert!(!back.has_page(PageIndex::new(1)));
        for p in [0, 3].map(PageIndex::new) {
            assert_eq!(back.plain_text(p), index.plain_text(p));
            assert_eq!(back.page_text(p).unwrap().chars.len(), index.page_text(p).unwrap().chars.len());
        }
        assert_eq!(back.total_words(), index.total_words() - 1);
        assert!(DocumentSearchIndex::from_file(&file, 5).is_none(), "another number of pages");
        let same = |b: Option<DocumentSearchIndex>| {
            b.is_none_or(|b| [0, 3].map(PageIndex::new).iter().all(|p| b.plain_text(*p) == index.plain_text(*p)))
        };
        for i in 0..file.len() {
            let mut bad = file.clone();
            bad[i] ^= 0x41;
            assert!(same(DocumentSearchIndex::from_file(&bad, 4)), "damaged at {i}");
            assert!(same(DocumentSearchIndex::from_file(&file[..i], 4)), "cut at {i}");
        }
    }
}
