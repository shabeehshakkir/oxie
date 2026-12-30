//! What a document is cited as: finding its DOI, reading the details that belong to it, and
//! writing them in the common citation styles.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RefKind {
    Article,
    Book,
    Chapter,
    Conference,
    #[default]
    Other,
}

impl RefKind {
    pub const ALL: [Self; 5] = [Self::Article, Self::Book, Self::Chapter, Self::Conference, Self::Other];

    pub fn label(self) -> &'static str {
        match self {
            Self::Article => "Journal Article",
            Self::Book => "Book",
            Self::Chapter => "Book Chapter",
            Self::Conference => "Conference Paper",
            Self::Other => "Other",
        }
    }

    /// Its name in CSL, the format that DOI services answer in.
    fn csl(self) -> &'static str {
        match self {
            Self::Article => "article-journal",
            Self::Book => "book",
            Self::Chapter => "chapter",
            Self::Conference => "paper-conference",
            Self::Other => "document",
        }
    }

    fn from_csl(name: &str) -> Self {
        match name {
            "article-journal" | "journal-article" | "article-magazine" | "article-newspaper" => Self::Article,
            "book" | "monograph" | "edited-book" | "reference-book" | "thesis" | "dissertation" => Self::Book,
            "chapter" | "book-chapter" | "book-section" | "book-part" => Self::Chapter,
            "paper-conference" | "proceedings-article" => Self::Conference,
            _ => Self::Other,
        }
    }
}

/// An author. Organizations have only a family name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Person {
    pub family: String,
    pub given: String,
}

impl Person {
    /// From "Family, Given" or "Given Family".
    pub fn parse(name: &str) -> Option<Self> {
        const PARTICLES: [&str; 12] = ["van", "von", "der", "den", "de", "del", "della", "di", "da", "la", "le", "ten"];
        let name = squeeze(name);
        if name.is_empty() {
            return None;
        }
        if let Some((family, given)) = name.split_once(',') {
            return Some(Self { family: family.trim().into(), given: given.trim().into() });
        }
        let words: Vec<&str> = name.split(' ').collect();
        let mut at = words.len() - 1;
        while at > 1 && PARTICLES.contains(&words[at - 1]) {
            at -= 1;
        }
        Some(Self { family: words[at..].join(" "), given: words[..at].join(" ") })
    }

    fn inverted(&self) -> String {
        if self.given.is_empty() { self.family.clone() } else { format!("{}, {}", self.family, self.given) }
    }

    fn natural(&self) -> String {
        format!("{} {}", self.given, self.family).trim().to_string()
    }

