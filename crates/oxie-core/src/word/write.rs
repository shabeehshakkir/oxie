//! Writes a Word file.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;

use flate2::Compression;
use flate2::write::DeflateEncoder;

use super::layout::text_of;
use super::*;

const NAMESPACES: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture""#;
const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Twentieths of a point, which is how Word measures.
fn twips(points: f32) -> i32 {
    (points * 20.0).round() as i32
}

fn half_points(points: f32) -> i32 {
    ((points * 2.0).round() as i32).clamp(2, 3276)
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c < ' ' && c != '\t' && c != '\n' => {}
            '\u{FFFE}' | '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}

/// The name that a font has on a computer, for one named in a PDF.
pub(super) fn font_name(look: &Look, body: &str) -> String {
    let name = look.font.rsplit('+').next().unwrap_or("");
    let key: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).flat_map(char::to_lowercase).collect();
    let starts = |list: &[&str]| list.iter().any(|s| key.starts_with(s));
    let known = if starts(&["arial", "helvetica", "liberationsans", "nimbussan", "nimbussans", "texgyreheros"]) && !key.contains("narrow") {
        "Arial"
    } else if starts(&["times", "nimbusrom", "liberationserif", "texgyretermes", "cmr", "cmb", "cmti", "cmsl", "cmcsc", "lmroman", "sfrm", "sfbx", "sfti", "ptmr", "ptmb", "stix", "linlibertine"]) {
        "Times New Roman"
    } else if starts(&["courier", "liberationmono", "nimbusmon", "cmtt", "lmmono", "sftt", "texgyrecursor", "dejavusansmono"]) {
        "Courier New"
    } else if starts(&["cmss", "lmsans"]) {
        "Arial"
    } else if starts(&["cmmi", "cmsy", "cmex", "msam", "msbm", "lmmath", "cambriamath", "euler"]) {
        "Cambria Math"
    } else if starts(&["sfns", "sfpro", "sanfrancisco", "system"]) || name.starts_with('.') {
        "Helvetica Neue"
    } else if name.is_empty() || starts(&["symbol", "zapfdingbats", "wingdings", "webdings", "unnamed"]) || !key.contains(|c: char| c.is_ascii_lowercase()) {
        return if body.is_empty() { fallback(look).to_string() } else { body.to_string() };
    } else {
        ""
    };
    if !known.is_empty() {
        return known.to_string();
    }
    // Leave out the style and write the words apart: "OpenSans-BoldItalic" is Open Sans.
    let family = name.split(['-', ',']).next().unwrap_or(name);
    let mut family = family.to_string();
    for end in ["PSMT", "PS", "MT", "BoldItalic", "SemiBold", "Bold", "Italic", "Regular", "Oblique", "Medium", "Light"] {
        if family.len() > end.len() + 2 && family.ends_with(end) {
            family.truncate(family.len() - end.len());
        }
    }
    let chars: Vec<char> = family.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        let after_small = i > 0 && chars[i - 1].is_lowercase() && c.is_uppercase();
        let before_word = i > 1 && c.is_uppercase() && chars[i - 1].is_uppercase() && chars.get(i + 1).is_some_and(|n| n.is_lowercase());
        if after_small || before_word {
            out.push(' ');
        }
        out.push(*c);
    }
    if out.trim().is_empty() { fallback(look).to_string() } else { out }
}

fn fallback(look: &Look) -> &'static str {
    if look.mono { "Courier New" } else { "Arial" }
}

/// A heading or the title takes its look from the first one of its kind.
struct Style {
    look: Look,
    paragraph: Paragraph,
}

struct Writer<'a> {
    doc: &'a Document,
    body_font: String,
    styles: BTreeMap<u8, Style>,
    /// Web addresses, in the order of their relationships.
    addresses: Vec<String>,
    address_ids: HashMap<String, usize>,
    fonts: BTreeMap<String, Look>,
    bookmark: usize,
    drawings: usize,
}

fn role_key(role: Role) -> u8 {
    match role {
        Role::Body => 99,
        Role::Title => 0,
        Role::Heading(n) => n,
    }
}

fn main_look(p: &Paragraph) -> Option<&Look> {
    let texts = p.runs.iter().filter_map(|r| if let Inline::Text(t) = &r.what { Some((t.len(), &r.look)) } else { None });
    texts.filter(|t| t.1.script == 0).max_by_key(|t| t.0).map(|t| t.1)
}

