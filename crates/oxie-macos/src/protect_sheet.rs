//! The sheets for locking a copy with a password and for clearing out hidden data.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSBackingStoreType, NSBox, NSBoxType, NSButton, NSColor, NSControl,
    NSControlStateValueOff, NSControlStateValueOn, NSControlTextEditingDelegate, NSFont, NSImageView,
    NSModalResponseCancel, NSModalResponseOK, NSPanel, NSSecureTextField, NSSwitch, NSTextField,
    NSTextFieldDelegate, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes,
    NSSize, NSString, NSTimer,
};
use oxie_core::{EncryptOptions, ScrubOptions};

use crate::glass::sf_symbol_sized;

pub const WIDTH: f64 = 440.0;
pub const PAD: f64 = 20.0;
pub const INSET: f64 = 14.0;
const ROW: f64 = 38.0;
pub const HEAD: f64 = 76.0;
const FOOT: f64 = 60.0;
const SHORT_PASSWORD: usize = 8;

/// Says whether the form can be saved, and what to tell the user.
pub type Check = Box<dyn Fn() -> Result<String, String>>;

pub struct SheetIvars {
    save: Retained<NSButton>,
    message: Retained<NSTextField>,
    check: RefCell<Option<Check>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieProtectSheetHandler"]
    #[ivars = SheetIvars]
    pub struct SheetHandler;

    unsafe impl NSObjectProtocol for SheetHandler {}
    unsafe impl NSControlTextEditingDelegate for SheetHandler {}
    unsafe impl NSTextFieldDelegate for SheetHandler {}

    impl SheetHandler {
        #[unsafe(method(controlTextDidChange:))]
        fn typed(&self, _n: &NSNotification) {
            self.refresh();
        }

        #[unsafe(method(sheetChanged:))]
        fn changed(&self, _sender: Option<&AnyObject>) {
            self.refresh();
        }

        #[unsafe(method(sheetSave:))]
        fn save(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm()).stopModalWithCode(NSModalResponseOK);
        }

        #[unsafe(method(sheetCancel:))]
        fn cancel(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm()).stopModalWithCode(NSModalResponseCancel);
        }
    }
);

impl SheetHandler {
    fn refresh(&self) {
        let v = self.ivars();
        if let Some(check) = v.check.borrow().as_ref() {
            let answer = check();
            v.save.setEnabled(answer.is_ok());
            let (Ok(text) | Err(text)) = answer;
            v.message.setStringValue(&NSString::from_str(&text));
        }
    }
}

/// A sheet with a heading, rounded groups of settings, and Cancel and Save at the bottom.
pub struct Sheet {
    mtm: MainThreadMarker,
    panel: Retained<NSPanel>,
    content: Retained<NSView>,
    handler: Retained<SheetHandler>,
    height: f64,
}

