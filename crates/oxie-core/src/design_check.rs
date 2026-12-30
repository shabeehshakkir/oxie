//! Looks for what print shops send back, and for what was forgotten.

use crate::control::ControlAction;
use crate::design::{Design, Item, Part, Tone, contrast, layouts};

/// Cutting and folding are off by a little, so words stay this far away: 3 mm.
const SAFE: f64 = 3.0 * 72.0 / 25.4;
/// Fewer dots per inch than this look blurry on paper.
const SHARP: f64 = 200.0;
/// Smaller codes are hard to scan: 2 cm.
const LEAST_CODE: f64 = 20.0 * 72.0 / 25.4;
/// Large words need at least this much contrast.
const READABLE: f64 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    SamplePicture,
    SampleText,
    Blurry,
    NearEdge,
    HardToRead,
    DeadButton,
    EmptyCode,
    SmallCode,
}

impl Problem {
    const ALL: [Self; 8] = [
        Self::SamplePicture,
        Self::SampleText,
        Self::Blurry,
        Self::NearEdge,
        Self::HardToRead,
        Self::DeadButton,
        Self::EmptyCode,
        Self::SmallCode,
    ];

    /// In a few words, for `count` of them.
    pub fn title(self, count: usize) -> String {
        let (one, many) = match self {
            Self::SamplePicture => ("sample picture", "sample pictures"),
            Self::SampleText => ("sample text", "sample texts"),
            Self::Blurry => ("picture may print blurry", "pictures may print blurry"),
            Self::NearEdge => ("text near an edge or fold", "texts near an edge or fold"),
            Self::HardToRead => ("text is hard to read", "texts are hard to read"),
            Self::DeadButton => ("button does nothing", "buttons do nothing"),
            Self::EmptyCode => ("QR code has no address", "QR codes have no address"),
            Self::SmallCode => ("QR code is small to scan", "QR codes are small to scan"),
        };
        format!("{count} {}", if count == 1 { one } else { many })
    }

