//! The text of a page in little space, for the many pages of a long PDF that nobody looks at.
//!
//! Letters are kept as text, their places as small whole numbers, and each
//! look only once. Places are exact to about a hundredth of a point.

use oxie_core::{PageRect, PageText, TextChar};

const STEPS: f32 = 32_000.0;

pub struct PackedPage {
    text: Box<str>,
    places: Box<[[i16; 4]]>,
    /// For each letter, which of `kinds` it looks like.
    looks: Box<[u16]>,
    kinds: Box<[Look]>,
    /// Points for each step of a place.
    step: f32,
    from_ocr: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Look {
    font_size: f32,
    font_weight: i32,
    is_hyphen: bool,
    is_generated: bool,
}

impl PackedPage {
    pub fn new(page: &PageText) -> Self {
        let sides = |r: PageRect| [r.x, r.y, r.width, r.height];
        let far = page.chars.iter().flat_map(|c| sides(c.rect)).filter(|v| v.is_finite()).fold(1.0_f32, |m, v| m.max(v.abs()));
        let step = far / STEPS;
        let small = |v: f32| (v / step).round() as i16;
        // What has a size at all keeps one.
        let size = |v: f32| if v > 0.0 { small(v).max(1) } else { small(v) };
        let mut kinds: Vec<Look> = Vec::new();
        let mut looks = Vec::with_capacity(page.chars.len());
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
            looks.push(at as u16);
        }
        Self {
            text: page.chars.iter().map(|c| c.ch).collect::<String>().into(),
            places: page.chars.iter().map(|c| [small(c.rect.x), small(c.rect.y), size(c.rect.width), size(c.rect.height)]).collect(),
            looks: looks.into(),
            kinds: kinds.into(),
            step,
            from_ocr: page.from_ocr,
        }
    }

    pub fn open(&self) -> PageText {
        let looks = self.looks.iter().map(|at| &self.kinds[usize::from(*at)]);
        let chars = self.text.chars().zip(self.places.iter()).zip(looks);
        let chars: Vec<TextChar> = chars
            .map(|((ch, place), look)| {
                let [x, y, width, height] = place.map(|v| f32::from(v) * self.step);
                TextChar {
                    ch,
                    rect: PageRect::new(x, y, width, height),
                    font_size: look.font_size,
                    font_weight: look.font_weight,
                    is_hyphen: look.is_hyphen,
                    is_generated: look.is_generated,
                }
            })
            .collect();
        if self.from_ocr { PageText::from_ocr_chars(chars) } else { PageText::from_chars(chars) }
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
}
