//! Ask: a panel at the right edge of the window, for questions about the open PDF. The answers
//! lead to their pages.

use std::cell::{Cell, RefCell};
use std::ops::Range;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Bool, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBox, NSBoxType, NSButton, NSCellImagePosition, NSColor, NSControl, NSControlSize, NSControlTextEditingDelegate,
    NSFocusRingType, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSImageView, NSLineBreakMode,
    NSLinkAttributeName, NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSPasteboard,
    NSPasteboardTypeString, NSProgressIndicator, NSProgressIndicatorStyle, NSScrollView, NSScrollerStyle, NSTextAlignment,
    NSTextDelegate, NSTextField, NSTextFieldDelegate, NSTextView, NSTextViewDelegate, NSTitlePosition, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSDictionary, NSMutableAttributedString, NSNotification, NSObject, NSObjectProtocol, NSPoint,
    NSRange, NSRect, NSSize, NSString,
};
use oxie_core::PageIndex;
use oxie_search::{page_mentions, passages_for};

use crate::ask::{self, Reply};
use crate::glass::{apply_capsule_shape, sf_symbol_sized};
use crate::pdf_view::OxiePdfView;
use crate::sidebar::TAB_ROW;
use crate::state::TabStateRc;

const PAD: f64 = 16.0;
/// Room for the corners of the field at the bottom.
const FIELD_PAD: f64 = 8.0;
const FIELD_MAX: f64 = 96.0;
/// Letters of the PDF that go along with a question. The model reads about 4000 words at once.
const ROOM: usize = 8000;
const IDEAS: [(&str, &str, &str); 3] = [
    ("Summarize This PDF", "text.line.first.and.arrowtriangle.forward", "Summarize this PDF in a few sentences."),
    ("Main Findings", "lightbulb", "What are the main findings or conclusions?"),
    ("Explain This Page", "doc.text.magnifyingglass", "Explain this page in simple words."),
];

#[derive(Default)]
struct Turn {
    question: String,
    answer: String,
    /// Pages the model was given, as people count them.
    pages: Vec<u32>,
    /// What went wrong, or that it was stopped.
    remark: Option<&'static str>,
    done: bool,
}

/// What shows one question and its answer.
struct TurnView {
    bubble: Retained<NSBox>,
    question: Retained<NSTextField>,
    answer: Retained<NSTextView>,
    remark: Retained<NSTextField>,
    spinner: Retained<NSProgressIndicator>,
    copy: Retained<NSButton>,
    pages: Vec<Retained<NSButton>>,
}

define_class!(
    /// Counts from the top, and tells when its size changes.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieAskView"]
    #[ivars = RefCell<Option<Weak<AskHandler>>>]
    struct AskView;

    unsafe impl NSObjectProtocol for AskView {}

    impl AskView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            let owner = self.ivars().borrow().as_ref().and_then(Weak::load);
            if let Some(owner) = owner {
                owner.lay_out();
            }
        }
    }
);

impl AskView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(RefCell::new(None));
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

pub struct AskIvars {
    state: TabStateRc,
    pdf_view: Retained<OxiePdfView>,
    root: Retained<AskView>,
    title: Retained<NSTextField>,
    clear: Retained<NSButton>,
    scroll: Retained<NSScrollView>,
    list: Retained<AskView>,
    symbol: Retained<NSImageView>,
    welcome: Retained<NSTextField>,
    about: Retained<NSTextField>,
    ideas: Vec<Retained<NSButton>>,
    field_box: Retained<NSBox>,
    field: Retained<NSTextField>,
    send: Retained<NSButton>,
    hint: Retained<NSTextField>,
    turns: RefCell<Vec<Turn>>,
    views: RefCell<Vec<TurnView>>,
    asking: Cell<bool>,
    /// The room for the question that is asked once every page has been read.
    waiting: Cell<Option<usize>>,
    /// Why nothing can be asked on this Mac now.
    hindrance: Cell<Option<&'static str>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieAskHandler"]
    #[ivars = AskIvars]
    pub struct AskHandler;