pub fn write(title: &str, author: &str, doc: &Document) -> Vec<u8> {
    let mut styles = BTreeMap::new();
    for p in doc.sections.iter().flat_map(|s| &s.blocks).filter_map(|b| if let Block::Paragraph(p) = b { Some(p) } else { None }) {
        if p.role != Role::Body
            && let Some(look) = main_look(p)
        {
            styles.entry(role_key(p.role)).or_insert_with(|| Style { look: look.clone(), paragraph: Paragraph { runs: Vec::new(), ..p.clone() } });
        }
    }
    let mut w = Writer {
        doc,
        body_font: font_name(&doc.body, ""),
        styles,
        addresses: Vec::new(),
        address_ids: HashMap::new(),
        fonts: BTreeMap::new(),
        bookmark: 0,
        drawings: 0,
    };
    w.fonts.insert(w.body_font.clone(), doc.body.clone());
    let document = w.document();
    let part = |w: &mut Writer, tag: &str, list: &[Paragraph], style: &str| {
        let mut xml = format!("{HEAD}<w:{tag} {NAMESPACES}>");
        for p in list {
            w.paragraph(&mut xml, p, Some(style), None);
        }
        let _ = write!(xml, "</w:{tag}>");
        xml
    };
    // Links are not kept in these: they would need relationships of their own.
    let header = (!doc.header.is_empty()).then(|| part(&mut w, "hdr", &without_links(&doc.header), "Header"));
    let footer = (!doc.footer.is_empty()).then(|| part(&mut w, "ftr", &without_links(&doc.footer), "Footer"));
    let notes = (!doc.notes.is_empty()).then(|| w.notes());

    let mut types = format!(
        "{HEAD}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Default Extension=\"png\" ContentType=\"image/png\"/><Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/>"
    );
    let mut rels = format!("{HEAD}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut add = |name: &str, kind: &str, id: &str, xml: String| {
        let _ = write!(types, "<Override PartName=\"/word/{name}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.{kind}+xml\"/>");
        if !id.is_empty() {
            let _ = write!(rels, "<Relationship Id=\"{id}\" Type=\"{REL}/{}\" Target=\"{name}.xml\"/>", name.trim_end_matches('1'));
        }
        files.push((format!("word/{name}.xml"), xml.into_bytes()));
    };
    add("document", "document.main", "", document);
    add("styles", "styles", "styles", w.style_sheet());
    add("settings", "settings", "settings", w.settings());
    add("fontTable", "fontTable", "fonts", w.font_table());
    if !doc.lists.is_empty() {
        add("numbering", "numbering", "numbering", w.numbering());
    }
    if let Some(xml) = header {
        add("header1", "header", "header", xml);
    }
    if let Some(xml) = footer {
        add("footer1", "footer", "footer", xml);
    }
    if let Some(xml) = notes {
        add("footnotes", "footnotes", "footnotes", xml);
    }
    types.push_str("<Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/></Types>");
    for (i, address) in w.addresses.iter().enumerate() {
        let _ = write!(rels, "<Relationship Id=\"link{i}\" Type=\"{REL}/hyperlink\" Target=\"{}\" TargetMode=\"External\"/>", escape(address));
    }
    for (i, p) in doc.pictures.iter().enumerate() {
        let end = if p.is_jpeg { "jpeg" } else { "png" };
        let _ = write!(rels, "<Relationship Id=\"image{i}\" Type=\"{REL}/image\" Target=\"media/image{i}.{end}\"/>");
    }
    rels.push_str("</Relationships>");

    let root = format!(
        "{HEAD}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"{REL}/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>"
    );
    let core = format!(
        "{HEAD}<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>{}</dc:title><dc:creator>{}</dc:creator></cp:coreProperties>",
        escape(title),
        escape(author)
    );
    let mut zip = Zip::default();
    zip.add("[Content_Types].xml", types.as_bytes(), true);
    zip.add("_rels/.rels", root.as_bytes(), true);
    zip.add("word/_rels/document.xml.rels", rels.as_bytes(), true);
    zip.add("docProps/core.xml", core.as_bytes(), true);
    for (name, data) in &files {
        zip.add(name, data, true);
    }
    for (i, p) in doc.pictures.iter().enumerate() {
        zip.add(&format!("word/media/image{i}.{}", if p.is_jpeg { "jpeg" } else { "png" }), &p.data, false);
    }
    zip.finish()
}

fn without_links(list: &[Paragraph]) -> Vec<Paragraph> {
    let mut list = list.to_vec();
    list.iter_mut().flat_map(|p| &mut p.runs).for_each(|r| r.look.link = None);
    list
}

