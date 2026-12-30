//! Keeps the app up to date with Sparkle, which is loaded from inside the app bundle.
//!
//! Updates are fetched in the background and installed when the app quits. A button beside the one
//! for the sidebar installs one right away, after which the PDFs that were open come back. Without
//! the framework or a signing key, as when the app is run with cargo, there are no updates and
//! nothing is shown.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;

use block2::{Block, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{ClassType, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication, NSBezelStyle,
    NSButton, NSColor, NSControlSize, NSFont, NSMenu, NSMenuItem, NSPanel, NSProgressIndicator, NSProgressIndicatorStyle,
    NSTextField, NSToolbar, NSToolbarItem, NSToolbarItemIdentifier, NSToolbarItemVisibilityPriorityHigh,
    NSToolbarSidebarTrackingSeparatorItemIdentifier, NSUserInterfaceItemIdentification, NSView, NSWindow,
    NSWindowDidBecomeKeyNotification, NSWindowOrderingMode, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSBundle, NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSPoint,
    NSRect, NSSize, NSString, NSURL, NSUserDefaults,
};
use tracing::warn;

/// The button in a toolbar.
pub const TOOLBAR_ID: &str = "oxie.update";
/// The line at the bottom of the start window that makes room for the news of an update.
pub const HINT_ID: &str = "OxieHint";
const NEWS_ID: &str = "OxieUpdateNews";
const RELEASES: &str = "https://github.com/shabeehshakkir/oxie/releases/latest";
/// The version that ran last, and the PDFs to open again after an update.
const LAST_VERSION: &str = "LastVersion";
const REOPEN: &str = "ReopenAfterUpdate";
/// How long the news of a finished update stays.
const NEWS_SECONDS: u64 = 8;

struct Ready {
    version: String,
    install: RcBlock<dyn Fn()>,
}

/// What the button says.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Notice {
    #[default]
    None,
    Ready,
    /// The update was asked for and the app is about to quit.
    Working,
    /// This is the first start of a new version.
    Done,
}

#[derive(Default)]
pub struct UpdatesIvars {
    notice: Cell<Notice>,
    /// Sparkle's own controller.
    controller: OnceCell<Retained<AnyObject>>,
    /// An update that has been fetched and waits for the app to quit.
    ready: RefCell<Option<Ready>>,
    check_item: OnceCell<Retained<NSMenuItem>>,
    automatic_item: OnceCell<Retained<NSMenuItem>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieUpdates"]
    #[ivars = UpdatesIvars]
    pub struct Updates;

    unsafe impl NSObjectProtocol for Updates {}

    impl Updates {
        // Sparkle asks this when an update is ready to be installed.
        #[unsafe(method(updater:willInstallUpdateOnQuit:immediateInstallationBlock:))]
        fn update_ready(&self, _updater: &AnyObject, item: &AnyObject, install: &Block<dyn Fn()>) -> bool {
            let version: Retained<NSString> = unsafe { msg_send![item, displayVersionString] };
            self.show_ready(Ready { version: version.to_string(), install: install.copy() });
            true
        }

        #[unsafe(method(windowBecameKey:))]
        fn window_became_key(&self, n: &NSNotification) {
            if let Some(window) = n.object().and_then(|o| o.downcast::<NSWindow>().ok()) {
                self.place_button(&window);
            }
        }

        #[unsafe(method(pressed:))]
        fn pressed(&self, _s: Option<&AnyObject>) {
            if self.ivars().notice.get() == Notice::Done {
                if let Some(url) = NSURL::URLWithString(&NSString::from_str(RELEASES)) {
                    NSWorkspace::sharedWorkspace().openURL(&url);
                }
                self.show(Notice::None);
            } else {
                self.act();
            }
        }

        #[unsafe(method(checkOrInstall:))]
        fn check_or_install(&self, _s: Option<&AnyObject>) {
            self.act();
        }

        #[unsafe(method(toggleAutomatic:))]
        fn toggle_automatic(&self, _s: Option<&AnyObject>) {
            if let Some(updater) = self.updater() {
                let on = !is_automatic(&updater);
                unsafe {
                    let _: () = msg_send![&*updater, setAutomaticallyChecksForUpdates: on];
                    let _: () = msg_send![&*updater, setAutomaticallyDownloadsUpdates: on];
                }
                self.show_automatic();
            }
        }
    }
);

thread_local! {
    static UPDATES: OnceCell<Retained<Updates>> = const { OnceCell::new() };
}

fn is_automatic(updater: &AnyObject) -> bool {
    unsafe { msg_send![updater, automaticallyDownloadsUpdates] }
}

