//! The library's list of found pages or of notes, grouped by PDF.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility as _, NSAutoresizingMaskOptions, NSBox, NSBoxType, NSColor, NSControlTextEditingDelegate, NSEvent, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSMenu, NSMenuItem, NSScrollView, NSTableCellView,
    NSTableColumn, NSTableView, NSTableViewDataSource, NSTableViewDelegate, NSTableViewStyle,
    NSTextAlignment, NSTextField, NSTitlePosition, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSIndexSet, NSMutableAttributedString, NSNotification, NSObject, NSObjectProtocol, NSPoint,
    NSRange, NSRect, NSSize, NSString,
};
use oxie_core::{PageIndex, PagePoint};

use crate::library_text::Note;

const HEADING: f64 = 48.0;
const MORE: f64 = 26.0;
const PAGE: f64 = 64.0;
const INDENT: f64 = 14.0;
/// Room for this many lines of a quote or of a note.
const LINES: isize = 5;

/// Where to go in a PDF.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub page: PageIndex,
    pub point: Option<PagePoint>,
    pub find: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Heading { path: PathBuf, title: String, detail: String },
    Hit { path: PathBuf, page: u32, snippet: String, marks: Vec<Range<usize>>, find: String },
    /// Shows the rest of what was found in a PDF.
    More { path: PathBuf, count: usize },
    Note { path: PathBuf, note: Note },
}

impl Row {
    pub fn path(&self) -> &PathBuf {
        match self {
            Self::Heading { path, .. } | Self::Hit { path, .. } | Self::More { path, .. } | Self::Note { path, .. } => path,
        }
    }

    pub fn place(&self) -> Option<Place> {
        match self {
            Self::Hit { page, find, .. } => {
                Some(Place { page: PageIndex::new(*page), point: None, find: Some(find.clone()) })
            }
            Self::Note { note, .. } => Some(Place {
                page: PageIndex::new(note.page),
                point: Some(PagePoint::new(note.at.0, note.at.1)),
                find: None,
            }),
            _ => None,
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Heading { title, .. } => title.clone(),
            Self::Hit { snippet, page, .. } => format!("{snippet} (p. {})", page + 1),
            Self::More { .. } => String::new(),
            Self::Note { note, .. } => {
                let parts = [&note.quote, &note.note].map(|s| s.trim());
                let text = parts.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
                format!("{text} (p. {})", note.page + 1)
            }
        }
    }
}

type Pick = Box<dyn Fn(&Row)>;

#[derive(Default)]
pub struct TableIvars {
    rows: RefCell<Vec<Row>>,
    on_open: RefCell<Option<Pick>>,
    on_reveal: RefCell<Option<Pick>>,
    /// Row heights fit this width.
    width: Cell<f64>,
}

define_class!(
    #[unsafe(super(NSTableView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieLibraryResults"]
    #[ivars = TableIvars]
    pub struct ResultsTable;

    unsafe impl NSObjectProtocol for ResultsTable {}

    impl ResultsTable {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            const RETURN: u16 = 36;
            const ENTER: u16 = 76;
            if matches!(event.keyCode(), RETURN | ENTER) {
                self.open(self.selectedRow());
            } else {
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }

        #[unsafe(method(rowClicked:))]
        fn row_clicked(&self, _s: Option<&AnyObject>) {
            self.open(self.clickedRow());
        }

        #[unsafe(method(rowOpen:))]
        fn row_open(&self, _s: Option<&AnyObject>) {
            self.open(self.clickedRow());
        }

        #[unsafe(method(rowShowInFinder:))]
        fn row_reveal(&self, _s: Option<&AnyObject>) {
            if let (Some(row), Some(f)) = (self.row(self.clickedRow()), self.ivars().on_reveal.borrow().as_ref()) {
                f(&row);
            }
        }

        #[unsafe(method(rowCopy:))]
        fn row_copy(&self, _s: Option<&AnyObject>) {
            self.copy_row(self.clickedRow());
        }
    }
);

