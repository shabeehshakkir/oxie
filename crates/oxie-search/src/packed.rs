//! The text of a page in little space, for the many pages of a long PDF that nobody looks at,
//! and for keeping it on disk.
//!
//! Places are kept as small whole numbers, exact to about a hundredth of a point, and as steps
//! from one letter to the next, which are much alike. macOS then compresses them.

use std::ffi::c_int;
use std::sync::Arc;

use oxie_core::{PageRect, PageText, TextChar};

const STEPS: f32 = 32_000.0;
/// No page has more letters than this, whatever a file says.
const MOST: usize = 4_000_000;

#[derive(Clone)]
pub struct PackedPage {
    /// How many bytes it takes when it is not compressed.
    full: u32,
    bytes: Arc<[u8]>,
}

#[derive(Clone, Copy, PartialEq)]
struct Look {
    font_size: f32,
    font_weight: i32,
    is_hyphen: bool,
    is_generated: bool,
}

const LZFSE: c_int = 0x801;

#[link(name = "compression")]
unsafe extern "C" {
    fn compression_encode_buffer(to: *mut u8, room: usize, from: *const u8, len: usize, scratch: *mut u8, how: c_int) -> usize;
    fn compression_decode_buffer(to: *mut u8, room: usize, from: *const u8, len: usize, scratch: *mut u8, how: c_int) -> usize;
}

pub(crate) fn squeeze(from: &[u8]) -> Option<Vec<u8>> {
    let mut to = vec![0; from.len()];
    // SAFETY: Both areas are as long as is said, and the system makes its own scratch area.
    let n = unsafe {
        compression_encode_buffer(to.as_mut_ptr(), to.len(), from.as_ptr(), from.len(), std::ptr::null_mut(), LZFSE)
    };
    // It says 0 if the result is not smaller.
    (n > 0).then(|| {
        to.truncate(n);
        to
    })
}

pub(crate) fn stretch(from: &[u8], full: usize) -> Option<Vec<u8>> {
    let mut to = vec![0; full];
    // SAFETY: As above. A damaged input gives a wrong length and nothing worse.
    let n = unsafe {
        compression_decode_buffer(to.as_mut_ptr(), full, from.as_ptr(), from.len(), std::ptr::null_mut(), LZFSE)
    };
    (n == full).then_some(to)
}

/// Reads numbers off the front of some bytes.
pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    pub(crate) fn word(&mut self) -> Option<[u8; 4]> {
        self.take(4)?.try_into().ok()
    }

    pub(crate) fn count(&mut self) -> Option<usize> {
        Some(u32::from_le_bytes(self.word()?) as usize).filter(|n| *n <= MOST * 4)
    }

    pub(crate) fn text(&mut self) -> Option<&'a str> {
        let n = self.count()?;
        std::str::from_utf8(self.take(n)?).ok()
    }

    /// `n` small numbers, stored as all their low halves and then all their high halves.
    fn column(&mut self, n: usize) -> Option<impl Iterator<Item = i16> + 'a> {
        let (low, high) = (self.take(n)?, self.take(n)?);
        Some(low.iter().zip(high).map(|(l, h)| i16::from_le_bytes([*l, *h])))
    }
}

fn put_column(out: &mut Vec<u8>, numbers: impl Iterator<Item = i16> + Clone) {
    out.extend(numbers.clone().map(|n| n.to_le_bytes()[0]));
    out.extend(numbers.map(|n| n.to_le_bytes()[1]));
}

fn steps(numbers: impl Iterator<Item = i16> + Clone) -> impl Iterator<Item = i16> + Clone {
    numbers.scan(0_i16, |last, n| Some(n.wrapping_sub(std::mem::replace(last, n))))
}

fn sums(numbers: impl Iterator<Item = i16>) -> impl Iterator<Item = i16> {
    numbers.scan(0_i16, |last, n| {
        *last = last.wrapping_add(n);
        Some(*last)
    })
}

impl PackedPage {
    pub fn new(page: &PageText) -> Self {
        let sides = |r: PageRect| [r.x, r.y, r.width, r.height];
        let far = page.chars.iter().flat_map(|c| sides(c.rect)).filter(|v| v.is_finite()).fold(1.0_f32, |m, v| m.max(v.abs()));
        let step = far / STEPS;
        let small = move |v: f32| (v / step).round() as i16;
        // What has a size at all keeps one.
        let size = move |v: f32| if v > 0.0 { small(v).max(1) } else { small(v) };
        let mut kinds: Vec<Look> = Vec::new();
        let mut looks: Vec<i16> = Vec::with_capacity(page.chars.len());
        for c in &page.chars {
            let look = Look {
                font_size: c.font_size,
                font_weight: c.font_weight,
                is_hyphen: c.is_hyphen,
                is_generated: c.is_generated,
            };
            // The latest ones are the likeliest. Past what fits, the first one has to do.
            let at = kinds.iter().rposition(|k| *k == look).unwrap_or_else(|| {
                if kinds.len() > usize::from(u16::MAX) {
                    return 0;
                }
                kinds.push(look);
                kinds.len() - 1
            });
            looks.push((at as u16).cast_signed());
        }
        let text: String = page.chars.iter().map(|c| c.ch).collect();
        let mut out = Vec::with_capacity(32 + text.len() + page.chars.len() * 10 + kinds.len() * 10);
        out.extend((page.chars.len() as u32).to_le_bytes());
        out.extend((text.len() as u32).to_le_bytes());
        out.extend((kinds.len() as u32).to_le_bytes());
        out.extend(step.to_le_bytes());
        out.push(u8::from(page.from_ocr));
        out.extend(text.as_bytes());
        for k in &kinds {
            out.extend(k.font_size.to_le_bytes());
            out.extend(k.font_weight.to_le_bytes());
            out.push(u8::from(k.is_hyphen) | u8::from(k.is_generated) << 1);
        }
        put_column(&mut out, looks.iter().copied());
        put_column(&mut out, steps(page.chars.iter().map(|c| small(c.rect.x))));
        put_column(&mut out, steps(page.chars.iter().map(|c| small(c.rect.y))));
        put_column(&mut out, page.chars.iter().map(|c| size(c.rect.width)));
        put_column(&mut out, page.chars.iter().map(|c| size(c.rect.height)));
        let full = out.len() as u32;
        Self { full, bytes: squeeze(&out).unwrap_or(out).into() }
    }

