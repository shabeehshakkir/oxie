//! Shows a translation beside the page it follows, or in a popover for selected text. Paragraphs
//! are seen in their own language until their translation is there.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSControlSize, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSMenuItem,
    NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSPasteboard, NSPasteboardTypeString, NSPopUpButton,
    NSPopover, NSPopoverBehavior, NSProgressIndicator, NSProgressIndicatorStyle, NSScrollView, NSScrollerStyle,
    NSTextAlignment, NSTextDelegate, NSTextField, NSTextView, NSTextViewDelegate, NSView, NSViewController,
    NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSMutableAttributedString, NSNotification, NSObject, NSObjectProtocol, NSRange, NSRect,
    NSRectEdge, NSSize, NSString, NSURL, NSUserDefaults,
};
use oxie_core::PageIndex;
use oxie_core::word::PageParagraph;

use crate::ask_panel::{icon_button, rect};
use crate::glass::{apply_capsule_shape, sf_symbol_sized};
use crate::pdf_view::OxiePdfView;
use crate::sidebar::TAB_ROW;
use crate::state::TabStateRc;
use crate::translate::{self, Job, Reply};

const PAD: f64 = 16.0;
const POP_WIDTH: f64 = 360.0;
/// Pages that are only passed on the way are not translated.
const REST_MS: u64 = 350;
const LANGUAGE: &str = "TranslateTo";
const SETTINGS: &str = "x-apple.systempreferences:com.apple.Localization-Settings.extension";

define_class!(
    /// Counts from the top, and tells when its size changes or it goes away.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieTranslateView"]
    #[ivars = RefCell<Option<Weak<TranslateHandler>>>]
    struct TranslateView;

    unsafe impl NSObjectProtocol for TranslateView {}

    impl TranslateView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            if let Some(owner) = self.owner() {
                owner.lay_out();
            }
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            if self.window().is_none()
                && let Some(owner) = self.owner()
            {
                owner.stop();
            }
        }
    }
);

impl TranslateView {
    fn owner(&self) -> Option<Retained<TranslateHandler>> {
        self.ivars().borrow().as_ref().and_then(Weak::load)
    }
}

pub struct TranslateIvars {
    state: TabStateRc,
    pdf_view: Retained<OxiePdfView>,
    root: Retained<TranslateView>,
    /// Only for selected text.
    popover: Option<Retained<NSPopover>>,
    title: Retained<NSTextField>,
    language: Retained<NSPopUpButton>,
    scroll: Retained<NSScrollView>,
    text: Retained<NSTextView>,
    message: Retained<NSTextField>,
    settings: Retained<NSButton>,
    hint: Retained<NSTextField>,
    spinner: Retained<NSProgressIndicator>,
    copy: Retained<NSButton>,
    open: Cell<bool>,
    page: Cell<Option<PageIndex>>,
    /// Counts the pages that came by, to see whether one stays.
    visit: Cell<u64>,
    paragraphs: RefCell<Rc<Vec<PageParagraph>>>,
    /// How many UTF-16 units each paragraph has in the text now, with the line end after it.
    lengths: RefCell<Vec<usize>>,
    languages: RefCell<Vec<(String, String)>>,
    /// Empty until one is known.
    to: RefCell<String>,
    /// What was translated into `to` so far.
    known: RefCell<HashMap<String, String>>,
    job: RefCell<Option<Job>>,
    /// The next page, which is translated while this one is read, and the job for that.
    ahead: RefCell<Option<(PageIndex, Option<Job>)>>,
    /// The text is being changed by the app, so the cursor moves without a click.
    writing: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieTranslateHandler"]
    #[ivars = TranslateIvars]
    pub struct TranslateHandler;

    unsafe impl NSObjectProtocol for TranslateHandler {}
    unsafe impl NSTextDelegate for TranslateHandler {}

    unsafe impl NSTextViewDelegate for TranslateHandler {
        #[unsafe(method(textViewDidChangeSelection:))]
        fn cursor_moved(&self, _n: &NSNotification) {
            let v = self.ivars();
            let selected = v.text.selectedRange();
            if !v.writing.get() && selected.length == 0 {
                self.show_original(selected.location);
            }
        }
    }