    unsafe impl NSObjectProtocol for AskHandler {}

    unsafe impl NSControlTextEditingDelegate for AskHandler {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, _control: &NSControl, _text: &NSTextView, command: Sel) -> Bool {
            // Escape stops an answer. After that it leaves the field.
            if command == sel!(cancelOperation:) {
                if self.ivars().asking.get() {
                    self.stop();
                } else if let Some(window) = self.ivars().root.window() {
                    window.makeFirstResponder(Some(&self.ivars().pdf_view));
                }
                return Bool::YES;
            }
            if command == sel!(insertNewline:) {
                self.send_typed();
                return Bool::YES;
            }
            Bool::NO
        }
    }

    unsafe impl NSTextFieldDelegate for AskHandler {}
    unsafe impl NSTextDelegate for AskHandler {}

    unsafe impl NSTextViewDelegate for AskHandler {
        #[unsafe(method(textView:clickedOnLink:atIndex:))]
        fn link_clicked(&self, _view: &NSTextView, link: &AnyObject, _at: usize) -> Bool {
            if let Some(page) = link.downcast_ref::<NSString>().and_then(|l| l.to_string().parse::<u32>().ok()) {
                self.show_page(page);
            }
            Bool::YES
        }
    }

    impl AskHandler {
        #[unsafe(method(controlTextDidChange:))]
        fn typed(&self, _n: &NSNotification) {
            let follow = self.is_at_end();
            self.lay_out();
            if follow {
                self.go_to_end();
            }
            self.show_buttons();
        }

        #[unsafe(method(askSend:))]
        fn send(&self, _sender: Option<&AnyObject>) {
            if self.ivars().asking.get() {
                self.stop();
            } else {
                self.send_typed();
            }
        }

        #[unsafe(method(askIdea:))]
        fn idea(&self, sender: &NSButton) {
            if let Some((_, _, question)) = IDEAS.get(sender.tag() as usize) {
                self.ask(question);
            }
        }

        #[unsafe(method(askPage:))]
        fn page(&self, sender: &NSButton) {
            self.show_page(sender.tag() as u32);
        }

        #[unsafe(method(askCopy:))]
        fn copy(&self, sender: &NSButton) {
            if let Some(turn) = self.ivars().turns.borrow().get(sender.tag() as usize) {
                let board = NSPasteboard::generalPasteboard();
                board.clearContents();
                board.setString_forType(&NSString::from_str(&turn.answer.replace('\u{a0}', " ")), unsafe { NSPasteboardTypeString });
                sender.setImage(sf_symbol_sized("checkmark", "Copied", 11.0, 0.0).as_deref());
            }
        }

        #[unsafe(method(askClear:))]
        fn clear(&self, _sender: Option<&AnyObject>) {
            let v = self.ivars();
            self.stop();
            v.turns.borrow_mut().clear();
            for view in v.views.take() {
                view.remove();
            }
            self.show_buttons();
            self.lay_out();
            self.focus();
        }
    }
);

impl AskHandler {
    pub fn ask(&self, question: &str) {
        let v = self.ivars();
        if v.asking.get() || v.hindrance.get().is_some() {
            return;
        }
        v.turns.borrow_mut().push(Turn { question: question.to_string(), ..Turn::default() });
        let view = self.make_turn(v.views.borrow().len(), question);
        v.views.borrow_mut().push(view);
        self.send_question(ROOM);
        self.show_last(true);
    }

    fn send_typed(&self) {
        let v = self.ivars();
        let question = v.field.stringValue().to_string();
        if !v.asking.get() && !question.trim().is_empty() {
            v.field.setStringValue(&NSString::from_str(""));
            self.ask(question.trim());
        }
    }

