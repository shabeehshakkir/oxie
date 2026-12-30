//! Puts quotes and citations on the clipboard, with their italics and links for the apps that
//! show them.

use std::cell::Cell;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSAttributedStringAppKitDocumentFormats as _, NSFont, NSFontAttributeName, NSFontManager, NSFontTraitMask,
    NSLinkAttributeName, NSPasteboard, NSPasteboardTypeHTML, NSPasteboardTypeRTF, NSPasteboardTypeString,
};
use objc2_foundation::{MainThreadMarker, NSDictionary, NSMutableAttributedString, NSRange, NSString};
use oxie_core::citation::Span;

/// Some text, in italics or as a link.
#[derive(Debug, Clone, Default)]
pub struct Piece {
    pub text: String,
    pub italic: bool,
    pub link: String,
}

impl Piece {
    pub fn plain(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Self::default() }
    }

    pub fn linked(text: impl Into<String>, link: &str) -> Self {
        Self { text: text.into(), italic: false, link: link.into() }
    }
}

/// A citation in pieces. The address at its end becomes a link.
pub fn pieces(citation: Vec<Span>) -> Vec<Piece> {
    let piece = |s: Span| {
        let link = if s.text.starts_with("https://") { s.text.clone() } else { String::new() };
        Piece { text: s.text, italic: s.italic, link }
    };
    citation.into_iter().map(piece).collect()
}

/// A quote whose citation leads back to it, and the same as plain text.
pub fn quoted(text: &str, citation: &str, link: &str) -> (Vec<Piece>, String) {
    let quote = format!("“{}” ", text.trim());
    let plain = format!("{quote}{citation}\n{link}");
    (vec![Piece::plain(quote), Piece::linked(citation, link)], plain)
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\n', "<br>")
}

fn html(paragraphs: &[Vec<Piece>]) -> String {
    let piece = |p: &Piece| {
        let mut out = escaped(&p.text);
        if p.italic {
            out = format!("<i>{out}</i>");
        }
        if !p.link.is_empty() {
            out = format!("<a href=\"{}\">{out}</a>", escaped(&p.link));
        }
        out
    };
    let body: String = paragraphs.iter().map(|p| format!("<p>{}</p>", p.iter().map(piece).collect::<String>())).collect();
    format!("<meta charset=\"utf-8\">{body}")
}

fn rtf(paragraphs: &[Vec<Piece>]) -> Option<Retained<objc2_foundation::NSData>> {
    let mtm = MainThreadMarker::new()?;
    let text = NSMutableAttributedString::new();
    let font = NSFont::userFontOfSize(12.0)?;
    let slanted = NSFontManager::sharedFontManager(mtm).convertFont_toHaveTrait(&font, NSFontTraitMask::ItalicFontMask);
    let end = Piece::plain("\n");
    for (i, paragraph) in paragraphs.iter().enumerate() {
        let gap = (i > 0).then_some(&end);
        for p in gap.into_iter().chain(paragraph) {
            let font: &AnyObject = if p.italic { &slanted } else { &font };
            let link = NSString::from_str(&p.link);
            let attributes = unsafe {
                if p.link.is_empty() {
                    NSDictionary::from_slices(&[NSFontAttributeName], &[font])
                } else {
                    NSDictionary::from_slices(&[NSFontAttributeName, NSLinkAttributeName], &[font, link.as_ref()])
                }
            };
            let piece = unsafe {
                objc2_foundation::NSAttributedString::initWithString_attributes(
                    objc2_foundation::NSAttributedString::alloc(),
                    &NSString::from_str(&p.text),
                    Some(&attributes),
                )
            };
            text.appendAttributedString(&piece);
        }
    }
    unsafe { text.RTFFromRange_documentAttributes(NSRange::new(0, text.length()), &NSDictionary::new()) }
}

thread_local! {
    /// The state of the clipboard after the last copy.
    static COPIED: Cell<isize> = const { Cell::new(-1) };
}

/// Copy `paragraphs`, and `plain` for apps that take only text.
pub fn copy(paragraphs: &[Vec<Piece>], plain: &str) {
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    unsafe {
        if let Some(rtf) = rtf(paragraphs) {
            board.setData_forType(Some(&rtf), NSPasteboardTypeRTF);
        }
        board.setString_forType(&NSString::from_str(&html(paragraphs)), NSPasteboardTypeHTML);
        board.setString_forType(&NSString::from_str(plain), NSPasteboardTypeString);
    }
    COPIED.set(board.changeCount());
}

/// Whether nothing else has been copied since.
pub fn is_still_there() -> bool {
    NSPasteboard::generalPasteboard().changeCount() == COPIED.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_leads_back_to_its_page() {
        let (rich, plain) = quoted(" Some words. ", "(Wang, 2021, p. 4)", "oxie://open/1f?page=4&at=1,2");
        assert_eq!(plain, "“Some words.” (Wang, 2021, p. 4)\noxie://open/1f?page=4&at=1,2");
        assert_eq!(
            html(&[rich]),
            "<meta charset=\"utf-8\"><p>“Some words.” <a href=\"oxie://open/1f?page=4&amp;at=1,2\">(Wang, 2021, p. 4)</a></p>"
        );
    }

    #[test]
    fn text_cannot_break_out_of_the_markup() {
        let p = vec![Piece::plain("a < b & \"c\" "), Piece { italic: true, ..Piece::linked("d", "https://x/\"y") }];
        assert_eq!(
            html(&[p]),
            "<meta charset=\"utf-8\"><p>a &lt; b &amp; &quot;c&quot; <a href=\"https://x/&quot;y\"><i>d</i></a></p>"
        );
    }
}