    impl TranslateHandler {
        #[unsafe(method(translateInto:))]
        fn pick_language(&self, _sender: Option<&AnyObject>) {
            let v = self.ivars();
            let at = v.language.indexOfSelectedItem();
            let Some(id) = usize::try_from(at).ok().and_then(|i| Some(v.languages.borrow().get(i)?.0.clone())) else {
                return;
            };
            // SAFETY: A string is something that can be kept there.
            unsafe {
                NSUserDefaults::standardUserDefaults()
                    .setObject_forKey(Some(&NSString::from_str(&id)), &NSString::from_str(LANGUAGE));
            }
            v.known.borrow_mut().clear();
            v.to.replace(id);
            self.show_paragraphs();
        }

        #[unsafe(method(translateCopy:))]
        fn copy(&self, _sender: Option<&AnyObject>) {
            let v = self.ivars();
            let board = NSPasteboard::generalPasteboard();
            board.clearContents();
            board.setString_forType(&NSString::from_str(v.text.string().to_string().trim_end()), unsafe { NSPasteboardTypeString });
            v.copy.setImage(sf_symbol_sized("checkmark", "Copied", 11.0, 0.0).as_deref());
        }

        #[unsafe(method(translateSettings:))]
        fn open_settings(&self, _sender: Option<&AnyObject>) {
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(SETTINGS)) {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
        }
    }
);

impl TranslateHandler {
    fn weak(&self) -> Weak<Self> {
        Weak::from_retained(&self.retain())
    }

    fn stop(&self) {
        let v = self.ivars();
        v.job.take();
        v.ahead.take();
        unsafe { v.spinner.stopAnimation(None) };
    }