    fn send_question(&self, room: usize) {
        let v = self.ivars();
        {
            // An answer from half of the pages would be wrong.
            let mut st = v.state.borrow_mut();
            st.index_all_pages();
            if !st.search_index.is_complete() {
                v.asking.set(true);
                v.waiting.set(Some(room));
                return;
            }
        }
        let mut turns = v.turns.borrow_mut();
        let Some((turn, before)) = turns.split_last_mut() else { return };
        let before = before.last().filter(|t| !t.answer.is_empty());
        let passages = {
            let st = v.state.borrow();
            // "And why?" is about what was asked before.
            let whole = match before {
                Some(b) if turn.question.split_whitespace().count() < 9 => format!("{} {}", b.question, turn.question),
                _ => turn.question.clone(),
            };
            passages_for(&st.search_index, &whole, st.active_page(), room)
        };
        if passages.is_empty() {
            turn.remark = Some("Oxie has found no text in this PDF yet. If it is a scan, wait until its pages are read.");
            turn.done = true;
            v.asking.set(false);
            return;
        }
        turn.pages = passages.iter().map(|p| p.page.0 + 1).collect();
        turn.pages.dedup();
        turn.answer.clear();
        v.asking.set(true);
        let me = Weak::from_retained(&self.retain_self());
        let listener = move |reply| {
            if let Some(me) = me.load() {
                me.heard(reply, room);
            }
        };
        let before = before.map(|b| (b.question.clone(), b.answer.clone()));
        let question = turn.question.clone();
        drop(turns);
        let before = before.as_ref().map(|b| (b.0.as_str(), b.1.as_str()));
        ask::ask(&passages, before, &question, Box::new(listener));
    }

    fn retain_self(&self) -> Retained<Self> {
        // SAFETY: `self` is a live object, and the reference is counted.
        unsafe { Retained::retain(std::ptr::from_ref(self).cast_mut()) }.expect("not null")
    }

    fn heard(&self, reply: Reply, room: usize) {
        let v = self.ivars();
        if reply == Reply::TooLong && room > ROOM / 8 {
            // Some scripts need more of the model's room for the same number of letters.
            self.send_question(room / 2);
            return;
        }
        {
            let mut turns = v.turns.borrow_mut();
            let Some(turn) = turns.last_mut() else { return };
            turn.done = !matches!(reply, Reply::Part(_));
            match reply {
                Reply::Part(text) | Reply::Done(text) => turn.answer = keep_pages_whole(&text.replace("**", "")),
                Reply::Stopped => turn.remark = Some("Stopped."),
                Reply::TooLong => turn.remark = Some("This question is too long to answer."),
                Reply::Declined => turn.remark = Some("Apple Intelligence did not want to answer this one."),
                Reply::OtherLanguage => turn.remark = Some("Apple Intelligence does not know this language yet."),
                Reply::Failed(why) => {
                    tracing::warn!("Ask: {why}");
                    turn.remark = Some("There was no answer. Try again.");
                }
            }
            v.asking.set(!turn.done);
        }
        self.show_last(false);
    }

    fn stop(&self) {
        if self.ivars().waiting.take().is_some() {
            self.heard(Reply::Stopped, ROOM);
        } else if self.ivars().asking.get() {
            ask::stop();
        }
    }

    fn show_page(&self, page: u32) {
        let v = self.ivars();
        {
            let mut st = v.state.borrow_mut();
            let page = PageIndex::new(page.saturating_sub(1).min(st.page_count().saturating_sub(1)));
            let layout = st.layout.clone();
            st.viewport.jump_to_page(page, &layout, true);
            st.bump_and_request();
        }
        v.pdf_view.render_now();
    }

    fn focus(&self) {
        if let Some(window) = self.ivars().root.window() {
            window.makeFirstResponder(Some(&self.ivars().field));
        }
    }

