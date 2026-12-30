//! The sheet that shows how a PDF is cited, where its details can be corrected.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSBackingStoreType, NSBox, NSBoxType, NSButton, NSColor, NSControlSize, NSControlStateValueOff,
    NSControlStateValueOn, NSControlTextEditingDelegate, NSFont, NSLineBreakMode, NSPanel, NSPopUpButton,
    NSProgressIndicator, NSProgressIndicatorStyle, NSSegmentSwitchTracking, NSSegmentedControl, NSTextAlignment,
    NSTextField, NSTextFieldDelegate, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use oxie_core::citation::{CitationStyle, RefKind, Reference, authors_text, bibtex, clean_doi, parse_authors, plain_text};
use oxie_pdfium::PdfiumEngine;

use crate::quote;
use crate::references;

const WIDTH: f64 = 500.0;
const HEIGHT: f64 = 492.0;
const PAD: f64 = 20.0;
const LABEL: f64 = 84.0;
const FIELD_X: f64 = PAD + LABEL + 10.0;
const FIELD_W: f64 = WIDTH - FIELD_X - PAD;
const STEP: f64 = 32.0;

struct Views {
    panel: Retained<NSPanel>,
    kind: Retained<NSPopUpButton>,
    title: Retained<NSTextField>,
    authors: Retained<NSTextField>,
    year: Retained<NSTextField>,
    volume: Retained<NSTextField>,
    issue: Retained<NSTextField>,
    pages: Retained<NSTextField>,
    container: Retained<NSTextField>,
    publisher: Retained<NSTextField>,
    doi: Retained<NSTextField>,
    look_up: Retained<NSButton>,
    spinner: Retained<NSProgressIndicator>,
    online: Retained<NSButton>,
    style: Retained<NSSegmentedControl>,
    preview: Retained<NSTextField>,
    message: Retained<NSTextField>,
}

pub struct ReferenceSheetIvars {
    path: PathBuf,
    parent: Retained<NSWindow>,
    changed: Box<dyn Fn()>,
    views: OnceCell<Views>,
    /// Something was typed, which an answer must not replace.
    typed: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieReferenceSheet"]
    #[ivars = ReferenceSheetIvars]
    pub struct ReferenceSheet;

    unsafe impl NSObjectProtocol for ReferenceSheet {}
    unsafe impl NSControlTextEditingDelegate for ReferenceSheet {}
    unsafe impl NSTextFieldDelegate for ReferenceSheet {}

    impl ReferenceSheet {
        #[unsafe(method(controlTextDidChange:))]
        fn text_changed(&self, _n: &NSNotification) {
            self.ivars().typed.set(true);
            self.say("");
            self.preview();
        }

        #[unsafe(method(refKind:))]
        fn kind_changed(&self, _s: Option<&AnyObject>) {
            self.ivars().typed.set(true);
            self.preview();
        }

        #[unsafe(method(refStyle:))]
        fn style_changed(&self, _s: Option<&AnyObject>) {
            let at = self.views().style.selectedSegment().max(0) as usize;
            references::set_style(CitationStyle::ALL[at.min(CitationStyle::ALL.len() - 1)]);
            self.preview();
        }

        #[unsafe(method(refOnline:))]
        fn online_changed(&self, _s: Option<&AnyObject>) {
            references::set_looks_up(self.views().online.state() == NSControlStateValueOn);
        }

        #[unsafe(method(refLookUp:))]
        fn look_up(&self, _s: Option<&AnyObject>) {
            let Some(doi) = clean_doi(&self.views().doi.stringValue().to_string()) else {
                self.say("A DOI looks like 10.1016/j.cor.2020.105105.");
                return;
            };
            self.busy(true);
            let done = references::MainOnly::new(());
            std::thread::spawn(move || {
                let found = references::fetch(&doi);
                dispatch2::DispatchQueue::main().exec_async(move || {
                    done.take();
                    with_open(|sheet| {
                        sheet.busy(false);
                        match found {
                            Some(found) => {
                                sheet.fill(&found);
                                sheet.ivars().typed.set(true);
                            }
                            None => sheet.say("No details were found for this DOI."),
                        }
                    });
                });
            });
        }

