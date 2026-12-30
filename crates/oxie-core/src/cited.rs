//! Finds what a citation stands for in the list of references.
//!
//! Links of citations often lead only to about the right place, sometimes to the wrong column
//! or page. Their words say exactly which entry is meant.

use std::sync::LazyLock;

use regex::Regex;

use crate::document::PageText;
use crate::geometry::PageRect;

#[derive(Debug, Clone, PartialEq)]
pub enum Cited {
    /// `Deb and Srivastava (2012)`: the first name, the second if there is one, and the year.
    Work { name: String, second: Option<String>, alone: bool, year: String },
    /// `[12]`
    Number(u32),
    /// `Fig. 3` or `Table 2`, without the dot.
    Figure(String),
    Table(String),
}

struct Line {
    text: String,
    rect: PageRect,
}

/// Lower case letters without their accents, so that names match however they are stored.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        let letters = match c {
            'à'..='å' | 'ā' | 'ă' | 'ą' => "a",
            'ç' | 'ć' | 'č' => "c",
            'ď' | 'đ' => "d",
            'è'..='ë' | 'ē' | 'ę' | 'ě' => "e",
            'ğ' => "g",
            'ì'..='ï' | 'ī' | 'ı' => "i",
            'ł' => "l",
            'ñ' | 'ń' | 'ň' => "n",
            'ò'..='ö' | 'ø' | 'ō' | 'ő' => "o",
            'ř' => "r",
            'ş' | 'ș' | 'ś' | 'š' => "s",
            'ţ' | 'ț' | 'ť' => "t",
            'ù'..='ü' | 'ū' | 'ů' | 'ű' => "u",
            'ý' | 'ÿ' => "y",
            'ź' | 'ż' | 'ž' => "z",
            'ﬁ' => "fi",
            'ﬂ' => "fl",
            '’' => "'",
            // Accents that are stored on their own.
            '\u{300}'..='\u{36f}' | '´' | '¨' | '`' | '¸' | 'ˇ' | '˘' => "",
            c => {
                out.push(c);
                continue;
            }
        };
        out.push_str(letters);
    }
    out
}

fn lines(text: &PageText) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    for c in text.chars.iter().filter(|c| c.rect.width > 0.0 || c.ch == ' ') {
        if c.ch.is_control() {
            continue;
        }
        let r = c.rect;
        let same = lines.last().is_some_and(|l| {
            let apart = (r.y + r.height * 0.5 - l.rect.y - l.rect.height * 0.5).abs();
            c.ch == ' ' || (apart < l.rect.height.max(r.height) * 0.6 && r.x > l.rect.right() - 6.0 && r.x < l.rect.right() + 40.0)
        });
        match lines.last_mut().filter(|_| same) {
            Some(l) => {
                l.text.push(c.ch);
                if c.ch != ' ' {
                    l.rect = l.rect.union(r);
                }
            }
            None if c.ch == ' ' => {}
            None => lines.push(Line { text: c.ch.to_string(), rect: r }),
        }
    }
    lines
}

static WORK: LazyLock<Regex> = LazyLock::new(|| {
    let name = r"\p{Lu}[\p{L}\p{M}'’´¨-]+";
    Regex::new(&format!(
        r"({name})(?:(\s+et\s+al\.?)|(?:,\s*{name})*,?\s+(?:and|&)\s+({name}))?,?\s*[\(\[]?((?:19|20)\d\d[a-z]?)"
    ))
    .expect("a valid pattern")
});
static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:19|20)\d\d[a-z]?\b").expect("a valid pattern"));

/// What the link at `rect` on a page stands for.
pub fn cited_at(text: &PageText, rect: PageRect) -> Option<Cited> {
    let inside = |r: PageRect| rect.contains(crate::PagePoint::new(r.x + r.width * 0.5, r.y + r.height * 0.5));
    let first = text.chars.iter().position(|c| c.rect.width > 0.0 && inside(c.rect))?;
    let last = text.chars.iter().rposition(|c| c.rect.width > 0.0 && inside(c.rect))?;
    // Names and years may be outside of the link, or on the line before.
    let read = |from: usize, to: usize| {
        let mut out = String::new();
        for c in &text.chars[from..to] {
            if c.is_hyphen || c.ch == '\u{2}' {
                continue;
            }
            out.push(if c.ch.is_whitespace() { ' ' } else { c.ch });
        }
        out
    };
    let before = read(first.saturating_sub(70), first);
    let link = read(first, last + 1);
    let after = read(last + 1, (last + 30).min(text.chars.len()).max(last + 1));

    let words = link.trim();
    let label = words.trim_matches(|c: char| "()[].,;: ".contains(c));
    let ahead = plain(before.trim_end());
    let whole = plain(words);
    let named = |names: &[&str]| {
        names.iter().any(|n| whole.starts_with(n) || (ahead.ends_with(n) && label.starts_with(|c: char| c.is_ascii_digit())))
    };
    let number = label.rsplit([' ', '.']).next().unwrap_or(label);
    if number.starts_with(|c: char| c.is_ascii_digit()) && number.len() < 4 {
        let digits: String = number.chars().take_while(char::is_ascii_digit).collect();
        if named(&["fig.", "figs.", "figure", "figures"]) {
            return Some(Cited::Figure(digits));
        }
        if named(&["table", "tables"]) {
            return Some(Cited::Table(digits));
        }
        let bracket = words.starts_with('[') || ahead.rsplit(['[', ']']).next().is_some_and(|t| t.len() < 40) && ahead.contains('[');
        let listed = ahead.rfind('[').is_some_and(|open| ahead.rfind(']').is_none_or(|close| close < open));
        if label.chars().all(|c| c.is_ascii_digit()) && bracket && (words.starts_with('[') || listed) {
            return digits.parse().ok().map(Cited::Number);
        }
        return None;
    }

    let all = format!("{before}{link}{after}");
    let (start, end) = (before.len(), before.len() + link.len());
    let found = WORK.captures_iter(&all).filter(|c| c.get(0).is_some_and(|m| m.start() < end)).last()?;
    let whole = found.get(0)?;
    let own_year = YEAR.find(&link).map(|m| m.as_str().to_string());
    // Something named earlier in the sentence, unless this is another year of it.
    if whole.end() <= start && own_year.is_none() {
        return None;
    }
    Some(Cited::Work {
        name: plain(&found[1]),
        second: found.get(3).map(|m| plain(m.as_str())),
        alone: found.get(2).is_none() && found.get(3).is_none(),
        year: own_year.unwrap_or_else(|| found[4].to_string()),
    })
}

