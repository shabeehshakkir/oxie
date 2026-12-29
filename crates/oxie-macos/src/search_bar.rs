use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSButton, NSColor, NSControl, NSControlTextEditingDelegate, NSFont,
    NSSearchField, NSSearchFieldDelegate, NSTextAlignment, NSTextField, NSTextFieldDelegate,
    NSTextView, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
    NSString,
};
use oxie_search::SearchOptions;

use crate::glass::{make_glass_surface, sf_symbol_sized};

pub const FIND_PILL_WIDTH: f64 = 492.0;
pub const FIND_PILL_HEIGHT: f64 = 44.0;
pub const FIND_PILL_MARGIN_RIGHT: f64 = 16.0;
pub const FIND_PILL_MARGIN_TOP: f64 = 64.0;

pub struct SearchBarIvars {
    on_query: Box<dyn Fn(String)>,
    on_options: Box<dyn Fn(SearchOptions)>,
    on_prev: Box<dyn Fn()>,
    on_next: Box<dyn Fn()>,
    on_close: Box<dyn Fn()>,
    case_sensitive: Cell<bool>,
    whole_word: Cell<bool>,
    regex: Cell<bool>,
    field: RefCell<Option<Retained<NSSearchField>>>,
    case_btn: RefCell<Option<Retained<NSButton>>>,
    word_btn: RefCell<Option<Retained<NSButton>>>,
    regex_btn: RefCell<Option<Retained<NSButton>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieSearchBarHandler"]
    #[ivars = SearchBarIvars]
    pub struct SearchBarHandler;

    unsafe impl NSObjectProtocol for SearchBarHandler {}

    unsafe impl NSControlTextEditingDelegate for SearchBarHandler {
        #[unsafe(method(controlTextDidChange:))]
        fn text_did_change(&self, _notif: &NSNotification) {
            if let Some(f) = self.ivars().field.borrow().as_ref() {
                (self.ivars().on_query)(f.stringValue().to_string());
            }
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _control: &NSControl, _tv: &NSTextView, command: Sel) -> bool {
            if command == sel!(insertNewline:) {
                (self.ivars().on_next)();
                true
            } else if command == sel!(cancelOperation:) {
                (self.ivars().on_close)();
                true
            } else {
                false
            }
        }
    }

    unsafe impl NSTextFieldDelegate for SearchBarHandler {}

    unsafe impl NSSearchFieldDelegate for SearchBarHandler {}

    impl SearchBarHandler {
        #[unsafe(method(toggleCase:))]
        fn toggle_case(&self, _sender: Option<&NSButton>) {
            self.ivars().case_sensitive.set(!self.ivars().case_sensitive.get());
            self.sync_option_tints();
            (self.ivars().on_options)(self.current_options());
        }

        #[unsafe(method(toggleWord:))]
        fn toggle_word(&self, _sender: Option<&NSButton>) {
            self.ivars().whole_word.set(!self.ivars().whole_word.get());
            self.sync_option_tints();
            (self.ivars().on_options)(self.current_options());
        }

        #[unsafe(method(toggleRegex:))]
        fn toggle_regex(&self, _sender: Option<&NSButton>) {
            self.ivars().regex.set(!self.ivars().regex.get());
            self.sync_option_tints();
            (self.ivars().on_options)(self.current_options());
        }

        #[unsafe(method(findPrevClicked:))]
        fn find_prev_clicked(&self, _sender: Option<&NSButton>) {
            (self.ivars().on_prev)();
        }

        #[unsafe(method(findNextClicked:))]
        fn find_next_clicked(&self, _sender: Option<&NSButton>) {
            (self.ivars().on_next)();
        }

        #[unsafe(method(findCloseClicked:))]
        fn find_close_clicked(&self, _sender: Option<&NSButton>) {
            (self.ivars().on_close)();
        }
    }
);

impl SearchBarHandler {
    fn current_options(&self) -> SearchOptions {
        SearchOptions {
            case_sensitive: self.ivars().case_sensitive.get(),
            whole_word: self.ivars().whole_word.get(),
            regex: self.ivars().regex.get(),
        }
    }

    fn sync_option_tints(&self) {
        let active = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.38, 1.0, 1.0);
        let idle = NSColor::secondaryLabelColor();
        if let Some(b) = self.ivars().case_btn.borrow().as_ref() {
            b.setContentTintColor(Some(if self.ivars().case_sensitive.get() { &active } else { &idle }));
        }
        if let Some(b) = self.ivars().word_btn.borrow().as_ref() {
            b.setContentTintColor(Some(if self.ivars().whole_word.get() { &active } else { &idle }));
        }
        if let Some(b) = self.ivars().regex_btn.borrow().as_ref() {
            b.setContentTintColor(Some(if self.ivars().regex.get() { &active } else { &idle }));
        }
    }
}

pub struct SearchBar {
    pub view: Retained<NSView>,
    pub field: Retained<NSSearchField>,
    pub count_label: Retained<NSTextField>,
    /// Retained alive because AppKit holds weak references to control delegates/targets.
    #[allow(dead_code)]
    pub handler: Retained<SearchBarHandler>,
}

