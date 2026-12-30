//! Brochures and other designs: pages with text, pictures, shapes and buttons on them.
//! Everything is in points from the top left of the page.

use serde_json::{Value, json};

use crate::control::{ControlAction, web_address};
use crate::design_table::Table;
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
    Text { text: String, size: f64, heading: bool, align: TextAlign, tone: Tone, list: bool, spacing: f64 },
    /// A file in the design's folder, or one of the drawings that stand in for a picture.
    /// It fills its frame. `zoom` makes it larger still, and `focus` is what of it is shown:
    /// from the left and top at 0 to the right and bottom at 1.
    Picture { file: Option<String>, sample: u8, zoom: f64, focus: [f64; 2] },
    Shape { tone: Tone, round: bool },
    Button { title: String, tone: Tone, action: ControlAction },
    /// The headings of the other pages, each leading there. As tall as it has to be.
    Contents { size: f64, tone: Tone },
    /// A QR code. As tall as it is wide.
    Code { address: String },
    /// As tall as its rows need.
    Table(Table),
}

impl Part {
    /// A picture as large as it has to be, with its middle in the middle.
    pub fn picture(file: Option<String>, sample: u8) -> Self {
        Self::Picture { file, sample, zoom: 1.0, focus: [0.5; 2] }
    }

    pub fn text(text: impl Into<String>, size: f64, heading: bool, tone: Tone) -> Self {
        Self::Text { text: text.into(), size, heading, align: TextAlign::Left, tone, list: false, spacing: 1.0 }
    }
}

/// Colors and fonts that the user chose, for every design.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Brand {
    pub colors: Option<[[u8; 3]; 4]>,
    /// The families for headings and for text.
    pub fonts: Option<[String; 2]>,
}

impl Brand {
    fn value(&self) -> Value {
        json!({"colors": self.colors, "fonts": self.fonts})
    }

    fn of(v: &Value) -> Self {
        let color = |v: &Value| {
            let part = |i: usize| v[i].as_u64().and_then(|c| u8::try_from(c).ok());
            Some([part(0)?, part(1)?, part(2)?])
        };
        let c = &v["colors"];
        let colors = (|| Some([color(&c[0])?, color(&c[1])?, color(&c[2])?, color(&c[3])?]))();
        let family = |i: usize| v["fonts"][i].as_str().map(String::from);
        Self { colors, fonts: family(0).zip(family(1)).map(|(a, b)| [a, b]) }
    }

    pub fn to_json(&self) -> String {
        self.value().to_string()
    }

    pub fn from_json(text: &str) -> Self {
        serde_json::from_str(text).map(|v| Self::of(&v)).unwrap_or_default()
    }
}