/// Where on a page the entry, figure or table is that a citation stands for. For a figure this
/// is its caption.
pub fn find_cited(cited: &Cited, text: &PageText) -> Option<PageRect> {
    let lines = lines(text);
    match cited {
        Cited::Work { name, second, alone, year } => {
            let score = |i: usize| -> Option<u32> {
                let line = plain(&lines[i].text);
                let at = line.match_indices(name.as_str()).map(|m| m.0).find(|at| {
                    let word = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
                    *at < 16 && word(line[..*at].chars().next_back()) && word(line[at + name.len()..].chars().next())
                })?;
                let entry: String = lines[i..(i + 6).min(lines.len())].iter().map(|l| plain(&l.text) + " ").collect();
                let mut years = YEAR.find_iter(&entry);
                let first = years.next()?;
                let near = if first.as_str() == year {
                    8
                } else if years.any(|y| y.as_str() == year && y.start() < 260) {
                    3
                } else {
                    return None;
                };
                let head = &entry[..first.start()];
                let company = match second {
                    Some(second) => head.contains(second.as_str()),
                    None => *alone == (head.len() < at + name.len() + 14),
                };
                Some(near + if company { 4 } else { 0 } + u32::from(at == 0))
            };
            let best = (0..lines.len()).filter_map(|i| Some((score(i)?, std::cmp::Reverse(i)))).max()?;
            // A name with some year after it is not enough in running text.
            (best.0 >= 5).then(|| entry_rect(&lines, best.1.0))
        }
        Cited::Number(n) => {
            let starts = |l: &Line, mark: String| l.text.trim_start().starts_with(&mark);
            let i = lines.iter().position(|l| starts(l, format!("[{n}]"))).or_else(|| {
                let at = lines.iter().position(|l| starts(l, format!("{n}. ")))?;
                // The list goes on, so this is not the heading of a section.
                lines.iter().any(|l| starts(l, format!("{}. ", n + 1)) || starts(l, format!("{}. ", n.max(&1) - 1))).then_some(at)
            })?;
            Some(entry_rect(&lines, i))
        }
        Cited::Figure(label) => caption(&lines, &["fig.", "figure", "fig"], label),
        Cited::Table(label) => caption(&lines, &["table"], label),
    }
}

fn caption(lines: &[Line], kinds: &[&str], label: &str) -> Option<PageRect> {
    let is = |l: &&Line| {
        let text = plain(l.text.trim_start());
        kinds.iter().any(|k| {
            let rest = text.strip_prefix(k).map(str::trim_start).and_then(|t| t.strip_prefix(label));
            rest.is_some_and(|t| t.trim() == "" || t.starts_with(['.', ':', ' ', '|']))
        })
    };
    // Sentences may begin with "Table 1 shows", captions have a dot or nothing after the number.
    let own = |l: &&Line| {
        let text = plain(&l.text);
        let rest = text.split_once(label).map_or("", |t| t.1);
        rest.trim().is_empty() || rest.starts_with(['.', ':', '|'])
    };
    lines.iter().filter(is).find(own).or_else(|| lines.iter().find(is)).map(|l| l.rect)
}