impl Writer<'_> {
    fn document(&mut self) -> String {
        let doc = self.doc;
        let mut xml = format!("{HEAD}<w:document {NAMESPACES}><w:body>");
        let count = doc.sections.len();
        for (i, section) in doc.sections.iter().enumerate() {
            let next = doc.sections.get(i + 1);
            let properties = self.section_properties(section, i == 0);
            // The properties of a section are in its last paragraph, those of the last at the end.
            let mut kept = next.is_none();
            for (b, block) in section.blocks.iter().enumerate() {
                let is_last = b + 1 == section.blocks.len();
                match block {
                    Block::Paragraph(p) => {
                        let here = (is_last && !kept).then_some(properties.as_str());
                        kept |= here.is_some();
                        self.paragraph(&mut xml, p, None, here);
                    }
                    Block::Picture { which, width, height, paragraph } => {
                        let here = (is_last && !kept).then_some(properties.as_str());
                        kept |= here.is_some();
                        self.picture(&mut xml, *which, (*width, *height), paragraph, here);
                    }
                    Block::Table(t) => {
                        self.table(&mut xml, t);
                        // Tables that follow each other would become one, and one cannot end a document.
                        let after = section.blocks.get(b + 1);
                        if matches!(after, Some(Block::Table(_))) || (after.is_none() && kept) {
                            xml.push_str(SMALL_GAP);
                        }
                    }
                    Block::ColumnBreak => xml.push_str("<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"20\" w:lineRule=\"exact\"/></w:pPr><w:r><w:br w:type=\"column\"/></w:r></w:p>"),
                }
            }
            if !kept {
                let _ = write!(xml, "<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"20\" w:lineRule=\"exact\"/>{properties}</w:pPr></w:p>");
            }
            if i + 1 == count {
                xml.push_str(&properties);
            }
        }
        if count == 0 {
            xml.push_str("<w:p/>");
        }
        xml.push_str("</w:body></w:document>");
        xml
    }

    fn section_properties(&self, s: &Section, is_first: bool) -> String {
        let mut xml = String::from("<w:sectPr>");
        // Later sections take over the header and footer of the first.
        if is_first && !self.doc.header.is_empty() {
            xml.push_str("<w:headerReference w:type=\"default\" r:id=\"header\"/>");
        }
        if is_first && !self.doc.footer.is_empty() {
            xml.push_str("<w:footerReference w:type=\"default\" r:id=\"footer\"/>");
        }
        let _ = write!(xml, "<w:type w:val=\"{}\"/>", if s.new_page { "nextPage" } else { "continuous" });
        let (w, h) = (twips(s.size.width_pt).min(31680), twips(s.size.height_pt).min(31680));
        let turned = if w > h { " w:orient=\"landscape\"" } else { "" };
        let m = &s.margins;
        let _ = write!(
            xml,
            "<w:pgSz w:w=\"{w}\" w:h=\"{h}\"{turned}/><w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" w:header=\"{}\" w:footer=\"{}\" w:gutter=\"0\"/>",
            twips(m.top),
            twips((m.right - 1.0).max(0.0)),
            // Words are not exactly as wide as in the PDF. Some room keeps pages from running over.
            twips((m.bottom - 14.0).max(m.bottom * 0.5)),
            twips(m.left),
            twips(m.header),
            twips(m.footer)
        );
        if is_first && let Some(n) = self.doc.first_page_number {
            let _ = write!(xml, "<w:pgNumType w:start=\"{}\"/>", n.max(0));
        }
        if s.columns.len() > 1 {
            let _ = write!(xml, "<w:cols w:num=\"{}\" w:space=\"{}\" w:equalWidth=\"0\">", s.columns.len(), twips(s.columns[0].1));
            for (i, (width, gap)) in s.columns.iter().enumerate() {
                let gap = if i + 1 < s.columns.len() { *gap } else { 0.0 };
                let _ = write!(xml, "<w:col w:w=\"{}\" w:space=\"{}\"/>", twips(*width), twips(gap));
            }
            xml.push_str("</w:cols>");
        } else {
            xml.push_str("<w:cols w:space=\"720\"/>");
        }
        if is_first && self.doc.plain_first_page {
            xml.push_str("<w:titlePg/>");
        }
        xml.push_str("</w:sectPr>");
        xml
    }

    fn paragraph(&mut self, xml: &mut String, p: &Paragraph, style: Option<&str>, section: Option<&str>) {
        xml.push_str("<w:p>");
        self.paragraph_properties(xml, p, style, section);
        self.anchors(xml, p);
        let base = self.base_look(p, style);
        self.runs(xml, &p.runs, &base);
        xml.push_str("</w:p>");
    }

    /// How the letters of a paragraph look by its style alone.
    fn base_look(&self, p: &Paragraph, style: Option<&str>) -> Look {
        match self.styles.get(&role_key(p.role)) {
            Some(s) if style.is_none() && p.role != Role::Body => s.look.clone(),
            _ => self.doc.body.clone(),
        }
    }

    fn anchors(&mut self, xml: &mut String, p: &Paragraph) {
        for page in &p.anchors {
            self.bookmark += 1;
            let id = self.bookmark;
            let _ = write!(xml, "<w:bookmarkStart w:id=\"{id}\" w:name=\"page{}\"/><w:bookmarkEnd w:id=\"{id}\"/>", page + 1);
        }
    }

    fn paragraph_properties(&self, xml: &mut String, p: &Paragraph, style: Option<&str>, section: Option<&str>) {
        let own = self.styles.get(&role_key(p.role)).filter(|_| p.role != Role::Body && style.is_none());
        let mut out = String::new();
        match (style, p.role) {
            (Some(style), _) => _ = write!(out, "<w:pStyle w:val=\"{style}\"/>"),
            (_, Role::Title) => out.push_str("<w:pStyle w:val=\"Title\"/>"),
            (_, Role::Heading(n)) => _ = write!(out, "<w:pStyle w:val=\"Heading{n}\"/>"),
            _ if p.list.is_some() => out.push_str("<w:pStyle w:val=\"ListParagraph\"/>"),
            _ => {}
        }
        if p.page_break {
            out.push_str("<w:pageBreakBefore/>");
        }
        if let Some((list, depth)) = p.list {
            let _ = write!(out, "<w:numPr><w:ilvl w:val=\"{depth}\"/><w:numId w:val=\"{}\"/></w:numPr>", list + 1);
        }
        if p.line_below {
            out.push_str("<w:pBdr><w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"4\" w:color=\"auto\"/></w:pBdr>");
        }
        if let Some(c) = p.shade {
            let _ = write!(out, "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{}\"/>", hex(c));
        }
        if !p.tabs.is_empty() {
            out.push_str("<w:tabs>");
            let mut tabs = p.tabs.clone();
            tabs.sort_by(|a, b| a.at.total_cmp(&b.at));
            for t in tabs {
                let kind = match t.align {
                    Align::Right => "right",
                    Align::Center => "center",
                    _ => "left",
                };
                let dots = if t.dots { " w:leader=\"dot\"" } else { "" };
                let _ = write!(out, "<w:tab w:val=\"{kind}\"{dots} w:pos=\"{}\"/>", twips(t.at));
            }
            out.push_str("</w:tabs>");
        }
        if p.right_to_left {
            out.push_str("<w:bidi/>");
        }
        let (space, leading) = match own {
            Some(s) => (s.paragraph.space_before, s.paragraph.leading),
            None => (0.0, self.doc.body_leading),
        };
        let mut spacing = String::new();
        if (p.space_before - space).abs() > 0.4 {
            let _ = write!(spacing, " w:before=\"{}\"", twips(p.space_before));
        }
        if p.leading > 0.0 && (p.leading - leading).abs() > 0.4 {
            // Lines that are closer than the font would have them need to be held together.
            let rule = if p.leading < p.size * 1.17 { "exact" } else { "atLeast" };
            let _ = write!(spacing, " w:line=\"{}\" w:lineRule=\"{rule}\"", twips(p.leading));
        }
        if !spacing.is_empty() {
            let _ = write!(out, "<w:spacing{spacing}/>");
        }
        let level = p.list.and_then(|(l, d)| self.doc.lists.get(l)?.get(d as usize));
        let (indent, first) = level.map_or((0.0, 0.0), |l| (l.indent, -l.hanging));
        let own_first = if p.list.is_some() { first } else { p.first_indent };
        if (p.indent - indent).abs() > 0.6 || p.right_indent > 0.5 || (own_first - first).abs() > 0.6 {
            let first = if own_first < 0.0 { format!(" w:hanging=\"{}\"", twips(-own_first)) } else { format!(" w:firstLine=\"{}\"", twips(own_first)) };
            let _ = write!(out, "<w:ind w:left=\"{}\" w:right=\"{}\"{first}/>", twips(p.indent), twips(p.right_indent));
        }
        let usual = match own {
            Some(s) => s.paragraph.align,
            None if style.is_some() => Align::Left,
            None => self.doc.body_align,
        };
        if p.align != usual {
            let _ = write!(out, "<w:jc w:val=\"{}\"/>", align_name(p.align));
        }
        out.push_str(section.unwrap_or(""));
        if !out.is_empty() {
            let _ = write!(xml, "<w:pPr>{out}</w:pPr>");
        }
    }

    fn runs(&mut self, xml: &mut String, runs: &[Run], base: &Look) {
        let mut link: Option<LinkTarget> = None;
        for run in runs {
            if run.look.link != link {
                if link.is_some() {
                    xml.push_str("</w:hyperlink>");
                }
                link = run.look.link.clone();
                match &link {
                    Some(LinkTarget::ExternalUri(address)) => {
                        let id = *self.address_ids.entry(address.clone()).or_insert_with(|| {
                            self.addresses.push(address.clone());
                            self.addresses.len() - 1
                        });
                        let _ = write!(xml, "<w:hyperlink r:id=\"link{id}\" w:history=\"1\">");
                    }
                    Some(LinkTarget::InternalPage(page, _)) => {
                        let _ = write!(xml, "<w:hyperlink w:anchor=\"page{}\" w:history=\"1\">", page.0 + 1);
                    }
                    None => {}
                }
            }
            let looks = self.run_properties(&run.look, base);
            let field = |xml: &mut String, name: &str| {
                let _ = write!(
                    xml,
                    "<w:r>{looks}<w:fldChar w:fldCharType=\"begin\"/></w:r><w:r>{looks}<w:instrText xml:space=\"preserve\"> {name} </w:instrText></w:r><w:r>{looks}<w:fldChar w:fldCharType=\"separate\"/></w:r><w:r>{looks}<w:t>1</w:t></w:r><w:r>{looks}<w:fldChar w:fldCharType=\"end\"/></w:r>"
                );
            };
            match &run.what {
                Inline::Text(t) if t.is_empty() => {}
                Inline::Text(t) => _ = write!(xml, "<w:r>{looks}<w:t xml:space=\"preserve\">{}</w:t></w:r>", escape(t)),
                Inline::Tab => _ = write!(xml, "<w:r>{looks}<w:tab/></w:r>"),
                Inline::Break => _ = write!(xml, "<w:r>{looks}<w:br/></w:r>"),
                Inline::Note(n) => {
                    let _ = write!(xml, "<w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:footnoteReference w:id=\"{}\"/></w:r>", n + 1);
                }
                Inline::PageNumber => field(xml, "PAGE"),
                Inline::PageCount => field(xml, "NUMPAGES"),
            }
        }
        if link.is_some() {
            xml.push_str("</w:hyperlink>");
        }
    }

    /// Only what differs from the paragraph's style, so that changing the style changes the text.
    fn run_properties(&mut self, look: &Look, base: &Look) -> String {
        let mut out = String::new();
        let (font, base_font) = (font_name(look, &self.body_font), font_name(base, &self.body_font));
        if font != base_font {
            let _ = write!(out, "{}", font_tag(&font));
            self.fonts.entry(font).or_insert_with(|| look.clone());
        }
        let flag = |out: &mut String, tag: &str, now: bool, base: bool| {
            if now != base {
                let _ = write!(out, "<w:{tag}{}/>", if now { "" } else { " w:val=\"0\"" });
            }
        };
        flag(&mut out, "b", look.bold, base.bold);
        flag(&mut out, "i", look.italic, base.italic);
        flag(&mut out, "strike", look.strike, false);
        if look.color != base.color {
            let _ = write!(out, "<w:color w:val=\"{}\"/>", hex(look.color));
        }
        // Raised and lowered letters are made smaller by Word.
        if look.script == 0 && half_points(look.size) != half_points(base.size) {
            let size = half_points(look.size);
            let _ = write!(out, "<w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/>");
        }
        if look.underline {
            out.push_str("<w:u w:val=\"single\"/>");
        }
        if let Some(c) = look.highlight {
            let _ = write!(out, "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{}\"/>", hex(c));
        }
        match look.script {
            1 => out.push_str("<w:vertAlign w:val=\"superscript\"/>"),
            -1 => out.push_str("<w:vertAlign w:val=\"subscript\"/>"),
            _ => {}
        }
        if out.is_empty() { out } else { format!("<w:rPr>{out}</w:rPr>") }
    }

    fn picture(&mut self, xml: &mut String, which: usize, (width, height): (f32, f32), p: &Paragraph, section: Option<&str>) {
        self.drawings += 1;
        let id = self.drawings;
        let emu = |points: f32| (f64::from(points) * 12700.0).round() as i64;
        let (cx, cy) = (emu(width), emu(height));
        xml.push_str("<w:p><w:pPr>");
        if p.page_break {
            xml.push_str("<w:pageBreakBefore/>");
        }
        let _ = write!(xml, "<w:spacing w:before=\"{}\" w:line=\"240\" w:lineRule=\"auto\"/>", twips(p.space_before));
        if p.indent > 0.5 {
            let _ = write!(xml, "<w:ind w:left=\"{}\"/>", twips(p.indent));
        }
        let _ = write!(xml, "<w:jc w:val=\"{}\"/>{}</w:pPr>", align_name(p.align), section.unwrap_or(""));
        self.anchors(xml, p);
        let _ = write!(
            xml,
            "<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:docPr id=\"{id}\" name=\"Picture {id}\"/><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:pic><pic:nvPicPr><pic:cNvPr id=\"{id}\" name=\"Picture {id}\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"image{which}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"
        );
    }

    fn table(&mut self, xml: &mut String, t: &Table) {
        let total: f32 = t.widths.iter().sum();
        let _ = write!(xml, "<w:tbl><w:tblPr><w:tblW w:w=\"{}\" w:type=\"dxa\"/>", twips(total));
        if t.centered {
            xml.push_str("<w:jc w:val=\"center\"/>");
        } else {
            let _ = write!(xml, "<w:tblInd w:w=\"{}\" w:type=\"dxa\"/>", twips(t.indent));
        }
        xml.push_str("<w:tblLayout w:type=\"fixed\"/><w:tblCellMar><w:left w:w=\"80\" w:type=\"dxa\"/><w:right w:w=\"80\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr><w:tblGrid>");
        for w in &t.widths {
            let _ = write!(xml, "<w:gridCol w:w=\"{}\"/>", twips(*w));
        }
        xml.push_str("</w:tblGrid>");
        for (height, cells) in &t.rows {
            let _ = write!(xml, "<w:tr><w:trPr><w:cantSplit/><w:trHeight w:val=\"{}\" w:hRule=\"atLeast\"/></w:trPr>", twips(*height));
            let mut at = 0;
            for cell in cells {
                let width: f32 = t.widths.iter().skip(at).take(cell.span).sum();
                at += cell.span;
                let _ = write!(xml, "<w:tc><w:tcPr><w:tcW w:w=\"{}\" w:type=\"dxa\"/>", twips(width));
                if cell.span > 1 {
                    let _ = write!(xml, "<w:gridSpan w:val=\"{}\"/>", cell.span);
                }
                match cell.rows {
                    RowSpan::First => xml.push_str("<w:vMerge w:val=\"restart\"/>"),
                    RowSpan::Rest => xml.push_str("<w:vMerge/>"),
                    RowSpan::One => {}
                }
                if cell.lines.contains(&true) {
                    xml.push_str("<w:tcBorders>");
                    for (side, on) in ["top", "left", "bottom", "right"].iter().zip(cell.lines) {
                        if on {
                            let _ = write!(xml, "<w:{side} w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/>");
                        }
                    }
                    xml.push_str("</w:tcBorders>");
                }
                if let Some(c) = cell.shade {
                    let _ = write!(xml, "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{}\"/>", hex(c));
                }
                if cell.middle {
                    xml.push_str("<w:vAlign w:val=\"center\"/>");
                }
                xml.push_str("</w:tcPr>");
                for p in &cell.blocks {
                    self.paragraph(xml, p, None, None);
                }
                if cell.blocks.is_empty() {
                    xml.push_str("<w:p/>");
                }
                xml.push_str("</w:tc>");
            }
            xml.push_str("</w:tr>");
        }
        xml.push_str("</w:tbl>");
    }

    fn notes(&mut self) -> String {
        let mut xml = format!(
            "{HEAD}<w:footnotes {NAMESPACES}><w:footnote w:type=\"separator\" w:id=\"-1\"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:type=\"continuationSeparator\" w:id=\"0\"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>"
        );
        let doc = self.doc;
        for (i, runs) in doc.notes.iter().enumerate() {
            let runs: Vec<Run> = runs.iter().map(|r| Run { look: Look { link: None, ..r.look.clone() }, what: r.what.clone() }).collect();
            let _ = write!(
                xml,
                "<w:footnote w:id=\"{}\"><w:p><w:pPr><w:pStyle w:val=\"FootnoteText\"/></w:pPr><w:r><w:rPr><w:rStyle w:val=\"FootnoteReference\"/></w:rPr><w:footnoteRef/></w:r><w:r><w:t xml:space=\"preserve\"> </w:t></w:r>",
                i + 1
            );
            let base = Look { size: note_size(doc), ..doc.body.clone() };
            self.runs(&mut xml, &runs, &base);
            xml.push_str("</w:p></w:footnote>");
        }
        xml.push_str("</w:footnotes>");
        xml
    }

    fn style_sheet(&mut self) -> String {
        let doc = self.doc;
        let mut xml = format!("{HEAD}<w:styles {NAMESPACES}><w:docDefaults><w:rPrDefault><w:rPr>{}", font_tag(&self.body_font));
        let size = half_points(doc.body.size);
        if doc.body.color != [0; 3] {
            let _ = write!(xml, "<w:color w:val=\"{}\"/>", hex(doc.body.color));
        }
        let _ = write!(xml, "<w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr>");
        let _ = write!(xml, "<w:spacing w:before=\"0\" w:after=\"0\" w:line=\"{}\" w:lineRule=\"{}\"/>", twips(doc.body_leading), if doc.body_leading < doc.body.size * 1.17 { "exact" } else { "atLeast" });
        xml.push_str("</w:pPr></w:pPrDefault></w:docDefaults><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/>");
        if doc.body_align == Align::Justify {
            xml.push_str("<w:pPr><w:jc w:val=\"both\"/></w:pPr>");
        }
        xml.push_str("</w:style>");
        for (key, s) in &self.styles {
            let (id, name) = if *key == 0 { ("Title".to_string(), "Title".to_string()) } else { (format!("Heading{key}"), format!("heading {key}")) };
            let _ = write!(xml, "<w:style w:type=\"paragraph\" w:styleId=\"{id}\"><w:name w:val=\"{name}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/><w:pPr><w:keepNext/>");
            let p = &s.paragraph;
            let _ = write!(xml, "<w:spacing w:before=\"{}\" w:line=\"{}\" w:lineRule=\"atLeast\"/><w:jc w:val=\"{}\"/>", twips(p.space_before), twips(p.leading), align_name(p.align));
            if *key > 0 {
                let _ = write!(xml, "<w:outlineLvl w:val=\"{}\"/>", key - 1);
            }
            xml.push_str("</w:pPr><w:rPr>");
            let font = font_name(&s.look, &self.body_font);
            if font != self.body_font {
                xml.push_str(&font_tag(&font));
                self.fonts.entry(font).or_insert_with(|| s.look.clone());
            }
            xml.push_str(if s.look.bold { "<w:b/>" } else { "" });
            xml.push_str(if s.look.italic { "<w:i/>" } else { "" });
            if s.look.color != doc.body.color {
                let _ = write!(xml, "<w:color w:val=\"{}\"/>", hex(s.look.color));
            }
            let size = half_points(s.look.size);
            let _ = write!(xml, "<w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/></w:rPr></w:style>");
        }
        let note = half_points(note_size(doc));
        let _ = write!(
            xml,
            "<w:style w:type=\"paragraph\" w:styleId=\"ListParagraph\"><w:name w:val=\"List Paragraph\"/><w:basedOn w:val=\"Normal\"/><w:qFormat/></w:style><w:style w:type=\"paragraph\" w:styleId=\"Header\"><w:name w:val=\"header\"/><w:basedOn w:val=\"Normal\"/><w:pPr><w:jc w:val=\"left\"/></w:pPr></w:style><w:style w:type=\"paragraph\" w:styleId=\"Footer\"><w:name w:val=\"footer\"/><w:basedOn w:val=\"Normal\"/><w:pPr><w:jc w:val=\"left\"/></w:pPr></w:style><w:style w:type=\"paragraph\" w:styleId=\"FootnoteText\"><w:name w:val=\"footnote text\"/><w:basedOn w:val=\"Normal\"/><w:pPr><w:spacing w:line=\"240\" w:lineRule=\"auto\"/></w:pPr><w:rPr><w:sz w:val=\"{note}\"/><w:szCs w:val=\"{note}\"/></w:rPr></w:style><w:style w:type=\"character\" w:styleId=\"FootnoteReference\"><w:name w:val=\"footnote reference\"/><w:rPr><w:vertAlign w:val=\"superscript\"/></w:rPr></w:style></w:styles>"
        );
        xml
    }

    fn settings(&self) -> String {
        let notes = if self.doc.notes.is_empty() { "" } else { "<w:footnotePr><w:footnote w:id=\"-1\"/><w:footnote w:id=\"0\"/></w:footnotePr>" };
        format!("{HEAD}<w:settings {NAMESPACES}><w:defaultTabStop w:val=\"720\"/>{notes}<w:compat><w:compatSetting w:name=\"compatibilityMode\" w:uri=\"http://schemas.microsoft.com/office/word\" w:val=\"15\"/></w:compat></w:settings>")
    }

    /// What to use in place of fonts that the reader does not have.
    fn font_table(&self) -> String {
        let mut xml = format!("{HEAD}<w:fonts {NAMESPACES}>");
        for (name, look) in &self.fonts {
            let serif = matches!(name.as_str(), "Times New Roman" | "Cambria Math") || ["Serif", "Garamond", "Georgia", "Minion", "Palatino", "Book"].iter().any(|s| name.contains(s));
            let (other, family, pitch) = if look.mono {
                ("Courier New", "modern", "fixed")
            } else if serif {
                ("Times New Roman", "roman", "variable")
            } else {
                ("Arial", "swiss", "variable")
            };
            let other = if name == other { String::new() } else { format!("<w:altName w:val=\"{other}\"/>") };
            let _ = write!(xml, "<w:font w:name=\"{}\">{other}<w:family w:val=\"{family}\"/><w:pitch w:val=\"{pitch}\"/></w:font>", escape(name));
        }
        xml.push_str("</w:fonts>");
        xml
    }

    fn numbering(&self) -> String {
        let mut xml = format!("{HEAD}<w:numbering {NAMESPACES}>");
        for (i, levels) in self.doc.lists.iter().enumerate() {
            let _ = write!(xml, "<w:abstractNum w:abstractNumId=\"{i}\"><w:multiLevelType w:val=\"hybridMultilevel\"/>");
            for (depth, level) in levels.iter().enumerate().take(9) {
                let (start, kind, text) = match &level.marker {
                    Marker::Bullet(c) => (1, "bullet", c.to_string()),
                    Marker::Number { counting, value, before, after } => {
                        let kind = match counting {
                            Counting::Digits => "decimal",
                            Counting::LowerLetters => "lowerLetter",
                            Counting::UpperLetters => "upperLetter",
                            Counting::LowerRoman => "lowerRoman",
                            Counting::UpperRoman => "upperRoman",
                        };
                        (*value, kind, format!("{before}%{}{after}", depth + 1))
                    }
                };
                let _ = write!(
                    xml,
                    "<w:lvl w:ilvl=\"{depth}\"><w:start w:val=\"{start}\"/><w:numFmt w:val=\"{kind}\"/><w:lvlText w:val=\"{}\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{}\" w:hanging=\"{}\"/></w:pPr></w:lvl>",
                    escape(&text),
                    twips(level.indent),
                    twips(level.hanging.max(0.0))
                );
            }
            xml.push_str("</w:abstractNum>");
        }
        for i in 0..self.doc.lists.len() {
            let _ = write!(xml, "<w:num w:numId=\"{}\"><w:abstractNumId w:val=\"{i}\"/></w:num>", i + 1);
        }
        xml.push_str("</w:numbering>");
        xml
    }
}