fn sparkle() -> Option<&'static AnyClass> {
    let app = NSBundle::mainBundle();
    app.objectForInfoDictionaryKey(&NSString::from_str("SUPublicEDKey"))?;
    let frameworks = PathBuf::from(app.privateFrameworksPath()?.to_string());
    let path = frameworks.join("Sparkle.framework");
    let bundle = NSBundle::bundleWithPath(&NSString::from_str(&path.to_string_lossy()))?;
    if !unsafe { bundle.load() } {
        warn!("Sparkle could not be loaded, so there are no updates");
        return None;
    }
    AnyClass::get(c"SPUStandardUpdaterController")
}

/// Start looking for updates, and put the commands for them into the app's menu.
pub fn start(mtm: MainThreadMarker, menu: &NSMenu, at: isize) {
    let Some(class) = sparkle() else { return };
    let this = mtm.alloc().set_ivars(UpdatesIvars::default());
    let updates: Retained<Updates> = unsafe { msg_send![super(this), init] };
    let controller: Option<Retained<AnyObject>> = unsafe {
        let new: objc2::rc::Allocated<AnyObject> = msg_send![class, alloc];
        msg_send![
            new,
            initWithStartingUpdater: true,
            updaterDelegate: &*updates,
            userDriverDelegate: None::<&AnyObject>
        ]
    };
    let Some(controller) = controller else { return };
    let iv = updates.ivars();
    let _ = iv.controller.set(controller);
    if let Some(updater) = updates.updater() {
        // Every time, not only when the last look was long ago: if the app was quit while it fetched
        // an update, that would otherwise have to wait. Sparkle asks for this to be done right here.
        unsafe {
            if msg_send![&*updater, automaticallyChecksForUpdates] {
                let _: () = msg_send![&*updater, checkForUpdatesInBackground];
            }
        }
    }

    let item = |title: &str, action| {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(""),
            )
        };
        unsafe { item.setTarget(Some(&updates)) };
        item
    };
    let check = item("Check for Updates…", sel!(checkOrInstall:));
    let automatic = item("Update Automatically", sel!(toggleAutomatic:));
    menu.insertItem_atIndex(&check, at);
    menu.insertItem_atIndex(&automatic, at + 1);
    let _ = iv.check_item.set(check);
    let _ = iv.automatic_item.set(automatic);
    updates.show_automatic();
    unsafe {
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            &updates,
            sel!(windowBecameKey:),
            Some(NSWindowDidBecomeKeyNotification),
            None,
        );
    }
    let version = NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str("CFBundleShortVersionString"))
        .and_then(|v| v.downcast::<NSString>().ok());
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(LAST_VERSION);
    let last = defaults.stringForKey(&key);
    if last.is_some() && last != version {
        updates.show(Notice::Done);
        let when = dispatch2::DispatchTime::try_from(std::time::Duration::from_secs(NEWS_SECONDS));
        let _ = when.map(|when| {
            dispatch2::DispatchQueue::main().after(when, || {
                with(|u| {
                    if u.ivars().notice.get() == Notice::Done {
                        u.show(Notice::None);
                    }
                });
            })
        });
    }
    unsafe { defaults.setObject_forKey(version.as_deref().map(|v| v.as_ref()), &key) };
    UPDATES.with(|u| {
        let _ = u.set(updates);
    });
}

fn with(f: impl FnOnce(&Updates)) {
    UPDATES.with(|u| {
        if let Some(u) = u.get() {
            f(u);
        }
    });
}

/// The button, for a toolbar that is asked for it.
pub fn toolbar_item(mtm: MainThreadMarker, id: &NSToolbarItemIdentifier) -> Option<Retained<NSToolbarItem>> {
    let mut made = None;
    with(|u| {
        let item = NSToolbarItem::initWithItemIdentifier(mtm.alloc(), id);
        item.setLabel(&NSString::from_str("Update"));
        item.setBordered(false);
        item.setView(Some(&u.button()));
        item.setVisibilityPriority(NSToolbarItemVisibilityPriorityHigh);
        made = Some(item);
    });
    made
}

/// The app is about to quit with these PDFs open. If it is to come back updated, so will they.
pub fn quitting(open: &[PathBuf]) {
    with(|u| {
        if u.ivars().notice.get() == Notice::Working {
            let paths: Vec<_> = open.iter().map(|p| NSString::from_str(&p.to_string_lossy())).collect();
            let paths = NSArray::from_retained_slice(&paths);
            unsafe { NSUserDefaults::standardUserDefaults().setObject_forKey(Some(&paths), &NSString::from_str(REOPEN)) };
        }
    });
}

/// The user chose not to quit after all.
pub fn quit_cancelled() {
    with(|u| {
        if u.ivars().notice.get() == Notice::Working {
            u.show(Notice::Ready);
        }
    });
}