    fn noun(&self) -> &'static str {
        if self.ivars().popover.is_some() { "text" } else { "page" }
    }

    fn begin(&self) {
        let v = self.ivars();
        v.open.set(true);
        if !v.languages.borrow().is_empty() {
            return;
        }
        let me = self.weak();
        translate::languages(move |all| {
            let Some(me) = me.load() else { return };
            let v = me.ivars();
            v.language.removeAllItems();
            if let Some(menu) = v.language.menu() {
                for (_, name) in &all {
                    let item = NSMenuItem::new(MainThreadMarker::from(&*me));
                    item.setTitle(&NSString::from_str(name));
                    menu.addItem(&item);
                }
            }
            v.languages.replace(all);
            me.show_language();
        });
    }

    fn show_language(&self) {
        let v = self.ivars();
        let at = v.languages.borrow().iter().position(|l| l.0 == *v.to.borrow());
        v.language.selectItemAtIndex(at.map_or(-1, |i| i as isize));
        self.lay_out();
    }

    /// The page that is read may be another one now.
    fn page_shown(&self) {
        let v = self.ivars();
        let page = v.state.borrow().active_page();
        if !v.open.get() || v.page.get() == Some(page) {
            return;
        }
        v.page.set(Some(page));
        let visit = v.visit.get() + 1;
        v.visit.set(visit);
        let Ok(when) = DispatchTime::try_from(Duration::from_millis(REST_MS)) else { return };
        let me = Retained::into_raw(self.retain()) as usize;
        let _ = DispatchQueue::main().after(when, move || {
            // SAFETY: This takes back what was retained above, on the same thread.
            let Some(me) = (unsafe { Retained::from_raw(me as *mut Self) }) else { return };
            if me.ivars().visit.get() == visit && me.ivars().open.get() {
                me.load(true);
            }
        });
    }

    /// Get the paragraphs of the page. `afresh` if it is another page than before.
    fn load(&self, afresh: bool) {
        let v = self.ivars();
        let Some(page) = v.page.get() else { return };
        let found = v.state.borrow_mut().paragraphs_of(page);
        match found {
            Some(p) if !afresh && *p == **v.paragraphs.borrow() => {}
            Some(p) => {
                v.paragraphs.replace(p);
                self.show_paragraphs();
                v.text.scrollRangeToVisible(NSRange::new(0, 0));
            }
            None if afresh => {
                v.job.take();
                v.paragraphs.take();
                self.write_all();
                self.say("Reading this page…", false);
                unsafe { v.spinner.startAnimation(None) };
            }
            None => {}
        }
    }

    fn pages_ready(&self, pages: &[PageIndex]) {
        let v = self.ivars();
        if !v.open.get() {
            return;
        }
        if v.page.get().is_some_and(|p| pages.contains(&p)) {
            self.load(false);
        }
        let ahead = v.ahead.borrow().as_ref().and_then(|a| a.1.is_none().then_some(a.0));
        if ahead.is_some_and(|p| pages.contains(&p)) {
            self.look_ahead();
        }
    }

    /// Show the paragraphs, and translate those that were not yet.
    fn show_paragraphs(&self) {
        let v = self.ivars();
        self.stop();
        self.write_all();
        v.copy.setHidden(true);
        v.copy.setImage(sf_symbol_sized("doc.on.doc", "Copy", 11.0, 0.0).as_deref());
        let paragraphs = v.paragraphs.borrow().clone();
        if paragraphs.is_empty() {
            self.say(&format!("There is nothing to translate on this {}.", self.noun()), false);
            return;
        }
        self.say("", false);
        let mut missing: Vec<usize> =
            (0..paragraphs.len()).filter(|i| !v.known.borrow().contains_key(&paragraphs[*i].text)).collect();
        // Tables have many short rows, and mostly names and numbers in them.
        missing.sort_by_key(|i| paragraphs[*i].in_table);
        if missing.is_empty() {
            self.finished();
            return;
        }
        let texts: Vec<String> = missing.iter().map(|i| paragraphs[*i].text.clone()).collect();
        let me = self.weak();
        let to = v.to.borrow().clone();
        unsafe { v.spinner.startAnimation(None) };
        let job = translate::start(&texts, &to, move |reply| {
            if let Some(me) = me.load() {
                me.heard(&missing, reply);
            }
        });
        if job.is_none() {
            self.heard(&[], Reply::Failed("the library is missing".into()));
        }
        v.job.replace(job);
    }

    fn heard(&self, places: &[usize], reply: Reply) {
        let v = self.ivars();
        let noun = self.noun();
        let problem = match reply {
            Reply::Picked(to) => {
                v.to.replace(to);
                self.show_language();
                return;
            }
            Reply::Text(at, text) => {
                let paragraphs = v.paragraphs.borrow().clone();
                if let Some((place, p)) = places.get(at).and_then(|i| Some((*i, paragraphs.get(*i)?))) {
                    v.known.borrow_mut().insert(p.text.clone(), text);
                    self.write(place);
                }
                return;
            }
            Reply::Done => {
                self.finished();
                return;
            }
            Reply::Same(name) => format!("This {noun} is already in {name}."),
            Reply::NoTarget(name) => format!("This {noun} is in {name}. Choose a language to translate it into."),
            Reply::Unsupported => format!("macOS cannot translate this {noun} into that language."),
            Reply::NotInstalled => {
                self.say("macOS has to download this language first. In Language & Region, click Translation Languages.", true);
                unsafe { v.spinner.stopAnimation(None) };
                return;
            }
            Reply::Failed(why) => {
                tracing::warn!("Translate: {why}");
                "The translation did not work. Try again.".to_string()
            }
        };
        unsafe { v.spinner.stopAnimation(None) };
        self.say(&problem, false);
    }

    fn finished(&self) {
        let v = self.ivars();
        v.job.take();
        unsafe { v.spinner.stopAnimation(None) };
        v.copy.setHidden(false);
        let next = v.page.get().map(|p| PageIndex::new(p.0 + 1)).filter(|p| p.0 < v.state.borrow().page_count());
        let power = crate::power::now();
        if let Some(next) = next.filter(|_| v.popover.is_none() && !power.on_battery && !power.low_power) {
            v.ahead.replace(Some((next, None)));
            self.look_ahead();
        }
    }

    /// Translate the next page, so that it is there when it is turned to.
    fn look_ahead(&self) {
        let v = self.ivars();
        let Some(page) = v.ahead.borrow().as_ref().map(|a| a.0) else { return };
        let Some(paragraphs) = v.state.borrow_mut().paragraphs_of(page) else { return };
        let texts: Vec<String> = {
            let known = v.known.borrow();
            paragraphs.iter().map(|p| p.text.clone()).filter(|t| !known.contains_key(t)).collect()
        };
        if texts.is_empty() {
            return;
        }
        let to = v.to.borrow().clone();
        let me = self.weak();
        let sources = texts.clone();
        let job = translate::start(&texts, &to, move |reply| {
            if let (Some(me), Reply::Text(at, text)) = (me.load(), reply)
                && let Some(source) = sources.get(at)
            {
                me.ivars().known.borrow_mut().insert(source.clone(), text);
            }
        });
        v.ahead.replace(Some((page, job)));
    }

    /// Say something in place of the text, or with "" show the text.
    fn say(&self, what: &str, settings: bool) {
        let v = self.ivars();
        v.message.setStringValue(&NSString::from_str(what));
        v.message.setHidden(what.is_empty());
        v.settings.setHidden(!settings);
        v.scroll.setHidden(!what.is_empty());
        let on_page = v.page.get().filter(|_| v.popover.is_none());
        let place = if what.is_empty() { " · Translated on this Mac" } else { "" };
        let hint = on_page.map_or(String::new(), |p| format!("Page {}{place}", p.0 + 1));
        v.hint.setStringValue(&NSString::from_str(&hint));
        self.lay_out();
    }

    /// A paragraph as it is shown now.
    fn styled(&self, at: usize) -> Retained<NSMutableAttributedString> {
        let v = self.ivars();
        let paragraphs = v.paragraphs.borrow();
        let known = v.known.borrow();
        let p = &paragraphs[at];
        let translated = known.get(&p.text);
        let text = format!("{}\n", translated.unwrap_or(&p.text).replace('\n', " "));
        let out = NSMutableAttributedString::initWithString(NSMutableAttributedString::alloc(), &NSString::from_str(&text));
        let all = NSRange::new(0, out.length());
        let style = NSMutableParagraphStyle::new();
        style.setLineSpacing(3.0);
        style.setParagraphSpacing(9.0);
        let font = if p.heading { NSFont::systemFontOfSize_weight(14.0, 0.4) } else { NSFont::systemFontOfSize(13.0) };
        let color = if translated.is_some() { NSColor::labelColor() } else { NSColor::tertiaryLabelColor() };
        unsafe {
            out.addAttribute_value_range(NSFontAttributeName, &font, all);
            out.addAttribute_value_range(NSForegroundColorAttributeName, &color, all);
            out.addAttribute_value_range(NSParagraphStyleAttributeName, &style, all);
        }
        out
    }

    fn write_all(&self) {
        let v = self.ivars();
        let all = NSMutableAttributedString::new();
        let mut lengths = Vec::new();
        for i in 0..v.paragraphs.borrow().len() {
            let part = self.styled(i);
            lengths.push(part.length());
            all.appendAttributedString(&part);
        }
        v.lengths.replace(lengths);
        self.change(|storage| storage.setAttributedString(&all));
        v.writing.set(true);
        v.text.setSelectedRange(NSRange::new(0, 0));
        v.writing.set(false);
    }

    /// Put one paragraph in place of what is there, so that the rest stays selected and in view.
    fn write(&self, at: usize) {
        let v = self.ivars();
        let part = self.styled(at);
        let range = {
            let mut lengths = v.lengths.borrow_mut();
            let Some(before) = lengths.get(at).copied() else { return };
            lengths[at] = part.length();
            NSRange::new(lengths[..at].iter().sum(), before)
        };
        let seen = v.scroll.documentVisibleRect().origin;
        self.change(|storage| storage.replaceCharactersInRange_withAttributedString(range, &part));
        self.lay_out();
        self.text_height();
        v.text.scrollPoint(seen);
    }

    fn change(&self, how: impl FnOnce(&objc2_app_kit::NSTextStorage)) {
        let v = self.ivars();
        v.writing.set(true);
        if let Some(storage) = unsafe { v.text.textStorage() } {
            how(&storage);
        }
        v.writing.set(false);
    }

    /// Show on the page where the paragraph is that was clicked.
    fn show_original(&self, clicked: usize) {
        let v = self.ivars();
        let mut end = 0;
        let at = v.lengths.borrow().iter().position(|l| {
            end += l;
            clicked < end
        });
        let areas = at.and_then(|i| Some(v.paragraphs.borrow().get(i)?.areas.clone())).unwrap_or_default();
        let (Some(page), Some(first)) = (v.page.get(), areas.first().copied()) else { return };
        {
            let mut st = v.state.borrow_mut();
            st.reveal_rect(page, first);
            st.shown_areas = Some((page, areas));
            st.bump_and_request();
        }
        v.pdf_view.render_now();
    }

    /// How high all of the text is.
    fn text_height(&self) -> f64 {
        let text = &self.ivars().text;
        unsafe { text.textContainer().zip(text.layoutManager()) }.map_or(0.0, |(holder, m)| {
            m.ensureLayoutForTextContainer(&holder);
            m.usedRectForTextContainer(&holder).size.height.ceil()
        })
    }

    fn lay_out(&self) {
        let v = self.ivars();
        let size = v.root.bounds().size;
        let (w, h) = (size.width, size.height);
        // While it slides in it is narrower than it can be.
        if w < 120.0 || h < 60.0 {
            return;
        }
        let inner = w - PAD * 2.0;
        let language_w = v.language.sizeThatFits(NSSize::new(200.0, 24.0)).width.clamp(90.0, 170.0);
        let foot = h - 32.0;
        v.copy.setFrame(rect(w - PAD - 18.0, foot + 3.0, 22.0, 20.0));
        v.spinner.setFrame(rect(w - PAD - 16.0, foot + 5.0, 16.0, 16.0));
        let top = if v.popover.is_some() {
            v.language.setFrame(rect(PAD - 6.0, foot + 1.0, language_w, 24.0));
            4.0
        } else {
            v.title.setFrame(rect(PAD, TAB_ROW - 9.0, inner - language_w, 18.0));
            v.language.setFrame(rect(w - PAD - language_w + 4.0, TAB_ROW - 12.0, language_w, 24.0));
            v.hint.setFrame(rect(PAD, foot + 6.0, inner - 30.0, 14.0));
            TAB_ROW + 22.0
        };
        v.scroll.setFrame(rect(0.0, top, w, foot - top));
        let message_h = v.message.sizeThatFits(NSSize::new(inner, 400.0)).height;
        let middle = if v.popover.is_some() { top + 12.0 } else { top + ((foot - top) * 0.35).max(0.0) };
        v.message.setFrame(rect(PAD, middle, inner, message_h));
        let button_w = v.settings.sizeThatFits(NSSize::new(inner, 24.0)).width;
        v.settings.setFrame(rect((w - button_w) * 0.5, middle + message_h + 10.0, button_w, 24.0));

        if let Some(popover) = &v.popover {
            let content = match (v.message.isHidden(), v.settings.isHidden()) {
                (true, _) => self.text_height() + 16.0,
                (false, true) => message_h + 24.0,
                (false, false) => message_h + 58.0,
            };
            let wanted = NSSize::new(POP_WIDTH, (content + top + 32.0).clamp(90.0, 400.0));
            if (popover.contentSize().height - wanted.height).abs() > 1.0 {
                popover.setContentSize(wanted);
            }
        }
    }
}