    /// "Gang-Li Paul" as "G.-L. P."
    fn initials(&self) -> String {
        let word = |w: &str| {
            let parts = w.split('-').filter_map(|p| p.chars().next()).filter(|c| c.is_alphabetic());
            parts.map(|c| format!("{}.", c.to_uppercase())).collect::<Vec<_>>().join("-")
        };
        // "J.R." has two of them.
        let spaced = self.given.replace('.', ". ");
        spaced.split_whitespace().map(word).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reference {
    pub kind: RefKind,
    pub title: String,
    pub authors: Vec<Person>,
    pub year: String,
    /// The journal, or the book a chapter is in.
    pub container: String,
    pub volume: String,
    pub issue: String,
    pub pages: String,
    pub publisher: String,
    pub doi: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CitationStyle {
    #[default]
    Apa,
    Mla,
    Chicago,
}

impl CitationStyle {
    pub const ALL: [Self; 3] = [Self::Apa, Self::Mla, Self::Chicago];

    pub fn label(self) -> &'static str {
        match self {
            Self::Apa => "APA",
            Self::Mla => "MLA",
            Self::Chicago => "Chicago",
        }
    }
}

/// A piece of a citation, in italics or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub italic: bool,
}

pub fn plain_text(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

/// Builds a citation from the parts that are known.
#[derive(Default)]
struct Line(Vec<Span>);

impl Line {
    fn add(&mut self, text: impl Into<String>, italic: bool) {
        let text = text.into();
        if !text.is_empty() {
            self.0.push(Span { text, italic });
        }
    }

    fn plain(&mut self, text: impl Into<String>) {
        self.add(text, false);
    }

    fn ends_with(&self, ends: &[char]) -> bool {
        self.0.last().is_some_and(|s| s.text.trim_end().ends_with(ends))
    }

    /// End a sentence, unless the last one brought its own mark.
    fn stop(&mut self) {
        if self.0.last().is_some_and(|s| !s.text.ends_with(' ')) {
            let done = self.ends_with(&['.', '?', '!']) || {
                let text = self.0.last().map(|s| s.text.trim_end().to_string()).unwrap_or_default();
                [".”", "?”", "!”"].iter().any(|e| text.ends_with(e))
            };
            self.plain(if done { " " } else { ". " });
        }
    }

    fn finish(mut self, link: &str) -> Vec<Span> {
        if link.is_empty() {
            self.stop();
        } else {
            self.plain(link);
        }
        while let Some(last) = self.0.last_mut() {
            last.text.truncate(last.text.trim_end().len());
            if !last.text.is_empty() {
                break;
            }
            self.0.pop();
        }
        self.0
    }
}

fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "a", "a and b", "a, b, and c".
fn listed(names: &[String], and: &str) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [one, two] => format!("{one} {and} {two}"),
        [start @ .., last] => format!("{}, {and} {last}", start.join(", ")),
    }
}

/// A title with the period that ends it left to the style.
fn title_mark(title: &str) -> &'static str {
    if title.ends_with(['?', '!', '.']) { "" } else { "." }
}

impl Reference {
    pub fn link(&self) -> String {
        if self.doi.is_empty() { String::new() } else { format!("https://doi.org/{}", self.doi) }
    }

    /// The names in their natural order.
    pub fn authors_line(&self) -> String {
        self.authors.iter().map(Person::natural).collect::<Vec<_>>().join(", ")
    }

    /// Part of something larger: a journal, a book or proceedings.
    fn is_part(&self) -> bool {
        !self.container.is_empty() && self.kind != RefKind::Book
    }

    fn page_range(&self) -> String {
        self.pages.replace("--", "–").replace('-', "–")
    }

    /// The full entry for a list of references.
    pub fn cite(&self, style: CitationStyle) -> Vec<Span> {
        match style {
            CitationStyle::Apa => self.apa(),
            CitationStyle::Mla => self.mla(),
            CitationStyle::Chicago => self.chicago(),
        }
    }

    fn apa(&self) -> Vec<Span> {
        let mut out = Line::default();
        let name = |p: &Person| match p.initials() {
            i if i.is_empty() => p.family.clone(),
            i => format!("{}, {i}", p.family),
        };
        let names: Vec<String> = self.authors.iter().map(name).collect();
        let authors = match names.as_slice() {
            // With two names APA keeps the comma before the ampersand.
            [one, two] => format!("{one}, & {two}"),
            many if many.len() > 20 => format!("{}, … {}", many[..19].join(", "), many[many.len() - 1]),
            some => listed(some, "&"),
        };
        let year = if self.year.is_empty() { "n.d." } else { &self.year };
        let part = self.is_part();
        if authors.is_empty() {
            out.add(&self.title, !part);
            out.stop();
            out.plain(format!("({year}). "));
        } else {
            out.plain(format!("{authors} ({year}). "));
            out.add(&self.title, !part);
            out.stop();
        }
        if part && self.kind == RefKind::Article {
            out.add(&self.container, true);
            if !self.volume.is_empty() {
                out.plain(", ");
                out.add(&self.volume, true);
            }
            if !self.issue.is_empty() {
                out.plain(format!("({})", self.issue));
            }
            if !self.pages.is_empty() {
                out.plain(format!(", {}", self.page_range()));
            }
            out.stop();
        } else if part {
            out.plain("In ");
            out.add(&self.container, true);
            if !self.pages.is_empty() {
                out.plain(format!(" ({})", self.pages_with_word()));
            }
            out.stop();
        }
        if self.kind != RefKind::Article && !self.publisher.is_empty() {
            out.plain(&self.publisher);
            out.stop();
        }
        out.finish(&self.link())
    }

