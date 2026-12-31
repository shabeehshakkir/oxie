mod about;
mod annotations_io;
mod ask;
mod ask_panel;
mod app_delegate;
mod compress_sheet;
mod crash_log;
mod diff_view;
mod drafts;
mod field_bar;
mod field_options;
mod field_tool;
mod folder_art;
mod glass;
mod highlight_bar;
mod hud;
mod ink;
mod inspector;
mod kept_text;
mod library;
mod library_grid;
mod library_list;
mod library_menu;
mod library_scan;
mod library_text;
mod library_window;
mod hover_preview;
mod links;
mod lookup;
mod mark_bar;
mod menus;
mod motion;
mod moved;
mod new_pdf;
mod notes;
mod organizer;
mod printing;
mod protect_sheet;
mod quote;
mod redact_panel;
mod pdf_view;
mod placement;
mod reading_state;
mod quick_look;
mod recent;
mod reference_sheet;
mod references;
mod saving;
mod search_bar;
mod sidebar;
mod pen_tool;
mod shape_bar;
mod shape_tool;
mod rename;
mod signature_pad;
mod signature_row;
mod signature_store;
mod signing;
mod sidebar_footer;
mod sidebar_rows;
mod state;
mod tags;
mod toolbar;
mod tools;
mod spotlight;
mod power;
mod translate;
mod translate_view;
mod translated_page;
mod understand_popover;
mod updates;
mod welcome;
mod window;

use std::path::PathBuf;

use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::MainThreadMarker;

use crate::app_delegate::OxieAppDelegate;

fn main() {
    crash_log::init_logging();

    let initial_paths: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .filter_map(|arg| {
            let s = arg.to_string_lossy();
            if s.starts_with('-') {
                None
            } else {
                Some(PathBuf::from(arg))
            }
        })
        .collect();

    let mtm = MainThreadMarker::new().expect("Oxie must launch on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    let delegate = OxieAppDelegate::new(mtm, initial_paths);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
