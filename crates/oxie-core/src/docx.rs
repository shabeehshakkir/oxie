//! Pure-Rust OOXML Word (`.docx`) and plain-text export builder.
//!
//! Converts extracted page text structure (headings, paragraphs, bold, font sizes)
//! and detected table grids into a valid Word archive with zero external crates.

use std::collections::BTreeMap;

use crate::document::{PageSize, PageText};
use crate::form::{FormFieldKind, PageFormLayout};
use crate::geometry::PageRect;
use crate::text_structure::BlockKind;

/// Per-page input for `.docx` export.
pub struct DocxPageInput {
    pub page_size: PageSize,
    pub text: PageText,
    pub form_layout: Option<PageFormLayout>,
}

/// Export all pages as clean, unwrapped plain text separated by page markers.
pub fn build_plain_text(pages: &[PageText]) -> String {
    let mut out = String::new();
    for (idx, pt) in pages.iter().enumerate() {
        if idx > 0 {
            out.push_str("\n\n--- Page ");
            out.push_str(&(idx + 1).to_string());
            out.push_str(" ---\n\n");
        }
        let page_str = if pt.blocks().is_empty() {
            pt.clean_text(0, pt.chars.len())
        } else {
            let mut blocks = Vec::new();
            for b in pt.blocks() {
                let s = pt.clean_text(b.char_start, b.char_end);
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    blocks.push(trimmed.to_string());
                }
            }
            blocks.join("\n\n")
        };
        out.push_str(page_str.trim());
    }
    out.push('\n');
    out
}

/// Build a valid `.docx` ZIP archive from extracted PDF pages.
pub fn build_docx(title: &str, author: Option<&str>, pages: &[DocxPageInput]) -> Vec<u8> {
    pack_docx(title, author.unwrap_or(""), &build_document_xml(pages))
}

fn pack_docx(title: &str, author: &str, document_xml: &str) -> Vec<u8> {
    let core_xml = build_core_xml(title, author);

    let entries: [(&str, &[u8]); 6] = [
        ("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes()),
        ("_rels/.rels", ROOT_RELS_XML.as_bytes()),
        ("word/_rels/document.xml.rels", DOC_RELS_XML.as_bytes()),
        ("word/styles.xml", STYLES_XML.as_bytes()),
        ("docProps/core.xml", core_xml.as_bytes()),
        ("word/document.xml", document_xml.as_bytes()),
    ];
    build_stored_zip(&entries)
}

/// One paragraph of a document that is written from scratch.
pub(crate) struct Paragraph {
    pub style: &'static str,
    pub text: String,
    pub italic: bool,
}

impl Paragraph {
    pub fn styled(style: &'static str, text: &str) -> Self {
        Self { style, text: text.to_string(), italic: false }
    }
}

pub(crate) fn build_simple_docx(title: &str, paragraphs: &[Paragraph]) -> Vec<u8> {
    let mut xml = String::from(DOCUMENT_START);
    for p in paragraphs {
        let italic = if p.italic { "<w:rPr><w:i/></w:rPr>" } else { "" };
        xml.push_str(&format!(
            "    <w:p><w:pPr><w:pStyle w:val=\"{}\"/></w:pPr><w:r>{italic}<w:t xml:space=\"preserve\">",
            p.style
        ));
        push_xml_escaped(&mut xml, &p.text);
        xml.push_str("</w:t></w:r></w:p>\n");
    }
    push_document_end(&mut xml, PageSize::new(595.0, 842.0));
    pack_docx(title, "", &xml)
}

const DOCUMENT_START: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
"#;

const CONTENT_TYPES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
</Types>"#;

const ROOT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
</Relationships>"#;

const DOC_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

const STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
    <w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri"/><w:sz w:val="22"/></w:rPr>
    <w:pPr><w:spacing w:after="120" w:line="264" w:lineRule="auto"/></w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/><w:basedOn w:val="Normal"/>
    <w:pPr><w:spacing w:before="240" w:after="100"/><w:keepNext/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="36"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading2">
    <w:name w:val="heading 2"/><w:basedOn w:val="Normal"/>
    <w:pPr><w:spacing w:before="200" w:after="80"/><w:keepNext/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="30"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading3">
    <w:name w:val="heading 3"/><w:basedOn w:val="Normal"/>
    <w:pPr><w:spacing w:before="160" w:after="60"/><w:keepNext/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="25"/></w:rPr>
  </w:style>
</w:styles>"#;

fn build_core_xml(title: &str, author: &str) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>"#,
    );
    push_xml_escaped(&mut xml, title);
    xml.push_str("</dc:title>\n  <dc:creator>");
    push_xml_escaped(&mut xml, author);
    xml.push_str("</dc:creator>\n</cp:coreProperties>");
    xml
}