    fn pages_with_word(&self) -> String {
        let range = self.page_range();
        format!("{} {range}", if range.contains(['–', ',']) { "pp." } else { "p." })
    }

    /// The first author turned around, for lists sorted by family name.
    fn names_for_list(&self, most: usize) -> String {
        match self.authors.as_slice() {
            [] => String::new(),
            [first, rest @ ..] if rest.len() < most => {
                let names: Vec<String> =
                    std::iter::once(first.inverted()).chain(rest.iter().map(Person::natural)).collect();
                match names.as_slice() {
                    [one, two] => format!("{one}, and {two}"),
                    some => listed(some, "and"),
                }
            }
            [first, ..] => format!("{}, et al.", first.inverted()),
        }
    }

    fn mla(&self) -> Vec<Span> {
        let mut out = Line::default();
        out.plain(self.names_for_list(2));
        out.stop();
        if !self.is_part() {
            out.add(&self.title, true);
            out.stop();
            let end = [&self.publisher, &self.year].into_iter().filter(|s| !s.is_empty()).cloned();
            out.plain(end.collect::<Vec<_>>().join(", "));
            out.stop();
            return out.finish(&self.link());
        }
        out.plain(format!("“{}{}” ", self.title, title_mark(&self.title)));
        out.add(&self.container, true);
        let mut rest = Vec::new();
        if !self.volume.is_empty() {
            rest.push(format!("vol. {}", self.volume));
        }
        if !self.issue.is_empty() {
            rest.push(format!("no. {}", self.issue));
        }
        if self.kind != RefKind::Article && !self.publisher.is_empty() {
            rest.push(self.publisher.clone());
        }
        if !self.year.is_empty() {
            rest.push(self.year.clone());
        }
        if !self.pages.is_empty() {
            rest.push(self.pages_with_word());
        }
        for r in rest {
            out.plain(format!(", {r}"));
        }
        out.stop();
        out.finish(&self.link())
    }

    fn chicago(&self) -> Vec<Span> {
        let mut out = Line::default();
        let part = self.is_part();
        let year = if self.year.is_empty() { "n.d." } else { &self.year };
        let title = |out: &mut Line| {
            if part {
                out.plain(format!("“{}{}” ", self.title, title_mark(&self.title)));
            } else {
                out.add(&self.title, true);
                out.stop();
            }
        };
        if self.authors.is_empty() {
            title(&mut out);
            out.plain(year);
            out.stop();
        } else {
            out.plain(self.names_for_list(6));
            out.stop();
            out.plain(year);
            out.stop();
            title(&mut out);
        }
        if part && self.kind == RefKind::Article {
            out.add(&self.container, true);
            if !self.volume.is_empty() {
                out.plain(format!(" {}", self.volume));
            }
            if !self.issue.is_empty() {
                out.plain(format!(" ({})", self.issue));
            }
            if !self.pages.is_empty() {
                out.plain(format!(": {}", self.page_range()));
            }
            out.stop();
        } else if part {
            out.plain("In ");
            out.add(&self.container, true);
            if !self.pages.is_empty() {
                out.plain(format!(", {}", self.page_range()));
            }
            out.stop();
        }
        if self.kind != RefKind::Article && !self.publisher.is_empty() {
            out.plain(&self.publisher);
            out.stop();
        }
        out.finish(&self.link())
    }