/// Which font to use.
#[derive(Debug, PartialEq)]
pub enum FontChoice<'a> {
    /// One particular font.
    Font(&'static str),
    /// One of a family, by its weight.
    Family(&'a str),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub part: Part,
    /// How round the corners are.
    pub corner: f64,
    pub opacity: f64,
    /// Stays where it is.
    pub locked: bool,
    /// Shows on the pages after its own as well, behind what they have.
    pub repeat: bool,
    /// Those of a page with the same number belong together. 0 is none.
    pub group: u32,
}

/// The place that some items take together: left, top, right and bottom.
pub fn bounds<'a>(items: impl IntoIterator<Item = &'a Item>) -> Option<[f64; 4]> {
    items.into_iter().map(|i| [i.x, i.y, i.x + i.w, i.y + i.h]).reduce(|a, b| {
        [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
    })
}

/// How two colors differ in brightness, from 1 to 21, as the rules for readable text have it.
pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let light = |c: [u8; 3]| {
        let [r, g, b] = c.map(|c| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        });
        r * 0.2126 + g * 0.7152 + b * 0.0722 + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

/// The dark squares of a QR code, row by row. Nothing if there is too much to say.
pub fn qr_code(text: &str) -> Option<Vec<Vec<bool>>> {
    let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    Some((0..code.size()).map(|y| (0..code.size()).map(|x| code.get_module(x, y)).collect()).collect())
}

impl Item {
    pub fn new(x: f64, y: f64, w: f64, h: f64, part: Part) -> Self {
        Self { x, y, w, h, part, corner: 0.0, opacity: 1.0, locked: false, repeat: false, group: 0 }
    }

    pub fn contains(&self, x: f64, y: f64, reach: f64) -> bool {
        // Something thin still needs room to be clicked.
        let (rx, ry) = ((reach - self.w * 0.5).max(0.0), (reach - self.h * 0.5).max(0.0));
        x >= self.x - rx && x <= self.x + self.w + rx && y >= self.y - ry && y <= self.y + self.h + ry
    }

    pub fn tone_mut(&mut self) -> Option<&mut Tone> {
        match &mut self.part {
            Part::Text { tone, .. }
            | Part::Shape { tone, .. }
            | Part::Button { tone, .. }
            | Part::Contents { tone, .. } => Some(tone),
            Part::Table(t) => t.header.then_some(&mut t.tone),
            Part::Picture { .. } | Part::Code { .. } => None,
        }
    }

    /// Its height follows from what is in it.
    pub fn has_own_height(&self) -> bool {
        matches!(self.part, Part::Text { .. } | Part::Contents { .. } | Part::Code { .. } | Part::Table(_))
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
    /// Where the paper is folded, from the left of the outside. See `folds_on`.
    pub folds: Vec<f64>,
    /// One of `PALETTES`, or the one after them for the design's own colors.
    pub palette: usize,
    /// One of `FONTS`, or the one after them for the design's own fonts.
    pub fonts: usize,
    pub own: Brand,
    pub numbers: bool,
    /// The first page is mostly a cover.
    pub number_first: bool,
    pub pages: Vec<Sheet>,
}

const MM: f64 = 72.0 / 25.4;
/// The middle of a page number is this far from the bottom.
pub const NUMBER_UP: f64 = 30.0;
/// How far a picture can be enlarged in its frame.
pub const LARGEST_ZOOM: f64 = 4.0;
/// Nothing sensible is larger than this, and PDFs cannot be.
const LARGEST: f64 = 14_400.0;

impl Design {
    pub fn color(&self, tone: Tone) -> [u8; 3] {
        let own = self.own.colors.as_ref().filter(|_| self.palette >= PALETTES.len());
        let colors = own.unwrap_or(&PALETTES[self.palette.min(PALETTES.len() - 1)].colors);
        colors.get(tone as usize).copied().unwrap_or([255; 3])
    }

    /// A color that can be read on `tone`.
    pub fn ink_on(&self, tone: Tone) -> [u8; 3] {
        let [r, g, b] = self.color(tone).map(f64::from);
        if r * 0.3 + g * 0.59 + b * 0.11 > 140.0 { self.color(Tone::Dark) } else { [255; 3] }
    }

    pub fn font(&self, heading: bool) -> FontChoice<'_> {
        if let Some([head, body]) = self.own.fonts.as_ref().filter(|_| self.fonts >= FONTS.len()) {
            return FontChoice::Family(if heading { head } else { body });
        }
        let pair = &FONTS[self.fonts.min(FONTS.len() - 1)];
        FontChoice::Font(if heading { pair.heading } else { pair.body })
    }

    /// The largest heading on a page, and the first of those.
    pub fn page_title(&self, page: usize) -> Option<String> {
        let mut best: Option<(f64, f64, &str)> = None;
        for item in &self.pages[page].items {
            if let Part::Text { text, size, heading: true, .. } = &item.part
                && !text.trim().is_empty()
                && best.is_none_or(|(s, y, _)| *size > s || (*size == s && item.y < y))
            {
                best = Some((*size, item.y, text));
            }
        }
        best.map(|b| b.2.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    /// What a list of contents on `page` says. The cover does not need to be found.
    pub fn contents(&self, page: usize) -> Vec<(usize, String)> {
        let others = (0..self.pages.len()).filter(|&p| p != page && (p > 0 || page == 0));
        others.filter_map(|p| Some((p, self.page_title(p)?))).collect()
    }

    pub fn has_contents(&self) -> bool {
        self.pages.iter().flat_map(|p| &p.items).any(|i| matches!(i.part, Part::Contents { .. }))
    }

    /// Put a page with the contents after the first one. Gives where it is.
    pub fn add_contents(&mut self) -> usize {
        let (x, w) = (self.width * 0.114, self.width * 0.772);
        let items = vec![
            Item::new(x, self.height * 0.094, w, 30.0, Part::text("Contents", 28.0, true, Tone::Dark)),
            Item::new(x, self.height * 0.19, w, 24.0, Part::Contents { size: 13.0, tone: Tone::Dark }),
        ];
        let at = 1.min(self.pages.len());
        self.insert_page(at, Sheet { name: String::new(), items });
        at
    }

    /// The number to print on a page, and a color that can be read there.
    pub fn number_on(&self, page: usize) -> Option<(usize, [u8; 3])> {
        if !self.numbers || !self.folds.is_empty() || (page == 0 && !self.number_first) {
            return None;
        }
        let (x, y) = (self.width * 0.5, self.height - NUMBER_UP);
        let shown: Vec<_> = self.shown(page).map(|s| s.1).collect();
        let under = shown.iter().rev().filter(|i| i.contains(x, y, 0.0)).find_map(|i| match i.part {
            Part::Shape { tone, .. } => Some(self.ink_on(tone)),
            Part::Picture { .. } => Some([255; 3]),
            _ => None,
        });
        Some((page + 1, under.unwrap_or_else(|| self.ink_on(Tone::White))))
    }

    /// `item` as it has to be drawn if the paper is cut after printing: what ends at the edge
    /// goes on `by` beyond it, because the cut is never exact.
    pub fn bled(&self, item: &Item, by: f64) -> Item {
        let mut i = item.clone();
        if by > 0.0 && i.corner == 0.0 && matches!(i.part, Part::Shape { round: false, .. } | Part::Picture { .. }) {
            let (right, bottom) = (i.x + i.w, i.y + i.h);
            let left = if i.x <= 0.5 { i.x.min(0.0) - by } else { i.x };
            let top = if i.y <= 0.5 { i.y.min(0.0) - by } else { i.y };
            let right = if right >= self.width - 0.5 { right.max(self.width) + by } else { right };
            let bottom = if bottom >= self.height - 0.5 { bottom.max(self.height) + by } else { bottom };
            (i.x, i.y, i.w, i.h) = (left, top, right - left, bottom - top);
        }
        i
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
    pub fn guides(&self, page: usize, skip: &[usize]) -> [Vec<f64>; 2] {
        let mut xs = vec![0.0, self.width * 0.5, self.width];
        let mut ys = vec![0.0, self.height * 0.5, self.height];
        if !self.folds.is_empty() {
            let folds = self.folds_on(page);
            let mut edges = vec![0.0];
            edges.extend(&folds);
            edges.push(self.width);
            xs.extend(edges.windows(2).map(|e| (e[0] + e[1]) * 0.5));
            xs.extend(&folds);
        }
        for (_, item) in self.pages[page].items.iter().enumerate().filter(|(i, _)| !skip.contains(i)) {
            xs.extend([item.x, item.x + item.w * 0.5, item.x + item.w]);
            ys.extend([item.y, item.y + item.h * 0.5, item.y + item.h]);
        }
        [xs, ys]
    }

    /// Where a page is folded. The back of a sheet has its folds the other way around.
    pub fn folds_on(&self, page: usize) -> Vec<f64> {
        if page.is_multiple_of(2) { self.folds.clone() } else { self.folds.iter().rev().map(|f| self.width - f).collect() }
    }

    /// What is seen on a page from the back to the front, with its place if it is the page's own.
    pub fn shown(&self, page: usize) -> impl Iterator<Item = (Option<usize>, &Item)> {
        let before = self.pages[..page].iter().flat_map(|p| &p.items).filter(|i| i.repeat);
        let own = self.pages[page].items.iter().enumerate();
        before.map(|i| (None, i)).chain(own.map(|(n, i)| (Some(n), i)))
    }

    /// The items that belong together with `item`, or only itself.
    pub fn group_of(&self, page: usize, item: usize) -> Vec<usize> {
        let items = &self.pages[page].items;
        match items[item].group {
            0 => vec![item],
            g => (0..items.len()).filter(|&i| items[i].group == g).collect(),
        }
    }

    fn new_group(&self, page: usize) -> u32 {
        self.pages[page].items.iter().map(|i| i.group).max().unwrap_or(0).saturating_add(1)
    }

    /// Make some items belong together, or no longer.
    pub fn group(&mut self, page: usize, items: &[usize], together: bool) {
        let group = if together { self.new_group(page) } else { 0 };
        items.iter().for_each(|&i| self.pages[page].items[i].group = group);
    }

    /// Put copies on a page, in groups of their own. Gives where they are.
    pub fn add_items(&mut self, page: usize, mut items: Vec<Item>) -> Vec<usize> {
        let first = self.new_group(page);
        let mut groups = Vec::new();
        for item in items.iter_mut().filter(|i| i.group > 0) {
            let at = groups.iter().position(|g| *g == item.group).unwrap_or_else(|| {
                groups.push(item.group);
                groups.len() - 1
            });
            item.group = first.saturating_add(at as u32);
        }
        let all = &mut self.pages[page].items;
        let start = all.len();
        all.append(&mut items);
        (start..all.len()).collect()
    }

    /// What of `items` moves as one: groups, unless there is only one group.
    fn units(&self, page: usize, items: &[usize]) -> Vec<Vec<usize>> {
        let mut units: Vec<Vec<usize>> = Vec::new();
        for &i in items {
            let group = self.pages[page].items[i].group;
            match units.iter_mut().find(|u| group > 0 && self.pages[page].items[u[0]].group == group) {
                Some(unit) => unit.push(i),
                None => units.push(vec![i]),
            }
        }
        if units.len() == 1 { items.iter().map(|i| vec![*i]).collect() } else { units }
    }

    fn unit_bounds(&self, page: usize, unit: &[usize]) -> [f64; 4] {
        bounds(unit.iter().map(|i| &self.pages[page].items[*i])).unwrap_or_default()
    }

    fn shift(&mut self, page: usize, unit: &[usize], down: bool, by: f64) {
        for &i in unit {
            let item = &mut self.pages[page].items[i];
            if !item.locked {
                *(if down { &mut item.y } else { &mut item.x }) += by;
            }
        }
    }

    /// Line items up: `to` is 0 for left or top, 0.5 for the middle and 1 for right or bottom.
    pub fn align(&mut self, page: usize, items: &[usize], down: bool, to: f64) {
        let all = self.unit_bounds(page, items);
        let axis = usize::from(down);
        let line = |b: [f64; 4]| b[axis] + (b[axis + 2] - b[axis]) * to;
        for unit in self.units(page, items) {
            let by = line(all) - line(self.unit_bounds(page, &unit));
            self.shift(page, &unit, down, by);
        }
    }

    /// Make the gaps between items the same. The first and the last stay.
    pub fn space_out(&mut self, page: usize, items: &[usize], down: bool) {
        let axis = usize::from(down);
        let mut units: Vec<_> =
            self.units(page, items).into_iter().map(|u| (self.unit_bounds(page, &u), u)).collect();
        if units.len() < 3 {
            return;
        }
        units.sort_by(|a, b| (a.0[axis] + a.0[axis + 2]).total_cmp(&(b.0[axis] + b.0[axis + 2])));
        let room = units[units.len() - 1].0[axis + 2] - units[0].0[axis];
        let taken: f64 = units.iter().map(|(b, _)| b[axis + 2] - b[axis]).sum();
        let gap = (room - taken) / (units.len() - 1) as f64;
        let mut at = units[0].0[axis];
        for (b, unit) in units {
            self.shift(page, &unit, down, at - b[axis]);
            at += b[axis + 2] - b[axis] + gap;
        }
    }

    /// The texts of the whole design that look the same as this one.
    pub fn alike(&self, page: usize, item: usize) -> Vec<(usize, usize)> {
        let look = |i: &Item| match i.part {
            Part::Text { size, heading, align, tone, list, spacing, .. } => {
                Some((size, heading, align, tone, list, spacing))
            }
            _ => None,
        };
        let Some(this) = look(&self.pages[page].items[item]) else { return Vec::new() };
        let all = self.pages.iter().enumerate().flat_map(|(p, s)| s.items.iter().enumerate().map(move |(i, x)| (p, i, x)));
        all.filter(|(_, _, x)| look(x) == Some(this)).map(|(p, i, _)| (p, i)).collect()
    }

    /// Another page like `page`, right after it.
    pub fn duplicate_page(&mut self, page: usize) {
        let mut copy = self.pages[page].clone();
        // These show up there already.
        copy.items.retain(|i| !i.repeat);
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
                Part::Text { text, size, heading, align, tone, list, spacing } => {
                    json!({"text": text, "size": size, "heading": heading, "align": *align as u8, "tone": *tone as u8, "list": list, "spacing": spacing})
                }
                Part::Picture { file, sample, zoom, focus } => {
                    json!({"picture": file, "sample": sample, "zoom": (short(*zoom)), "focus": (focus.map(short))})
                }
                Part::Code { address } => json!({"code": address}),
                Part::Table(t) => t.value(),
                Part::Shape { tone, round } => json!({"shape": round, "tone": *tone as u8}),
                Part::Contents { size, tone } => json!({"contents": size, "tone": *tone as u8}),
                Part::Button { title, tone, action } => {
                    let (page, web) = match action {
                        ControlAction::Page(p) => (Some(p.0), None),
                        ControlAction::Web(a) => (None, Some(a)),
                        _ => (None, None),
                    };
                    json!({"button": title, "tone": *tone as u8, "page": page, "web": web})
                }
            };
            json!({
                "at": ([i.x, i.y, i.w, i.h].map(short)), "part": part, "corner": (short(i.corner)),
                "opacity": (short(i.opacity)), "locked": i.locked, "repeat": i.repeat, "group": i.group,
            })
        };
        let pages: Vec<_> = self
            .pages
            .iter()
            .map(|p| json!({"name": p.name, "items": p.items.iter().map(item).collect::<Vec<_>>()}))
            .collect();
        json!({
            "version": 1, "title": self.title, "layout": self.layout, "size": ([self.width, self.height].map(short)),
            "folds": self.folds.iter().copied().map(short).collect::<Vec<_>>(), "palette": self.palette, "fonts": self.fonts, "pages": pages,
            "own": (self.own.value()), "numbers": self.numbers, "number_first": self.number_first,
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
                    list: p["list"].as_bool().unwrap_or(false),
                    spacing: number(&p["spacing"]).unwrap_or(1.0).clamp(0.5, 3.0),
                }
            } else if let Some(table) = Table::of(p) {
                Part::Table(table)
            } else if let Some(address) = p["code"].as_str() {
                Part::Code { address: web_address(address).unwrap_or_default() }
            } else if let Some(title) = p["button"].as_str() {
                let web = p["web"].as_str().and_then(web_address).map(ControlAction::Web);
                let page = p["page"].as_u64().map(|p| ControlAction::Page(PageIndex::new(p as u32)));
                Part::Button { title: title.into(), tone: tone(p), action: web.or(page).unwrap_or(ControlAction::None) }
            } else if let Some(size) = number(&p["contents"]) {
                Part::Contents { size: size.clamp(4.0, 400.0), tone: tone(p) }
            } else if let Some(round) = p["shape"].as_bool() {
                Part::Shape { tone: tone(p), round }
            } else {
                // Only a name: the file is always in the design's own folder.
                let file = p["picture"].as_str().filter(|f| !f.contains('/') && !f.starts_with('.'));
                let focus = [0, 1].map(|i| number(&p["focus"][i]).unwrap_or(0.5).clamp(0.0, 1.0));
                let zoom = number(&p["zoom"]).unwrap_or(1.0).clamp(1.0, LARGEST_ZOOM);
                Part::Picture { file: file.map(Into::into), sample: p["sample"].as_u64()? as u8, zoom, focus }
            };
            let mut item = Item::new(number(&at[0])?, number(&at[1])?, side(&at[2])?, number(&at[3])?.max(0.1), part);
            item.corner = number(&v["corner"]).unwrap_or(0.0).max(0.0);
            item.opacity = number(&v["opacity"]).unwrap_or(1.0).clamp(0.05, 1.0);
            item.locked = v["locked"].as_bool().unwrap_or(false);
            item.repeat = v["repeat"].as_bool().unwrap_or(false);
            item.group = v["group"].as_u64().and_then(|g| u32::try_from(g).ok()).unwrap_or(0);
            Some(item)
        };
        let pages: Vec<_> = v["pages"]
            .as_array()?
            .iter()
            .map(|p| Sheet {
                name: p["name"].as_str().unwrap_or_default().into(),
                items: p["items"].as_array().map(|i| i.iter().filter_map(item).collect()).unwrap_or_default(),
            })
            .collect();
        let own = Brand::of(&v["own"]);
        (!pages.is_empty()).then_some(Self {
            title: v["title"].as_str()?.into(),
            layout: v["layout"].as_str().unwrap_or_default().into(),
            width: side(&v["size"][0])?,
            height: side(&v["size"][1])?,
            folds: v["folds"].as_array()?.iter().filter_map(number).collect(),
            palette: index(&v["palette"], PALETTES.len() + usize::from(own.colors.is_some())),
            fonts: index(&v["fonts"], FONTS.len() + usize::from(own.fonts.is_some())),
            own,
            numbers: v["numbers"].as_bool().unwrap_or(false),
            number_first: v["number_first"].as_bool().unwrap_or(false),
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
    Item::new(x, y, w, h, part)
}

fn shape(x: f64, y: f64, w: f64, h: f64, tone: Tone) -> Item {
    at(x, y, w, h, Part::Shape { tone, round: false })
}

fn picture(x: f64, y: f64, w: f64, h: f64, sample: u8) -> Item {
    at(x, y, w, h, Part::picture(None, sample))
}

fn body(x: f64, y: f64, w: f64, text: &str, size: f64, tone: Tone) -> Item {
    at(x, y, w, 8.0, Part::text(text, size, false, tone))
}

fn head(x: f64, y: f64, w: f64, text: &str, size: f64, tone: Tone) -> Item {
    at(x, y, w, 8.0, Part::text(text, size, true, tone))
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
            own: Brand::default(),
            numbers: false,
            number_first: false,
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
        // The panel that is folded in is a little narrower, or it would not lie flat.
        make("Tri-fold", "Folds into six panels", (297.0, 210.0), &[97.0, 197.0], vec![
            ("Outside", vec![
                shape(0.0, 0.0, 97.0, 210.0, Light),
                head(12.0, 20.0, 73.0, "Before you come", 20.0, Dark),
                body(12.0, 34.0, 73.0, "Wear something you can swim in and bring a towel. We have jackets, paddles and dry bags for everyone.\n\nTours run in light rain. If the wind is too strong we call you by eight that morning.", 10.5, Dark),
                picture(12.0, 112.0, 73.0, 78.0, 2),
                centered(head(109.5, 132.0, 75.0, "Find us", 14.0, Main)),
                centered(body(109.5, 142.0, 75.0, "Boathouse 4, Old Quay\nOpen daily, April to October", 10.5, Dark)),
                button(123.5, 170.0, 47.0, "Book a tour"),
                picture(197.0, 0.0, 100.0, 138.0, 0),
                shape(197.0, 138.0, 100.0, 72.0, Dark),
                head(209.0, 149.0, 78.0, "See the coast from the water", 23.0, White),
                body(209.0, 178.0, 78.0, "Guided kayak tours", 11.0, Accent),
            ]),
            ("Inside", vec![
                head(12.0, 18.0, 176.0, "Three ways out of the harbour", 25.0, Dark),
                picture(12.0, 36.0, 176.0, 80.0, 1),
                head(12.0, 124.0, 76.0, "The short loop", 14.0, Main),
                body(12.0, 134.0, 76.0, "Ninety minutes around the breakwater. Flat water all the way, so it suits a first time in a kayak.", 10.5, Dark),
                head(112.0, 124.0, 76.0, "The seal rocks", 14.0, Main),
                body(112.0, 134.0, 76.0, "Half a day along the cliffs, with a stop on the shingle beach for tea before the paddle home.", 10.5, Dark),
                shape(200.0, 0.0, 97.0, 210.0, Main),
                head(211.0, 18.0, 75.0, "Evening paddle", 22.0, White),
                body(211.0, 32.0, 75.0, "Leave at sunset and come back under the harbour lights. Small groups, and always two guides.", 10.5, White),
                picture(211.0, 78.0, 75.0, 75.0, 0),
                button(211.0, 172.0, 50.0, "See the dates"),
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
        assert_eq!(part(r#"{"picture":"../a.png","sample":0}"#), Part::picture(None, 0));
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
        assert!((us.width - 792.0).abs() < 0.01 && (us.folds[0] - 258.667).abs() < 0.01);
    }

    #[test]
    fn things_snap_to_the_nearest_line() {
        assert_eq!(snap(&[0.0, 50.0], &[48.0, 90.0], 3.0), Some((2.0, 50.0)));
        assert_eq!(snap(&[0.0, 50.0], &[40.0], 3.0), None);
        let d = &layouts(false)[0].0;
        let [xs, _] = d.guides(0, &[0]);
        assert!(xs.iter().any(|x| (x - d.folds[0] * 0.5).abs() < 0.01), "the middle of a panel");
    }

    #[test]
    fn a_brand_stays_with_the_design() {
        let mut d = layouts(false).remove(1).0;
        d.own = Brand {
            colors: Some([[1, 2, 3], [4, 5, 6], [7, 8, 9], [250, 250, 250]]),
            fonts: Some(["Georgia".into(), "Verdana".into()]),
        };
        assert_eq!((d.color(Tone::Main), d.font(true)), ([31, 111, 120], FontChoice::Font("AvenirNext-Bold")));
        (d.palette, d.fonts) = (PALETTES.len(), FONTS.len());
        let kept = Design::from_json(&d.to_json()).unwrap();
        assert_eq!((kept.color(Tone::Main), kept.font(false)), ([4, 5, 6], FontChoice::Family("Verdana")));
        assert_eq!(Brand::from_json(&d.own.to_json()), d.own);
        assert_eq!(Brand::from_json("?"), Brand::default());
        // Designs from before there were any.
        let old = d.to_json().replace("\"own\"", "\"x\"");
        assert_eq!(Design::from_json(&old).unwrap().color(Tone::Main), PALETTES[4].colors[1]);
    }

    #[test]
    fn contents_and_numbers_follow_the_pages() {
        let mut d = layouts(false).remove(2).0;
        assert_eq!(d.add_contents(), 1);
        assert!(d.has_contents());
        assert_eq!(d.contents(1), [(2, "A longer summer".to_string())]);
        d.add_page();
        assert_eq!(d.contents(1).len(), 1, "a page without a heading");
        assert_eq!(d.number_on(2), None);
        d.numbers = true;
        assert_eq!((d.number_on(0), d.number_on(2).map(|n| n.0)), (None, Some(3)));
        d.number_first = true;
        assert_eq!(d.number_on(0).unwrap().1, d.ink_on(Tone::Light));
        assert_eq!(Design::from_json(&d.to_json()).unwrap().to_json(), d.to_json());
    }

    #[test]
    fn what_ends_at_the_edge_goes_beyond_it_in_print() {
        let d = layouts(false).remove(1).0;
        let picture = d.bled(&d.pages[0].items[0], 8.0);
        assert_eq!((picture.x, picture.y, picture.w), (-8.0, -8.0, d.width + 16.0));
        assert!((picture.h - d.pages[0].items[0].h - 8.0).abs() < 0.01, "only at the top");
        assert_eq!(d.bled(&d.pages[0].items[2], 8.0), d.pages[0].items[2]);
    }

    #[test]
    fn items_line_up_and_spread_out_in_groups() {
        let mut d = layouts(false).remove(5).0;
        let one = |x: f64, y: f64, w: f64| shape(x, y, w, 10.0, Tone::Main);
        d.pages[0].items = vec![one(10.0, 0.0, 20.0), one(50.0, 40.0, 10.0), one(200.0, 90.0, 30.0)];
        let xs = |d: &Design| d.pages[0].items.iter().map(|i| i.x).collect::<Vec<_>>();
        let mut spread = d.clone();
        spread.space_out(0, &[0, 1, 2], false);
        assert_eq!(xs(&spread), [10.0, 110.0, 200.0]);
        let mut right = d.clone();
        right.align(0, &[0, 1, 2], false, 1.0);
        assert_eq!(xs(&right), [210.0, 220.0, 200.0]);
        // Two of them as one.
        d.group(0, &[0, 1], true);
        assert_eq!(d.group_of(0, 1), [0, 1]);
        d.align(0, &[0, 1, 2], false, 1.0);
        assert_eq!(xs(&d), [180.0, 220.0, 200.0]);
        let copies = d.pages[0].items[..2].to_vec();
        assert_eq!(d.add_items(0, copies), [3, 4]);
        assert_eq!((d.group_of(0, 3), d.group_of(0, 0)), (vec![3, 4], vec![0, 1]));
        // What is locked stays.
        d.pages[0].items[2].locked = true;
        d.align(0, &[1, 2], false, 0.0);
        assert_eq!(d.pages[0].items[2].x, 200.0);
    }

    #[test]
    fn repeated_items_show_on_later_pages_only() {
        let mut d = layouts(false).remove(2).0;
        d.add_page();
        d.pages[1].items[0].repeat = true;
        let count = |d: &Design, p: usize| d.shown(p).count() - d.pages[p].items.len();
        assert_eq!((count(&d, 0), count(&d, 1), count(&d, 2)), (0, 0, 1));
        d.duplicate_page(1);
        assert_eq!((count(&d, 2), d.pages[2].items.len()), (1, d.pages[1].items.len() - 1));
        assert_eq!(Design::from_json(&d.to_json()).unwrap().to_json(), d.to_json());
    }

    #[test]
    fn both_sides_fold_in_the_same_places() {
        let d = &layouts(false)[0].0;
        let (out, back) = (d.folds_on(0), d.folds_on(1));
        let flap = d.width - back[1];
        assert!((flap - out[0]).abs() < 0.001);
        assert!((out[1] - out[0] - flap - 3.0 * MM).abs() < 0.01, "narrower than the others");
    }

    #[test]
    fn codes_are_square_and_have_their_corners() {
        let code = qr_code("https://oxie.dev").unwrap();
        assert!(code.iter().all(|row| row.len() == code.len()));
        let n = code.len();
        assert!(code[0][..7].iter().all(|m| *m) && code[0][n - 7..].iter().all(|m| *m) && code[n - 1][..7].iter().all(|m| *m));
        assert_eq!(qr_code(&"x".repeat(5000)), None);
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
