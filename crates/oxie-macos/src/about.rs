//! The About window.

use std::cell::OnceCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSButton, NSColor, NSFont, NSFontWeightRegular, NSFontWeightSemibold, NSImageView, NSPanel,
    NSTextAlignment, NSTextField, NSView, NSWindowStyleMask, NSWindowTitleVisibility, NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSBundle, NSDateFormatter, NSDateFormatterStyle, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};

const WIDTH: f64 = 280.0;
const HEIGHT: f64 = 320.0;
const ICON: f64 = 96.0;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieAboutHandler"]
    struct Handler;

    unsafe impl NSObjectProtocol for Handler {}

    impl Handler {
        #[unsafe(method(showLicenses:))]
        fn show_licenses(&self, _s: Option<&AnyObject>) {
            if let Some(folder) = licenses() {
                NSWorkspace::sharedWorkspace().openURL(&folder);
            }
        }
    }
);

thread_local! {
    static WINDOW: OnceCell<(Retained<NSPanel>, Retained<Handler>)> = const { OnceCell::new() };
}

/// Show the window, or bring it to the front if it is open.
pub fn show(mtm: MainThreadMarker) {
    WINDOW.with(|w| {
        let (panel, _) = w.get_or_init(|| build(mtm));
        if !panel.isVisible() {
            panel.center();
        }
        panel.makeKeyAndOrderFront(None);
    });
}

/// The folder with the licences of the libraries in the app.
fn licenses() -> Option<Retained<NSURL>> {
    let folder = NSBundle::mainBundle().resourceURL()?.URLByAppendingPathComponent(&NSString::from_str("Licenses"))?;
    folder.path().is_some_and(|p| std::path::Path::new(&p.to_string()).is_dir()).then_some(folder)
}

fn info(key: &str) -> Option<String> {
    let value = NSBundle::mainBundle().objectForInfoDictionaryKey(&NSString::from_str(key))?;
    value.downcast::<NSString>().ok().map(|s| s.to_string())
}

/// The day of the release, written the way the user writes dates.
fn released() -> Option<String> {
    let day = info("OxieReleaseDate")?;
    let reader = NSDateFormatter::new();
    reader.setLocale(Some(&objc2_foundation::NSLocale::localeWithLocaleIdentifier(&NSString::from_str("en_US_POSIX"))));
    reader.setDateFormat(Some(&NSString::from_str("yyyy-MM-dd")));
    let date = reader.dateFromString(&NSString::from_str(&day))?;
    let writer = NSDateFormatter::new();
    writer.setDateStyle(NSDateFormatterStyle::LongStyle);
    writer.setTimeStyle(NSDateFormatterStyle::NoStyle);
    Some(writer.stringFromDate(&date).to_string())
}

fn build(mtm: MainThreadMarker) -> (Retained<NSPanel>, Retained<Handler>) {
    let handler: Retained<Handler> = unsafe { msg_send![Handler::alloc(mtm), init] };
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, HEIGHT)),
        NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::FullSizeContentView,
        NSBackingStoreType::Buffered,
        false,
    );
    panel.setTitle(&NSString::from_str("About Oxie"));
    panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    panel.setTitlebarAppearsTransparent(true);
    panel.setMovableByWindowBackground(true);
    panel.setHidesOnDeactivate(false);
    unsafe { panel.setReleasedWhenClosed(false) };

    let root = NSView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, HEIGHT)));
    let icon = NSImageView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new((WIDTH - ICON) / 2.0, HEIGHT - 48.0 - ICON), NSSize::new(ICON, ICON)),
    );
    icon.setImage(NSApplication::sharedApplication(mtm).applicationIconImage().as_deref());
    root.addSubview(&icon);

    let line = |text: &str, y: f64, height: f64, font: &NSFont, color: &NSColor, can_copy: bool| {
        let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        l.setFont(Some(font));
        l.setTextColor(Some(color));
        l.setAlignment(NSTextAlignment::Center);
        l.setSelectable(can_copy);
        l.setFrame(NSRect::new(NSPoint::new(16.0, y), NSSize::new(WIDTH - 32.0, height)));
        root.addSubview(&l);
    };
    let small = NSFont::systemFontOfSize(11.0);
    let gray = NSColor::secondaryLabelColor();
    line("Oxie", 136.0, 28.0, &NSFont::systemFontOfSize_weight(22.0, unsafe { NSFontWeightSemibold }), &NSColor::labelColor(), false);
    let version = info("CFBundleShortVersionString").unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let build = info("CFBundleVersion").map(|b| format!(" ({b})")).unwrap_or_default();
    line(&format!("Version {version}{build}"), 114.0, 16.0, &NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightRegular }), &gray, true);
    if let Some(day) = released() {
        line(&format!("Released {day}"), 96.0, 16.0, &NSFont::systemFontOfSize(12.0), &gray, true);
    }

    if licenses().is_some() {
        let link = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str("Acknowledgements"), Some(&handler), Some(sel!(showLicenses:)), mtm)
        };
        link.setBordered(false);
        link.setFont(Some(&small));
        link.setContentTintColor(Some(&NSColor::linkColor()));
        link.setToolTip(Some(&NSString::from_str("Licences of the libraries that Oxie uses")));
        link.sizeToFit();
        let width = link.frame().size.width;
        link.setFrame(NSRect::new(NSPoint::new((WIDTH - width) / 2.0, 44.0), NSSize::new(width, 18.0)));
        root.addSubview(&link);
    }
    let owner = info("NSHumanReadableCopyright").unwrap_or_else(|| "© 2026 Oxmics".to_string());
    line(&owner, 22.0, 15.0, &small, &NSColor::tertiaryLabelColor(), false);
    panel.setContentView(Some(&root));
    (panel, handler)
}
