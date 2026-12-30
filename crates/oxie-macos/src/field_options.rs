//! The options of a form field, button or link, in a popover beside it. They count once it closes.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBezelStyle, NSBorderType, NSButton, NSColor, NSControlStateValueOn, NSControlTextEditingDelegate, NSFont,
    NSPopUpButton, NSPopover, NSPopoverBehavior, NSPopoverDelegate, NSScrollView, NSTextAlignment, NSTextField,
    NSTextFieldDelegate, NSTextView, NSView, NSViewController,
};
use objc2_foundation::{
    NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSRectEdge, NSSize, NSString,
};
use oxie_core::{Control, ControlAction, ControlKind, PageIndex, web_address};

const WIDTH: f64 = 300.0;
const PAD: f64 = 16.0;
const LABEL: f64 = 62.0;

pub enum Answer {
    Changed(Control),
    Delete,
}

type Done = Box<dyn FnOnce(Answer)>;

/// What a button can do. A link does only the first three.
const ACTIONS: [&str; 5] = ["Do Nothing", "Go to Page", "Open Website or Email", "Print", "Clear the Form"];

#[derive(Default)]
struct Parts {
    name: Option<Retained<NSTextField>>,
    title: Option<Retained<NSTextField>>,
    multiline: Option<Retained<NSButton>>,
    required: Option<Retained<NSButton>>,
    choices: Option<Retained<NSTextView>>,
    action: Option<Retained<NSPopUpButton>>,
    target: Option<Retained<NSTextField>>,
    hint: Option<Retained<NSTextField>>,
}

pub struct FieldOptionsIvars {
    control: Control,
    page_count: u32,
    parts: Parts,
    popover: Retained<NSPopover>,
    deleted: Cell<bool>,
    done: RefCell<Option<Done>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieFieldOptions"]
    #[ivars = FieldOptionsIvars]
    pub struct FieldOptions;

    unsafe impl NSObjectProtocol for FieldOptions {}
    unsafe impl NSControlTextEditingDelegate for FieldOptions {}
    unsafe impl NSTextFieldDelegate for FieldOptions {}

    unsafe impl NSPopoverDelegate for FieldOptions {
        #[unsafe(method(popoverWillClose:))]
        fn will_close(&self, _n: &NSNotification) {
            let Some(done) = self.ivars().done.take() else { return };
            done(if self.ivars().deleted.get() { Answer::Delete } else { Answer::Changed(self.read()) });
        }
    }

    impl FieldOptions {
        #[unsafe(method(controlTextDidChange:))]
        fn typed(&self, _n: &NSNotification) {
            self.refresh();
        }

        #[unsafe(method(optionsDone:))]
        fn finish(&self, _s: Option<&AnyObject>) {
            // Something that leads nowhere should not be lost without a word.
            if self.is_wrong() {
                if let Some(target) = &self.ivars().parts.target
                    && let Some(window) = target.window()
                {
                    window.makeFirstResponder(Some(target));
                }
                return;
            }
            self.ivars().popover.close();
        }

        #[unsafe(method(optionsAction:))]
        fn action_chosen(&self, _s: Option<&AnyObject>) {
            self.refresh();
            if let Some(target) = self.ivars().parts.target.as_ref().filter(|t| !t.isHidden())
                && let Some(window) = target.window()
            {
                window.makeFirstResponder(Some(target));
            }
        }

        #[unsafe(method(optionsDelete:))]
        fn delete(&self, _s: Option<&AnyObject>) {
            self.ivars().deleted.set(true);
            self.ivars().popover.close();
        }
    }
);

/// Reads what was chosen. Nothing if the target makes no sense.
pub fn action_of(chosen: isize, target: &str, page_count: u32) -> Option<ControlAction> {
    Some(match chosen {
        1 => {
            let page = target.trim().parse::<u32>().ok().filter(|p| (1..=page_count).contains(p))?;
            ControlAction::Page(PageIndex::new(page - 1))
        }
        2 => ControlAction::Web(web_address(target)?),
        3 => ControlAction::Print,
        4 => ControlAction::ClearForm,
        _ => ControlAction::None,
    })
}

/// One choice per line, each of them once.
fn choices_in(text: &str) -> Vec<String> {
    let mut choices: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if !choices.iter().any(|c| c == line) {
            choices.push(line.to_string());
        }
    }
    choices
}

impl FieldOptions {
    fn chosen_action(&self) -> Option<ControlAction> {
        let iv = self.ivars();
        let (popup, target) = (iv.parts.action.as_ref()?, iv.parts.target.as_ref()?);
        action_of(popup.indexOfSelectedItem(), &target.stringValue().to_string(), iv.page_count)
    }

    fn is_wrong(&self) -> bool {
        let typed = self.ivars().parts.target.as_ref().filter(|t| !t.isHidden());
        typed.is_some_and(|t| t.stringValue().length() > 0) && self.chosen_action().is_none()
    }