enum DocItem {
    Paragraph {
        y: f32,
        style: &'static str,
        text: String,
        bold: bool,
        font_sz_half_pt: Option<u32>,
    },
    Table {
        y: f32,
        rows: Vec<Vec<String>>,
    },
}

impl DocItem {
    fn y(&self) -> f32 {
        match self {
            Self::Paragraph { y, .. } | Self::Table { y, .. } => *y,
        }
    }
}

fn build_document_xml(pages: &[DocxPageInput]) -> String {
    let mut xml = String::from(DOCUMENT_START);

    let mut last_size = PageSize::new(612.0, 792.0);
    for (p_idx, page) in pages.iter().enumerate() {
        last_size = page.page_size;
        if p_idx > 0 {
            xml.push_str("    <w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>\n");
        }

        let mut items: Vec<DocItem> = Vec::new();
        let mut table_rects: Vec<PageRect> = Vec::new();

        // Collect detected tables first so their text is emitted once as `<w:tbl>`.
        if let Some(form) = &page.form_layout {
            let mut grid: BTreeMap<(usize, usize), String> = BTreeMap::new();
            let mut max_row = 0usize;
            let mut max_col = 0usize;
            let mut min_y = f32::INFINITY;
            for f in &form.fields {
                if let FormFieldKind::TableCell {
                    row,
                    col,
                    existing_text,
                    ..
                } = &f.kind
                {
                    table_rects.push(f.rect);
                    min_y = min_y.min(f.rect.y);
                    max_row = max_row.max(*row);
                    max_col = max_col.max(*col);
                    grid.insert((*row, *col), existing_text.trim().to_string());
                }
            }
            if !grid.is_empty() {
                let mut rows = Vec::with_capacity(max_row + 1);
                for r in 0..=max_row {
                    let mut cols = Vec::with_capacity(max_col + 1);
                    for c in 0..=max_col {
                        cols.push(grid.get(&(r, c)).cloned().unwrap_or_default());
                    }
                    rows.push(cols);
                }
                items.push(DocItem::Table { y: min_y, rows });
            }
        }

        // Collect non-table text blocks.
        let pt = &page.text;
        for block in pt.blocks() {
            let cx = block.rect.x + block.rect.width * 0.5;
            let cy = block.rect.y + block.rect.height * 0.5;
            let inside_table = table_rects
                .iter()
                .any(|tr| tr.contains(crate::geometry::PagePoint::new(cx, cy)));
            if inside_table {
                continue;
            }
            let text = pt.clean_text(block.char_start, block.char_end);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (style, default_bold) = match block.kind {
                BlockKind::Heading { level: 1 } => ("Heading1", true),
                BlockKind::Heading { level: 2 } => ("Heading2", true),
                BlockKind::Heading { level: _ } => ("Heading3", true),
                BlockKind::Paragraph => ("Normal", false),
            };
            let lines = &pt.lines()[block.line_start..block.line_end.min(pt.lines().len())];
            let bold = default_bold || (!lines.is_empty() && lines.iter().all(|l| l.is_bold));
            let font_sz_half_pt = if lines.is_empty() {
                None
            } else {
                let avg: f32 = lines.iter().map(|l| l.avg_font_size).sum::<f32>() / lines.len() as f32;
                if avg.is_finite() && avg > 4.0 {
                    Some((avg * 2.0).round().clamp(12.0, 96.0) as u32)
                } else {
                    None
                }
            };
            items.push(DocItem::Paragraph {
                y: block.rect.y,
                style,
                text: trimmed.to_string(),
                bold,
                font_sz_half_pt,
            });
        }

        // Fallback if structure analysis produced no blocks.
        if items.is_empty() && !pt.is_empty() {
            let raw = pt.clean_text(0, pt.chars.len());
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                items.push(DocItem::Paragraph {
                    y: 0.0,
                    style: "Normal",
                    text: trimmed.to_string(),
                    bold: false,
                    font_sz_half_pt: None,
                });
            }
        }

        items.sort_by(|a, b| a.y().total_cmp(&b.y()));
        for item in items {
            match item {
                DocItem::Paragraph {
                    style,
                    text,
                    bold,
                    font_sz_half_pt,
                    ..
                } => {
                    xml.push_str("    <w:p><w:pPr><w:pStyle w:val=\"");
                    xml.push_str(style);
                    xml.push_str("\"/></w:pPr><w:r><w:rPr>");
                    if bold {
                        xml.push_str("<w:b/>");
                    }
                    if let Some(sz) = font_sz_half_pt
                        && style == "Normal"
                    {
                        xml.push_str("<w:sz w:val=\"");
                        xml.push_str(&sz.to_string());
                        xml.push_str("\"/>");
                    }
                    xml.push_str("</w:rPr><w:t xml:space=\"preserve\">");
                    push_xml_escaped(&mut xml, &text);
                    xml.push_str("</w:t></w:r></w:p>\n");
                }
                DocItem::Table { rows, .. } => {
                    xml.push_str(
                        "    <w:tbl><w:tblPr><w:tblBorders>\
                         <w:top w:val=\"single\" w:sz=\"4\" w:color=\"CBD5E1\"/>\
                         <w:left w:val=\"single\" w:sz=\"4\" w:color=\"CBD5E1\"/>\
                         <w:bottom w:val=\"single\" w:sz=\"4\" w:color=\"CBD5E1\"/>\
                         <w:right w:val=\"single\" w:sz=\"4\" w:color=\"CBD5E1\"/>\
                         <w:insideH w:val=\"single\" w:sz=\"4\" w:color=\"CBD5E1\"/>\
                         <w:insideV w:val=\"single\" w:sz=\"4\" w:color=\"CBD5E1\"/>\
                         </w:tblBorders></w:tblPr>\n",
                    );
                    for row in rows {
                        xml.push_str("      <w:tr>");
                        for cell in row {
                            xml.push_str("<w:tc><w:p><w:r><w:t xml:space=\"preserve\">");
                            push_xml_escaped(&mut xml, &cell);
                            xml.push_str("</w:t></w:r></w:p></w:tc>");
                        }
                        xml.push_str("</w:tr>\n");
                    }
                    xml.push_str("    </w:tbl>\n");
                }
            }
        }
    }

    push_document_end(&mut xml, last_size);
    xml
}