        #[unsafe(method(refCopy:))]
        fn copy_citation(&self, _s: Option<&AnyObject>) {
            let citation = self.reference().cite(references::style());
            quote::copy(&[quote::pieces(citation.clone())], &plain_text(&citation));
            self.say("Copied.");
        }

        #[unsafe(method(refCopyBibtex:))]
        fn copy_bibtex(&self, _s: Option<&AnyObject>) {
            crate::pdf_view::write_pasteboard(&bibtex(&[self.reference()]));
            self.say("Copied as BibTeX.");
        }

        #[unsafe(method(refSave:))]
        fn save(&self, _s: Option<&AnyObject>) {
            let reference = self.reference();
            if self.ivars().typed.get() && !reference.title.is_empty() {
                references::keep(vec![(self.ivars().path.clone(), reference)]);
            }
            self.close();
            (self.ivars().changed)();
        }

        #[unsafe(method(refCancel:))]
        fn cancel(&self, _s: Option<&AnyObject>) {
            self.close();
        }
    }
);

thread_local! {
    static OPEN: RefCell<Option<Retained<ReferenceSheet>>> = const { RefCell::new(None) };
}

fn with_open(f: impl FnOnce(&ReferenceSheet)) {
    if let Some(sheet) = OPEN.with_borrow(Clone::clone) {
        f(&sheet);
    }
}

/// Show how the PDF at `path` is cited. `guess` is used until more is known. `changed` runs
/// after the details were saved.
pub fn show(
    mtm: MainThreadMarker,
    parent: &Retained<NSWindow>,
    engine: PdfiumEngine,
    path: &Path,
    guess: Reference,
    changed: Box<dyn Fn()>,
) {
    if OPEN.with_borrow(Option::is_some) || parent.attachedSheet().is_some() {
        return;
    }
    let this = mtm.alloc().set_ivars(ReferenceSheetIvars {
        path: path.to_path_buf(),
        parent: parent.clone(),
        changed,
        views: OnceCell::new(),
        typed: Cell::new(false),
    });
    let sheet: Retained<ReferenceSheet> = unsafe { msg_send![super(this), init] };
    let _ = sheet.ivars().views.set(build(mtm, &sheet));
    let known = references::known(path);
    let looking = known.is_none() && references::looks_up();
    sheet.fill(&known.unwrap_or(guess));
    // So that Tab moves from one field to the next.
    sheet.views().panel.recalculateKeyViewLoop();
    parent.beginSheet_completionHandler(&sheet.views().panel, None);
    OPEN.set(Some(sheet.clone()));
    if looking {
        sheet.busy(true);
        let path = path.to_path_buf();
        references::complete(engine, vec![path.clone()], move || {
            with_open(|sheet| {
                if sheet.ivars().path != path {
                    return;
                }
                sheet.busy(false);
                match references::known(&path) {
                    Some(found) if !sheet.ivars().typed.get() => sheet.fill(&found),
                    Some(_) => {}
                    None => sheet.say("No DOI was found. Fill in what is missing."),
                }
            });
        });
    }
}

impl ReferenceSheet {
    fn views(&self) -> &Views {
        self.ivars().views.get().expect("the views are made with the sheet")
    }

    fn close(&self) {
        let v = self.views();
        self.ivars().parent.endSheet(&v.panel);
        v.panel.orderOut(None);
        OPEN.set(None);
    }

    fn say(&self, text: &str) {
        self.views().message.setStringValue(&NSString::from_str(text));
    }

    fn busy(&self, on: bool) {
        let v = self.views();
        v.look_up.setEnabled(!on);
        unsafe {
            if on { v.spinner.startAnimation(None) } else { v.spinner.stopAnimation(None) }
        }
        self.say(if on { "Looking up details…" } else { "" });
    }

