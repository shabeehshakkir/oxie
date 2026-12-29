//! The Finder's Quick Look panel, which objc2 has no bindings for.

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2_app_kit::NSPanel;

#[link(name = "Quartz", kind = "framework")]
unsafe extern "C" {}

fn panel() -> Option<Retained<NSPanel>> {
    let class = AnyClass::get(c"QLPreviewPanel")?;
    unsafe { msg_send![class, sharedPreviewPanel] }
}

fn open_panel() -> Option<Retained<NSPanel>> {
    let class = AnyClass::get(c"QLPreviewPanel")?;
    let exists: bool = unsafe { msg_send![class, sharedPreviewPanelExists] };
    exists.then(panel)?.filter(|p| p.isVisible())
}

/// Show or hide the preview of what is selected.
pub fn toggle() {
    if let Some(open) = open_panel() {
        open.orderOut(None);
    } else if let Some(panel) = panel() {
        panel.makeKeyAndOrderFront(None);
    }
}

/// The selection has changed.
pub fn reload() {
    if let Some(open) = open_panel() {
        let _: () = unsafe { msg_send![&*open, reloadData] };
    }
}

/// Let `source` say what the panel shows. It must answer the panel's data source messages.
pub fn connect(panel: &AnyObject, source: Option<&AnyObject>) {
    unsafe {
        let _: () = msg_send![panel, setDataSource: source];
        let _: () = msg_send![panel, setDelegate: source];
    }
}