impl Sheet {
    pub fn new(mtm: MainThreadMarker, body: f64, symbol: &str, title: &str, detail: &str, save: &str) -> Option<Self> {
        let height = HEAD + body + FOOT;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, height)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        );
        unsafe { panel.setReleasedWhenClosed(false) };
        let content = panel.contentView()?;

        let button = |title: &str, key: &str| {
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(&NSString::from_str(title), None, None, mtm)
            };
            b.setKeyEquivalent(&NSString::from_str(key));
            b
        };
        let save = button(save, "\r");
        let cancel = button("Cancel", "\u{1b}");
        let message = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
        message.setSelectable(false);
        message.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        message.setTextColor(Some(&NSColor::secondaryLabelColor()));
        let handler: Retained<SheetHandler> = unsafe {
            let this = mtm.alloc().set_ivars(SheetIvars {
                save: save.clone(),
                message: message.clone(),
                check: RefCell::new(None),
            });
            msg_send![super(this), init]
        };
        unsafe {
            save.setTarget(Some(&handler));
            save.setAction(Some(sel!(sheetSave:)));
            cancel.setTarget(Some(&handler));
            cancel.setAction(Some(sel!(sheetCancel:)));
        }
        let sheet = Self { mtm, panel, content, handler, height };
        sheet.put(&save, WIDTH - PAD - 116.0, height - 46.0, 116.0, 30.0);
        sheet.put(&cancel, WIDTH - PAD - 208.0, height - 46.0, 86.0, 30.0);
        sheet.put(&message, PAD, height - 48.0, WIDTH - PAD * 2.0 - 218.0, 32.0);

        let icon = NSImageView::new(mtm);
        icon.setImage(sf_symbol_sized(symbol, title, 25.0, 0.0).as_deref());
        icon.setContentTintColor(Some(&NSColor::controlAccentColor()));
        sheet.put(&icon, PAD, 18.0, 36.0, 40.0);
        let heading = sheet.label(title, 15.0, 0.3, &NSColor::labelColor());
        sheet.put(&heading, PAD + 48.0, 19.0, WIDTH - PAD * 2.0 - 48.0, 20.0);
        let sub = sheet.label(detail, 12.0, 0.0, &NSColor::secondaryLabelColor());
        sheet.put(&sub, PAD + 48.0, 40.0, WIDTH - PAD * 2.0 - 48.0, 17.0);
        Some(sheet)
    }

    /// Place a view, measuring down from the top.
    pub fn put(&self, view: &NSView, x: f64, y: f64, w: f64, h: f64) {
        view.setFrame(NSRect::new(NSPoint::new(x, self.height - y - h), NSSize::new(w, h)));
        self.content.addSubview(view);
    }

    pub fn label(&self, text: &str, size: f64, weight: f64, color: &NSColor) -> Retained<NSTextField> {
        let l = NSTextField::labelWithString(&NSString::from_str(text), self.mtm);
        l.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
        l.setTextColor(Some(color));
        l
    }

    /// The rounded background behind a group of settings.
    pub fn group(&self, y: f64, h: f64) {
        let b = NSBox::new(self.mtm);
        b.setBoxType(NSBoxType::Custom);
        b.setCornerRadius(10.0);
        b.setBorderWidth(0.0);
        b.setFillColor(&NSColor::labelColor().colorWithAlphaComponent(0.05));
        self.put(&b, PAD, y, WIDTH - PAD * 2.0, h);
    }

    /// A line of text with a switch at its end.
    fn switch_row(&self, y: f64, title: &str, detail: &str, on: bool) -> Retained<NSSwitch> {
        let x = PAD + INSET;
        let l = self.label(title, 13.0, 0.0, &NSColor::labelColor());
        if detail.is_empty() {
            self.put(&l, x, y + (ROW - 17.0) * 0.5, 300.0, 17.0);
        } else {
            self.put(&l, x, y + 6.0, 320.0, 17.0);
            let d = self.label(detail, 11.0, 0.0, &NSColor::secondaryLabelColor());
            self.put(&d, x, y + 23.0, 320.0, 15.0);
        }
        let s = NSSwitch::new(self.mtm);
        s.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        self.watch(&s);
        s.setAccessibilityLabel(Some(&NSString::from_str(title)));
        let h = if detail.is_empty() { ROW } else { ROW + 6.0 };
        self.put(&s, WIDTH - PAD - INSET - 40.0, y + (h - 22.0) * 0.5, 40.0, 22.0);
        s
    }

    fn password_row(&self, y: f64, title: &str) -> Retained<NSSecureTextField> {
        let l = self.label(title, 13.0, 0.0, &NSColor::labelColor());
        self.put(&l, PAD + INSET, y + 4.0, 150.0, 17.0);
        let field = NSSecureTextField::new(self.mtm);
        field.setAccessibilityLabel(Some(&NSString::from_str(title)));
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(&*self.handler))) };
        self.put(&field, PAD + INSET + 150.0, y, WIDTH - (PAD + INSET) * 2.0 - 150.0, 24.0);
        field
    }

    fn checkbox(&self, x: f64, y: f64, title: &str, on: bool) -> Retained<NSButton> {
        let b = unsafe {
            NSButton::checkboxWithTitle_target_action(&NSString::from_str(title), None, None, self.mtm)
        };
        b.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        self.watch(&b);
        self.put(&b, x, y, 184.0, 18.0);
        b
    }

    pub fn watch(&self, control: &NSControl) {
        unsafe {
            control.setTarget(Some(&self.handler));
            control.setAction(Some(sel!(sheetChanged:)));
        }
    }

    /// Like `run`, for a sheet that changes by itself.
    pub fn run_watching(&self, parent: &NSWindow, check: Check) -> bool {
        let nothing: Option<&AnyObject> = None;
        // SAFETY: The timer is stopped below, before the handler can go.
        let timer = unsafe {
            NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
                0.15, &self.handler, sel!(sheetChanged:), nothing, true,
            )
        };
        unsafe { NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
        let answer = self.run(parent, check);
        timer.invalidate();
        answer
    }

    /// Show the sheet on `parent` until it is answered. True to go ahead.
    fn run(&self, parent: &NSWindow, check: Check) -> bool {
        *self.handler.ivars().check.borrow_mut() = Some(check);
        self.handler.refresh();
        // So that Tab moves from one field to the next.
        self.panel.recalculateKeyViewLoop();
        parent.beginSheet_completionHandler(&self.panel, None);
        let answer = NSApplication::sharedApplication(self.mtm).runModalForWindow(&self.panel);
        parent.endSheet(&self.panel);
        self.panel.orderOut(None);
        answer == NSModalResponseOK
    }
}

