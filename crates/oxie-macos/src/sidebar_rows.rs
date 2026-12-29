//! Rows of the sidebar's lists, laid out like the system's own source lists.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::AnyThread;
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezelStyle, NSButton, NSColor, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSImageView, NSLineBreakMode, NSTableCellView,
    NSTextAlignment, NSTextField, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSMutableAttributedString, NSPoint, NSRange, NSRect, NSSize, NSString,
};
use oxie_core::PageIndex;

use crate::glass::sf_symbol_sized;
use crate::notes::NoteItem;

pub const HEADER_HEIGHT: f64 = 30.0;
pub const LINE_ROW_HEIGHT: f64 = 28.0;
const PAD_Y: f64 = 7.0;
/// Room kept for the page number at the end of a row.
const PAGE_WIDTH: f64 = 34.0;
const NOTE_INDENT: f64 = 12.0;

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w.max(1.0), h))
}

fn cell(mtm: MainThreadMarker, w: f64, h: f64) -> Retained<NSTableCellView> {
    NSTableCellView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, w, h))
}

fn stretch(view: &NSView) {
    view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
}

fn stick_right(view: &NSView) {
    view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
}

fn label(mtm: MainThreadMarker, text: &str, size: f64, weight: f64, color: &NSColor) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    l.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
    l.setTextColor(Some(color));
    l.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    l
}

/// A label that wraps to at most `lines` lines and then truncates.
fn wrapping(mtm: MainThreadMarker, text: &str, size: f64, color: &NSColor, lines: isize) -> Retained<NSTextField> {
    let l = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
    l.setSelectable(false);
    l.setFont(Some(&NSFont::systemFontOfSize(size)));
    l.setTextColor(Some(color));
    l.setMaximumNumberOfLines(lines);
    if let Some(c) = l.cell() {
        c.setTruncatesLastVisibleLine(true);
    }
    l
}

fn height_for(l: &NSTextField, w: f64) -> f64 {
    l.sizeThatFits(NSSize::new(w.max(20.0), 1000.0)).height.ceil()
}

fn page_number(mtm: MainThreadMarker, page: PageIndex) -> Retained<NSTextField> {
    let l = label(mtm, &(page.0 + 1).to_string(), 11.0, 0.0, &NSColor::secondaryLabelColor());
    l.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0)));
    l.setAlignment(NSTextAlignment::Right);
    stick_right(&l);
    l
}

/// A section title, with an optional button at its end.
pub fn header(
    mtm: MainThreadMarker,
    w: f64,
    title: &str,
    button: Option<(&str, &str, &AnyObject, Sel)>,
) -> Retained<NSTableCellView> {
    let c = cell(mtm, w, HEADER_HEIGHT);
    let l = label(mtm, title, 11.0, 0.3, &NSColor::secondaryLabelColor());
    l.setFrame(rect(0.0, 6.0, w - 28.0, 15.0));
    stretch(&l);
    c.addSubview(&l);
    if let Some((symbol, tip, target, action)) = button {
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(""),
                Some(target),
                Some(action),
                mtm,
            )
        };
        b.setImage(sf_symbol_sized(symbol, tip, 12.0, 0.2).as_deref());
        b.setBezelStyle(NSBezelStyle::AccessoryBarAction);
        b.setBordered(false);
        b.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        b.setToolTip(Some(&NSString::from_str(tip)));
        b.setFrame(rect(w - 24.0, 1.0, 24.0, 24.0));
        stick_right(&b);
        c.addSubview(&b);
    }
    c
}

/// One line with a page number, optionally led by a symbol.
pub fn line(
    mtm: MainThreadMarker,
    w: f64,
    title: &str,
    symbol: Option<&str>,
    page: Option<PageIndex>,
) -> Retained<NSTableCellView> {
    let c = cell(mtm, w, LINE_ROW_HEIGHT);
    let mut x = 0.0;
    if let Some(name) = symbol {
        let icon = NSImageView::initWithFrame(mtm.alloc(), rect(0.0, 5.0, 16.0, 18.0));
        icon.setImage(sf_symbol_sized(name, title, 12.5, 0.0).as_deref());
        icon.setContentTintColor(Some(&NSColor::controlAccentColor()));
        c.addSubview(&icon);
        unsafe { c.setImageView(Some(&icon)) };
        x = 23.0;
    }
    let l = label(mtm, title, 13.0, 0.0, &NSColor::labelColor());
    l.setFrame(rect(x, 5.0, w - x - PAGE_WIDTH, 18.0));
    l.setToolTip(Some(&NSString::from_str(title)));
    stretch(&l);
    c.addSubview(&l);
    unsafe { c.setTextField(Some(&l)) };
    if let Some(page) = page {
        let n = page_number(mtm, page);
        n.setFrame(rect(w - PAGE_WIDTH, 6.0, PAGE_WIDTH, 15.0));
        c.addSubview(&n);
    }
    c
}

struct NoteLabels {
    quote: Retained<NSTextField>,
    quote_h: f64,
    note: Option<(Retained<NSTextField>, f64)>,
}

