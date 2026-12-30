//! The Redact panel: find text, see every match marked on the page, choose, then remove it.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSBorderType, NSButton, NSColor, NSControlStateValueMixed, NSControlStateValueOff,
    NSControlStateValueOn, NSControlTextEditingDelegate, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSPanel, NSPopUpButton, NSScrollView,
    NSSearchField, NSSearchFieldDelegate, NSTableColumn, NSTableView, NSTableViewDataSource, NSTableViewDelegate,
    NSTableViewStyle, NSTextAlignment, NSTextField, NSTextFieldDelegate, NSView, NSWindow,
    NSWindowDelegate, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSMutableAttributedString, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRange,
    NSRect, NSSize, NSString,
};
use oxie_core::{DocumentCommand, PageIndex, RedactionMatch, RedactionRegion, find_redaction_matches};

use crate::pdf_view::OxiePdfView;
use crate::state::TabStateRc;

const WIDTH: f64 = 400.0;
const HEIGHT: f64 = 480.0;
const PAD: f64 = 16.0;
const ROW_HEIGHT: f64 = 46.0;

pub struct RedactIvars {
    state: TabStateRc,
    pdf_view: Retained<OxiePdfView>,
    search: Retained<NSSearchField>,
    scope: Retained<NSPopUpButton>,
    case: Retained<NSButton>,
    all: Retained<NSButton>,
    empty: Retained<NSTextField>,
    hint: Retained<NSTextField>,
    apply: Retained<NSButton>,
    table: Retained<NSTableView>,
    matches: RefCell<Vec<(PageIndex, RedactionMatch)>>,
    /// Matches the user wants to keep in the document.
    kept: RefCell<HashSet<(PageIndex, usize)>>,
    /// How many were removed last, until the search changes.
    removed: Cell<usize>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieRedactHandler"]
    #[ivars = RedactIvars]
    pub struct RedactHandler;

    unsafe impl NSObjectProtocol for RedactHandler {}
    unsafe impl NSControlTextEditingDelegate for RedactHandler {}

    unsafe impl NSTextFieldDelegate for RedactHandler {}
    unsafe impl NSSearchFieldDelegate for RedactHandler {}

    unsafe impl NSWindowDelegate for RedactHandler {
        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _n: &NSNotification) {
            self.ivars().matches.borrow_mut().clear();
            self.show_marks();
        }
    }

    unsafe impl NSTableViewDataSource for RedactHandler {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn rows(&self, _table: &NSTableView) -> isize {
            self.ivars().matches.borrow().len() as isize
        }
    }

    unsafe impl NSTableViewDelegate for RedactHandler {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn row_view(
            &self,
            _table: &NSTableView,
            _column: Option<&NSTableColumn>,
            row: isize,
        ) -> Option<Retained<NSView>> {
            self.build_row(row)
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selected(&self, _n: &NSNotification) {
            let v = self.ivars();
            let target = usize::try_from(v.table.selectedRow()).ok().and_then(|row| {
                let matches = v.matches.borrow();
                let (page, found) = matches.get(row)?;
                Some((*page, *found.rects.first()?))
            });
            if let Some((page, rect)) = target {
                v.state.borrow_mut().reveal_rect(page, rect);
                v.pdf_view.render_now();
            }
        }
    }

    impl RedactHandler {
        #[unsafe(method(controlTextDidChange:))]
        fn typed(&self, _n: &NSNotification) {
            self.search_again();
        }

        #[unsafe(method(redactOption:))]
        fn option(&self, _sender: Option<&AnyObject>) {
            self.search_again();
        }

        #[unsafe(method(redactToggle:))]
        fn toggle(&self, sender: &NSButton) {
            let v = self.ivars();
            if let Some((page, found)) = v.matches.borrow().get(sender.tag() as usize) {
                let key = (*page, found.start);
                let mut kept = v.kept.borrow_mut();
                if sender.state() == NSControlStateValueOn {
                    kept.remove(&key);
                } else {
                    kept.insert(key);
                }
            }
            self.sync();
        }

        #[unsafe(method(redactToggleAll:))]
        fn toggle_all(&self, _sender: Option<&AnyObject>) {
            let v = self.ivars();
            {
                let mut kept = v.kept.borrow_mut();
                if kept.is_empty() {
                    kept.extend(v.matches.borrow().iter().map(|(page, m)| (*page, m.start)));
                } else {
                    kept.clear();
                }
            }
            v.table.reloadData();
            self.sync();
        }

        #[unsafe(method(redactApply:))]
        fn apply(&self, _sender: Option<&AnyObject>) {
            let v = self.ivars();
            let (regions, count) = self.chosen();
            if regions.is_empty() {
                return;
            }
            v.state.borrow_mut().submit_command(DocumentCommand::RedactRegions { regions });
            // The changed pages are read again once they are ready.
            {
                let kept = v.kept.borrow();
                v.matches.borrow_mut().retain(|(page, m)| kept.contains(&(*page, m.start)));
            }
            v.removed.set(count);
            v.table.reloadData();
            self.sync();
        }
    }
);