    fn make_turn(&self, at: usize, question: &str) -> TurnView {
        let mtm = MainThreadMarker::from(self);
        let list = &self.ivars().list;
        let bubble = filled_box(mtm, &NSColor::quaternaryLabelColor(), 15.0);
        let label = NSTextField::wrappingLabelWithString(&NSString::from_str(question), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        if let Some(inside) = bubble.contentView() {
            inside.addSubview(&label);
        }

        let answer = NSTextView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, 200.0, 20.0));
        answer.setEditable(false);
        answer.setSelectable(true);
        answer.setDrawsBackground(false);
        answer.setTextContainerInset(NSSize::new(0.0, 0.0));
        if let Some(holder) = unsafe { answer.textContainer() } {
            holder.setLineFragmentPadding(0.0);
        }
        // Links in the accent color, without a line under them.
        let accent = NSColor::controlAccentColor();
        let look = NSDictionary::from_slices::<NSString>(&[unsafe { NSForegroundColorAttributeName }], &[
            AsRef::<AnyObject>::as_ref(&*accent),
        ]);
        unsafe { answer.setLinkTextAttributes(Some(&look)) };
        answer.setDelegate(Some(ProtocolObject::from_ref(self)));

        let remark = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
        remark.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        remark.setTextColor(Some(&NSColor::secondaryLabelColor()));
        remark.setHidden(true);

        let spinner = NSProgressIndicator::initWithFrame(mtm.alloc(), rect(0.0, 0.0, 16.0, 16.0));
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setControlSize(NSControlSize::Small);
        spinner.setDisplayedWhenStopped(false);
        unsafe { spinner.startAnimation(None) };

        let copy = self.icon_button("doc.on.doc", "Copy", 11.0, sel!(askCopy:));
        copy.setTag(at as isize);
        copy.setHidden(true);