impl ResultsTable {
    fn row(&self, at: isize) -> Option<Row> {
        self.ivars().rows.borrow().get(usize::try_from(at).ok()?).cloned()
    }

    fn open(&self, at: isize) {
        if let (Some(row), Some(f)) = (self.row(at), self.ivars().on_open.borrow().as_ref()) {
            f(&row);
        }
    }

    fn copy_row(&self, at: isize) {
        let Some(row) = self.row(at) else { return };
        let board = objc2_app_kit::NSPasteboard::generalPasteboard();
        board.clearContents();
        board.setString_forType(&NSString::from_str(&row.text()), unsafe {
            objc2_app_kit::NSPasteboardTypeString
        });
    }
}

pub struct SourceIvars {
    table: Retained<ResultsTable>,
    measure: Retained<NSTextField>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieLibraryResultsSource"]
    #[ivars = SourceIvars]
    pub struct ResultsSource;

    unsafe impl NSObjectProtocol for ResultsSource {}
    unsafe impl NSControlTextEditingDelegate for ResultsSource {}

    unsafe impl NSTableViewDataSource for ResultsSource {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn row_count(&self, _tv: &NSTableView) -> isize {
            self.ivars().table.ivars().rows.borrow().len() as isize
        }
    }

    unsafe impl NSTableViewDelegate for ResultsSource {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view(&self, tv: &NSTableView, _col: Option<&NSTableColumn>, at: isize) -> Option<Retained<NSView>> {
            let row = self.ivars().table.row(at);
            let width = column_width(tv);
            row.map(|r| self.row_view(&r, width))
        }

        #[unsafe(method(tableView:heightOfRow:))]
        fn height(&self, tv: &NSTableView, at: isize) -> f64 {
            self.ivars().table.row(at).map_or(20.0, |r| self.height_of(&r, column_width(tv)))
        }

        #[unsafe(method(tableViewColumnDidResize:))]
        fn resized(&self, _n: &NSNotification) {
            self.fit_width();
        }
    }
);

impl ResultsSource {
    fn text_width(width: f64) -> f64 {
        (width - INDENT - PAGE - 14.0).max(80.0)
    }

    fn lines_height(&self, text: &str, width: f64, lines: isize) -> f64 {
        if text.is_empty() {
            return 0.0;
        }
        let m = &self.ivars().measure;
        m.setStringValue(&NSString::from_str(text));
        let room = NSRect::new(NSPoint::ZERO, NSSize::new(width, 10_000.0));
        let height = m.cell().map_or(16.0, |c| c.cellSizeForBounds(room).height);
        height.min(16.0 * lines as f64).ceil()
    }

    fn note_heights(&self, note: &Note, width: f64) -> (f64, f64) {
        let width = Self::text_width(width);
        (self.lines_height(&note.quote, width, LINES), self.lines_height(&note.note, width, LINES))
    }

    fn height_of(&self, row: &Row, width: f64) -> f64 {
        match row {
            Row::Heading { .. } => HEADING,
            Row::More { .. } => MORE,
            Row::Hit { snippet, .. } => self.lines_height(snippet, Self::text_width(width), 2) + 12.0,
            Row::Note { note, .. } => {
                let (quote, text) = self.note_heights(note, width);
                let gap = if quote > 0.0 && text > 0.0 { 4.0 } else { 0.0 };
                (quote + gap + text).max(16.0) + 14.0
            }
        }
    }

    fn fit_width(&self) {
        let table = &self.ivars().table;
        let width = column_width(table);
        if (table.ivars().width.replace(width) - width).abs() > 0.5 {
            let all = NSIndexSet::indexSetWithIndexesInRange(NSRange::new(0, table.numberOfRows() as usize));
            table.noteHeightOfRowsWithIndexesChanged(&all);
        }
    }

