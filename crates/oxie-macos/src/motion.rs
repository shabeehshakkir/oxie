//! Short fades for parts of a window that come and go.
//!
//! Core Animation draws them on its own, so the app does no work while one runs. There are none if
//! motion is reduced in System Settings.

use objc2_app_kit::{NSView, NSWorkspace};
use objc2_foundation::NSString;
use objc2_quartz_core::{CAMediaTiming, CATransition};

const SECONDS: f64 = 0.18;

/// Fade from how the view looks now to how it looks after the change that follows this call.
pub fn fade(view: &NSView) {
    let Some(layer) = view.layer() else { return };
    let seen = view.window().is_some_and(|w| w.isVisible());
    if !seen || NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion() {
        return;
    }
    let fade = CATransition::new();
    fade.setDuration(SECONDS);
    layer.addAnimation_forKey(&fade, Some(&NSString::from_str("fade")));
}

/// Fade a view in or out. Does nothing if it is already so.
pub fn set_shown(view: &NSView, shown: bool) {
    if view.isHidden() == shown {
        fade(view);
        view.setHidden(!shown);
    }
}