/// Whether passwords and limits make sense together.
fn check_passwords(open: Option<(&str, &str)>, limits: Option<(&str, bool)>) -> Result<String, String> {
    if open.is_none() && limits.is_none() {
        return Err("Turn on at least one kind of protection.".into());
    }
    if let Some((password, again)) = open {
        if password.is_empty() {
            return Err("Enter a password to open the file.".into());
        }
        if again.is_empty() {
            return Err("Enter the password again.".into());
        }
        if password != again {
            return Err("The passwords do not match.".into());
        }
    }
    if let Some((owner, everything_allowed)) = limits {
        if everything_allowed {
            return Err("Turn off at least one thing others may do.".into());
        }
        if owner.is_empty() {
            return Err("Enter a password that lifts the limits.".into());
        }
        // With one password for both, everyone who opens the file could lift the limits.
        if open.is_some_and(|(password, _)| password == owner) {
            return Err("Use a different password to lift the limits.".into());
        }
    }
    let shortest = open.map(|o| o.0).into_iter().chain(limits.map(|l| l.0)).map(|p| p.chars().count()).min();
    Ok(if shortest.is_some_and(|n| n < SHORT_PASSWORD) {
        "Short passwords are easy to guess.".into()
    } else {
        "Keep the password safe. It cannot be recovered.".into()
    })
}

/// Ask how to protect a copy of the document. `None` if the user changes their mind.
pub fn ask_for_protection(mtm: MainThreadMarker, parent: &NSWindow) -> Option<EncryptOptions> {
    let (open_h, limit_h) = (ROW + 70.0, ROW + 100.0);
    let sheet = Sheet::new(
        mtm,
        open_h + 12.0 + limit_h + 8.0,
        "lock.doc",
        "Protect with Password",
        "Saves a locked copy. The original stays as it is.",
        "Save Copy…",
    )?;

    let mut y = HEAD;
    sheet.group(y, open_h);
    let ask = sheet.switch_row(y, "Ask for a password to open", "", true);
    let open = sheet.password_row(y + ROW + 1.0, "Password");
    let again = sheet.password_row(y + ROW + 33.0, "Repeat password");

    y += open_h + 12.0;
    sheet.group(y, limit_h);
    let limit = sheet.switch_row(y, "Limit what others can do", "", false);
    let (left, right) = (PAD + INSET, PAD + INSET + 190.0);
    let print = sheet.checkbox(left, y + ROW + 2.0, "Allow printing", true);
    let copy = sheet.checkbox(right, y + ROW + 2.0, "Allow copying text", false);
    let modify = sheet.checkbox(left, y + ROW + 28.0, "Allow changing pages", false);
    let annotate = sheet.checkbox(right, y + ROW + 28.0, "Allow notes and forms", false);
    let owner = sheet.password_row(y + ROW + 62.0, "Password to lift limits");
    owner.setToolTip(Some(&NSString::from_str(
        "Opens the file without limits. Some other apps ignore limits altogether.",
    )));
    sheet.panel.setInitialFirstResponder(Some(&open));

    let on = |b: &NSButton| b.state() == NSControlStateValueOn;
    let check: Check = {
        let (ask, limit) = (ask.clone(), limit.clone());
        let (open, again, owner) = (open.clone(), again.clone(), owner.clone());
        let boxes = [print.clone(), copy.clone(), modify.clone(), annotate.clone()];
        Box::new(move || {
            let (asks, limits) =
                (ask.state() == NSControlStateValueOn, limit.state() == NSControlStateValueOn);
            open.setEnabled(asks);
            again.setEnabled(asks);
            owner.setEnabled(limits);
            for b in &boxes {
                b.setEnabled(limits);
            }
            let text = |f: &NSSecureTextField| f.stringValue().to_string();
            let (open, again, owner) = (text(&open), text(&again), text(&owner));
            check_passwords(
                asks.then_some((open.as_str(), again.as_str())),
                limits.then_some((owner.as_str(), boxes.iter().all(|b| b.state() == NSControlStateValueOn))),
            )
        })
    };
    if !sheet.run(parent, check) {
        return None;
    }
    let (asks, limits) = (ask.state() == NSControlStateValueOn, limit.state() == NSControlStateValueOn);
    let text = |f: &NSSecureTextField, used: bool| if used { f.stringValue().to_string() } else { String::new() };
    Some(EncryptOptions {
        user_password: text(&open, asks),
        owner_password: text(&owner, limits),
        allow_print: !limits || on(&print),
        allow_copy: !limits || on(&copy),
        allow_modify: !limits || on(&modify),
        allow_annotate: !limits || on(&annotate),
    })
}

