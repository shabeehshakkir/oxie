//! Floating native Document Inspector panel displaying metadata, page geometry,
//! reading stats, and live Oxie engine cache usage.

use objc2::rc::Retained;
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSColor, NSFont, NSPanel, NSTextAlignment,
    NSTextField, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString};

pub struct InspectorSnapshot {
    pub title: String,
    pub author: String,
    pub subject: String,
    pub creator: String,
    pub producer: String,
    pub filename: String,
    pub folder: String,
    pub file_size: String,
    pub page_count: u32,
    pub active_page_size: String,
    pub rotation: String,
    pub indexed_summary: String,
    pub word_count: usize,
    pub read_time: String,
    pub detected_headings: usize,
    pub overview_cache: String,
    pub tile_cache: String,
}

pub struct InspectorPanel {
    pub panel: Retained<NSPanel>,
    body: Retained<NSVisualEffectView>,
}

impl InspectorPanel {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let w = 360.0;
        let h = 490.0;
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::UtilityWindow
            | NSWindowStyleMask::FullSizeContentView;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            NSRect::new(NSPoint::new(260.0, 260.0), NSSize::new(w, h)),
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setTitle(&NSString::from_str("Document Info"));
        panel.setTitlebarAppearsTransparent(true);
        panel.setTitleVisibility(NSWindowTitleVisibility::Visible);
        panel.setFloatingPanel(true);
        panel.setHidesOnDeactivate(false);
        unsafe { panel.setReleasedWhenClosed(false) };

        let content = panel.contentView().expect("inspector contentView");
        let body = NSVisualEffectView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)),
        );
        body.setMaterial(NSVisualEffectMaterial::Popover);
        body.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        body.setState(NSVisualEffectState::Active);
        body.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        content.addSubview(&body);

        Self { panel, body }
    }

    pub fn show(&self, mtm: MainThreadMarker, snap: &InspectorSnapshot) {
        // Clear old rows cleanly before populating fresh snapshot.
        let subviews = self.body.subviews();
        for v in subviews.iter() {
            v.removeFromSuperview();
        }

        let w = 360.0;
        let mut y = 446.0;

        let add_section = |title: &str, y_cur: &mut f64| {
            *y_cur -= 10.0;
            let lbl = NSTextField::labelWithString(&NSString::from_str(title), mtm);
            lbl.setFrame(NSRect::new(NSPoint::new(18.0, *y_cur), NSSize::new(w - 36.0, 16.0)));
            lbl.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.4)));
            lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
            self.body.addSubview(&lbl);
            *y_cur -= 18.0;
        };

        let add_row = |label: &str, value: &str, y_cur: &mut f64| {
            let k = NSTextField::labelWithString(&NSString::from_str(label), mtm);
            k.setFrame(NSRect::new(NSPoint::new(18.0, *y_cur), NSSize::new(98.0, 16.0)));
            k.setAlignment(NSTextAlignment::Right);
            k.setFont(Some(&NSFont::systemFontOfSize(11.5)));
            k.setTextColor(Some(&NSColor::secondaryLabelColor()));
            self.body.addSubview(&k);

            let v = NSTextField::labelWithString(&NSString::from_str(value), mtm);
            v.setFrame(NSRect::new(NSPoint::new(124.0, *y_cur), NSSize::new(w - 142.0, 16.0)));
            v.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.0)));
            v.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingMiddle);
            v.setSelectable(true);
            self.body.addSubview(&v);
            *y_cur -= 20.0;
        };

        let add_divider = |y_cur: &mut f64| {
            let div = NSView::initWithFrame(
                mtm.alloc(),
                NSRect::new(NSPoint::new(18.0, *y_cur + 4.0), NSSize::new(w - 36.0, 1.0)),
            );
            div.setWantsLayer(true);
            if let Some(layer) = div.layer() {
                layer.setBackgroundColor(Some(&NSColor::separatorColor().CGColor()));
            }
            self.body.addSubview(&div);
            *y_cur -= 6.0;
        };

        add_section("DOCUMENT", &mut y);
        add_row("Title", &snap.title, &mut y);
        add_row("Author", &snap.author, &mut y);
        add_row("Subject", &snap.subject, &mut y);
        add_row("Creator", &snap.creator, &mut y);
        add_row("Producer", &snap.producer, &mut y);
        add_divider(&mut y);

        add_section("FILE", &mut y);
        add_row("Name", &snap.filename, &mut y);
        add_row("Folder", &snap.folder, &mut y);
        add_row("Size", &snap.file_size, &mut y);
        add_divider(&mut y);

        add_section("PAGES", &mut y);
        add_row("Count", &snap.page_count.to_string(), &mut y);
        add_row("Page Size", &snap.active_page_size, &mut y);
        add_row("Rotation", &snap.rotation, &mut y);
        add_divider(&mut y);

        add_section("TEXT & READING", &mut y);
        add_row("Indexed", &snap.indexed_summary, &mut y);
        add_row("Words", &snap.word_count.to_string(), &mut y);
        add_row("Est. Read", &snap.read_time, &mut y);
        add_row("Headings", &snap.detected_headings.to_string(), &mut y);
        add_divider(&mut y);

        add_section("ENGINE MEMORY", &mut y);
        add_row("Overviews", &snap.overview_cache, &mut y);
        add_row("Tiles", &snap.tile_cache, &mut y);

        self.panel.makeKeyAndOrderFront(None);
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}
