//! Edit a document's name by double-clicking it in the title bar.
//!
//! The name is the one that the library shows. The file itself keeps its own.

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSColor, NSEvent, NSEventMask, NSFont, NSPopover, NSPopoverBehavior, NSTextField, NSView,
    NSViewController, NSWindow,
};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSPoint, NSRect, NSRectEdge, NSSize, NSString};

const WIDTH: f64 = 300.0;

pub struct RenamerIvars {
    popover: Retained<NSPopover>,
    field: Retained<NSTextField>,
    done: Box<dyn Fn(String)>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieRenamer"]
    #[ivars = RenamerIvars]
    pub struct Renamer;

    unsafe impl NSObjectProtocol for Renamer {}

    impl Renamer {
        #[unsafe(method(rename:))]
        fn rename(&self, _s: Option<&AnyObject>) {
            let iv = self.ivars();
            let name = iv.field.stringValue().to_string();
            iv.popover.close();
            (iv.done)(name.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    }
);

thread_local! {
    static OPEN: RefCell<Option<Retained<Renamer>>> = const { RefCell::new(None) };
}

/// Send `renameDocument:` when the title of a document window is double-clicked.
pub fn watch_titles() {
    let handler = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        let e = unsafe { event.as_ref() };
        let mtm = MainThreadMarker::new().expect("events arrive on the main thread");
        let hit = e.clickCount() == 2
            && crate::library_window::focused().is_none()
            && e.window(mtm).and_then(|w| title_view(&w)).is_some_and(|title| {
                let at = title.convertPoint_fromView(e.locationInWindow(), None);
                let b = title.bounds();
                (0.0..=b.size.width).contains(&at.x) && (0.0..=b.size.height).contains(&at.y)
            });
        let app = NSApplication::sharedApplication(mtm);
        if hit && unsafe { app.sendAction_to_from(sel!(renameDocument:), None, None) } {
            return std::ptr::null_mut();
        }
        event.as_ptr()
    });
    let monitor =
        unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::LeftMouseDown, &handler) };
    // It is there for as long as the app runs.
    std::mem::forget(monitor);
}

/// Ask for a new name below the title. `done` gets it, or nothing to go back to the original.
pub fn ask(window: &NSWindow, name: &str, original: &str, done: Box<dyn Fn(String)>) {
    let mtm = window.mtm();
    let Some(content) = window.contentView() else { return };
    let rect = |x, y, w, h| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));

    let view = NSView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, WIDTH, 74.0));
    let field = NSTextField::initWithFrame(mtm.alloc(), rect(14.0, 36.0, WIDTH - 28.0, 24.0));
    field.setStringValue(&NSString::from_str(name));
    field.setPlaceholderString(Some(&NSString::from_str(original)));
    field.setUsesSingleLineMode(true);
    view.addSubview(&field);
    let hint = NSTextField::labelWithString(
        &NSString::from_str("Press Return to save. The file keeps its own name."),
        mtm,
    );
    hint.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
    hint.setFrame(rect(14.0, 12.0, WIDTH - 28.0, 16.0));
    view.addSubview(&hint);

    let controller = NSViewController::new(mtm);
    controller.setView(&view);
    let popover = NSPopover::new(mtm);
    popover.setBehavior(NSPopoverBehavior::Transient);
    popover.setContentViewController(Some(&controller));

    let this = mtm.alloc().set_ivars(RenamerIvars { popover: popover.clone(), field: field.clone(), done });
    let renamer: Retained<Renamer> = unsafe { msg_send![super(this), init] };
    unsafe {
        field.setTarget(Some(&renamer));
        field.setAction(Some(sel!(rename:)));
    }
    // Only Return saves, not clicking elsewhere.
    if let Some(cell) = field.cell() {
        cell.setSendsActionOnEndEditing(false);
    }
    let before = OPEN.replace(Some(renamer));
    if let Some(before) = before {
        before.ivars().popover.close();
    }

    if let Some(title) = title_view(window) {
        popover.showRelativeToRect_ofView_preferredEdge(title.bounds(), &title, NSRectEdge::MinY);
    } else {
        let b = content.bounds();
        let top = if content.isFlipped() { 0.0 } else { b.size.height - 1.0 };
        let edge = if content.isFlipped() { NSRectEdge::MaxY } else { NSRectEdge::MinY };
        popover.showRelativeToRect_ofView_preferredEdge(rect(b.size.width / 2.0, top, 1.0, 1.0), &content, edge);
    }
    if let Some(w) = field.window() {
        w.makeFirstResponder(Some(&field));
    }
}

/// The text in the title bar that shows the window's title.
fn title_view(window: &NSWindow) -> Option<Retained<NSTextField>> {
    fn find(view: &NSView, content: &NSView, title: &NSString) -> Option<Retained<NSTextField>> {
        if std::ptr::eq(view, content) || view.isHidden() {
            return None;
        }
        if let Some(field) = view.downcast_ref::<NSTextField>()
            && *field.stringValue() == *title
        {
            return Some(field.retain());
        }
        view.subviews().iter().find_map(|v| find(&v, content, title))
    }
    let content = window.contentView()?;
    let frame = unsafe { content.superview() }?;
    find(&frame, &content, &window.title())
}
