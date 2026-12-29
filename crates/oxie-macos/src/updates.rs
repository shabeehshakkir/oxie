//! Keeps the app up to date with Sparkle, which is loaded from inside the app bundle.
//!
//! Updates are fetched in the background and installed when the app quits. A button in the title
//! bar installs one right away. Without the framework or a signing key, as when the app is run with
//! cargo, there are no updates and nothing is shown.

use std::cell::{OnceCell, RefCell};
use std::path::PathBuf;

use block2::{Block, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{ClassType, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSBezelStyle, NSButton, NSColor, NSLayoutAttribute, NSMenu, NSMenuItem, NSPanel,
    NSTitlebarAccessoryViewController, NSView, NSWindow, NSWindowDidBecomeKeyNotification, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSBundle, NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSPoint, NSRect,
    NSSize, NSString,
};
use tracing::warn;

struct Ready {
    version: String,
    install: RcBlock<dyn Fn()>,
}

#[derive(Default)]
pub struct UpdatesIvars {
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
                self.add_button(&window);
            }
        }

        #[unsafe(method(checkOrInstall:))]
        fn check_or_install(&self, _s: Option<&AnyObject>) {
            let install = self.ivars().ready.borrow().as_ref().map(|r| r.install.clone());
            if let Some(install) = install {
                install.call(());
            } else if let Some(c) = self.ivars().controller.get() {
                unsafe { msg_send![&**c, checkForUpdates: None::<&AnyObject>] }
            }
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
    UPDATES.with(|u| {
        let _ = u.set(updates);
    });
}

impl Updates {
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
        for window in NSApplication::sharedApplication(self.mtm()).windows().iter() {
            self.add_button(&window);
        }
    }

    /// Put an Update button into the title bar, if an update is ready and there is none yet.
    fn add_button(&self, window: &NSWindow) {
        let ready = self.ivars().ready.borrow();
        let Some(ready) = ready.as_ref() else { return };
        let fits = window.styleMask().contains(NSWindowStyleMask::Titled | NSWindowStyleMask::Miniaturizable)
            && !window.isKindOfClass(NSPanel::class());
        let name = NSString::from_str("OxieUpdate");
        let there = || {
            let all = window.titlebarAccessoryViewControllers();
            all.iter().any(|a| a.title().is_some_and(|t| t == name))
        };
        if !fits || there() {
            return;
        }
        let mtm = self.mtm();
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Update"),
                Some(self),
                Some(sel!(checkOrInstall:)),
                mtm,
            )
        };
        button.setBezelStyle(NSBezelStyle::Push);
        button.setBezelColor(Some(&NSColor::controlAccentColor()));
        button.setToolTip(Some(&NSString::from_str(&format!("Relaunch to install Oxie {}", ready.version))));
        crate::glass::apply_capsule_shape(&button);
        button.sizeToFit();
        let size = button.frame().size;
        let holder = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::ZERO, NSSize::new(size.width + 12.0, size.height)),
        );
        // The title bar may be higher than the button.
        button.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin | NSAutoresizingMaskOptions::ViewMaxYMargin);
        holder.addSubview(&button);
        let accessory = NSTitlebarAccessoryViewController::new(mtm);
        accessory.setTitle(Some(&name));
        accessory.setView(&holder);
        accessory.setLayoutAttribute(NSLayoutAttribute::Trailing);
        window.addTitlebarAccessoryViewController(&accessory);
    }
}