    fn row_view(&self, row: &Row, width: f64) -> Retained<NSView> {
        let mtm = self.mtm();
        let height = self.height_of(row, width);
        let cell = NSTableCellView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, width, height));
        let stretch = NSAutoresizingMaskOptions::ViewWidthSizable;
        let add = |field: &NSTextField, mask| {
            field.setAutoresizingMask(mask);
            cell.addSubview(field);
        };
        let page_label = |page: u32| {
            let l = line(mtm, &format!("Page {}", page + 1), 11.0, 0.0, &NSColor::secondaryLabelColor());
            l.setAlignment(NSTextAlignment::Right);
            l.setFrame(rect(width - PAGE - 4.0, height - 22.0, PAGE, 15.0));
            add(&l, NSAutoresizingMaskOptions::ViewMinXMargin);
        };
        let text_width = Self::text_width(width);
        match row {
            Row::Heading { title, detail, .. } => {
                let l = line(mtm, title, 13.0, 0.4, &NSColor::labelColor());
                l.setFrame(rect(2.0, 19.0, width - 8.0, 18.0));
                add(&l, stretch);
                let l = line(mtm, detail, 11.0, 0.0, &NSColor::secondaryLabelColor());
                l.setFrame(rect(2.0, 3.0, width - 8.0, 15.0));
                add(&l, stretch);
            }
            Row::Hit { page, snippet, marks, .. } => {
                let l = block(mtm, 2);
                l.setAttributedStringValue(&marked(snippet, marks));
                l.setFrame(rect(INDENT, 6.0, text_width, height - 12.0));
                add(&l, stretch);
                page_label(*page);
            }
            Row::More { count, .. } => {
                let l = line(mtm, &format!("Show {count} More"), 12.0, 0.0, &NSColor::controlAccentColor());
                l.setFrame(rect(INDENT, 5.0, text_width, 16.0));
                add(&l, stretch);
            }
            Row::Note { note, .. } => {
                let [r, g, b] = note.color.map(|c| f64::from(c) / 255.0);
                let bar = NSBox::initWithFrame(mtm.alloc(), rect(2.0, 7.0, 4.0, height - 14.0));
                bar.setBoxType(NSBoxType::Custom);
                bar.setTitlePosition(NSTitlePosition::NoTitle);
                bar.setBorderWidth(0.0);
                bar.setCornerRadius(2.0);
                bar.setFillColor(&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0));
                bar.setToolTip(Some(&NSString::from_str(&note.kind)));
                cell.addSubview(&bar);
                let (quote, text) = self.note_heights(note, width);
                for (value, y, h, color) in [
                    (&note.quote, height - 7.0 - quote, quote, NSColor::labelColor()),
                    (&note.note, 7.0, text, NSColor::secondaryLabelColor()),
                ] {
                    if h > 0.0 {
                        let l = block(mtm, LINES);
                        l.setStringValue(&NSString::from_str(value));
                        l.setTextColor(Some(&color));
                        l.setFrame(rect(INDENT, y, text_width, h));
                        add(&l, stretch);
                    }
                }
                if quote + text == 0.0 {
                    let l = line(mtm, &note.kind, 12.5, 0.0, &NSColor::secondaryLabelColor());
                    l.setFrame(rect(INDENT, 7.0, text_width, 16.0));
                    add(&l, stretch);
                }
                page_label(note.page);
            }
        }
        cell.setAccessibilityLabel(Some(&NSString::from_str(&row.text())));
        Retained::into_super(cell)
    }
}

/// The room inside a row, which is narrower than the table itself.
fn column_width(table: &NSTableView) -> f64 {
    table.tableColumns().firstObject().map_or(0.0, |c| c.width())
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn line(mtm: MainThreadMarker, text: &str, size: f64, weight: f64, color: &NSColor) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    l.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
    l.setTextColor(Some(color));
    l.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
    l
}

/// Text that wraps, up to so many lines.
fn block(mtm: MainThreadMarker, lines: isize) -> Retained<NSTextField> {
    let l = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
    l.setSelectable(false);
    l.setFont(Some(&NSFont::systemFontOfSize(12.5)));
    l.setMaximumNumberOfLines(lines);
    if let Some(cell) = l.cell() {
        cell.setTruncatesLastVisibleLine(true);
    }
    l
}