    /// The short form that follows a quote, with the page it is on.
    pub fn in_text(&self, style: CitationStyle, page: &str) -> String {
        let and = if style == CitationStyle::Apa { "&" } else { "and" };
        let who = match self.authors.as_slice() {
            [] => {
                // Without an author it is known by the start of its title.
                let start = self.title.split([':', '–', '—']).next().unwrap_or_default();
                let words: Vec<&str> = start.split_whitespace().take(6).collect();
                format!("“{}”", words.join(" "))
            }
            [one] => one.family.clone(),
            [one, two] => format!("{} {and} {}", one.family, two.family),
            [first, ..] => format!("{} et al.", first.family),
        };
        let year = if self.year.is_empty() { "n.d." } else { &self.year };
        let p = if page.contains('–') { "pp." } else { "p." };
        match style {
            CitationStyle::Apa => format!("({who}, {year}, {p} {page})"),
            CitationStyle::Mla => format!("({who} {page})"),
            CitationStyle::Chicago => format!("({who} {year}, {page})"),
        }
    }

    /// The number printed on a page. Articles are often numbered on from the one before them.
    pub fn printed_page(&self, index: u32, page_count: u32, labels: &[String]) -> String {
        let ends = self.pages.replace('–', "-");
        let mut ends = ends.split('-').filter(|s| !s.is_empty()).map(|s| s.trim().parse::<u32>());
        if let (Some(Ok(first)), Some(Ok(last)), None) = (ends.next(), ends.next(), ends.next())
            && last >= first
            && last - first + 1 == page_count
        {
            return (first + index).to_string();
        }
        let label = labels.get(index as usize).filter(|l| !l.trim().is_empty() && labels.len() == page_count as usize);
        label.cloned().unwrap_or_else(|| (index + 1).to_string())
    }

    /// Such as `wang2021integrated`.
    fn key(&self) -> String {
        const SMALL: [&str; 9] = ["a", "an", "the", "on", "of", "in", "for", "and", "to"];
        let letters = |s: &str| s.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
        let words = self.title.split_whitespace().map(letters);
        let word = words.into_iter().find(|w| !w.is_empty() && !SMALL.contains(&w.as_str())).unwrap_or_default();
        let who = self.authors.first().map(|a| letters(&a.family)).unwrap_or_default();
        let key = format!("{who}{}{word}", letters(&self.year));
        if key.is_empty() { "document".into() } else { key }
    }

    fn bibtex_as(&self, key: &str) -> String {
        let (entry, container) = match self.kind {
            RefKind::Article => ("article", "journal"),
            RefKind::Book => ("book", "series"),
            RefKind::Chapter => ("incollection", "booktitle"),
            RefKind::Conference => ("inproceedings", "booktitle"),
            RefKind::Other => ("misc", "howpublished"),
        };
        let authors: Vec<String> = self
            .authors
            .iter()
            // Braces keep the name of an organization in one piece.
            .map(|a| if a.given.is_empty() { format!("{{{}}}", tex(&a.family)) } else { tex(&a.inverted()) })
            .collect();
        let title = if self.title.is_empty() { String::new() } else { format!("{{{}}}", tex(&self.title)) };
        let fields = [
            ("author", authors.join(" and ")),
            ("title", title),
            (container, tex(&self.container)),
            ("year", tex(&self.year)),
            ("volume", tex(&self.volume)),
            ("number", tex(&self.issue)),
            ("pages", tex(&self.page_range()).replace('–', "--")),
            ("publisher", tex(&self.publisher)),
            ("doi", self.doi.clone()),
        ];
        let lines: Vec<String> =
            fields.iter().filter(|f| !f.1.is_empty()).map(|(n, v)| format!("  {n} = {{{v}}}")).collect();
        format!("@{entry}{{{key},\n{}\n}}", lines.join(",\n"))
    }

