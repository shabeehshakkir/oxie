//! Brochures and other designs: pages with text, pictures, shapes and buttons on them.
//! Everything is in points from the top left of the page.

use serde_json::{Value, json};

use crate::control::{ControlAction, web_address};
use crate::document::PageIndex;

/// Dark, main, accent and light. White is always there as well.
pub struct Palette {
    pub name: &'static str,
    pub colors: [[u8; 3]; 4],
}

pub const PALETTES: [Palette; 5] = [
    Palette { name: "Harbour", colors: [[18, 52, 59], [31, 111, 120], [242, 182, 50], [230, 240, 239]] },
    Palette { name: "Plum", colors: [[47, 27, 61], [122, 62, 142], [255, 138, 92], [243, 235, 246]] },
    Palette { name: "Meadow", colors: [[30, 58, 36], [63, 125, 74], [244, 211, 94], [234, 243, 230]] },
    Palette { name: "Signal", colors: [[22, 24, 29], [215, 38, 61], [255, 193, 69], [240, 240, 242]] },
    Palette { name: "Slate", colors: [[31, 42, 60], [61, 90, 152], [127, 209, 199], [233, 238, 247]] },
];

/// Fonts that every Mac has: a name for people, one for headings and one for text.
pub struct FontPair {
    pub name: &'static str,
    pub about: &'static str,
    pub heading: &'static str,
    pub body: &'static str,
}

pub const FONTS: [FontPair; 4] = [
    FontPair { name: "Avenir Next", about: "Clear and friendly", heading: "AvenirNext-Bold", body: "AvenirNext-Regular" },
    FontPair { name: "Futura", about: "Bold and geometric", heading: "Futura-Bold", body: "AvenirNext-Regular" },
    FontPair { name: "Didot", about: "Elegant", heading: "Didot-Bold", body: "AvenirNext-Regular" },
    FontPair { name: "Rockwell", about: "Sturdy", heading: "Rockwell-Bold", body: "HelveticaNeue" },
];

/// A color of the palette, so that another palette changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Dark,
    Main,
    Accent,
    Light,
    White,
}

impl Tone {
    pub const ALL: [Self; 5] = [Self::Dark, Self::Main, Self::Accent, Self::Light, Self::White];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

impl TextAlign {
    pub const ALL: [Self; 3] = [Self::Left, Self::Center, Self::Right];
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// As tall as its text needs.
    Text { text: String, size: f64, heading: bool, align: TextAlign, tone: Tone },
    /// A file in the design's folder, or one of the drawings that stand in for a picture.
    Picture { file: Option<String>, sample: u8 },
    Shape { tone: Tone, round: bool },
    Button { title: String, tone: Tone, action: ControlAction },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub part: Part,
}

impl Item {
    pub fn contains(&self, x: f64, y: f64, reach: f64) -> bool {
        // Something thin still needs room to be clicked.
        let (rx, ry) = ((reach - self.w * 0.5).max(0.0), (reach - self.h * 0.5).max(0.0));
        x >= self.x - rx && x <= self.x + self.w + rx && y >= self.y - ry && y <= self.y + self.h + ry
    }

    pub fn tone_mut(&mut self) -> Option<&mut Tone> {
        match &mut self.part {
            Part::Text { tone, .. } | Part::Shape { tone, .. } | Part::Button { tone, .. } => Some(tone),
            Part::Picture { .. } => None,
        }
    }