pub struct TranslationView {
    pub view: Retained<NSView>,
    handler: Retained<TranslateHandler>,
}

impl TranslationView {
    /// For a panel that follows the page.
    pub fn new(mtm: MainThreadMarker, state: TabStateRc, pdf_view: Retained<OxiePdfView>) -> Self {
        Self::build(mtm, state, pdf_view, None)
    }

    /// For selected text.
    pub fn in_popover(mtm: MainThreadMarker, state: TabStateRc, pdf_view: Retained<OxiePdfView>) -> Self {
        let popover = NSPopover::new(mtm);
        popover.setBehavior(NSPopoverBehavior::Transient);
        let this = Self::build(mtm, state, pdf_view, Some(popover.clone()));
        let vc = NSViewController::new(mtm);
        vc.setView(&this.view);
        popover.setContentViewController(Some(&vc));
        this
    }

    fn build(
        mtm: MainThreadMarker,
        state: TabStateRc,
        pdf_view: Retained<OxiePdfView>,
        popover: Option<Retained<NSPopover>>,
    ) -> Self {
        let frame = if popover.is_some() { rect(0.0, 0.0, POP_WIDTH, 110.0) } else { rect(0.0, 0.0, 320.0, 600.0) };
        let root: Retained<TranslateView> = {
            let this = mtm.alloc().set_ivars(RefCell::new(None));
            unsafe { msg_send![super(this), initWithFrame: frame] }
        };
        let label = |text: &str, size: f64, weight: f64, color: &NSColor| {
            let l = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
            l.setSelectable(false);
            l.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
            l.setTextColor(Some(color));
            l
        };
        let title = label("Translation", 13.0, 0.3, &NSColor::labelColor());
        let hint = label("", 10.5, 0.0, &NSColor::tertiaryLabelColor());
        title.setHidden(popover.is_some());
        hint.setHidden(popover.is_some());
        let message = label("", 12.0, 0.0, &NSColor::secondaryLabelColor());
        message.setAlignment(NSTextAlignment::Center);

        let language = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), frame, false);
        language.setBordered(false);
        language.setControlSize(NSControlSize::Small);
        language.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        language.setToolTip(Some(&NSString::from_str("Translate into")));

        let scroll = NSScrollView::initWithFrame(mtm.alloc(), frame);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setDrawsBackground(false);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        let text = NSTextView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, frame.size.width, 20.0));
        text.setEditable(false);
        text.setSelectable(true);
        text.setDrawsBackground(false);
        text.setVerticallyResizable(true);
        text.setHorizontallyResizable(false);
        text.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
        text.setMaxSize(NSSize::new(f64::MAX, f64::MAX));
        text.setTextContainerInset(NSSize::new(PAD, 8.0));
        if let Some(holder) = unsafe { text.textContainer() } {
            holder.setLineFragmentPadding(0.0);
            holder.setWidthTracksTextView(true);
        }
        scroll.setDocumentView(Some(&text));

        let settings = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Open Language & Region"),
                None,
                Some(sel!(translateSettings:)),
                mtm,
            )
        };
        apply_capsule_shape(&settings);
        settings.setHidden(true);
        let copy = icon_button(mtm, "doc.on.doc", "Copy", 11.0, None, sel!(translateCopy:));
        copy.setHidden(true);
        let spinner = NSProgressIndicator::initWithFrame(mtm.alloc(), rect(0.0, 0.0, 16.0, 16.0));
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setControlSize(NSControlSize::Small);
        spinner.setDisplayedWhenStopped(false);

        let views: [&NSView; 8] = [&title, &language, &scroll, &message, &settings, &hint, &copy, &spinner];
        for view in views {
            root.addSubview(view);
        }
        let handler: Retained<TranslateHandler> = unsafe {
            let this = mtm.alloc().set_ivars(TranslateIvars {
                state,
                pdf_view,
                root: root.clone(),
                popover,
                title,
                language: language.clone(),
                scroll,
                text: text.clone(),
                message,
                settings: settings.clone(),
                hint,
                spinner,
                copy: copy.clone(),
                open: Cell::new(false),
                page: Cell::new(None),
                visit: Cell::new(0),
                paragraphs: RefCell::default(),
                lengths: RefCell::default(),
                languages: RefCell::default(),
                to: RefCell::new(kept_language()),
                known: RefCell::default(),
                job: RefCell::default(),
                ahead: RefCell::default(),
                writing: Cell::new(false),
            });
            msg_send![super(this), init]
        };
        unsafe {
            language.setTarget(Some(&handler));
            language.setAction(Some(sel!(translateInto:)));
            settings.setTarget(Some(&handler));
            copy.setTarget(Some(&handler));
        }
        text.setDelegate(Some(ProtocolObject::from_ref(&*handler)));
        root.ivars().replace(Some(Weak::from_retained(&handler)));
        handler.say("", false);
        Self { view: Retained::into_super(root), handler }
    }

    /// Get ready to be seen, and translate the page that is open.
    pub fn begin(&self) {
        self.use_kept_language();
        self.handler.begin();
        self.handler.ivars().page.set(None);
        self.handler.page_shown();
    }

    pub fn end(&self) {
        let v = self.handler.ivars();
        self.handler.stop();
        v.open.set(false);
        if v.state.borrow_mut().shown_areas.take().is_some() {
            v.pdf_view.render_now();
        }
        if let Some(window) = v.root.window() {
            window.makeFirstResponder(Some(&v.pdf_view));
        }
    }

    pub fn page_shown(&self) {
        self.handler.page_shown();
    }

    pub fn pages_ready(&self, pages: &[PageIndex]) {
        self.handler.pages_ready(pages);
    }

    /// Translate `text`, beside the place where it begins.
    pub fn show_text(&self, text: &str, at: NSRect) {
        let v = self.handler.ivars();
        let Some(popover) = &v.popover else { return };
        let part = |t: &str| PageParagraph { text: t.trim().to_string(), areas: Vec::new(), heading: false, in_table: false };
        let parts = text.split("\n\n").filter(|t| !t.trim().is_empty()).map(part).collect();
        popover.showRelativeToRect_ofView_preferredEdge(at, &v.pdf_view, NSRectEdge::MaxY);
        self.use_kept_language();
        self.handler.begin();
        v.paragraphs.replace(Rc::new(parts));
        self.handler.show_paragraphs();
    }

    /// The panel and the popover share the language.
    fn use_kept_language(&self) {
        let (v, kept) = (self.handler.ivars(), kept_language());
        if !kept.is_empty() && *v.to.borrow() != kept {
            v.known.borrow_mut().clear();
            v.to.replace(kept);
            self.handler.show_language();
        }
    }
}

fn kept_language() -> String {
    NSUserDefaults::standardUserDefaults().stringForKey(&NSString::from_str(LANGUAGE)).map(|s| s.to_string()).unwrap_or_default()
}