    pub fn open(&self) -> PageText {
        self.read().unwrap_or_default()
    }

    fn read(&self) -> Option<PageText> {
        let stretched;
        let raw = if self.bytes.len() == self.full as usize {
            &self.bytes[..]
        } else {
            stretched = stretch(&self.bytes, self.full as usize)?;
            &stretched[..]
        };
        let mut r = Reader(raw);
        let (count, text_len, kind_count) = (r.count()?, r.count()?, r.count()?);
        let step = f32::from_le_bytes(r.word()?);
        let from_ocr = r.take(1)?[0] != 0;
        let text = std::str::from_utf8(r.take(text_len)?).ok()?;
        let kinds: Vec<Look> = (0..kind_count)
            .map(|_| {
                let font_size = f32::from_le_bytes(r.word()?);
                let font_weight = i32::from_le_bytes(r.word()?);
                let flags = r.take(1)?[0];
                Some(Look { font_size, font_weight, is_hyphen: flags & 1 != 0, is_generated: flags & 2 != 0 })
            })
            .collect::<Option<_>>()?;
        let looks = r.column(count)?;
        let (x, y) = (sums(r.column(count)?), sums(r.column(count)?));
        let (w, h) = (r.column(count)?, r.column(count)?);
        let mut chars = Vec::with_capacity(count);
        for ((((ch, look), (x, y)), w), h) in text.chars().zip(looks).zip(x.zip(y)).zip(w).zip(h) {
            let look = kinds.get(usize::from(look.cast_unsigned()))?;
            let [x, y, width, height] = [x, y, w, h].map(|v| f32::from(v) * step);
            chars.push(TextChar {
                ch,
                rect: PageRect::new(x, y, width, height),
                font_size: look.font_size,
                font_weight: look.font_weight,
                is_hyphen: look.is_hyphen,
                is_generated: look.is_generated,
            });
        }
        Some(if from_ocr { PageText::from_ocr_chars(chars) } else { PageText::from_chars(chars) })
    }

    /// For a file: the length without compression, and the bytes.
    pub fn parts(&self) -> (u32, &[u8]) {
        (self.full, &self.bytes)
    }

    pub fn from_parts(full: u32, bytes: &[u8]) -> Option<Self> {
        (full as usize <= MOST * 16).then(|| Self { full, bytes: bytes.into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_comes_back_as_it_was() {
        let mut chars: Vec<TextChar> = "Zürich – ﬁne\u{2}\nx"
            .chars()
            .enumerate()
            .map(|(i, ch)| TextChar::simple(ch, PageRect::new(i as f32 * 7.3 - 5.0, 780.25, 6.1, 11.7)))
            .collect();
        chars[2].font_weight = 700;
        chars[5].is_hyphen = true;
        chars[7].rect.width = 0.001;
        chars[8].rect = PageRect::new(0.0, 0.0, 0.0, 0.0);
        let page = PageText::from_ocr_chars(chars);
        let back = PackedPage::new(&page).open();
        assert_eq!(back.full_text, page.full_text);
        assert!(back.from_ocr);
        for (a, b) in back.chars.iter().zip(&page.chars) {
            assert_eq!((a.ch, a.font_size, a.font_weight, a.is_hyphen), (b.ch, b.font_size, b.font_weight, b.is_hyphen));
            for (a, b) in [(a.rect.x, b.rect.x), (a.rect.y, b.rect.y), (a.rect.width, b.rect.width), (a.rect.height, b.rect.height)] {
                assert!((a - b).abs() < 0.03, "{a} {b}");
                assert_eq!(a > 0.0, b > 0.0);
            }
        }
        assert!(PackedPage::new(&PageText::default()).open().is_empty());
    }

    #[test]
    fn it_takes_little_room_and_damage_does_no_harm() {
        let line = "The quick brown fox jumps over the lazy dog and goes on. ";
        let at = |i: usize| PageRect::new((i % 90) as f32 * 5.31, (i / 90) as f32 * 12.0, 5.0, 10.0);
        let chars: Vec<_> = line.repeat(80).chars().enumerate().map(|(i, c)| TextChar::simple(c, at(i))).collect();
        let page = PageText::from_chars(chars);
        let packed = PackedPage::new(&page);
        let (full, bytes) = packed.parts();
        assert!(bytes.len() * 4 < full as usize, "{} of {full}", bytes.len());
        assert_eq!(PackedPage::from_parts(full, bytes).unwrap().open().full_text, page.full_text);
        for i in (0..bytes.len()).step_by(7) {
            let mut bad = bytes.to_vec();
            bad[i] ^= 0x55;
            let _ = PackedPage::from_parts(full, &bad).unwrap().open();
        }
        for n in [0, 1, 20, bytes.len() / 2] {
            assert!(PackedPage::from_parts(full, &bytes[..n]).unwrap().open().is_empty());
            assert!(PackedPage::from_parts(n as u32, &bytes[..n]).unwrap().open().is_empty());
        }
    }
}