        let views: [&NSView; 5] = [&bubble, &answer, &remark, &spinner, &copy];
        for view in views {
            list.addSubview(view);
        }
        TurnView { bubble, question: label, answer, remark, spinner, copy, pages: Vec::new() }
    }

    fn icon_button(&self, symbol: &str, name: &str, size: f64, action: Sel) -> Retained<NSButton> {
        let mtm = MainThreadMarker::from(self);
        icon_button(mtm, symbol, name, size, Some(self), action)
    }

    /// Bring the newest answer up to date.
    fn show_last(&self, asked: bool) {
        let v = self.ivars();
        // Someone who has scrolled up to read is left there.
        let follow = asked || self.is_at_end();
        {
            let turns = v.turns.borrow();
            let mut views = v.views.borrow_mut();
            let (Some(turn), Some(view)) = (turns.last(), views.last_mut()) else { return };
            let mut links = page_mentions(&turn.answer);
            // Only pages it has really seen.
            links.retain(|(_, page)| turn.pages.contains(page));
            if let Some(storage) = unsafe { view.answer.textStorage() } {
                storage.setAttributedString(&styled(&turn.answer, &links));
            }
            if turn.done || !turn.answer.is_empty() {
                unsafe { view.spinner.stopAnimation(None) };
            }
            view.remark.setStringValue(&NSString::from_str(turn.remark.unwrap_or("")));
            view.remark.setHidden(turn.remark.is_none());
            view.copy.setHidden(!turn.done || turn.answer.is_empty());
            // An answer that names no page still shows where it comes from.
            if turn.done && turn.remark.is_none() && links.is_empty() && view.pages.is_empty() {
                for page in turn.pages.iter().take(8) {
                    let b = self.page_button(*page);
                    v.list.addSubview(&b);
                    view.pages.push(b);
                }
            }
        }
        self.show_buttons();
        self.lay_out();
        if follow {
            self.go_to_end();
        }
    }

    fn go_to_end(&self) {
        let list = &self.ivars().list;
        list.scrollRectToVisible(rect(0.0, list.frame().size.height - 1.0, 1.0, 1.0));
    }

    fn page_button(&self, page: u32) -> Retained<NSButton> {
        let mtm = MainThreadMarker::from(self);
        let title = NSString::from_str(&page.to_string());
        let b = unsafe { NSButton::buttonWithTitle_target_action(&title, Some(self), Some(sel!(askPage:)), mtm) };
        b.setControlSize(NSControlSize::Small);
        b.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0)));
        b.setToolTip(Some(&NSString::from_str(&format!("Go to page {page}"))));
        b.setTag(page as isize);
        apply_capsule_shape(&b);
        b
    }

    fn is_at_end(&self) -> bool {
        let v = self.ivars();
        let seen = v.scroll.documentVisibleRect();
        seen.origin.y + seen.size.height > v.list.frame().size.height - 40.0
    }

    /// Bring everything but the conversation up to date.
    fn show_buttons(&self) {
        let v = self.ivars();
        let empty = v.turns.borrow().is_empty();
        let hindrance = v.hindrance.get();
        let asking = v.asking.get();
        v.symbol.setHidden(!empty);
        v.welcome.setHidden(!empty);
        v.about.setHidden(!empty);
        for idea in &v.ideas {
            idea.setHidden(!empty || hindrance.is_some());
        }
        v.clear.setHidden(empty);
        v.about.setStringValue(&NSString::from_str(
            hindrance.unwrap_or("Answers come from this Mac. Nothing you ask or read is sent anywhere."),
        ));
        v.field.setEnabled(hindrance.is_none());
        let (symbol, name) = if asking { ("stop.circle.fill", "Stop") } else { ("arrow.up.circle.fill", "Ask") };
        v.send.setImage(sf_symbol_sized(symbol, name, 20.0, 0.0).as_deref());
        v.send.setToolTip(Some(&NSString::from_str(name)));
        let typed = !v.field.stringValue().to_string().trim().is_empty();
        v.send.setEnabled(asking || typed);
        let color = if asking || typed { NSColor::controlAccentColor() } else { NSColor::tertiaryLabelColor() };
        v.send.setContentTintColor(Some(&color));
        self.show_hint();
    }

    fn show_hint(&self) {
        let v = self.ivars();
        let Ok(st) = v.state.try_borrow() else { return };
        let (read, all) = (st.search_index.indexed_count(), st.page_count());
        v.hint.setStringValue(&NSString::from_str(&if read < all {
            format!("{read} of {all} pages read so far")
        } else {
            "Answers can be wrong. Check the pages.".to_string()
        }));
    }

    /// Put everything in its place for the size the panel has now.
    fn lay_out(&self) {
        let v = self.ivars();
        let size = v.root.bounds().size;
        let (w, h) = (size.width, size.height);
        // While it slides in it is narrower than it can be.
        if w < 120.0 || h < 200.0 {
            return;
        }
        let inner = w - PAD * 2.0;
        v.title.setFrame(rect(PAD, TAB_ROW - 9.0, inner - 30.0, 18.0));
        v.clear.setFrame(rect(w - PAD - 22.0, TAB_ROW - 12.0, 24.0, 24.0));

        // The field grows with what is typed.
        let field_w = inner - FIELD_PAD * 2.0 - 32.0;
        let field_h = v.field.sizeThatFits(NSSize::new(field_w, 1000.0)).height.clamp(17.0, FIELD_MAX);
        let box_h = field_h + FIELD_PAD * 2.0 + 2.0;
        let box_y = h - 34.0 - box_h;
        v.field_box.setFrame(rect(PAD - 4.0, box_y, inner + 8.0, box_h));
        v.field.setFrame(rect(FIELD_PAD + 6.0, FIELD_PAD + 1.0, field_w, field_h));
        v.send.setFrame(rect(inner + 8.0 - 31.0, 4.0, 26.0, 26.0));
        v.hint.setFrame(rect(PAD, h - 25.0, inner, 14.0));

        let list_y = TAB_ROW + 22.0;
        let list_h = (box_y - 10.0 - list_y).max(40.0);
        v.scroll.setFrame(rect(0.0, list_y, w, list_h));

        let about_h = v.about.sizeThatFits(NSSize::new(inner - 16.0, 200.0)).height;
        let ideas_h = if v.hindrance.get().is_some() { 0.0 } else { 20.0 + IDEAS.len() as f64 * 40.0 };
        let mut y = list_y + ((list_h - (44.0 + 26.0 + about_h + ideas_h)) * 0.42).max(0.0);
        v.symbol.setFrame(rect(PAD, y, inner, 36.0));
        y += 44.0;
        v.welcome.setFrame(rect(PAD, y, inner, 20.0));
        y += 26.0;
        v.about.setFrame(rect(PAD + 8.0, y, inner - 16.0, about_h));
        y += about_h + 20.0;
        for idea in &v.ideas {
            let idea_w = inner.min(240.0);
            idea.setFrame(rect((w - idea_w) * 0.5, y, idea_w, 32.0));
            y += 40.0;
        }

        let mut y = 4.0;
        for view in v.views.borrow().iter() {
            y = view.lay_out(w, y) + 20.0;
        }
        // Without this, a change of its own size would come back here.
        let list = NSSize::new(w, y.max(list_h));
        if v.list.frame().size != list {
            v.list.setFrameSize(list);
        }
    }
}