    /// In the JSON format of DOI services.
    pub fn to_json(&self) -> String {
        let authors: Vec<Value> =
            self.authors.iter().map(|a| json!({ "family": a.family, "given": a.given })).collect();
        let mut v = json!({
            "type": self.kind.csl(),
            "title": self.title,
            "author": authors,
            "container-title": self.container,
            "volume": self.volume,
            "issue": self.issue,
            "page": self.pages,
            "publisher": self.publisher,
            "DOI": self.doi,
        });
        if !self.year.is_empty() {
            v["issued"] = json!({ "date-parts": [[self.year]] });
        }
        v.to_string()
    }

    pub fn from_json(text: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(text).ok()?;
        // Some answers put a single text in a list.
        let raw = |v: &Value| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Array(a) => match a.first() {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => String::new(),
            },
            _ => String::new(),
        };
        let text = |name: &str| without_tags(&raw(&v[name]));
        let person = |a: &Value| {
            let part = |name: &str| without_tags(&raw(&a[name]));
            let family = [part("family"), part("literal"), part("name")].into_iter().find(|f| !f.is_empty())?;
            Some(Person { family, given: part("given") })
        };
        let year = ["issued", "published-print", "published-online", "published", "created"]
            .iter()
            .map(|n| raw(&v[*n]["date-parts"][0]))
            .find(|y| !y.is_empty())
            .unwrap_or_default();
        let kind = RefKind::from_csl(&text("type"));
        let title = text("title");
        let subtitle = text("subtitle");
        let full = !subtitle.is_empty() && !title.to_lowercase().contains(&subtitle.to_lowercase());
        let pages = [text("page"), text("article-number")].into_iter().find(|p| !p.is_empty()).unwrap_or_default();
        let reference = Self {
            kind,
            title: if full { format!("{title}: {subtitle}") } else { title },
            authors: v["author"].as_array().map(|a| a.iter().filter_map(person).collect()).unwrap_or_default(),
            year,
            container: text("container-title"),
            volume: text("volume"),
            issue: text("issue"),
            pages,
            publisher: text("publisher"),
            doi: raw(&v["DOI"]),
        };
        (!reference.title.is_empty()).then_some(reference)
    }

    /// What can be said of a PDF without looking it up: from what it says about itself, or
    /// from a file name such as "Title (Author) (Z-Library)".
    pub fn guess(title: &str, author: Option<&str>) -> Self {
        static EXTRA: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)\s*\((z-?lib[^)]*|\d+)\)\s*$").expect("pattern"));
        static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)\s*\(([^()]+)\)$").expect("pattern"));
        let short = EXTRA.replace(title, "");
        let from_library = short != title;
        let (mut title, mut names) = (squeeze(&short), author.unwrap_or_default().to_string());
        if from_library && let Some(m) = NAMED.captures(&title.clone()) {
            title = squeeze(&m[1]);
            if names.is_empty() {
                names = m[2].trim_end_matches("etc.").to_string();
            }
        }
        Self { title, authors: parse_authors(&names), ..Self::default() }
    }
}

/// The names in one line of text, as programs store them in a PDF or people type them.
pub fn parse_authors(text: &str) -> Vec<Person> {
    let text = text.replace(" and ", ";").replace(" & ", ";").replace('&', ";");
    let parts: Vec<&str> = if text.contains(';') {
        text.split(';').collect()
    } else if text.matches(',').count() == 1 && !text.split(',').all(|p| p.trim().contains(' ')) {
        // "Family, Given"
        vec![&text]
    } else {
        text.split(',').collect()
    };
    parts.into_iter().filter_map(|p| Person::parse(p.trim_matches([' ', ',']))).collect()
}

/// The names as they can be typed and read back.
pub fn authors_text(authors: &[Person]) -> String {
    authors.iter().map(Person::inverted).collect::<Vec<_>>().join("; ")
}