    pub fn words(&self) -> Option<&str> {
        match &self.part {
            Part::Text { text, .. } => Some(text),
            Part::Button { title, .. } => Some(title),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    pub name: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Design {
    pub title: String,
    pub layout: String,
    pub width: f64,
    pub height: f64,
    /// Where the paper is folded, from the left.
    pub folds: Vec<f64>,
    pub palette: usize,
    pub fonts: usize,
    pub pages: Vec<Sheet>,
}

const MM: f64 = 72.0 / 25.4;
/// Nothing sensible is larger than this, and PDFs cannot be.
const LARGEST: f64 = 14_400.0;

impl Design {
    pub fn color(&self, tone: Tone) -> [u8; 3] {
        let colors = &PALETTES[self.palette.min(PALETTES.len() - 1)].colors;
        colors.get(tone as usize).copied().unwrap_or([255; 3])
    }

    /// A color that can be read on `tone`.
    pub fn ink_on(&self, tone: Tone) -> [u8; 3] {
        let [r, g, b] = self.color(tone).map(f64::from);
        if r * 0.3 + g * 0.59 + b * 0.11 > 140.0 { self.color(Tone::Dark) } else { [255; 3] }
    }

    pub fn fonts(&self) -> &'static FontPair {
        &FONTS[self.fonts.min(FONTS.len() - 1)]
    }

    /// The topmost item at a point.
    pub fn item_at(&self, page: usize, x: f64, y: f64, reach: f64) -> Option<usize> {
        self.pages.get(page)?.items.iter().rposition(|i| i.contains(x, y, reach))
    }

    /// A background: large enough that it is rarely meant to be moved.
    pub fn is_backdrop(&self, item: &Item) -> bool {
        matches!(item.part, Part::Shape { .. } | Part::Picture { .. })
            && item.w * item.h > self.width * self.height * 0.25
    }

    /// Lines that something being moved lines up with: across and down.
    pub fn guides(&self, page: usize, skip: usize) -> [Vec<f64>; 2] {
        let mut xs = vec![0.0, self.width * 0.5, self.width];
        let mut ys = vec![0.0, self.height * 0.5, self.height];
        if !self.folds.is_empty() {
            let mut edges = vec![0.0];
            edges.extend(&self.folds);
            edges.push(self.width);
            xs.extend(edges.windows(2).map(|e| (e[0] + e[1]) * 0.5));
            xs.extend(&self.folds);
        }
        for (_, item) in self.pages[page].items.iter().enumerate().filter(|(i, _)| *i != skip) {
            xs.extend([item.x, item.x + item.w * 0.5, item.x + item.w]);
            ys.extend([item.y, item.y + item.h * 0.5, item.y + item.h]);
        }
        [xs, ys]
    }

    /// Another page like `page`, right after it.
    pub fn duplicate_page(&mut self, page: usize) {
        let copy = self.pages[page].clone();
        self.insert_page(page + 1, copy);
    }

    /// An empty page after the last one.
    pub fn add_page(&mut self) {
        self.insert_page(self.pages.len(), Sheet { name: String::new(), items: Vec::new() });
    }

    fn insert_page(&mut self, at: usize, sheet: Sheet) {
        self.pages.insert(at, sheet);
        self.renumber(|p| if p >= at { Some(p + 1) } else { Some(p) });
    }

    pub fn remove_page(&mut self, page: usize) {
        if self.pages.len() > 1 {
            self.pages.remove(page);
            self.renumber(|p| if p == page { None } else { Some(p - usize::from(p > page)) });
        }
    }

    pub fn swap_pages(&mut self, a: usize, b: usize) {
        self.pages.swap(a, b);
        self.renumber(|p| Some(if p == a { b } else if p == b { a } else { p }));
    }

    /// Buttons keep leading to the page that they led to.
    fn renumber(&mut self, new: impl Fn(usize) -> Option<usize>) {
        if self.folds.is_empty() {
            for (i, page) in self.pages.iter_mut().enumerate() {
                page.name = format!("Page {}", i + 1);
            }
        }
        for item in self.pages.iter_mut().flat_map(|p| &mut p.items) {
            if let Part::Button { action, .. } = &mut item.part
                && let ControlAction::Page(p) = action
            {
                let to = new(p.0 as usize);
                *action = to.map_or(ControlAction::None, |p| ControlAction::Page(PageIndex::new(p as u32)));
            }
        }
    }

    /// The names of the picture files that are used.
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.pages.iter().flat_map(|p| &p.items).filter_map(|i| match &i.part {
            Part::Picture { file, .. } => file.as_deref(),
            _ => None,
        })
    }

    pub fn to_json(&self) -> String {
        let short = |n: f64| (n * 1000.0).round() / 1000.0;
        let item = |i: &Item| {
            let part = match &i.part {
                Part::Text { text, size, heading, align, tone } => {
                    json!({"text": text, "size": size, "heading": heading, "align": *align as u8, "tone": *tone as u8})
                }
                Part::Picture { file, sample } => json!({"picture": file, "sample": sample}),
                Part::Shape { tone, round } => json!({"shape": round, "tone": *tone as u8}),
                Part::Button { title, tone, action } => {
                    let (page, web) = match action {
                        ControlAction::Page(p) => (Some(p.0), None),
                        ControlAction::Web(a) => (None, Some(a)),
                        _ => (None, None),
                    };
                    json!({"button": title, "tone": *tone as u8, "page": page, "web": web})
                }
            };
            json!({"at": ([i.x, i.y, i.w, i.h].map(short)), "part": part})
        };
        let pages: Vec<_> = self
            .pages
            .iter()
            .map(|p| json!({"name": p.name, "items": p.items.iter().map(item).collect::<Vec<_>>()}))
            .collect();
        json!({
            "version": 1, "title": self.title, "layout": self.layout, "size": ([self.width, self.height].map(short)),
            "folds": self.folds.iter().copied().map(short).collect::<Vec<_>>(), "palette": self.palette, "fonts": self.fonts, "pages": pages,
        })
        .to_string()
    }

    /// Nothing if this is not a design. Items that make no sense are left out.
    pub fn from_json(text: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(text).ok()?;
        let number = |v: &Value| v.as_f64().filter(|n| n.abs() <= LARGEST);
        let side = |v: &Value| number(v).filter(|n| *n >= 1.0);
        let index = |v: &Value, count: usize| v.as_u64().map_or(0, |i| i as usize).min(count - 1);
        let tone = |v: &Value| Tone::ALL[index(&v["tone"], Tone::ALL.len())];
        let item = |v: &Value| {
            let (at, p) = (&v["at"], &v["part"]);
            let part = if let Some(text) = p["text"].as_str() {
                Part::Text {
                    text: text.into(),
                    size: number(&p["size"])?.clamp(4.0, 400.0),
                    heading: p["heading"].as_bool()?,
                    align: TextAlign::ALL[index(&p["align"], 3)],
                    tone: tone(p),
                }
            } else if let Some(title) = p["button"].as_str() {
                let web = p["web"].as_str().and_then(web_address).map(ControlAction::Web);
                let page = p["page"].as_u64().map(|p| ControlAction::Page(PageIndex::new(p as u32)));
                Part::Button { title: title.into(), tone: tone(p), action: web.or(page).unwrap_or(ControlAction::None) }
            } else if let Some(round) = p["shape"].as_bool() {
                Part::Shape { tone: tone(p), round }
            } else {
                // Only a name: the file is always in the design's own folder.
                let file = p["picture"].as_str().filter(|f| !f.contains('/') && !f.starts_with('.'));
                Part::Picture { file: file.map(Into::into), sample: p["sample"].as_u64()? as u8 }
            };
            Some(Item { x: number(&at[0])?, y: number(&at[1])?, w: side(&at[2])?, h: number(&at[3])?.max(0.1), part })
        };
        let pages: Vec<_> = v["pages"]
            .as_array()?
            .iter()
            .map(|p| Sheet {
                name: p["name"].as_str().unwrap_or_default().into(),
                items: p["items"].as_array().map(|i| i.iter().filter_map(item).collect()).unwrap_or_default(),
            })
            .collect();
        (!pages.is_empty()).then_some(Self {
            title: v["title"].as_str()?.into(),
            layout: v["layout"].as_str().unwrap_or_default().into(),
            width: side(&v["size"][0])?,
            height: side(&v["size"][1])?,
            folds: v["folds"].as_array()?.iter().filter_map(number).collect(),
            palette: index(&v["palette"], PALETTES.len()),
            fonts: index(&v["fonts"], FONTS.len()),
            pages,
        })
    }
}

/// How far to move so that one of `edges` is on one of `lines`, and which line that is.
pub fn snap(lines: &[f64], edges: &[f64], reach: f64) -> Option<(f64, f64)> {
    lines
        .iter()
        .flat_map(|&line| edges.iter().map(move |edge| (line - edge, line)))
        .filter(|(by, _)| by.abs() <= reach)
        .min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
}

fn at(x: f64, y: f64, w: f64, h: f64, part: Part) -> Item {
    Item { x, y, w, h, part }
}

fn shape(x: f64, y: f64, w: f64, h: f64, tone: Tone) -> Item {
    at(x, y, w, h, Part::Shape { tone, round: false })
}

fn picture(x: f64, y: f64, w: f64, h: f64, sample: u8) -> Item {
    at(x, y, w, h, Part::Picture { file: None, sample })
}

fn body(x: f64, y: f64, w: f64, text: &str, size: f64, tone: Tone) -> Item {
    at(x, y, w, 8.0, Part::Text { text: text.into(), size, heading: false, align: TextAlign::Left, tone })
}

fn head(x: f64, y: f64, w: f64, text: &str, size: f64, tone: Tone) -> Item {
    at(x, y, w, 8.0, Part::Text { text: text.into(), size, heading: true, align: TextAlign::Left, tone })
}

fn button(x: f64, y: f64, w: f64, title: &str) -> Item {
    at(x, y, w, 11.0, Part::Button { title: title.into(), tone: Tone::Accent, action: ControlAction::None })
}

fn aligned(mut item: Item, to: TextAlign) -> Item {
    if let Part::Text { align, .. } = &mut item.part {
        *align = to;
    }
    item
}

fn centered(item: Item) -> Item {
    aligned(item, TextAlign::Center)
}

/// What to start from, with a line about each. For US Letter paper or else A4.
/// The heights of texts are only right after they have been measured.
pub fn layouts(letter: bool) -> Vec<(Design, &'static str)> {
    use Tone::{Accent, Dark, Light, Main, White};
    let page = (210.0, 297.0);
    let make = |name: &str, about, (w, h): (f64, f64), folds: &[f64], pages: Vec<(&str, Vec<Item>)>| {
        // Written down in millimetres of A4, and stretched to the paper.
        let (sx, sy) = match (letter && w * h > 60_000.0, w > h) {
            (false, _) => (MM, MM),
            (true, false) => (612.0 / w, 792.0 / h),
            (true, true) => (792.0 / w, 612.0 / h),
        };
        let place = |mut i: Item| {
            (i.x, i.y, i.w, i.h) = (i.x * sx, i.y * sy, i.w * sx, i.h * sy);
            i
        };
        let design = Design {
            title: if name == "Blank" { "Untitled".into() } else { format!("My {name}") },
            layout: name.into(),
            width: w * sx,
            height: h * sy,
            folds: folds.iter().map(|f| f * sx).collect(),
            palette: 0,
            fonts: 0,
            pages: pages
                .into_iter()
                .map(|(name, items)| Sheet { name: name.into(), items: items.into_iter().map(place).collect() })
                .collect(),
        };
        (design, about)
    };
    let mut prices = vec![shape(0.0, 0.0, 210.0, 62.0, Dark), head(20.0, 22.0, 170.0, "Tours and hire", 40.0, White)];
    let rows = [
        ("The short loop", "Ninety minutes", "25"),
        ("The seal rocks", "Half a day", "48"),
        ("Evening paddle", "Two hours", "35"),
        ("Single kayak", "Per hour", "12"),
        ("Double kayak", "Per hour", "18"),
    ];
    for (i, (name, time, price)) in rows.into_iter().enumerate() {
        let y = 82.0 + i as f64 * 32.0;
        prices.push(head(20.0, y, 120.0, name, 17.0, Dark));
        prices.push(body(20.0, y + 10.0, 120.0, time, 11.5, Main));
        prices.push(aligned(head(150.0, y, 40.0, price, 20.0, Main), TextAlign::Right));
        prices.push(shape(20.0, y + 22.0, 170.0, 0.4, Light));
    }
    prices.push(body(20.0, 258.0, 170.0, "Jackets and dry bags are included.", 11.5, Dark));

    vec![
        make("Tri-fold", "Folds into six panels", (297.0, 210.0), &[99.0, 198.0], vec![
            ("Outside", vec![
                shape(0.0, 0.0, 99.0, 210.0, Light),
                head(12.0, 20.0, 75.0, "Before you come", 20.0, Dark),
                body(12.0, 34.0, 75.0, "Wear something you can swim in and bring a towel. We have jackets, paddles and dry bags for everyone.\n\nTours run in light rain. If the wind is too strong we call you by eight that morning.", 10.5, Dark),
                picture(12.0, 112.0, 75.0, 78.0, 2),
                centered(head(111.0, 132.0, 75.0, "Find us", 14.0, Main)),
                centered(body(111.0, 142.0, 75.0, "Boathouse 4, Old Quay\nOpen daily, April to October", 10.5, Dark)),
                button(125.0, 170.0, 47.0, "Book a tour"),
                picture(198.0, 0.0, 99.0, 138.0, 0),
                shape(198.0, 138.0, 99.0, 72.0, Dark),
                head(209.0, 149.0, 78.0, "See the coast from the water", 23.0, White),
                body(209.0, 178.0, 78.0, "Guided kayak tours", 11.0, Accent),
            ]),
            ("Inside", vec![
                head(12.0, 18.0, 174.0, "Three ways out of the harbour", 25.0, Dark),
                picture(12.0, 36.0, 174.0, 80.0, 1),
                head(12.0, 124.0, 75.0, "The short loop", 14.0, Main),
                body(12.0, 134.0, 75.0, "Ninety minutes around the breakwater. Flat water all the way, so it suits a first time in a kayak.", 10.5, Dark),
                head(111.0, 124.0, 75.0, "The seal rocks", 14.0, Main),
                body(111.0, 134.0, 75.0, "Half a day along the cliffs, with a stop on the shingle beach for tea before the paddle home.", 10.5, Dark),
                shape(198.0, 0.0, 99.0, 210.0, Main),
                head(210.0, 18.0, 75.0, "Evening paddle", 22.0, White),
                body(210.0, 32.0, 75.0, "Leave at sunset and come back under the harbour lights. Small groups, and always two guides.", 10.5, White),
                picture(210.0, 78.0, 75.0, 75.0, 0),
                button(210.0, 172.0, 50.0, "See the dates"),
            ]),
        ]),
        make("Flyer", "One page, one message", page, &[], vec![("Page 1", vec![
            picture(0.0, 0.0, 210.0, 172.0, 0),
            shape(0.0, 172.0, 210.0, 125.0, Dark),
            head(18.0, 190.0, 174.0, "Harbour open day", 46.0, White),
            body(18.0, 218.0, 130.0, "Try a kayak, meet the guides and stay for the evening swim. No booking needed.", 14.0, White),
            head(18.0, 267.0, 110.0, "Saturday, 10 until late", 14.0, Accent),
            button(142.0, 264.0, 50.0, "Get directions"),
        ])]),
        make("Report", "Cover and text pages", page, &[], vec![
            ("Page 1", vec![
                shape(0.0, 0.0, 210.0, 297.0, Light),
                shape(0.0, 0.0, 14.0, 297.0, Main),
                head(32.0, 42.0, 150.0, "The season in review", 46.0, Dark),
                body(32.0, 88.0, 130.0, "What we learned on the water", 16.0, Main),
                picture(32.0, 150.0, 178.0, 110.0, 1),
                body(32.0, 272.0, 100.0, "Harbour Kayak Club", 11.0, Dark),
            ]),
            ("Page 2", vec![
                head(24.0, 28.0, 160.0, "A longer summer", 28.0, Dark),
                body(24.0, 50.0, 76.0, "Warm weather came early and the first tours left the quay two weeks sooner than planned.\n\nMost visitors were new to kayaking, so we added a second short loop in the mornings.\n\nThe evening paddle became the tour people told their friends about.", 13.0, Dark),
                shape(112.0, 52.0, 74.0, 50.0, Main),
                head(120.0, 60.0, 58.0, "Most visitors had never been in a kayak before.", 17.0, White),
                picture(112.0, 110.0, 74.0, 92.0, 2),
            ]),
        ]),
        make("Price List", "Names and prices in rows", page, &[], vec![("Page 1", prices)]),
        make("Invitation", "A small card", (148.0, 148.0), &[], vec![("Page 1", vec![
            shape(0.0, 0.0, 148.0, 148.0, Main),
            shape(9.0, 9.0, 130.0, 130.0, Light),
            centered(body(20.0, 34.0, 108.0, "Come and join us", 13.0, Main)),
            centered(head(20.0, 48.0, 108.0, "A supper by the harbour", 31.0, Dark)),
            centered(body(20.0, 88.0, 108.0, "Friday at seven\nBoathouse 4, Old Quay", 12.5, Dark)),
            button(51.0, 114.0, 46.0, "Reply"),
        ])]),
        make("Blank", "Start with nothing", page, &[], vec![("Page 1", Vec::new())]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn designs_are_the_same_after_being_kept() {
        for (mut design, _) in layouts(false) {
            design.palette = 2;
            if let Some(Part::Button { action, .. }) = design.pages[0].items.iter_mut().map(|i| &mut i.part).next_back() {
                *action = ControlAction::Web("https://oxie.dev".into());
            }
            // Lengths are rounded when they are kept, and only then.
            let kept = Design::from_json(&design.to_json()).unwrap();
            assert_eq!(kept.to_json(), design.to_json());
            assert_eq!(Design::from_json(&kept.to_json()).unwrap(), kept);
            assert_eq!(kept.pages.len(), design.pages.len());
        }
        assert_eq!(Design::from_json("{}"), None);
        assert_eq!(Design::from_json("nonsense"), None);
    }

    #[test]
    fn a_kept_design_cannot_reach_other_files_or_run_things() {
        let part = |p: &str| {
            let text = format!(
                r#"{{"title":"","size":[9,9],"folds":[],"pages":[{{"items":[{{"at":[0,0,5,5],"part":{p}}}]}}]}}"#
            );
            Design::from_json(&text).unwrap().pages[0].items[0].part.clone()
        };
        assert_eq!(part(r#"{"picture":"../a.png","sample":0}"#), Part::Picture { file: None, sample: 0 });
        let Part::Button { action, .. } = part(r#"{"button":"x","web":"file:///etc/passwd"}"#) else { panic!() };
        assert_eq!(action, ControlAction::None);
    }

    #[test]
    fn layouts_fit_their_paper() {
        for letter in [false, true] {
            for (d, _) in layouts(letter) {
                for i in d.pages.iter().flat_map(|p| &p.items) {
                    assert!(i.x >= 0.0 && i.x + i.w <= d.width + 0.01 && i.y + i.h <= d.height + 0.01, "{i:?}");
                }
            }
        }
        let us = &layouts(true)[0].0;
        assert!((us.width - 792.0).abs() < 0.01 && (us.folds[0] - 264.0).abs() < 0.01);
    }

    #[test]
    fn things_snap_to_the_nearest_line() {
        assert_eq!(snap(&[0.0, 50.0], &[48.0, 90.0], 3.0), Some((2.0, 50.0)));
        assert_eq!(snap(&[0.0, 50.0], &[40.0], 3.0), None);
        let d = &layouts(false)[0].0;
        let [xs, _] = d.guides(0, 0);
        assert!(xs.iter().any(|x| (x - d.width / 6.0).abs() < 0.01), "the middle of a panel");
    }

    #[test]
    fn buttons_follow_their_page() {
        let mut d = layouts(false).remove(2).0;
        let to = |p| ControlAction::Page(PageIndex::new(p));
        d.pages[0].items.push(at(0.0, 0.0, 9.0, 9.0, Part::Button { title: "x".into(), tone: Tone::Main, action: to(1) }));
        let leads = |d: &Design| match &d.pages.iter().flat_map(|p| &p.items).find(|i| matches!(i.part, Part::Button { .. })) {
            Some(Item { part: Part::Button { action, .. }, .. }) => action.clone(),
            _ => panic!(),
        };
        d.swap_pages(0, 1);
        assert_eq!(leads(&d), to(0));
        d.add_page();
        assert_eq!((leads(&d), d.pages[2].name.as_str()), (to(0), "Page 3"));
        d.remove_page(0);
        assert_eq!(leads(&d), ControlAction::None);
    }
}