impl TurnView {
    /// Place it below `top` and return where it ends.
    fn lay_out(&self, width: f64, top: f64) -> f64 {
        let inner = width - PAD * 2.0;
        let fit = self.question.sizeThatFits(NSSize::new(inner * 0.86 - 24.0, 4000.0));
        let (tw, th) = (fit.width.ceil(), fit.height.ceil());
        self.bubble.setFrame(rect(width - PAD - tw - 24.0, top, tw + 24.0, th + 14.0));
        self.question.setFrame(rect(12.0, 7.0, tw, th));
        let mut y = top + th + 14.0 + 12.0;

        self.spinner.setFrame(rect(PAD, y, 16.0, 16.0));
        self.answer.setFrame(rect(PAD, y, inner, 20.0));
        let text_h = unsafe { self.answer.textContainer().zip(self.answer.layoutManager()) }.map_or(0.0, |(holder, m)| {
            m.ensureLayoutForTextContainer(&holder);
            m.usedRectForTextContainer(&holder).size.height.ceil()
        });
        let empty = self.answer.string().length() == 0;
        self.answer.setFrame(rect(PAD, y, inner, if empty { 1.0 } else { text_h }));
        if !empty {
            y += text_h + 8.0;
        } else if self.remark.isHidden() {
            y += 20.0;
        }
        if !self.remark.isHidden() {
            let remark_h = self.remark.sizeThatFits(NSSize::new(inner, 400.0)).height;
            self.remark.setFrame(rect(PAD, y, inner, remark_h));
            y += remark_h + 6.0;
        }
        if !self.copy.isHidden() {
            let mut x = PAD - 4.0;
            self.copy.setFrame(rect(x, y, 22.0, 20.0));
            x += 28.0;
            for page in &self.pages {
                let page_w = page.sizeThatFits(NSSize::new(200.0, 20.0)).width.max(26.0);
                if x + page_w > width - PAD {
                    x = PAD + 24.0;
                    y += 24.0;
                }
                page.setFrame(rect(x, y, page_w, 20.0));
                x += page_w + 5.0;
            }
            y += 20.0;
        }
        y
    }

    fn remove(self) {
        let views: [&NSView; 5] = [&self.bubble, &self.answer, &self.remark, &self.spinner, &self.copy];
        for view in views {
            view.removeFromSuperview();
        }
        for page in &self.pages {
            page.removeFromSuperview();
        }
    }
}

/// Keep "p. 8" on one line.
fn keep_pages_whole(text: &str) -> String {
    text.replace("p. ", "p.\u{a0}").replace("page ", "page\u{a0}")
}