    fn refresh(&self) {
        let iv = self.ivars();
        let (Some(popup), Some(target), Some(hint)) = (&iv.parts.action, &iv.parts.target, &iv.parts.hint) else {
            return;
        };
        let (shown, example, wrong) = match popup.indexOfSelectedItem() {
            1 => (true, format!("1 to {}", iv.page_count), format!("This PDF has pages 1 to {}.", iv.page_count)),
            2 => (true, "example.com".to_string(), "Type an address like example.com".to_string()),
            _ => (false, String::new(), String::new()),
        };
        target.setHidden(!shown);
        target.setPlaceholderString(Some(&NSString::from_str(&example)));
        hint.setStringValue(&NSString::from_str(if self.is_wrong() { &wrong } else { "" }));
    }

    fn read(&self) -> Control {
        let iv = self.ivars();
        let mut control = iv.control.clone();
        let words = |field: &NSTextField| {
            let text = field.stringValue().to_string();
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let is_on = |b: &Option<Retained<NSButton>>| b.as_ref().map(|b| b.state() == NSControlStateValueOn);
        if let Some(name) = iv.parts.name.as_ref().map(|n| words(n)).filter(|n| !n.is_empty()) {
            control.name = name;
        }
        if let Some(on) = is_on(&iv.parts.required) {
            control.required = on;
        }
        match &mut control.kind {
            ControlKind::Text { multiline, .. } => *multiline = is_on(&iv.parts.multiline).unwrap_or(*multiline),
            ControlKind::Choice { options } => {
                let typed = iv.parts.choices.as_ref().map(|c| choices_in(&c.string().to_string()));
                if let Some(typed) = typed.filter(|t| !t.is_empty()) {
                    *options = typed;
                }
            }
            ControlKind::Button { title, action, .. } => {
                if let Some(typed) = &iv.parts.title {
                    *title = words(typed);
                }
                if let Some(chosen) = self.chosen_action() {
                    *action = chosen;
                }
            }
            ControlKind::Link { action } => {
                if let Some(chosen) = self.chosen_action() {
                    *action = chosen;
                }
            }
            ControlKind::CheckBox | ControlKind::Other => {}
        }
        control
    }
}

thread_local! {
    static OPEN: RefCell<Option<Retained<FieldOptions>>> = const { RefCell::new(None) };
}

/// Close it, which keeps what was entered.
pub fn close() {
    if let Some(open) = OPEN.take() {
        open.ivars().popover.close();
    }
}

/// Show the options of `control`, which is at `frame` in `view`.
pub fn show(view: &NSView, frame: NSRect, control: Control, page_count: u32, done: Done) {
    close();
    let mtm = view.mtm();
    let content = NSView::new(mtm);
    let mut parts = Parts::default();
    // From the top down; turned around once the height is known.
    let mut rows: Vec<(Retained<NSView>, f64, f64, f64, f64)> = Vec::new();
    let mut y = PAD;
    let wide = WIDTH - PAD * 2.0 - LABEL - 8.0;
    let side = PAD + LABEL + 8.0;
    let label = |text: &str| {
        let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        l.setAlignment(NSTextAlignment::Right);
        l.setTextColor(Some(&NSColor::secondaryLabelColor()));
        l
    };
    let entry = |text: &str| {
        let f = NSTextField::textFieldWithString(&NSString::from_str(text), mtm);
        f.setUsesSingleLineMode(true);
        f
    };
    let check = |title: &str, on: bool| {
        let b = unsafe { NSButton::checkboxWithTitle_target_action(&NSString::from_str(title), None, None, mtm) };
        b.setState(isize::from(on));
        b
    };
    macro_rules! put {
        ($view:expr, $x:expr, $w:expr, $h:expr) => {
            rows.push((Retained::into_super(Retained::into_super($view.clone())), $x, y, $w, $h))
        };
        // In line with the text of what is beside it.
        (label $text:expr) => {
            rows.push((Retained::into_super(Retained::into_super(label($text))), PAD, y + 3.0, LABEL, 17.0))
        };
    }

    let kind = &control.kind;
    if let ControlKind::Button { title, .. } = kind {
        put!(label "Title");
        let f = entry(title);
        put!(f, side, wide, 22.0);
        parts.title = Some(f);
        y += 32.0;
    } else if kind.is_field() {
        put!(label "Name");
        let f = entry(&control.name);
        put!(f, side, wide, 22.0);
        parts.name = Some(f);
        y += 32.0;
    }
    if let ControlKind::Choice { options } = kind {
        put!(label "Choices");
        let scroll = NSScrollView::new(mtm);
        scroll.setBorderType(NSBorderType::BezelBorder);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        let size = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(wide - 4.0, 80.0));
        let text = NSTextView::initWithFrame(mtm.alloc(), size);
        text.setRichText(false);
        text.setAllowsUndo(true);
        text.setAutomaticSpellingCorrectionEnabled(false);
        text.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        text.setString(&NSString::from_str(&options.join("\n")));
        scroll.setDocumentView(Some(&text));
        rows.push((Retained::into_super(scroll), side, y, wide, 84.0));
        parts.choices = Some(text);
        y += 88.0;
        let hint = NSTextField::labelWithString(&NSString::from_str("One on each line"), mtm);
        hint.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
        put!(hint, side, wide, 15.0);
        y += 24.0;
    }
    if let ControlKind::Text { multiline, comb: None } = kind {
        let b = check("Several lines", *multiline);
        put!(b, side, wide, 18.0);
        parts.multiline = Some(b);
        y += 24.0;
    }
    if matches!(kind, ControlKind::Text { .. } | ControlKind::CheckBox | ControlKind::Choice { .. }) {
        let b = check("Has to be filled in", control.required);
        put!(b, side, wide, 18.0);
        parts.required = Some(b);
        y += 28.0;
    }
    if let Some(action) = kind.action() {
        put!(label "Click");
        let popup = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), NSRect::ZERO, false);
        let is_button = matches!(kind, ControlKind::Button { .. });
        for title in &ACTIONS[..if is_button { 5 } else { 3 }] {
            popup.addItemWithTitle(&NSString::from_str(title));
        }
        let (chosen, target) = match action {
            // Most lead somewhere, so that is what it starts with.
            ControlAction::None => (2, String::new()),
            ControlAction::Page(p) => (1, (p.0 + 1).to_string()),
            ControlAction::Web(address) => (2, address.clone()),
            ControlAction::Print => (3, String::new()),
            ControlAction::ClearForm => (4, String::new()),
        };
        popup.selectItemAtIndex(chosen);
        rows.push((
            Retained::into_super(Retained::into_super(Retained::into_super(popup.clone()))),
            side - 3.0,
            y - 2.0,
            wide + 6.0,
            25.0,
        ));
        parts.action = Some(popup);
        y += 32.0;
        let f = entry(&target);
        put!(f, side, wide, 22.0);
        parts.target = Some(f);
        y += 26.0;
        let hint = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        hint.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        hint.setTextColor(Some(&NSColor::systemRedColor()));
        put!(hint, side, wide, 15.0);
        parts.hint = Some(hint);
        y += 22.0;
    }
    let button = |title: &str| {
        let b = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(title), None, None, mtm) };
        b.setBezelStyle(NSBezelStyle::Push);
        b
    };
    let (delete, finish) = (button("Delete"), button("Done"));
    delete.setHasDestructiveAction(true);
    finish.setKeyEquivalent(&NSString::from_str("\r"));
    put!(delete, PAD - 2.0, 76.0, 26.0);
    put!(finish, WIDTH - PAD - 74.0, 76.0, 26.0);
    y += 26.0 + PAD - 4.0;

    content.setFrameSize(NSSize::new(WIDTH, y));
    for (part, x, top, w, h) in &rows {
        part.setFrame(NSRect::new(NSPoint::new(*x, y - top - h), NSSize::new(*w, *h)));
        content.addSubview(part);
    }

    let controller = NSViewController::new(mtm);
    controller.setView(&content);
    let popover = NSPopover::new(mtm);
    popover.setBehavior(NSPopoverBehavior::Transient);
    popover.setContentViewController(Some(&controller));

    let first = parts.title.clone().or_else(|| parts.target.clone()).or_else(|| parts.name.clone());
    let this = mtm.alloc().set_ivars(FieldOptionsIvars {
        control,
        page_count,
        parts,
        popover: popover.clone(),
        deleted: Cell::new(false),
        done: RefCell::new(Some(done)),
    });
    let options: Retained<FieldOptions> = unsafe { msg_send![super(this), init] };
    popover.setDelegate(Some(ProtocolObject::from_ref(&*options)));
    unsafe {
        delete.setTarget(Some(&options));
        delete.setAction(Some(sel!(optionsDelete:)));
        finish.setTarget(Some(&options));
        finish.setAction(Some(sel!(optionsDone:)));
        if let Some(popup) = &options.ivars().parts.action {
            popup.setTarget(Some(&options));
            popup.setAction(Some(sel!(optionsAction:)));
        }
        if let Some(target) = &options.ivars().parts.target {
            target.setDelegate(Some(ProtocolObject::from_ref(&*options)));
        }
    }
    options.refresh();
    OPEN.replace(Some(options));
    popover.showRelativeToRect_ofView_preferredEdge(frame, view, NSRectEdge::MaxY);
    if let Some(first) = first
        && let Some(window) = first.window()
    {
        window.makeFirstResponder(Some(&first));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_entered_is_checked() {
        assert_eq!(action_of(1, " 3 ", 3), Some(ControlAction::Page(PageIndex::new(2))));
        for wrong in ["0", "4", "", "two"] {
            assert_eq!(action_of(1, wrong, 3), None);
        }
        assert_eq!(action_of(2, "oxie.dev", 3), Some(ControlAction::Web("https://oxie.dev".into())));
        assert_eq!(action_of(2, "", 3), None);
        assert_eq!(action_of(0, "x", 3), Some(ControlAction::None));
        assert_eq!(choices_in(" Red \n\nBlue\nRed\n"), ["Red", "Blue"]);
    }
}