    fn fill(&self, r: &Reference) {
        let v = self.views();
        let at = RefKind::ALL.iter().position(|k| *k == r.kind).unwrap_or(0);
        v.kind.selectItemAtIndex(at as isize);
        let authors = authors_text(&r.authors);
        for (field, text) in [
            (&v.title, &r.title),
            (&v.authors, &authors),
            (&v.year, &r.year),
            (&v.volume, &r.volume),
            (&v.issue, &r.issue),
            (&v.pages, &r.pages),
            (&v.container, &r.container),
            (&v.publisher, &r.publisher),
            (&v.doi, &r.doi),
        ] {
            field.setStringValue(&NSString::from_str(text));
        }
        self.preview();
    }

    /// What the fields say now.
    fn reference(&self) -> Reference {
        let v = self.views();
        let text = |f: &NSTextField| f.stringValue().to_string().trim().to_string();
        let doi = text(&v.doi);
        Reference {
            kind: RefKind::ALL[(v.kind.indexOfSelectedItem().max(0) as usize).min(RefKind::ALL.len() - 1)],
            title: text(&v.title),
            authors: parse_authors(&text(&v.authors)),
            year: text(&v.year),
            container: text(&v.container),
            volume: text(&v.volume),
            issue: text(&v.issue),
            pages: text(&v.pages),
            publisher: text(&v.publisher),
            doi: clean_doi(&doi).unwrap_or(doi),
        }
    }

    fn preview(&self) {
        let text = plain_text(&self.reference().cite(references::style()));
        self.views().preview.setStringValue(&NSString::from_str(&text));
    }
}