/// An answer, with links to pages at these bytes of it.
fn styled(text: &str, links: &[(Range<usize>, u32)]) -> Retained<NSMutableAttributedString> {
    let units = |s: &str| s.encode_utf16().count();
    let out = NSMutableAttributedString::initWithString(NSMutableAttributedString::alloc(), &NSString::from_str(text));
    let all = NSRange::new(0, out.length());
    let style = NSMutableParagraphStyle::new();
    style.setLineSpacing(3.0);
    style.setParagraphSpacing(6.0);
    unsafe {
        out.addAttribute_value_range(NSFontAttributeName, &NSFont::systemFontOfSize(13.0), all);
        out.addAttribute_value_range(NSForegroundColorAttributeName, &NSColor::labelColor(), all);
        out.addAttribute_value_range(NSParagraphStyleAttributeName, &style, all);
        for (at, page) in links {
            let range = NSRange::new(units(&text[..at.start]), units(&text[at.clone()]));
            out.addAttribute_value_range(NSLinkAttributeName, &NSString::from_str(&page.to_string()), range);
        }
    }
    out
}

pub fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w.max(1.0), h.max(1.0)))
}

/// A rounded area. A box keeps its colors right when the Mac turns dark or light.
fn filled_box(mtm: MainThreadMarker, fill: &NSColor, radius: f64) -> Retained<NSBox> {
    let b = NSBox::initWithFrame(mtm.alloc(), rect(0.0, 0.0, 100.0, 34.0));
    b.setBoxType(NSBoxType::Custom);
    b.setTitlePosition(NSTitlePosition::NoTitle);
    b.setContentViewMargins(NSSize::new(0.0, 0.0));
    b.setBorderWidth(0.0);
    b.setCornerRadius(radius);
    b.setFillColor(fill);
    b
}

pub fn icon_button(
    mtm: MainThreadMarker,
    symbol: &str,
    name: &str,
    size: f64,
    target: Option<&AnyObject>,
    action: Sel,
) -> Retained<NSButton> {
    let b = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(""), target, Some(action), mtm) };
    b.setBordered(false);
    b.setImagePosition(NSCellImagePosition::ImageOnly);
    b.setImage(sf_symbol_sized(symbol, name, size, 0.0).as_deref());
    b.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    b.setToolTip(Some(&NSString::from_str(name)));
    b
}

pub struct AskPanel {
    pub view: Retained<NSView>,
    pub handler: Retained<AskHandler>,
}

