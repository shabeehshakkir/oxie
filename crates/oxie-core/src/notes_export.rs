//! Writes highlights and notes from several documents as one Word or Markdown file.

use std::fmt::Write as _;

use crate::docx::{Paragraph, build_simple_docx};

/// The notes of one document.
#[derive(Debug, Clone, Default)]
pub struct NotesSection {
    pub title: String,
    /// Author and file, for example.
    pub detail: String,
    pub notes: Vec<ExportedNote>,
}

#[derive(Debug, Clone, Default)]
pub struct ExportedNote {
    /// Counted from 1.
    pub page: u32,
    pub quote: String,
    pub note: String,
}

pub fn notes_to_docx(title: &str, sections: &[NotesSection]) -> Vec<u8> {
    let mut out = vec![Paragraph::styled("Heading1", title)];
    for s in sections {
        out.push(Paragraph::styled("Heading2", &s.title));
        if !s.detail.is_empty() {
            out.push(Paragraph::styled("Normal", &s.detail));
        }
        for n in &s.notes {
            if n.quote.is_empty() {
                out.push(Paragraph::styled("Normal", &format!("{} (p. {})", n.note, n.page)));
                continue;
            }
            out.push(Paragraph::styled("Normal", &format!("“{}” (p. {})", n.quote, n.page)));
            if !n.note.is_empty() {
                out.push(Paragraph { italic: true, ..Paragraph::styled("Normal", &format!("Note: {}", n.note)) });
            }
        }
    }
    build_simple_docx(title, &out)
}

pub fn notes_to_markdown(title: &str, sections: &[NotesSection]) -> String {
    let one_line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = format!("# {}\n", one_line(title));
    for s in sections {
        let _ = write!(out, "\n## {}\n", one_line(&s.title));
        if !s.detail.is_empty() {
            let _ = write!(out, "\n{}\n", one_line(&s.detail));
        }
        for n in &s.notes {
            if n.quote.is_empty() {
                let _ = write!(out, "\n{} (p. {})\n", one_line(&n.note), n.page);
                continue;
            }
            let _ = write!(out, "\n> {} (p. {})\n", one_line(&n.quote), n.page);
            if !n.note.is_empty() {
                let _ = write!(out, "\nNote: {}\n", one_line(&n.note));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_keep_their_page_and_document() {
        let sections = [NotesSection {
            title: "Flow & shop".into(),
            detail: "B. Smith".into(),
            notes: vec![
                ExportedNote { page: 3, quote: "a <quote>".into(), note: "mine\ntoo".into() },
                ExportedNote { page: 4, quote: String::new(), note: "only a comment".into() },
            ],
        }];
        assert_eq!(
            notes_to_markdown("Highlights", &sections),
            "# Highlights\n\n## Flow & shop\n\nB. Smith\n\n> a <quote> (p. 3)\n\nNote: mine too\n\nonly a comment (p. 4)\n"
        );
        let docx = notes_to_docx("Highlights", &sections);
        let text = String::from_utf8_lossy(&docx);
        assert!(text.contains("Flow &amp; shop"));
        assert!(text.contains("“a &lt;quote&gt;” (p. 3)"));
        assert!(text.contains("<w:i/>"));
    }
}