const SMALL_GAP: &str = "<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"120\" w:lineRule=\"exact\"/></w:pPr></w:p>";

fn font_tag(name: &str) -> String {
    let name = escape(name);
    format!("<w:rFonts w:ascii=\"{name}\" w:hAnsi=\"{name}\" w:cs=\"{name}\"/>")
}

fn note_size(doc: &Document) -> f32 {
    doc.notes.iter().flatten().map(|r| r.look.size).next().unwrap_or(doc.body.size * 0.85)
}

fn align_name(a: Align) -> &'static str {
    match a {
        Align::Left => "left",
        Align::Center => "center",
        Align::Right => "right",
        Align::Justify => "both",
    }
}

/// A document of paragraphs with a role each, some of them in italics.
pub(crate) fn simple_document(title: &str, paragraphs: &[(Role, String, bool)]) -> Vec<u8> {
    let body = Look { font: "Calibri".into(), size: 11.0, ..Look::default() };
    let blocks = paragraphs
        .iter()
        .map(|(role, text, italic)| {
            let (size, space_before) = match role {
                Role::Title => (22.0, 0.0),
                Role::Heading(1) => (18.0, 0.0),
                Role::Heading(_) => (14.0, 14.0),
                Role::Body => (11.0, 6.0),
            };
            let look = Look { size, bold: *role != Role::Body, italic: *italic, ..body.clone() };
            Block::Paragraph(Paragraph {
                runs: vec![Run { look, what: Inline::Text(text.clone()) }],
                role: *role,
                size,
                leading: size * 1.25,
                space_before,
                ..Paragraph::default()
            })
        })
        .collect();
    let margins = Margins { left: 72.0, top: 72.0, right: 72.0, bottom: 86.0, header: 36.0, footer: 36.0 };
    let section = Section { blocks, size: PageSize::new(595.0, 842.0), new_page: true, margins, columns: vec![(451.0, 0.0)] };
    write(title, "", &Document { sections: vec![section], body, body_leading: 13.75, ..Document::default() })
}