fn push_document_end(xml: &mut String, size: PageSize) {
    let w_twips = (size.width_pt * 20.0).round().max(1440.0) as u32;
    let h_twips = (size.height_pt * 20.0).round().max(1440.0) as u32;
    xml.push_str(&format!(
        "    <w:sectPr><w:pgSz w:w=\"{w_twips}\" w:h=\"{h_twips}\"/><w:pgMar w:top=\"1080\" w:right=\"1080\" w:bottom=\"1080\" w:left=\"1080\"/></w:sectPr>\n  </w:body>\n</w:document>"
    ));
}

fn push_xml_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(' '),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
}

/// Standard IEEE CRC-32 checksum used by PKZIP headers.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Minimal pure-Rust PKZIP writer using method 0 (STORE).
fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    for &(name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        let len = data.len() as u32;
        let local_offset = out.len() as u32;

        // Local file header (30 bytes + name + data)
        out.extend_from_slice(&0x0403_4B50_u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory file header
        central.extend_from_slice(&0x0201_4B50_u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method STORE
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);

    // End of central directory record (22 bytes)
    out.extend_from_slice(&0x0605_4B50_u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{PageIndex, TextChar};
    use crate::form::{FormField, FormFieldSource};

    fn text_line(s: &str, y: f32, size: f32, weight: i32) -> Vec<TextChar> {
        let mut x = 50.0;
        s.chars()
            .map(|ch| {
                let w = size * 0.52;
                let tc = TextChar {
                    ch,
                    rect: PageRect::new(x, y, w, size),
                    font_size: size,
                    font_weight: weight,
                    is_hyphen: false,
                    is_generated: false,
                };
                x += w;
                tc
            })
            .collect()
    }

    #[test]
    fn builds_valid_docx_zip_with_headings_tables_and_breaks() {
        let mut p1_chars = text_line("Quarterly Report", 50.0, 20.0, 700);
        p1_chars.extend(text_line("Revenue grew strongly & beat targets.", 90.0, 11.0, 400));
        let p1_text = PageText::from_chars(p1_chars);

        let form = PageFormLayout {
            page: PageIndex::new(0),
            has_acro_widgets: false,
            fields: vec![
                FormField {
                    id: 0,
                    page: PageIndex::new(0),
                    rect: PageRect::new(50.0, 140.0, 100.0, 20.0),
                    source: FormFieldSource::DetectedFlat,
                    kind: FormFieldKind::TableCell {
                        row: 0,
                        col: 0,
                        col_count: 2,
                        existing_text: "Item".to_string(),
                    },
                    name: "R1C1".to_string(),
                    font_size_pt: 11.0,
                    read_only: false,
                },
                FormField {
                    id: 1,
                    page: PageIndex::new(0),
                    rect: PageRect::new(150.0, 140.0, 100.0, 20.0),
                    source: FormFieldSource::DetectedFlat,
                    kind: FormFieldKind::TableCell {
                        row: 0,
                        col: 1,
                        col_count: 2,
                        existing_text: "Total".to_string(),
                    },
                    name: "R1C2".to_string(),
                    font_size_pt: 11.0,
                    read_only: false,
                },
            ],
            ..PageFormLayout::empty(PageIndex::new(0))
        };

        let p2_text = PageText::from_chars(text_line("Page Two Notes", 50.0, 12.0, 400));
        let bytes = build_docx(
            "Q4 <Summary>",
            Some("Alice"),
            &[
                DocxPageInput {
                    page_size: PageSize::new(612.0, 792.0),
                    text: p1_text,
                    form_layout: Some(form),
                },
                DocxPageInput {
                    page_size: PageSize::new(612.0, 792.0),
                    text: p2_text,
                    form_layout: None,
                },
            ],
        );

        assert!(bytes.starts_with(b"PK\x03\x04"), "ZIP local header expected");
        assert!(bytes.windows(4).any(|w| w == b"PK\x05\x06"), "ZIP EOCD expected");
        let raw = String::from_utf8_lossy(&bytes);
        assert!(raw.contains("Q4 &lt;Summary&gt;"));
        assert!(raw.contains("Quarterly Report"));
        assert!(raw.contains("&amp; beat targets"));
        assert!(raw.contains("<w:tbl>"));
        assert!(raw.contains("<w:br w:type=\"page\"/>"));
        assert!(raw.contains("Page Two Notes"));
    }

    #[test]
    fn builds_plain_text_with_page_breaks() {
        let p1 = PageText::from_chars(text_line("Alpha", 50.0, 11.0, 400));
        let p2 = PageText::from_chars(text_line("Beta", 50.0, 11.0, 400));
        let txt = build_plain_text(&[p1, p2]);
        assert!(txt.contains("Alpha"));
        assert!(txt.contains("--- Page 2 ---"));
        assert!(txt.contains("Beta"));
    }
}