impl SearchBar {
    pub fn reposition(&self, container_width: f64, container_height: f64, top_margin: f64) {
        let x = (container_width - FIND_PILL_WIDTH - FIND_PILL_MARGIN_RIGHT).max(8.0);
        let y = (container_height - FIND_PILL_HEIGHT - top_margin).max(8.0);
        self.view.setFrame(NSRect::new(
            NSPoint::new(x, y),
            NSSize::new(FIND_PILL_WIDTH, FIND_PILL_HEIGHT),
        ));
    }
}

pub struct SearchBarCallbacks {
    pub on_query: Box<dyn Fn(String)>,
    pub on_options: Box<dyn Fn(SearchOptions)>,
    pub on_prev: Box<dyn Fn()>,
    pub on_next: Box<dyn Fn()>,
    pub on_close: Box<dyn Fn()>,
}

/// Build a floating Liquid Glass Find pill pinned top-right below the translucent toolbar.
pub fn build_search_bar(
    mtm: MainThreadMarker,
    container_width: f64,
    container_height: f64,
    cb: SearchBarCallbacks,
) -> SearchBar {
    let x = (container_width - FIND_PILL_WIDTH - FIND_PILL_MARGIN_RIGHT).max(8.0);
    let y = (container_height - FIND_PILL_HEIGHT - FIND_PILL_MARGIN_TOP).max(8.0);

    let frame = NSRect::new(
        NSPoint::new(x, y),
        NSSize::new(FIND_PILL_WIDTH, FIND_PILL_HEIGHT),
    );
    let glass = make_glass_surface(mtm, frame, 14.0, true, None);
    glass.outer.setHidden(true);
    glass.outer.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMinYMargin,
    );

    let handler: Retained<SearchBarHandler> = unsafe {
        let this = mtm.alloc().set_ivars(SearchBarIvars {
            on_query: cb.on_query,
            on_options: cb.on_options,
            on_prev: cb.on_prev,
            on_next: cb.on_next,
            on_close: cb.on_close,
            case_sensitive: Cell::new(false),
            whole_word: Cell::new(false),
            regex: Cell::new(false),
            field: RefCell::new(None),
            case_btn: RefCell::new(None),
            word_btn: RefCell::new(None),
            regex_btn: RefCell::new(None),
        });
        msg_send![super(this), init]
    };

    let field = NSSearchField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(12.0, 10.0), NSSize::new(202.0, 24.0)),
    );
    field.setPlaceholderString(Some(&NSString::from_str("Find in document")));
    unsafe {
        field.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*handler)));
    }
    glass.content.addSubview(&field);

    let make_opt_btn = |title: &str, tip: &str, bx: f64, action| {
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(&handler),
                Some(action),
                mtm,
            )
        };
        b.setBordered(false);
        b.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.5, 0.35)));
        b.setToolTip(Some(&NSString::from_str(tip)));
        b.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        b.setFrame(NSRect::new(NSPoint::new(bx, 9.0), NSSize::new(26.0, 26.0)));
        glass.content.addSubview(&b);
        b
    };

    let case_btn = make_opt_btn("Aa", "Case Sensitive", 220.0, sel!(toggleCase:));
    let word_btn = make_opt_btn("W", "Whole Word", 248.0, sel!(toggleWord:));
    let regex_btn = make_opt_btn(".*", "Regular Expression", 274.0, sel!(toggleRegex:));

    let count_label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    count_label.setFrame(NSRect::new(
        NSPoint::new(304.0, 13.0),
        NSSize::new(82.0, 18.0),
    ));
    count_label.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0)));
    count_label.setAlignment(NSTextAlignment::Right);
    count_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
    glass.content.addSubview(&count_label);

    let make_icon_btn = |symbol: &str, tip: &str, bx: f64, action| {
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(""),
                Some(&handler),
                Some(action),
                mtm,
            )
        };
        b.setBordered(false);
        if let Some(img) = sf_symbol_sized(symbol, tip, 12.5, 0.2) {
            b.setImage(Some(&img));
        }
        b.setToolTip(Some(&NSString::from_str(tip)));
        b.setContentTintColor(Some(&NSColor::labelColor()));
        b.setFrame(NSRect::new(NSPoint::new(bx, 9.0), NSSize::new(26.0, 26.0)));
        glass.content.addSubview(&b);
        b
    };

    make_icon_btn("chevron.up", "Previous Match", 394.0, sel!(findPrevClicked:));
    make_icon_btn("chevron.down", "Next Match", 422.0, sel!(findNextClicked:));
    make_icon_btn("xmark", "Close Find", 452.0, sel!(findCloseClicked:));

    *handler.ivars().field.borrow_mut() = Some(field.clone());
    *handler.ivars().case_btn.borrow_mut() = Some(case_btn);
    *handler.ivars().word_btn.borrow_mut() = Some(word_btn);
    *handler.ivars().regex_btn.borrow_mut() = Some(regex_btn);

    SearchBar {
        view: glass.outer,
        field,
        count_label,
        handler,
    }
}