/// The found words stand out from the rest.
fn marked(text: &str, marks: &[Range<usize>]) -> Retained<NSMutableAttributedString> {
    let string = NSMutableAttributedString::from_nsstring(&NSString::from_str(text));
    let units = |byte: usize| text[..byte].encode_utf16().count();
    let style = |range: NSRange, font: &NSFont, color: &NSColor| unsafe {
        string.addAttribute_value_range(NSFontAttributeName, font, range);
        string.addAttribute_value_range(NSForegroundColorAttributeName, color, range);
    };
    let whole = NSRange::new(0, units(text.len()));
    style(whole, &NSFont::systemFontOfSize(12.5), &NSColor::secondaryLabelColor());
    for m in marks {
        let start = units(m.start);
        let range = NSRange::new(start, units(m.end) - start);
        style(range, &NSFont::systemFontOfSize_weight(12.5, 0.4), &NSColor::labelColor());
    }
    string
}

pub struct ResultsList {
    pub scroll: Retained<NSScrollView>,
    pub table: Retained<ResultsTable>,
    source: Retained<ResultsSource>,
}

impl ResultsList {
    pub fn new(mtm: MainThreadMarker, frame: NSRect, on_open: Pick, on_reveal: Pick) -> Self {
        let scroll = NSScrollView::initWithFrame(mtm.alloc(), frame);
        scroll.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(false);

        let this = mtm.alloc().set_ivars(TableIvars::default());
        let table: Retained<ResultsTable> = unsafe { msg_send![super(this), initWithFrame: scroll.bounds()] };
        *table.ivars().on_open.borrow_mut() = Some(on_open);
        *table.ivars().on_reveal.borrow_mut() = Some(on_reveal);
        table.setHeaderView(None);
        table.setBackgroundColor(&NSColor::clearColor());
        table.setStyle(NSTableViewStyle::Inset);
        table.setIntercellSpacing(NSSize::new(0.0, 0.0));
        let column = NSTableColumn::initWithIdentifier(mtm.alloc(), &NSString::from_str("row"));
        column.setWidth(frame.size.width - 40.0);
        table.addTableColumn(&column);
        table.setColumnAutoresizingStyle(
            objc2_app_kit::NSTableViewColumnAutoresizingStyle::LastColumnOnlyAutoresizingStyle,
        );

        let this = mtm.alloc().set_ivars(SourceIvars { table: table.clone(), measure: block(mtm, 0) });
        let source: Retained<ResultsSource> = unsafe { msg_send![super(this), init] };
        let menu = NSMenu::new(mtm);
        for (title, action) in
            [("Open", sel!(rowOpen:)), ("Copy", sel!(rowCopy:)), ("Show in Finder", sel!(rowShowInFinder:))]
        {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(title),
                    Some(action),
                    &NSString::from_str(""),
                )
            };
            unsafe { item.setTarget(Some(&table)) };
            menu.addItem(&item);
        }
        unsafe {
            table.setMenu(Some(&menu));
            table.setTarget(Some(&table));
            table.setAction(Some(sel!(rowClicked:)));
            table.setDataSource(Some(ProtocolObject::from_ref(&*source)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*source)));
        }
        scroll.setDocumentView(Some(&table));
        Self { scroll, table, source }
    }

    /// Show `rows`, starting at the top unless they are the same list as before with changes.
    pub fn show(&self, rows: Vec<Row>, from_top: bool) {
        if *self.table.ivars().rows.borrow() != rows {
            *self.table.ivars().rows.borrow_mut() = rows;
            self.table.reloadData();
        }
        self.source.fit_width();
        if from_top {
            self.table.scrollRowToVisible(0);
        }
    }

    pub fn copy_selected(&self) {
        self.table.copy_row(self.table.selectedRow());
    }
}