pub fn plain_text(doc: &Document) -> String {
    let mut out = String::new();
    let mut counts: HashMap<(usize, u8), u32> = HashMap::new();
    let mut was_list = false;
    for block in doc.sections.iter().flat_map(|s| &s.blocks) {
        let (text, is_list) = match block {
            Block::Paragraph(p) => {
                let mut text = String::new();
                if let Some((list, depth)) = p.list
                    && let Some(level) = doc.lists.get(list).and_then(|l| l.get(depth as usize))
                {
                    text.push_str(&"  ".repeat(depth as usize));
                    match (&level.marker, &p.marker) {
                        (_, Some(Marker::Number { counting, value, before, after })) => {
                            let _ = write!(text, "{before}{}{after} ", count_as(*counting, *value));
                            counts.insert((list, depth), *value);
                        }
                        (Marker::Bullet(c), _) => _ = write!(text, "{c} "),
                        _ => {}
                    }
                }
                text.push_str(&note_marks(p));
                (text, p.list.is_some())
            }
            Block::Table(t) => {
                let rows = super::layout::cells_of(t).into_iter().map(|cells| cells.join("\t"));
                (rows.collect::<Vec<_>>().join("\n"), false)
            }
            _ => continue,
        };
        if text.trim().is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str(if is_list && was_list { "\n" } else { "\n\n" });
        }
        was_list = is_list;
        out.push_str(text.trim_end());
    }
    for (i, note) in doc.notes.iter().enumerate() {
        let p = Paragraph { runs: note.clone(), ..Paragraph::default() };
        let _ = write!(out, "\n\n[{}] {}", i + 1, text_of(&p));
    }
    out.push('\n');
    out
}