impl RedactHandler {
    fn build_row(&self, row: isize) -> Option<Retained<NSView>> {
        let matches = self.ivars().matches.borrow();
        let (page, found) = matches.get(usize::try_from(row).ok()?)?;
        let on = !self.ivars().kept.borrow().contains(&(*page, found.start));
        let mtm = MainThreadMarker::from(self);
        // Clear of the scroller, whether or not it is showing.
        let w = WIDTH - PAD * 2.0 - 20.0;
        let view = NSView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, w, ROW_HEIGHT));

        let tick = checkbox(mtm, "", self, sel!(redactToggle:));
        tick.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        tick.setTag(row);
        tick.setFrame(rect(4.0, (ROW_HEIGHT - 18.0) * 0.5, 20.0, 18.0));
        view.addSubview(&tick);

        let text = NSMutableAttributedString::initWithString(
            NSMutableAttributedString::alloc(),
            &NSString::from_str(&format!("{}{}{}", found.before, found.text, found.after)),
        );
        let units = |s: &str| s.encode_utf16().count();
        let range = NSRange::new(units(&found.before), units(&found.text));
        unsafe {
            text.addAttribute_value_range(NSFontAttributeName, &NSFont::systemFontOfSize(12.0), NSRange::new(0, text.length()));
            text.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::secondaryLabelColor(),
                NSRange::new(0, text.length()),
            );
            text.addAttribute_value_range(NSFontAttributeName, &NSFont::boldSystemFontOfSize(12.0), range);
            text.addAttribute_value_range(NSForegroundColorAttributeName, &NSColor::labelColor(), range);
        }
        let label = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
        label.setSelectable(false);
        label.setMaximumNumberOfLines(2);
        if let Some(cell) = label.cell() {
            cell.setTruncatesLastVisibleLine(true);
        }
        label.setAttributedStringValue(&text);
        let label_w = w - 72.0;
        let h = label.sizeThatFits(NSSize::new(label_w, 100.0)).height.min(32.0);
        label.setFrame(rect(30.0, (ROW_HEIGHT - h) * 0.5, label_w, h));
        view.addSubview(&label);

        let number = NSTextField::labelWithString(&NSString::from_str(&(page.0 + 1).to_string()), mtm);
        number.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0)));
        number.setTextColor(Some(&NSColor::secondaryLabelColor()));
        number.setAlignment(NSTextAlignment::Right);
        number.setFrame(rect(w - 40.0, (ROW_HEIGHT - 15.0) * 0.5, 34.0, 15.0));
        view.addSubview(&number);
        Some(view)
    }

    /// The marked areas, and how many matches they come from.
    fn chosen(&self) -> (Vec<RedactionRegion>, usize) {
        let kept = self.ivars().kept.borrow();
        let mut regions = Vec::new();
        let mut count = 0;
        for (page, found) in self.ivars().matches.borrow().iter() {
            if !kept.contains(&(*page, found.start)) {
                count += 1;
                regions.extend(found.rects.iter().map(|&rect| RedactionRegion { page: *page, rect }));
            }
        }
        (regions, count)
    }

    fn search_again(&self) {
        let v = self.ivars();
        v.kept.borrow_mut().clear();
        v.matches.borrow_mut().clear();
        v.removed.set(0);
        let pages: Vec<PageIndex> = {
            let mut st = v.state.borrow_mut();
            st.index_all_pages();
            if v.scope.indexOfSelectedItem() == 1 {
                vec![st.active_page()]
            } else {
                (0..st.page_count()).map(PageIndex::new).collect()
            }
        };
        self.read_pages(&pages);
        v.table.scrollRowToVisible(0);
    }

    /// Look through pages whose text has just arrived or changed.
    pub fn pages_changed(&self, pages: &[PageIndex]) {
        let v = self.ivars();
        if v.scope.indexOfSelectedItem() == 1 {
            let page = v.state.borrow().active_page();
            let only: Vec<PageIndex> = pages.iter().copied().filter(|p| *p == page).collect();
            self.read_pages(&only);
        } else {
            self.read_pages(pages);
        }
    }

    /// Pages were added, removed or moved: nothing found so far can be trusted.
    pub fn document_changed(&self) {
        let v = self.ivars();
        v.kept.borrow_mut().clear();
        v.matches.borrow_mut().clear();
        v.state.borrow_mut().index_all_pages();
        v.table.reloadData();
        self.sync();
    }

    fn read_pages(&self, pages: &[PageIndex]) {
        let v = self.ivars();
        let query = v.search.stringValue().to_string();
        let case_sensitive = v.case.state() == NSControlStateValueOn;
        if !pages.is_empty() {
            let st = v.state.borrow();
            let mut matches = v.matches.borrow_mut();
            let read: HashSet<PageIndex> = pages.iter().copied().collect();
            matches.retain(|(page, _)| !read.contains(page));
            let mut kept = v.kept.borrow_mut();
            for &page in pages {
                // What was left in place while redacting stays unticked, wherever it is now.
                let leave = kept.iter().any(|(p, _)| *p == page) && v.removed.get() > 0;
                kept.retain(|(p, _)| *p != page);
                // Text from before an edit would mark the wrong place.
                if st.pending_text_refresh.contains(&page) {
                    continue;
                }
                if let Some(text) = st.search_index.page_text(page) {
                    let found = find_redaction_matches(text, &query, case_sensitive);
                    if leave {
                        kept.extend(found.iter().map(|m| (page, m.start)));
                    }
                    matches.extend(found.into_iter().map(|m| (page, m)));
                }
            }
            matches.sort_by_key(|(page, m)| (*page, m.start));
        }
        v.table.reloadData();
        self.sync();
    }

    /// Bring the labels, buttons and marks on the page up to date.
    fn sync(&self) {
        let v = self.ivars();
        let query = v.search.stringValue().to_string();
        let (_, chosen) = self.chosen();
        let total = v.matches.borrow().len();
        let (read, pages) = {
            let st = v.state.borrow();
            (st.search_index.indexed_count(), st.page_count())
        };
        let reading = v.scope.indexOfSelectedItem() == 0 && read < pages;

        let plural = |n: usize| if n == 1 { "Match" } else { "Matches" };
        v.all.setHidden(total == 0);
        v.all.setTitle(&NSString::from_str(&if chosen == total {
            format!("{total} {}", plural(total))
        } else {
            format!("{chosen} of {total} {}", plural(total))
        }));
        v.all.setState(match chosen {
            0 => NSControlStateValueOff,
            n if n == total => NSControlStateValueOn,
            _ => NSControlStateValueMixed,
        });
        v.empty.setHidden(total > 0);
        v.empty.setStringValue(&NSString::from_str(&if v.removed.get() > 0 {
            format!("{} {} Redacted", v.removed.get(), plural(v.removed.get()))
        } else if query.trim().is_empty() {
            "Type what you want to remove".to_string()
        } else if reading {
            "Searching…".to_string()
        } else {
            "No Matches".to_string()
        }));
        v.hint.setStringValue(&NSString::from_str(&if reading && !query.trim().is_empty() {
            format!("Reading pages: {read} of {pages}. More matches may still appear.")
        } else if v.removed.get() > 0 {
            "Save the document to make this permanent. Until then you can undo it.".to_string()
        } else {
            "Matches are marked in red. Redacting blacks them out and removes the text from the file.".to_string()
        }));
        v.apply.setEnabled(chosen > 0);
        v.apply.setTitle(&NSString::from_str(&if chosen > 0 {
            format!("Redact {chosen} {}", plural(chosen))
        } else {
            "Redact".to_string()
        }));
        self.show_marks();
    }

    fn show_marks(&self) {
        let (regions, _) = self.chosen();
        let v = self.ivars();
        {
            let mut st = v.state.borrow_mut();
            if st.redact_marks == regions {
                return;
            }
            st.redact_marks = regions;
            st.needs_redraw = true;
        }
        v.pdf_view.render_now();
    }
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w.max(1.0), h))
}