    pub fn advice(self) -> &'static str {
        match self {
            Self::SamplePicture => "Drop your own picture on it, or delete it.",
            Self::SampleText => "Double-click it and type your own.",
            Self::Blurry => "Make it smaller, or use a picture with more pixels.",
            Self::NearEdge => "Keep words 3 mm away from where the paper is cut or folded.",
            Self::HardToRead => "Choose a color that differs more from what is behind it.",
            Self::DeadButton => "Choose where it leads.",
            Self::EmptyCode => "Type the address that it leads to.",
            Self::SmallCode => "Make it at least 2 cm wide.",
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Finding {
    pub problem: Problem,
    /// Pages and items.
    pub places: Vec<(usize, usize)>,
}

/// What to look at before a design goes out. `pixels` tells how large a picture file is.
pub fn check(design: &Design, pixels: impl Fn(&str) -> Option<(f64, f64)>) -> Vec<Finding> {
    // These could be anyone's.
    let common = ["Find us", "Come and join us"];
    let samples: Vec<String> = layouts(false)
        .into_iter()
        .filter(|(d, _)| d.layout == design.layout)
        .flat_map(|(d, _)| d.pages)
        .flat_map(|p| p.items)
        .filter_map(|i| if let Part::Text { text, .. } = i.part { Some(text) } else { None })
        .filter(|t| !common.contains(&t.as_str()))
        .collect();
    let mut found: Vec<(Problem, (usize, usize))> = Vec::new();
    for (p, page) in design.pages.iter().enumerate() {
        for (i, item) in page.items.iter().enumerate() {
            let mut add = |problem| found.push((problem, (p, i)));
            match &item.part {
                Part::Picture { file: None, .. } => add(Problem::SamplePicture),
                Part::Picture { file: Some(file), zoom, .. } => {
                    if pixels(file).is_some_and(|(w, h)| sharpness(item, *zoom, w, h) < SHARP) {
                        add(Problem::Blurry);
                    }
                }
                Part::Text { text, tone, .. } => {
                    if samples.contains(text) {
                        add(Problem::SampleText);
                    }
                    if is_near_edge(design, p, item) {
                        add(Problem::NearEdge);
                    }
                    if behind(design, p, i).is_some_and(|b| contrast(design.color(*tone), b) < READABLE) {
                        add(Problem::HardToRead);
                    }
                }
                Part::Table(_) => {
                    if is_near_edge(design, p, item) {
                        add(Problem::NearEdge);
                    }
                    if behind(design, p, i).is_some_and(|b| contrast(design.color(Tone::Dark), b) < READABLE) {
                        add(Problem::HardToRead);
                    }
                }
                Part::Button { action: ControlAction::None, .. } => add(Problem::DeadButton),
                Part::Code { address } if address.is_empty() => add(Problem::EmptyCode),
                Part::Code { .. } if item.w < LEAST_CODE - 0.01 => add(Problem::SmallCode),
                _ => {}
            }
        }
    }
    Problem::ALL
        .into_iter()
        .map(|problem| Finding { problem, places: found.iter().filter(|f| f.0 == problem).map(|f| f.1).collect() })
        .filter(|f| !f.places.is_empty())
        .collect()
}

/// Dots per inch of a picture that fills its frame.
fn sharpness(item: &Item, zoom: f64, w: f64, h: f64) -> f64 {
    72.0 / ((item.w / w).max(item.h / h) * zoom)
}

fn is_near_edge(design: &Design, page: usize, item: &Item) -> bool {
    let (right, bottom) = (item.x + item.w, item.y + item.h);
    // Rounded, as something put exactly there is fine.
    let near = |gap: f64| gap < SAFE - 0.05;
    let edge = near(item.x) || near(item.y) || near(design.width - right) || near(design.height - bottom);
    // A headline may well run across a fold, but should not end at one.
    edge || design.folds_on(page).iter().any(|f| near((f - item.x).abs()) || near((f - right).abs()))
}

/// The color behind the words of an item, if it is only one.
fn behind(design: &Design, page: usize, own: usize) -> Option<[u8; 3]> {
    let item = &design.pages[page].items[own];
    let along = match item.part {
        Part::Text { align, .. } => [0.05, 0.5, 0.95][align as usize],
        _ => 0.5,
    };
    let (x, y) = (item.x + item.w * along, item.y + item.h * 0.5);
    let mut color = Some(design.color(Tone::White).map(f64::from));
    for (_, under) in design.shown(page).take_while(|(i, _)| *i != Some(own)).filter(|(_, i)| i.contains(x, y, 0.0)) {
        match under.part {
            Part::Shape { tone, .. } => {
                let top = design.color(tone).map(f64::from);
                let mix = |c: [f64; 3]| [0, 1, 2].map(|i| c[i] + (top[i] - c[i]) * under.opacity);
                color = if under.opacity > 0.95 { Some(top) } else { color.map(mix) };
            }
            Part::Picture { .. } => color = None,
            _ => {}
        }
    }
    color.map(|c| c.map(|c| c.round() as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_only_need_the_users_own_content() {
        let fine = [Problem::SamplePicture, Problem::SampleText, Problem::DeadButton];
        for letter in [false, true] {
            for (design, _) in layouts(letter) {
                for finding in check(&design, |_| None) {
                    assert!(fine.contains(&finding.problem), "{}: {finding:?}", design.layout);
                }
            }
        }
        assert_eq!(check(&layouts(false)[5].0, |_| None), []);
    }

    #[test]
    fn problems_are_found_where_they_are() {
        let mut d = layouts(false).remove(5).0;
        let w = d.width;
        let mut picture = Item::new(50.0, 50.0, 144.0, 72.0, Part::picture(Some("a.jpg".into()), 0));
        let text = |x: f64, y: f64, tone| Item::new(x, y, 100.0, 20.0, Part::text("Mine", 14.0, false, tone));
        d.pages[0].items = vec![
            picture.clone(),
            text(4.0, 300.0, Tone::Dark),
            text(200.0, 300.0, Tone::White),
            text(60.0, 60.0, Tone::White),
            Item::new(200.0, 400.0, 30.0, 30.0, Part::Code { address: "https://oxie.dev".into() }),
        ];
        let found = |d: &Design, pixels: f64| {
            let all = check(d, |_| Some((pixels, pixels * 0.5)));
            all.into_iter().map(|f| (f.problem, f.places)).collect::<Vec<_>>()
        };
        let rest = [
            (Problem::NearEdge, vec![(0, 1)]),
            (Problem::HardToRead, vec![(0, 2)]),
            (Problem::SmallCode, vec![(0, 4)]),
        ];
        // Two inches wide.
        assert_eq!(found(&d, 400.0), rest);
        assert_eq!(found(&d, 390.0)[0], (Problem::Blurry, vec![(0, 0)]));
        if let Part::Picture { zoom, .. } = &mut picture.part {
            *zoom = 2.0;
        }
        d.pages[0].items = vec![picture];
        assert_eq!(found(&d, 400.0).len(), 1, "enlarged in its frame");
        // Something on an earlier page can be behind it.
        let mut band = Item::new(0.0, 0.0, w, 500.0, Part::Shape { tone: Tone::White, round: false });
        band.repeat = true;
        d.pages[0].items = vec![band];
        d.add_page();
        d.pages[1].items = vec![text(200.0, 300.0, Tone::Light)];
        assert_eq!(found(&d, 400.0), [(Problem::HardToRead, vec![(1, 0)])]);
    }
}