fn note_marks(p: &Paragraph) -> String {
    let mut out = String::new();
    for r in &p.runs {
        match &r.what {
            Inline::Text(t) => out.push_str(t),
            Inline::Tab => out.push('\t'),
            Inline::Break => out.push('\n'),
            Inline::Note(n) => _ = write!(out, "[{}]", n + 1),
            _ => {}
        }
    }
    out
}

fn count_as(counting: Counting, value: u32) -> String {
    let letter = |first: u8| char::from(first + (value.max(1) - 1).min(25) as u8).to_string();
    let roman = || {
        let (mut left, mut out) = (value, String::new());
        for (n, t) in [(40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
            while left >= n {
                out.push_str(t);
                left -= n;
            }
        }
        out
    };
    match counting {
        Counting::Digits => value.to_string(),
        Counting::LowerLetters => letter(b'a'),
        Counting::UpperLetters => letter(b'A'),
        Counting::LowerRoman => roman(),
        Counting::UpperRoman => roman().to_uppercase(),
    }
}

#[derive(Default)]
struct Zip {
    data: Vec<u8>,
    index: Vec<u8>,
    count: u16,
}

impl Zip {
    fn add(&mut self, name: &str, content: &[u8], pack: bool) {
        let mut crc = flate2::Crc::new();
        crc.update(content);
        let packed = pack.then(|| {
            let mut e = DeflateEncoder::new(Vec::new(), Compression::default());
            e.write_all(content).and_then(|()| e.finish()).ok()
        });
        let (method, body) = match packed.flatten() {
            Some(p) => (8_u16, p),
            None => (0, content.to_vec()),
        };
        let at = self.data.len() as u32;
        let mut head = Vec::new();
        // Version 2.0, names in UTF-8, and 1 January 1980.
        for v in [20_u16, 0x0800, method, 0, 0x21] {
            head.extend(v.to_le_bytes());
        }
        for v in [crc.sum(), body.len() as u32, content.len() as u32] {
            head.extend(v.to_le_bytes());
        }
        head.extend((name.len() as u16).to_le_bytes());
        head.extend(0_u16.to_le_bytes());
        self.data.extend(0x0403_4b50_u32.to_le_bytes());
        self.data.extend(&head);
        self.data.extend(name.as_bytes());
        self.data.extend(body);
        self.index.extend(0x0201_4b50_u32.to_le_bytes());
        self.index.extend(20_u16.to_le_bytes());
        self.index.extend(&head);
        self.index.extend([0_u8; 10]);
        self.index.extend(at.to_le_bytes());
        self.index.extend(name.as_bytes());
        self.count += 1;
    }

    fn finish(mut self) -> Vec<u8> {
        let at = self.data.len() as u32;
        self.data.extend(&self.index);
        self.data.extend(0x0605_4b50_u32.to_le_bytes());
        self.data.extend([0_u8; 4]);
        self.data.extend(self.count.to_le_bytes());
        self.data.extend(self.count.to_le_bytes());
        self.data.extend((self.index.len() as u32).to_le_bytes());
        self.data.extend(at.to_le_bytes());
        self.data.extend([0_u8; 2]);
        self.data
    }
}

/// Encode red, green and blue bytes as a PNG.
pub fn encode_png(rgb: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut rows = Vec::with_capacity(rgb.len() + height);
    for row in rgb.chunks_exact(width * 3) {
        // Each byte is kept as its difference from the pixel before it, which packs better.
        rows.push(1);
        rows.extend_from_slice(&row[..3]);
        rows.extend(row[3..].iter().zip(row).map(|(now, before)| now.wrapping_sub(*before)));
    }
    let mut packer = flate2::write::ZlibEncoder::new(Vec::new(), Compression::default());
    let packed = packer.write_all(&rows).and_then(|()| packer.finish()).unwrap_or_default();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut head = Vec::new();
    head.extend((width as u32).to_be_bytes());
    head.extend((height as u32).to_be_bytes());
    head.extend([8, 2, 0, 0, 0]);
    for (kind, data) in [(b"IHDR", head), (b"IDAT", packed), (b"IEND", Vec::new())] {
        out.extend((data.len() as u32).to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(&data);
        out.extend(kind);
        out.extend(data);
        out.extend(crc.sum().to_be_bytes());
    }
    out
}

/// Read one of the files in a Word document.
pub fn part_of(docx: &[u8], name: &str) -> Option<String> {
    let number = |at: usize, len: usize| docx.get(at..at + len).map(|b| b.iter().rev().fold(0_usize, |n, b| n << 8 | usize::from(*b)));
    let mut at = 0;
    while number(at, 4)? == 0x0403_4b50 {
        let (method, packed, name_len) = (number(at + 8, 2)?, number(at + 18, 4)?, number(at + 26, 2)?);
        let start = at + 30 + name_len + number(at + 28, 2)?;
        let data = docx.get(start..start + packed)?;
        if docx.get(at + 30..at + 30 + name_len)? == name.as_bytes() {
            let mut out = String::new();
            return match method {
                0 => String::from_utf8(data.to_vec()).ok(),
                _ => std::io::Read::read_to_string(&mut flate2::read::DeflateDecoder::new(data), &mut out).ok().map(|_| out),
            };
        }
        at = start + packed;
    }
    None
}