/// The PDFs that were open before an update. They are only given once.
pub fn take_reopened() -> Vec<PathBuf> {
    let (defaults, key) = (NSUserDefaults::standardUserDefaults(), NSString::from_str(REOPEN));
    let paths = defaults.stringArrayForKey(&key);
    defaults.removeObjectForKey(&key);
    let paths = paths.iter().flat_map(|p| p.iter()).map(|p| PathBuf::from(p.to_string()));
    paths.filter(|p| p.exists()).collect()
}

const SPINNER: f64 = 16.0;

fn spinner(mtm: MainThreadMarker, at: NSPoint) -> Retained<NSProgressIndicator> {
    let spinner = NSProgressIndicator::initWithFrame(mtm.alloc(), NSRect::new(at, NSSize::new(SPINNER, SPINNER)));
    spinner.setStyle(NSProgressIndicatorStyle::Spinning);
    spinner.setControlSize(NSControlSize::Small);
    spinner.setDisplayedWhenStopped(false);
    spinner
}

impl Updates {
    /// Install the update that is ready, or look for one.
    fn act(&self) {
        if self.ivars().notice.get() == Notice::Working {
            return;
        }
        if self.ivars().ready.borrow().is_some() {
            self.show(Notice::Working);
            // Once the button has changed, as quitting starts at once.
            dispatch2::DispatchQueue::main().exec_async(|| {
                with(|u| {
                    let install = u.ivars().ready.borrow().as_ref().map(|r| r.install.clone());
                    if let Some(install) = install {
                        install.call(());
                    }
                });
            });
        } else if let Some(c) = self.ivars().controller.get() {
            unsafe { msg_send![&**c, checkForUpdates: None::<&AnyObject>] }
        }
    }

    fn updater(&self) -> Option<Retained<AnyObject>> {
        let controller = self.ivars().controller.get()?;
        unsafe { msg_send![&**controller, updater] }
    }

    fn show_automatic(&self) {
        if let (Some(updater), Some(item)) = (self.updater(), self.ivars().automatic_item.get()) {
            item.setState(isize::from(is_automatic(&updater)));
        }
    }

    fn show_ready(&self, ready: Ready) {
        if let Some(item) = self.ivars().check_item.get() {
            item.setTitle(&NSString::from_str(&format!("Relaunch to Update to {}", ready.version)));
        }
        *self.ivars().ready.borrow_mut() = Some(ready);
        self.show(Notice::Ready);
    }

    /// Say something else in every window.
    fn show(&self, notice: Notice) {
        self.ivars().notice.set(notice);
        for window in NSApplication::sharedApplication(self.mtm()).windows().iter() {
            self.place_button(&window);
        }
    }

    /// Bring the button of a window up to date: put it in, change it or take it away.
    fn place_button(&self, window: &NSWindow) {
        let fits = window.styleMask().contains(NSWindowStyleMask::Titled | NSWindowStyleMask::Miniaturizable)
            && !window.isKindOfClass(NSPanel::class());
        if !fits {
            return;
        }
        match window.toolbar() {
            Some(toolbar) => self.place_in_toolbar(&toolbar),
            None => self.place_in_start_window(window),
        }
    }

    fn place_in_toolbar(&self, toolbar: &NSToolbar) {
        let items = toolbar.items();
        let find = |id: &str| items.iter().position(|i| i.itemIdentifier().to_string() == id);
        let wanted = self.ivars().notice.get() != Notice::None;
        match find(TOOLBAR_ID) {
            Some(at) if wanted => {
                if let Some(holder) = items.objectAtIndex(at).view() {
                    self.fill(&holder);
                }
            }
            Some(at) => toolbar.removeItemAtIndex(at as isize),
            None if wanted => {
                let divider = unsafe { NSToolbarSidebarTrackingSeparatorItemIdentifier }.to_string();
                if let Some(at) = find(&divider) {
                    toolbar.insertItemWithItemIdentifier_atIndex(&NSString::from_str(TOOLBAR_ID), at as isize);
                }
            }
            None => {}
        }
    }