/// The lines of the entry that begins at line `i`: until one begins where it does.
fn entry_rect(lines: &[Line], i: usize) -> PageRect {
    let first = lines[i].rect;
    let mut all = first;
    for (n, l) in lines[i + 1..].iter().take(7).enumerate() {
        let below = l.rect.y > all.bottom() - 4.0 && l.rect.y < all.bottom() + first.height * 1.5;
        let next = (l.rect.x - first.x).abs() < 3.0;
        if !below || (next && n > 0) || (next && lines.get(i + 2 + n).is_some_and(|l| l.rect.x > first.x + 3.0)) {
            break;
        }
        all = all.union(l.rect);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::TextChar;

    fn page(rows: &[(f32, f32, &str)]) -> PageText {
        let mut chars = Vec::new();
        for (x, y, text) in rows {
            for (i, ch) in text.chars().enumerate() {
                chars.push(TextChar::simple(ch, PageRect::new(x + i as f32 * 4.0, *y, 4.0, 8.0)));
            }
            chars.push(TextChar::simple('\n', PageRect::new(0.0, 0.0, 0.0, 0.0)));
        }
        PageText::from_chars(chars)
    }

    /// The citation of the link over `link` in a line of text.
    fn cite(line: &str, link: &str) -> Option<Cited> {
        let at = line[..line.find(link).unwrap()].chars().count() as f32;
        cited_at(&page(&[(0.0, 10.0, line)]), PageRect::new(at * 4.0, 9.0, link.chars().count() as f32 * 4.0, 10.0))
    }

    fn work(name: &str, second: Option<&str>, alone: bool, year: &str) -> Option<Cited> {
        Some(Cited::Work { name: name.into(), second: second.map(Into::into), alone, year: year.into() })
    }

    #[test]
    fn citations_are_read_as_people_write_them() {
        let line = "in the literature (Chen, 2010; Özceylan and Paksoy, 2013). Guo et al. (2017) and Chen (2005, 2010b) say";
        assert_eq!(cite(line, "Chen, 2010"), work("chen", None, true, "2010"));
        assert_eq!(cite(line, "Özceylan and Paksoy, 2013"), work("ozceylan", Some("paksoy"), false, "2013"));
        assert_eq!(cite(line, "Paksoy, 2013"), work("ozceylan", Some("paksoy"), false, "2013"));
        assert_eq!(cite(line, "Guo et al. (2017)"), work("guo", None, false, "2017"));
        assert_eq!(cite(line, "2010b"), work("chen", None, true, "2010b"));
        assert_eq!(cite("shown before [3, 12] by", "12"), Some(Cited::Number(12)));
        assert_eq!(cite("shown before [7] by", "[7]"), Some(Cited::Number(7)));
        assert_eq!(cite("as in Fig. 9 and", "Fig. 9"), Some(Cited::Figure("9".into())));
        assert_eq!(cite("as in Table 1 and", "1"), Some(Cited::Table("1".into())));
        assert_eq!(cite("as Eq. (5) says", "5"), None);
        assert_eq!(cite("as Section 3 says", "Section 3"), None);
    }

    #[test]
    fn the_right_entry_is_found_among_similar_ones() {
        let list = page(&[
            (30.0, 50.0, "This is what Chen (2010) wrote about it, which is"),
            (30.0, 60.0, "why the work of others matters."),
            (320.0, 100.0, "Chen, J., Huang, G., 2015. Assembly flow shops. Int."),
            (330.0, 110.0, "J. Prod. Res. 9, 2010-2802."),
            (320.0, 120.0, "Chen, Z.L., 2010. Integrated production and outbound"),
            (330.0, 130.0, "distribution scheduling. Oper. Res. 58, 130-148."),
            (320.0, 140.0, "Chen, Z.L., Vairaktarakis, G.L., 2010. Integrated"),
            (330.0, 150.0, "scheduling. Manage. Sci. 51, 614-628."),
            (320.0, 160.0, "O¨zceylan, E., Paksoy, T., 2013. Reverse supply chains."),
        ]);
        let y = |c: Option<Cited>| find_cited(&c.unwrap(), &list).map(|r| (r.x, r.y, r.bottom()));
        assert_eq!(y(work("chen", None, true, "2010")), Some((320.0, 120.0, 138.0)));
        assert_eq!(y(work("chen", Some("vairaktarakis"), false, "2010")), Some((320.0, 140.0, 158.0)));
        assert_eq!(y(work("chen", None, false, "2015")), Some((320.0, 100.0, 118.0)));
        assert_eq!(y(work("ozceylan", Some("paksoy"), false, "2013")), Some((320.0, 160.0, 168.0)));
        assert_eq!(y(work("chen", None, true, "1999")), None);
    }

    #[test]
    fn numbers_and_captions_are_found() {
        let text = page(&[
            (30.0, 50.0, "Table 1 shows what we found."),
            (30.0, 80.0, "Table 1"),
            (30.0, 200.0, "Fig. 10. Something else."),
            (30.0, 220.0, "Fig. 1. The model."),
            (30.0, 400.0, "[1] A. Smith, A paper."),
            (30.0, 410.0, "[12] B. Jones, Another."),
        ]);
        let y = |c: Cited| find_cited(&c, &text).map(|r| r.y);
        assert_eq!(y(Cited::Table("1".into())), Some(80.0));
        assert_eq!(y(Cited::Figure("1".into())), Some(220.0));
        assert_eq!(y(Cited::Number(12)), Some(410.0));
        assert_eq!(y(Cited::Number(2)), None);
    }
}