fn checkbox(mtm: MainThreadMarker, title: &str, target: &AnyObject, action: Sel) -> Retained<NSButton> {
    unsafe {
        NSButton::checkboxWithTitle_target_action(&NSString::from_str(title), Some(target), Some(action), mtm)
    }
}

pub struct RedactPanel {
    panel: Retained<NSPanel>,
    pub handler: Retained<RedactHandler>,
}

impl RedactPanel {
    pub fn new(mtm: MainThreadMarker, state: TabStateRc, pdf_view: Retained<OxiePdfView>) -> Option<Self> {
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            rect(0.0, 0.0, WIDTH, HEIGHT),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        );
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setHidesOnDeactivate(false);
        panel.setTitle(&NSString::from_str("Redact"));
        let content = panel.contentView()?;
        let inner = WIDTH - PAD * 2.0;

        let search = NSSearchField::initWithFrame(mtm.alloc(), rect(PAD, HEIGHT - 44.0, inner, 28.0));
        search.setPlaceholderString(Some(&NSString::from_str("Word, name or number")));
        let scope = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), rect(PAD - 2.0, HEIGHT - 80.0, 130.0, 26.0), false);
        for title in ["All Pages", "This Page"] {
            scope.addItemWithTitle(&NSString::from_str(title));
        }
        let plain = |title: &str| unsafe {
            NSButton::checkboxWithTitle_target_action(&NSString::from_str(title), None, None, mtm)
        };
        let case = plain("Match Case");
        case.setFrame(rect(PAD + 142.0, HEIGHT - 76.0, 120.0, 18.0));
        let all = plain("");
        all.setAllowsMixedState(true);
        all.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, 0.23)));
        all.setFrame(rect(PAD + 5.0, HEIGHT - 110.0, inner, 18.0));

        let list = rect(PAD, 100.0, inner, HEIGHT - 218.0);
        let scroll = NSScrollView::initWithFrame(mtm.alloc(), list);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setBorderType(NSBorderType::LineBorder);
        let table = NSTableView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, inner - 2.0, list.size.height));
        let column = NSTableColumn::initWithIdentifier(mtm.alloc(), &NSString::from_str("match"));
        column.setWidth(inner - 2.0);
        table.addTableColumn(&column);
        table.setHeaderView(None);
        table.setStyle(NSTableViewStyle::Plain);
        table.setRowHeight(ROW_HEIGHT);
        scroll.setDocumentView(Some(&table));

        let empty = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        empty.setAlignment(NSTextAlignment::Center);
        empty.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        empty.setTextColor(Some(&NSColor::secondaryLabelColor()));
        empty.setFrame(rect(PAD + 10.0, 100.0 + list.size.height * 0.5 - 9.0, inner - 20.0, 18.0));

        let hint = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
        hint.setSelectable(false);
        hint.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
        hint.setFrame(rect(PAD, 58.0, inner, 30.0));

        let button = |title: &str| unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(title), None, None, mtm)
        };
        let apply = button("Redact");
        apply.setHasDestructiveAction(true);
        apply.setBezelColor(Some(&NSColor::systemRedColor()));
        apply.setFrame(rect(WIDTH - PAD - 170.0, 14.0, 170.0, 30.0));
        let close = button("Close");
        close.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        close.setFrame(rect(WIDTH - PAD - 260.0, 14.0, 84.0, 30.0));

        let views: [&NSView; 9] = [&search, &scope, &case, &all, &scroll, &empty, &hint, &apply, &close];
        for view in views {
            content.addSubview(view);
        }

        let handler: Retained<RedactHandler> = unsafe {
            let this = mtm.alloc().set_ivars(RedactIvars {
                state,
                pdf_view,
                search: search.clone(),
                scope: scope.clone(),
                case: case.clone(),
                all: all.clone(),
                empty,
                hint,
                apply: apply.clone(),
                table: table.clone(),
                matches: RefCell::default(),
                kept: RefCell::default(),
                removed: Cell::new(0),
            });
            msg_send![super(this), init]
        };
        unsafe {
            scope.setTarget(Some(&handler));
            scope.setAction(Some(sel!(redactOption:)));
            case.setTarget(Some(&handler));
            case.setAction(Some(sel!(redactOption:)));
            all.setTarget(Some(&handler));
            all.setAction(Some(sel!(redactToggleAll:)));
            apply.setTarget(Some(&handler));
            apply.setAction(Some(sel!(redactApply:)));
            close.setTarget(Some(&panel));
            close.setAction(Some(sel!(performClose:)));
            search.setDelegate(Some(ProtocolObject::from_ref(&*handler)));
            table.setDataSource(Some(ProtocolObject::from_ref(&*handler)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*handler)));
        }
        panel.setDelegate(Some(ProtocolObject::from_ref(&*handler)));
        panel.setInitialFirstResponder(Some(&search));
        panel.recalculateKeyViewLoop();
        Some(Self { panel, handler })
    }

    pub fn is_open(&self) -> bool {
        self.panel.isVisible()
    }

    /// Show it beside the page, inside the right edge of the document's window.
    pub fn open(&self, parent: &NSWindow, top_chrome: f64) {
        if !self.is_open() {
            let f = parent.frame();
            self.panel.setFrameTopLeftPoint(NSPoint::new(
                f.origin.x + f.size.width - WIDTH - 20.0,
                f.origin.y + f.size.height - top_chrome - 14.0,
            ));
            unsafe { parent.addChildWindow_ordered(&self.panel, NSWindowOrderingMode::Above) };
            self.handler.search_again();
        }
        self.panel.makeKeyAndOrderFront(None);
        self.panel.makeFirstResponder(Some(&self.handler.ivars().search));
    }

    pub fn close(&self) {
        if self.is_open() {
            self.panel.close();
        }
    }
}