    /// Say it in words where the hint is, as the start window has room for that.
    fn place_in_start_window(&self, window: &NSWindow) {
        let Some(root) = window.contentView() else { return };
        let parts = root.subviews();
        let find = |id: &str| parts.iter().find(|v| v.identifier().is_some_and(|i| i.to_string() == id));
        let Some(hint) = find(HINT_ID) else { return };
        let version = self.ivars().ready.borrow().as_ref().map(|r| r.version.clone()).unwrap_or_default();
        let (text, title) = match self.ivars().notice.get() {
            Notice::None => (String::new(), ""),
            Notice::Ready => (format!("Oxie {version} is ready"), "Update"),
            Notice::Working => ("Updating Oxie…".to_string(), ""),
            Notice::Done => ("Oxie was updated".to_string(), "What’s New"),
        };
        let old = find(NEWS_ID);
        let said = old.as_ref().and_then(|o| o.accessibilityLabel()).map(|l| l.to_string()).unwrap_or_default();
        if said == text {
            return;
        }
        if let Some(old) = old {
            old.removeFromSuperview();
        }
        hint.setHidden(!text.is_empty());
        if text.is_empty() {
            return;
        }

        let mtm = self.mtm();
        let row = NSView::initWithFrame(mtm.alloc(), NSRect::ZERO);
        row.setIdentifier(Some(&NSString::from_str(NEWS_ID)));
        row.setAccessibilityLabel(Some(&NSString::from_str(&text)));
        let label = NSTextField::labelWithString(&NSString::from_str(&text), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        label.sizeToFit();
        let side: Retained<NSView> = if title.is_empty() {
            let spinner = spinner(mtm, NSPoint::ZERO);
            unsafe { spinner.startAnimation(None) };
            Retained::into_super(spinner)
        } else {
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(self), Some(sel!(pressed:)), mtm)
            };
            button.setBezelStyle(NSBezelStyle::Push);
            crate::glass::apply_capsule_shape(&button);
            button.sizeToFit();
            Retained::into_super(Retained::into_super(button))
        };
        let (a, b, gap) = (label.frame().size, side.frame().size, 10.0);
        let height = a.height.max(b.height);
        label.setFrameOrigin(NSPoint::new(0.0, ((height - a.height) * 0.5).round()));
        side.setFrameOrigin(NSPoint::new(a.width + gap, ((height - b.height) * 0.5).round()));
        let (place, width) = (hint.frame(), a.width + gap + b.width);
        row.setFrame(NSRect::new(
            NSPoint::new(
                (place.origin.x + (place.size.width - width) * 0.5).round(),
                (place.origin.y + (place.size.height - height) * 0.5).round(),
            ),
            NSSize::new(width, height),
        ));
        row.addSubview(&label);
        row.addSubview(&side);
        row.setHidden(true);
        root.addSubview_positioned_relativeTo(&row, NSWindowOrderingMode::Above, Some(&hint));
        crate::motion::set_shown(&row, true);
    }

    /// The button with room for all it may say, so that nothing moves when it changes.
    fn button(&self) -> Retained<NSView> {
        let mtm = self.mtm();
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str("Updated"), Some(self), Some(sel!(pressed:)), mtm)
        };
        button.setBezelStyle(NSBezelStyle::Push);
        crate::glass::apply_capsule_shape(&button);
        button.sizeToFit();
        let size = button.frame().size;
        button.setFrameOrigin(NSPoint::ZERO);
        let holder = NSView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::ZERO, size));
        holder.setWantsLayer(true);
        holder.addSubview(&button);
        let side = SPINNER * 0.5;
        let spinner = spinner(mtm, NSPoint::new(size.width * 0.5 - side, size.height * 0.5 - side));
        holder.addSubview(&spinner);
        holder.widthAnchor().constraintEqualToConstant(size.width).setActive(true);
        holder.heightAnchor().constraintEqualToConstant(size.height).setActive(true);
        self.fill(&holder);
        holder
    }

    /// Make the button in `view` say what there is to say.
    fn fill(&self, view: &NSView) {
        let notice = self.ivars().notice.get();
        for part in view.subviews().iter() {
            if let Some(spinner) = part.downcast_ref::<NSProgressIndicator>() {
                // White, as the button behind it has a color.
                let dark = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
                spinner.setAppearance(dark.as_deref());
                unsafe {
                    if notice == Notice::Working { spinner.startAnimation(None) } else { spinner.stopAnimation(None) }
                }
                continue;
            }
            let Some(button) = part.downcast_ref::<NSButton>() else {
                self.fill(&part);
                continue;
            };
            let version = self.ivars().ready.borrow().as_ref().map(|r| r.version.clone()).unwrap_or_default();
            let (title, tip) = match notice {
                Notice::Working => ("", "Updating Oxie…".to_string()),
                Notice::Done => ("Updated", "Oxie is up to date. Click to see what is new.".to_string()),
                _ => ("Update", format!("Oxie {version} is ready. It restarts, and your PDFs open again.")),
            };
            if button.title().to_string() == title {
                continue;
            }
            crate::motion::fade(view);
            button.setTitle(&NSString::from_str(title));
            button.setToolTip(Some(&NSString::from_str(&tip)));
            button.setAccessibilityLabel(Some(&NSString::from_str(if title.is_empty() { "Updating" } else { title })));
            let accent = (notice != Notice::Done).then(NSColor::controlAccentColor);
            button.setBezelColor(accent.as_deref());
        }
    }
}