impl NoteLabels {
    fn new(mtm: MainThreadMarker, w: f64, item: &NoteItem) -> Self {
        let (title, body) = match (item.quote.is_empty(), item.note.is_empty()) {
            (false, false) => (item.quote.as_str(), Some(item.note.as_str())),
            (false, true) => (item.quote.as_str(), None),
            (true, false) => (item.note.as_str(), None),
            (true, true) => (item.kind.label(), None),
        };
        let quote = wrapping(mtm, title, 12.5, &NSColor::labelColor(), 2);
        let quote_h = height_for(&quote, w - NOTE_INDENT - PAGE_WIDTH);
        let note = body.map(|text| {
            let l = wrapping(mtm, text, 11.5, &NSColor::secondaryLabelColor(), 3);
            let h = height_for(&l, w - NOTE_INDENT);
            (l, h)
        });
        Self { quote, quote_h, note }
    }

    fn height(&self) -> f64 {
        let note = self.note.as_ref().map_or(0.0, |(_, h)| h + 3.0);
        PAD_Y * 2.0 + self.quote_h + note
    }
}

pub fn note_height(mtm: MainThreadMarker, w: f64, item: &NoteItem) -> f64 {
    NoteLabels::new(mtm, w, item).height()
}

/// A highlight or comment: its colour, the text it covers, and what was written about it.
pub fn note(mtm: MainThreadMarker, w: f64, item: &NoteItem) -> Retained<NSTableCellView> {
    let labels = NoteLabels::new(mtm, w, item);
    let h = labels.height();
    let c = cell(mtm, w, h);

    let bar = NSView::initWithFrame(mtm.alloc(), rect(0.0, PAD_Y, 3.0, h - PAD_Y * 2.0));
    bar.setWantsLayer(true);
    if let Some(layer) = bar.layer() {
        let [r, g, b] = item.color.map(|v| f64::from(v) / 255.0);
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0);
        layer.setBackgroundColor(Some(&color.CGColor()));
        layer.setCornerRadius(1.5);
    }
    c.addSubview(&bar);

    let top = h - PAD_Y;
    labels.quote.setFrame(rect(
        NOTE_INDENT,
        top - labels.quote_h,
        w - NOTE_INDENT - PAGE_WIDTH,
        labels.quote_h,
    ));
    stretch(&labels.quote);
    c.addSubview(&labels.quote);
    unsafe { c.setTextField(Some(&labels.quote)) };

    let n = page_number(mtm, item.page);
    n.setFrame(rect(w - PAGE_WIDTH, top - 15.5, PAGE_WIDTH, 15.0));
    c.addSubview(&n);

    if let Some((l, note_h)) = &labels.note {
        l.setFrame(rect(NOTE_INDENT, PAD_Y, w - NOTE_INDENT, *note_h));
        stretch(l);
        c.addSubview(l);
    }
    c.setToolTip(Some(&NSString::from_str(item.kind.label())));
    c
}

pub const SEARCH_ROW_HEIGHT: f64 = 46.0;

/// A search result: the words around the match, with the match itself in bold.
pub fn search_result(
    mtm: MainThreadMarker,
    w: f64,
    snippet: &str,
    query: &str,
    page: PageIndex,
) -> Retained<NSTableCellView> {
    let c = cell(mtm, w, SEARCH_ROW_HEIGHT);
    let l = wrapping(mtm, snippet, 12.0, &NSColor::secondaryLabelColor(), 2);
    if let Some(range) = match_range(snippet, query) {
        let text = NSMutableAttributedString::initWithString(
            NSMutableAttributedString::alloc(),
            &NSString::from_str(snippet),
        );
        let all = NSRange::new(0, snippet.encode_utf16().count());
        let bold = NSFont::systemFontOfSize_weight(12.0, 0.4);
        // SAFETY: Each attribute gets the type AppKit documents for it.
        unsafe {
            text.addAttribute_value_range(NSFontAttributeName, &NSFont::systemFontOfSize(12.0), all);
            text.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::secondaryLabelColor(),
                all,
            );
            text.addAttribute_value_range(NSFontAttributeName, &bold, range);
            text.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::labelColor(),
                range,
            );
        }
        l.setAttributedStringValue(&text);
    }
    l.setFrame(rect(0.0, 7.0, w - PAGE_WIDTH, 32.0));
    stretch(&l);
    c.addSubview(&l);
    unsafe { c.setTextField(Some(&l)) };
    let n = page_number(mtm, page);
    n.setFrame(rect(w - PAGE_WIDTH, SEARCH_ROW_HEIGHT - 22.0, PAGE_WIDTH, 15.0));
    c.addSubview(&n);
    c
}

/// Where the match nearest the middle of the snippet is, in UTF-16 units.
fn match_range(snippet: &str, query: &str) -> Option<NSRange> {
    let fold = |s: &str| -> Vec<char> {
        s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
    };
    let (hay, needle) = (fold(snippet), fold(query.trim()));
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    let middle = (hay.len() - needle.len()) / 2;
    let at = (0..=hay.len() - needle.len())
        .filter(|&i| hay[i..i + needle.len()] == needle[..])
        .min_by_key(|&i| i.abs_diff(middle))?;
    let units = |chars: usize, skip: usize| -> usize {
        snippet.chars().skip(skip).take(chars).map(char::len_utf16).sum()
    };
    Some(NSRange::new(units(at, 0), units(needle.len(), at)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_match_in_the_middle_of_a_snippet_is_found_in_utf16() {
        assert_eq!(match_range("a Cat, the cat", "cat"), Some(NSRange::new(2, 3)));
        assert_eq!(match_range("\u{1F600} été Été x", "ÉTÉ").map(|r| r.length), Some(3));
        assert_eq!(match_range("\u{1F600} dog", "dog"), Some(NSRange::new(3, 3)));
        assert_eq!(match_range("dog", ""), None);
        assert_eq!(match_range("dog", "horse"), None);
    }
}