/// Ask what to leave out of a copy of the document. `None` if the user changes their mind.
pub fn ask_for_cleaning(mtm: MainThreadMarker, parent: &NSWindow) -> Option<ScrubOptions> {
    const STEP: f64 = ROW + 8.0;
    let sheet = Sheet::new(
        mtm,
        STEP * 4.0 + 16.0,
        "eraser",
        "Remove Hidden Data",
        "Saves a clean copy. The original stays as it is.",
        "Save Copy…",
    )?;
    sheet.group(HEAD, STEP * 4.0 + 4.0);
    let rows = [
        ("Document details", "Title, author, and the app and dates it was made with"),
        ("Extra metadata", "More details stored by the apps that made it (XMP)"),
        ("Notes, links and form fields", "Highlights, comments and everything typed in fields"),
        ("Scripts and actions", "Code that runs when the file is opened"),
    ];
    let switches: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(i, (title, detail))| sheet.switch_row(HEAD + 2.0 + i as f64 * STEP, title, detail, true))
        .collect();
    let state = |i: usize| switches[i].state() == NSControlStateValueOn;
    let watched = switches.clone();
    let check: Check = Box::new(move || {
        if watched.iter().any(|s| s.state() == NSControlStateValueOn) {
            Ok(String::new())
        } else {
            Err("Choose something to remove.".into())
        }
    });
    sheet.run(parent, check).then(|| ScrubOptions {
        strip_info_dict: state(0),
        strip_xmp_metadata: state(1),
        strip_annotations: state(2),
        strip_javascript: state(3),
    })
}

#[cfg(test)]
mod tests {
    use super::check_passwords;

    #[test]
    fn protection_needs_matching_and_separate_passwords() {
        let long = "correct horse";
        assert!(check_passwords(None, None).is_err());
        assert!(check_passwords(Some(("", "")), None).is_err());
        assert!(check_passwords(Some((long, "")), None).is_err());
        assert!(check_passwords(Some((long, "other")), None).is_err());
        assert!(check_passwords(Some((long, long)), None).is_ok());
        // Limits: a password of their own, and something to limit.
        assert!(check_passwords(None, Some(("", false))).is_err());
        assert!(check_passwords(None, Some((long, true))).is_err());
        assert!(check_passwords(None, Some((long, false))).is_ok());
        assert!(check_passwords(Some((long, long)), Some((long, false))).is_err());
        assert!(check_passwords(Some((long, long)), Some(("battery staple", false))).is_ok());
        assert!(check_passwords(Some(("abc", "abc")), None).unwrap().contains("Short"));
    }
}