impl AskPanel {
    pub fn new(mtm: MainThreadMarker, state: TabStateRc, pdf_view: Retained<OxiePdfView>) -> Self {
        let frame = rect(0.0, 0.0, 320.0, 600.0);
        let root = AskView::new(mtm, frame);
        let label = |text: &str, size: f64, weight: f64, color: &NSColor| {
            let l = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
            l.setSelectable(false);
            l.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
            l.setTextColor(Some(color));
            l
        };
        let title = label("Ask", 13.0, 0.3, &NSColor::labelColor());
        let clear = icon_button(mtm, "square.and.pencil", "New Conversation", 14.0, None, sel!(askClear:));

        let scroll = NSScrollView::initWithFrame(mtm.alloc(), frame);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        // One that is always there would take room from the bubbles.
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setDrawsBackground(false);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        let list = AskView::new(mtm, frame);
        scroll.setDocumentView(Some(&list));

        let symbol = NSImageView::initWithFrame(mtm.alloc(), frame);
        symbol.setImage(sf_symbol_sized("sparkles", "", 28.0, 0.0).as_deref());
        symbol.setContentTintColor(Some(&NSColor::controlAccentColor()));
        let welcome = label("Ask About This PDF", 15.0, 0.3, &NSColor::labelColor());
        welcome.setAlignment(NSTextAlignment::Center);
        let about = label("", 12.0, 0.0, &NSColor::secondaryLabelColor());
        about.setAlignment(NSTextAlignment::Center);
        let ideas: Vec<_> = IDEAS
            .iter()
            .enumerate()
            .map(|(i, (title, symbol, _))| {
                // The space keeps the picture and the words apart.
                let title = NSString::from_str(&format!(" {title}"));
                let b = unsafe { NSButton::buttonWithTitle_target_action(&title, None, Some(sel!(askIdea:)), mtm) };
                b.setImage(sf_symbol_sized(symbol, "", 12.0, 0.0).as_deref());
                b.setImagePosition(NSCellImagePosition::ImageLeading);
                b.setImageHugsTitle(true);
                b.setControlSize(NSControlSize::Large);
                b.setTag(i as isize);
                apply_capsule_shape(&b);
                b
            })
            .collect();

        let field_box = filled_box(mtm, &NSColor::textBackgroundColor(), 17.0);
        field_box.setBorderWidth(1.0);
        field_box.setBorderColor(&NSColor::separatorColor());
        // The field sits at the top of a box that grows downwards.
        let field_view = AskView::new(mtm, frame);
        field_box.setContentView(Some(&field_view));
        let field = NSTextField::initWithFrame(mtm.alloc(), frame);
        field.setPlaceholderString(Some(&NSString::from_str("Ask a question")));
        field.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        if let Some(cell) = field.cell() {
            cell.setWraps(true);
            cell.setScrollable(false);
            cell.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        }
        let send = icon_button(mtm, "arrow.up.circle.fill", "Ask", 20.0, None, sel!(askSend:));
        field_view.addSubview(&field);
        field_view.addSubview(&send);

        let hint = label("", 10.5, 0.0, &NSColor::tertiaryLabelColor());
        hint.setAlignment(NSTextAlignment::Center);

        let views: [&NSView; 8] = [&title, &clear, &scroll, &symbol, &welcome, &about, &field_box, &hint];
        for view in views {
            root.addSubview(view);
        }
        for idea in &ideas {
            root.addSubview(idea);
        }

        let handler: Retained<AskHandler> = unsafe {
            let this = mtm.alloc().set_ivars(AskIvars {
                state,
                pdf_view,
                root: root.clone(),
                title,
                clear: clear.clone(),
                scroll,
                list,
                symbol,
                welcome,
                about,
                ideas: ideas.clone(),
                field_box,
                field: field.clone(),
                send: send.clone(),
                hint,
                turns: RefCell::default(),
                views: RefCell::default(),
                asking: Cell::new(false),
                waiting: Cell::new(None),
                hindrance: Cell::new(None),
            });
            msg_send![super(this), init]
        };
        unsafe {
            clear.setTarget(Some(&handler));
            send.setTarget(Some(&handler));
            for idea in &ideas {
                idea.setTarget(Some(&handler));
            }
            field.setDelegate(Some(ProtocolObject::from_ref(&*handler)));
        }
        root.ivars().replace(Some(Weak::from_retained(&handler)));
        handler.show_buttons();
        handler.lay_out();
        Self { view: Retained::into_super(root), handler }
    }

    /// Get ready to be seen, with the cursor in the field.
    pub fn begin(&self) {
        let v = self.handler.ivars();
        v.hindrance.set(ask::hindrance());
        if v.hindrance.get().is_none() {
            v.state.borrow_mut().index_all_pages();
        }
        self.handler.show_buttons();
        self.handler.lay_out();
        self.handler.focus();
    }

    /// Stop what is being answered and give the keyboard back to the page.
    pub fn end(&self) {
        self.handler.stop();
        let v = self.handler.ivars();
        if let Some(window) = v.root.window() {
            window.makeFirstResponder(Some(&v.pdf_view));
        }
    }

    /// More pages have been read.
    pub fn pages_read(&self) {
        self.handler.show_hint();
        let v = self.handler.ivars();
        if v.waiting.get().is_some() && v.state.borrow().search_index.is_complete() {
            let room = v.waiting.take().unwrap_or(ROOM);
            self.handler.send_question(room);
            self.handler.show_last(false);
        }
    }
}