/// All of them in one BibTeX file, each under a key of its own.
pub fn bibtex(references: &[Reference]) -> String {
    let mut used = HashSet::new();
    let entries = references.iter().map(|r| {
        let key = r.key();
        let mut names = std::iter::once(key.clone())
            .chain(('a'..='z').map(|c| format!("{key}{c}")))
            .chain((1..).map(|i| format!("{key}-{i}")));
        let free = names.find(|n| used.insert(n.clone())).unwrap_or_default();
        r.bibtex_as(&free)
    });
    entries.collect::<Vec<_>>().join("\n\n") + "\n"
}

fn tex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' | '%' | '$' | '#' | '_' => out.extend(['\\', c]),
            // Unbalanced braces would swallow the rest of the file.
            '{' | '}' | '\\' => {}
            c => out.push(c),
        }
    }
    out
}

fn without_tags(text: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?[A-Za-z][^<>]*>").expect("pattern"));
    let text = TAG.replace_all(text, "");
    squeeze(&text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&"))
}

/// A DOI as it was typed or pasted, without the address in front.
pub fn clean_doi(text: &str) -> Option<String> {
    find_dois(text.trim()).into_iter().next()
}

/// The DOIs in the text of a page, the likeliest to be its own first.
pub fn find_dois(text: &str) -> Vec<String> {
    static DOI: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\b10\.\d{4,9}/[^\s"<>“”‘’|{}\\^`]+"#).expect("pattern"));
    static ARXIV: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\barxiv:\s?(\d{4}\.\d{4,5})(v\d+)?").expect("pattern"));
    let mut found: Vec<String> = Vec::new();
    for m in DOI.find_iter(text) {
        let mut doi = m.as_str();
        loop {
            let before = doi.len();
            doi = doi.trim_end_matches(['.', ',', ';', ':', '\'', '*', '†']);
            for (open, close) in [('(', ')'), ('[', ']')] {
                if doi.ends_with(close) && doi.matches(close).count() > doi.matches(open).count() {
                    doi = &doi[..doi.len() - 1];
                }
            }
            if doi.len() == before {
                break;
            }
        }
        let known = found.iter().any(|f| f.eq_ignore_ascii_case(doi));
        if !doi.ends_with('/') && !known {
            found.push(doi.to_string());
        }
    }
    for m in ARXIV.captures_iter(text) {
        let doi = format!("10.48550/arXiv.{}", &m[1]);
        if !found.contains(&doi) {
            found.push(doi);
        }
    }
    found
}

/// Whether `text`, the start of a PDF, is of the work with this title. The first DOI on a page
/// may be of something that is only mentioned there.
pub fn title_is_in(title: &str, text: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        let split = s.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 2);
        split.map(str::to_lowercase).collect()
    };
    let page: HashSet<String> = words(text).into_iter().collect();
    let title = words(title);
    let there = title.iter().filter(|w| page.contains(*w)).count();
    // Ligatures and hyphens at the end of a line may hide a word or two.
    !title.is_empty() && there * 4 >= title.len() * 3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(family: &str, given: &str) -> Person {
        Person { family: family.into(), given: given.into() }
    }

    fn article() -> Reference {
        Reference {
            kind: RefKind::Article,
            title: "Integrated supply chain scheduling".into(),
            authors: vec![person("Wang", "Gang")],
            year: "2021".into(),
            container: "Computers & Operations Research".into(),
            volume: "126".into(),
            issue: "4".into(),
            pages: "105-118".into(),
            publisher: "Elsevier BV".into(),
            doi: "10.1016/j.cor.2020.105105".into(),
        }
    }

    fn cited(r: &Reference, style: CitationStyle) -> String {
        plain_text(&r.cite(style))
    }

    #[test]
    fn articles_are_cited_in_every_style() {
        let r = article();
        assert_eq!(
            cited(&r, CitationStyle::Apa),
            "Wang, G. (2021). Integrated supply chain scheduling. Computers & Operations Research, 126(4), 105–118. \
             https://doi.org/10.1016/j.cor.2020.105105"
        );
        assert_eq!(
            cited(&r, CitationStyle::Mla),
            "Wang, Gang. “Integrated supply chain scheduling.” Computers & Operations Research, vol. 126, no. 4, 2021, \
             pp. 105–118. https://doi.org/10.1016/j.cor.2020.105105"
        );
        assert_eq!(
            cited(&r, CitationStyle::Chicago),
            "Wang, Gang. 2021. “Integrated supply chain scheduling.” Computers & Operations Research 126 (4): 105–118. \
             https://doi.org/10.1016/j.cor.2020.105105"
        );
        let italics: Vec<_> = r.cite(CitationStyle::Apa).into_iter().filter(|s| s.italic).map(|s| s.text).collect();
        assert_eq!(italics, ["Computers & Operations Research", "126"]);
    }

    #[test]
    fn books_and_missing_details_read_well() {
        let mut book = Reference {
            kind: RefKind::Book,
            title: "What Is Life?".into(),
            authors: vec![person("Roughgarden", "Tim"), person("Tardos", "Éva")],
            year: "2007".into(),
            publisher: "Cambridge University Press".into(),
            ..Reference::default()
        };
        assert_eq!(
            cited(&book, CitationStyle::Apa),
            "Roughgarden, T., & Tardos, É. (2007). What Is Life? Cambridge University Press."
        );
        assert_eq!(
            cited(&book, CitationStyle::Mla),
            "Roughgarden, Tim, and Éva Tardos. What Is Life? Cambridge University Press, 2007."
        );
        book.authors.push(person("Nisan", "Noam"));
        book.kind = RefKind::Chapter;
        book.container = "Game Theory".into();
        book.pages = "7".into();
        assert_eq!(
            cited(&book, CitationStyle::Apa),
            "Roughgarden, T., Tardos, É., & Nisan, N. (2007). What Is Life? In Game Theory (p. 7). Cambridge University Press."
        );
        assert!(cited(&book, CitationStyle::Mla).starts_with("Roughgarden, Tim, et al. “What Is Life?” Game Theory, "));
        let bare = Reference::guess("Notes", None);
        assert_eq!(cited(&bare, CitationStyle::Apa), "Notes. (n.d.).");
        assert_eq!(cited(&bare, CitationStyle::Chicago), "Notes. n.d.");
        assert_eq!(cited(&bare, CitationStyle::Mla), "Notes.");
    }

    #[test]
    fn quotes_name_the_author_and_the_printed_page() {
        let mut r = article();
        assert_eq!(r.printed_page(3, 14, &[]), "108");
        assert_eq!(r.printed_page(3, 15, &[]), "4");
        let labels = ["i", "ii", "1"].map(String::from);
        assert_eq!(r.printed_page(1, 3, &labels), "ii");
        assert_eq!(r.printed_page(1, 4, &labels), "2");
        assert_eq!(r.in_text(CitationStyle::Apa, "108"), "(Wang, 2021, p. 108)");
        assert_eq!(r.in_text(CitationStyle::Apa, "108–109"), "(Wang, 2021, pp. 108–109)");
        assert_eq!(r.in_text(CitationStyle::Mla, "108"), "(Wang 108)");
        assert_eq!(r.in_text(CitationStyle::Chicago, "108"), "(Wang 2021, 108)");
        r.authors.push(person("Lei", "Lei"));
        assert_eq!(r.in_text(CitationStyle::Apa, "108"), "(Wang & Lei, 2021, p. 108)");
        assert_eq!(r.in_text(CitationStyle::Mla, "108"), "(Wang and Lei 108)");
        r.authors.push(person("Lee", "K."));
        assert_eq!(r.in_text(CitationStyle::Chicago, "108"), "(Wang et al. 2021, 108)");
        r.authors.clear();
        assert_eq!(r.in_text(CitationStyle::Mla, "1"), "(“Integrated supply chain scheduling” 1)");
    }

    #[test]
    fn dois_are_found_and_cut_to_size() {
        let page = "See https://doi.org/10.1016/j.cor.2020.105105. Also (doi:10.1002/(SICI)1097-0258(1998)17:8), and \
                    10.1016/J.COR.2020.105105; arXiv:2101.00001v2 [cs.LG]";
        assert_eq!(
            find_dois(page),
            ["10.1016/j.cor.2020.105105", "10.1002/(SICI)1097-0258(1998)17:8", "10.48550/arXiv.2101.00001"]
        );
        assert!(find_dois("version 10.4/5 and 10.1234/ ").is_empty());
        assert_eq!(clean_doi(" https://doi.org/10.1000/182 ").as_deref(), Some("10.1000/182"));
        assert_eq!(clean_doi("no"), None);
        assert!(title_is_in("Integrated supply chain scheduling", "INTEGRATED Supply\nchain sched- uling of"));
        assert!(!title_is_in("Deep learning for vision", "Integrated supply chain scheduling"));
    }

    #[test]
    fn answers_are_read_and_kept() {
        let answer = r#"{"type":"journal-article","title":"A <i>Study</i> of R&amp;D","author":[{"given":"Ada","family":"Lovelace"},
            {"name":"ACME"}],"issued":{"date-parts":[[2020,5]]},"container-title":["J. Tests"],"volume":"3","article-number":"17",
            "DOI":"10.1/x","publisher":null}"#;
        let r = Reference::from_json(answer).unwrap();
        assert_eq!((r.title.as_str(), r.year.as_str(), r.pages.as_str()), ("A Study of R&D", "2020", "17"));
        assert_eq!((r.container.as_str(), r.publisher.as_str()), ("J. Tests", ""));
        assert_eq!(r.authors, [person("Lovelace", "Ada"), person("ACME", "")]);
        assert_eq!(Reference::from_json(&r.to_json()), Some(r));
        assert_eq!(Reference::from_json("<html>"), None);
        assert_eq!(Reference::from_json("{}"), None);
    }

    #[test]
    fn names_are_understood() {
        assert_eq!(parse_authors("Gang Wang, Lei Lei"), [person("Wang", "Gang"), person("Lei", "Lei")]);
        assert_eq!(parse_authors("Wang, Gang"), [person("Wang", "Gang")]);
        assert_eq!(parse_authors("Wang, G.; van der Berg, J."), [person("Wang", "G."), person("van der Berg", "J.")]);
        assert_eq!(parse_authors("Jan van der Berg and Ada King"), [person("van der Berg", "Jan"), person("King", "Ada")]);
        assert!(parse_authors("  ").is_empty());
        let all = parse_authors("Wang, G.; ACME");
        assert_eq!(parse_authors(&authors_text(&all)), all);
        assert_eq!(person("X", "Jean-Paul J.R.").initials(), "J.-P. J. R.");
        let book = Reference::guess("AI-Powered BI (Tobias Zwingmann) (Z-Library)", None);
        assert_eq!((book.title.as_str(), book.authors), ("AI-Powered BI", vec![person("Zwingmann", "Tobias")]));
        assert_eq!(Reference::guess("Flow (part one)", None).title, "Flow (part one)");
    }

    #[test]
    fn bibtex_is_safe_and_has_separate_keys() {
        let text = bibtex(&[article(), article()]);
        assert!(text.starts_with("@article{wang2021integrated,\n  author = {Wang, Gang},\n"));
        assert!(text.contains("@article{wang2021integrateda,"));
        assert!(text.contains("journal = {Computers \\& Operations Research}"));
        assert!(text.contains("pages = {105--118}"));
        let odd = Reference { title: "Set } of {x".into(), ..Reference::default() };
        assert!(bibtex(&[odd]).contains("title = {{Set  of x}}"));
    }
}