fn build(mtm: MainThreadMarker, target: &Retained<ReferenceSheet>) -> Views {
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, HEIGHT)),
        NSWindowStyleMask::Titled,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    let content = panel.contentView().expect("a panel has a content view");
    // Measured down from the top.
    let put = |view: &NSView, x: f64, y: f64, w: f64, h: f64| {
        view.setFrame(NSRect::new(NSPoint::new(x, HEIGHT - y - h), NSSize::new(w, h)));
        content.addSubview(view);
    };
    let label = |text: &str, size: f64, weight: f64, color: &NSColor| {
        let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        l.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
        l.setTextColor(Some(color));
        l
    };
    let caption = |text: &str, x: f64, y: f64, w: f64| {
        let l = label(text, 13.0, 0.0, &NSColor::secondaryLabelColor());
        l.setAlignment(NSTextAlignment::Right);
        put(&l, x, y + 3.0, w, 17.0);
    };
    let field = |name: &str, hint: &str, x: f64, y: f64, w: f64| {
        let f = NSTextField::new(mtm);
        f.setPlaceholderString(Some(&NSString::from_str(hint)));
        f.setAccessibilityLabel(Some(&NSString::from_str(name)));
        f.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        f.setUsesSingleLineMode(true);
        unsafe { f.setDelegate(Some(ProtocolObject::from_ref(&**target))) };
        put(&f, x, y, w, 24.0);
        f
    };
    let button = |title: &str, action, key: &str| {
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(target), Some(action), mtm)
        };
        b.setKeyEquivalent(&NSString::from_str(key));
        b
    };
    let row = |name: &str, hint: &str, y: f64| {
        caption(name, PAD, y, LABEL);
        field(name, hint, FIELD_X, y, FIELD_W)
    };

    put(&label("Citation", 15.0, 0.3, &NSColor::labelColor()), PAD, 18.0, 300.0, 20.0);
    let kind = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), NSRect::ZERO, false);
    for k in RefKind::ALL {
        kind.addItemWithTitle(&NSString::from_str(k.label()));
    }
    kind.setAccessibilityLabel(Some(&NSString::from_str("Type")));
    unsafe {
        kind.setTarget(Some(target));
        kind.setAction(Some(sel!(refKind:)));
    }
    put(&kind, WIDTH - PAD - 170.0, 15.0, 170.0, 26.0);

    let mut y = 56.0;
    let title = row("Title", "", y);
    y += STEP;
    let authors = row("Authors", "Family, Given; Family, Given", y);
    y += STEP;
    let container = row("Published in", "Journal or book", y);
    y += STEP;
    caption("Year", PAD, y, LABEL);
    let year = field("Year", "", FIELD_X, y, 46.0);
    let mut x = FIELD_X + 46.0;
    let mut next = |name: &str, label: f64, w: f64| {
        caption(name, x, y, label);
        let f = field(name, "", x + label + 6.0, y, w);
        x += label + 6.0 + w;
        f
    };
    let (volume, issue) = (next("Volume", 56.0, 40.0), next("Issue", 44.0, 40.0));
    let pages = next("Pages", 48.0, FIELD_W - 46.0 - 102.0 - 90.0 - 54.0);
    y += STEP;
    let publisher = row("Publisher", "", y);
    y += STEP;
    caption("DOI", PAD, y, LABEL);
    let doi = field("DOI", "10.…", FIELD_X, y, FIELD_W - 94.0);
    let look_up = button("Look Up", sel!(refLookUp:), "");
    put(&look_up, WIDTH - PAD - 86.0, y - 3.0, 86.0, 30.0);
    y += STEP;
    let online = unsafe {
        NSButton::checkboxWithTitle_target_action(
            &NSString::from_str("Look up missing details online"),
            Some(target),
            Some(sel!(refOnline:)),
            mtm,
        )
    };
    online.setState(if references::looks_up() { NSControlStateValueOn } else { NSControlStateValueOff });
    online.setToolTip(Some(&NSString::from_str("Only the DOI is sent, to doi.org, and only when you cite a PDF.")));
    put(&online, FIELD_X, y, FIELD_W, 18.0);
    y += 32.0;

    let group = NSBox::new(mtm);
    group.setBoxType(NSBoxType::Custom);
    group.setCornerRadius(10.0);
    group.setBorderWidth(0.0);
    group.setFillColor(&NSColor::labelColor().colorWithAlphaComponent(0.05));
    put(&group, PAD, y, WIDTH - PAD * 2.0, 142.0);
    let names: Vec<_> = CitationStyle::ALL.iter().map(|s| NSString::from_str(s.label())).collect();
    let style = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &NSArray::from_retained_slice(&names),
            NSSegmentSwitchTracking::SelectOne,
            Some(target),
            Some(sel!(refStyle:)),
            mtm,
        )
    };
    let chosen = CitationStyle::ALL.iter().position(|s| *s == references::style()).unwrap_or(0);
    style.setSelectedSegment(chosen as isize);
    put(&style, PAD + 12.0, y + 11.0, 210.0, 24.0);
    let bib = button("Copy BibTeX", sel!(refCopyBibtex:), "");
    let copy = button("Copy", sel!(refCopy:), "");
    put(&copy, WIDTH - PAD - 12.0 - 70.0, y + 8.0, 70.0, 30.0);
    put(&bib, WIDTH - PAD - 12.0 - 70.0 - 8.0 - 110.0, y + 8.0, 110.0, 30.0);
    let preview = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
    preview.setFont(Some(&NSFont::systemFontOfSize(12.5)));
    preview.setAccessibilityLabel(Some(&NSString::from_str("Citation")));
    put(&preview, PAD + 14.0, y + 46.0, WIDTH - PAD * 2.0 - 28.0, 88.0);

    let spinner = NSProgressIndicator::new(mtm);
    spinner.setStyle(NSProgressIndicatorStyle::Spinning);
    spinner.setControlSize(NSControlSize::Small);
    spinner.setDisplayedWhenStopped(false);
    put(&spinner, WIDTH - PAD - 51.0, 56.0 + STEP * 6.0, 16.0, 16.0);
    let message = label("", 11.0, 0.0, &NSColor::secondaryLabelColor());
    put(&message, PAD, HEIGHT - 38.0, 260.0, 15.0);
    let save = button("Done", sel!(refSave:), "\r");
    put(&save, WIDTH - PAD - 86.0, HEIGHT - 46.0, 86.0, 30.0);
    let cancel = button("Cancel", sel!(refCancel:), "\u{1b}");
    put(&cancel, WIDTH - PAD - 86.0 - 8.0 - 86.0, HEIGHT - 46.0, 86.0, 30.0);
    panel.setInitialFirstResponder(Some(&title));

    Views {
        panel, kind, title, authors, year, volume, issue, pages, container, publisher, doi, look_up, spinner, online,
        style, preview, message,
    }
}
