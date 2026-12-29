use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBezelStyle, NSBezierPath, NSButton, NSColor,
    NSControlTextEditingDelegate, NSDragOperation, NSDraggingDestination, NSDraggingInfo, NSFont,
    NSImageView, NSPasteboardTypeFileURL, NSScrollView, NSTableColumn, NSTableView,
    NSTableViewDataSource, NSTableViewDelegate, NSTextAlignment, NSTextField, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
    NSString, NSURL,
};

use crate::glass::{apply_capsule_shape, make_glass_surface, sf_symbol_sized};
use crate::recent;

pub struct DropZoneIvars {
    hovered: Cell<bool>,
    on_open_url: Box<dyn Fn(PathBuf)>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieDropZoneView"]
    #[ivars = DropZoneIvars]
    pub struct OxieDropZoneView;

    unsafe impl NSObjectProtocol for OxieDropZoneView {}

    impl OxieDropZoneView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let bounds = self.bounds();
            let inset = NSRect::new(
                NSPoint::new(bounds.origin.x + 8.0, bounds.origin.y + 8.0),
                NSSize::new(
                    (bounds.size.width - 16.0).max(1.0),
                    (bounds.size.height - 16.0).max(1.0),
                ),
            );
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, 14.0, 14.0);

            if self.ivars().hovered.get() {
                let tint = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.38, 1.0, 0.08);
                tint.setFill();
                path.fill();
                let blue = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.38, 1.0, 0.9);
                blue.setStroke();
                path.setLineWidth(2.0);
            } else {
                // Idle fill stays transparent so the Liquid Glass surface shows through cleanly.
                let border = NSColor::separatorColor();
                border.setStroke();
                path.setLineWidth(1.25);
            }

            let pattern: [objc2_core_foundation::CGFloat; 2] = [6.0, 5.0];
            unsafe {
                path.setLineDash_count_phase(pattern.as_ptr(), 2, 0.0);
            }
            path.stroke();
        }
    }

    unsafe impl NSDraggingDestination for OxieDropZoneView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, _sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
            let pb = sender.draggingPasteboard();
            let raw = unsafe { pb.stringForType(NSPasteboardTypeFileURL) };
            if let Some(s) = raw
                && let Some(url) = NSURL::URLWithString(&s)
                && let Some(path) = url.path()
            {
                (self.ivars().on_open_url)(PathBuf::from(path.to_string()));
                true
            } else {
                false
            }
        }
    }
);

pub struct WelcomeHandlerIvars {
    items: RefCell<Vec<PathBuf>>,
    on_open_path: Box<dyn Fn(PathBuf)>,
    on_open_panel: Box<dyn Fn()>,
    table: RefCell<Option<Retained<NSTableView>>>,
    empty_label: RefCell<Option<Retained<NSTextField>>>,
    clear_btn: RefCell<Option<Retained<NSButton>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieWelcomeHandler"]
    #[ivars = WelcomeHandlerIvars]
    pub struct OxieWelcomeHandler;

    unsafe impl NSObjectProtocol for OxieWelcomeHandler {}

    unsafe impl NSControlTextEditingDelegate for OxieWelcomeHandler {}

    unsafe impl NSTableViewDataSource for OxieWelcomeHandler {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn row_count(&self, _tv: &NSTableView) -> isize {
            self.ivars().items.borrow().len() as isize
        }
    }

    unsafe impl NSTableViewDelegate for OxieWelcomeHandler {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn row_view(
            &self,
            _tv: &NSTableView,
            _col: Option<&NSTableColumn>,
            row: isize,
        ) -> Option<Retained<NSView>> {
            let mtm = MainThreadMarker::from(self);
            let items = self.ivars().items.borrow();
            items.get(row as usize).map(|path| {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Document.pdf".to_string());
                let parent = recent::display_parent(path);

                let cell = NSView::initWithFrame(
                    mtm.alloc(),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(636.0, 44.0)),
                );

                let icon = NSImageView::initWithFrame(
                    mtm.alloc(),
                    NSRect::new(NSPoint::new(10.0, 11.0), NSSize::new(22.0, 22.0)),
                );
                if let Some(img) = sf_symbol_sized("doc.fill", "PDF", 17.0, 0.0) {
                    icon.setImage(Some(&img));
                }
                let blue = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.38, 1.0, 0.9);
                icon.setContentTintColor(Some(&blue));
                cell.addSubview(&icon);

                let name_lbl = NSTextField::labelWithString(&NSString::from_str(&name), mtm);
                name_lbl.setFrame(NSRect::new(
                    NSPoint::new(40.0, 13.0),
                    NSSize::new(320.0, 18.0),
                ));
                name_lbl.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, 0.2)));
                name_lbl.setTextColor(Some(&NSColor::labelColor()));
                name_lbl.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingMiddle);
                cell.addSubview(&name_lbl);

                let dir_lbl = NSTextField::labelWithString(&NSString::from_str(&parent), mtm);
                dir_lbl.setFrame(NSRect::new(
                    NSPoint::new(368.0, 13.0),
                    NSSize::new(256.0, 18.0),
                ));
                dir_lbl.setAlignment(NSTextAlignment::Right);
                dir_lbl.setFont(Some(&NSFont::systemFontOfSize(11.5)));
                dir_lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
                dir_lbl.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingHead);
                cell.addSubview(&dir_lbl);

                cell
            })
        }

        #[unsafe(method(tableView:heightOfRow:))]
        fn row_height(&self, _tv: &NSTableView, _row: isize) -> f64 {
            44.0
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_did_change(&self, _notif: &NSNotification) {
            let Some(tv) = self.ivars().table.borrow().clone() else {
                return;
            };
            let row = tv.selectedRow();
            if row < 0 {
                return;
            }
            let path_opt = self.ivars().items.borrow().get(row as usize).cloned();
            unsafe { tv.deselectAll(None) };
            if let Some(p) = path_opt {
                (self.ivars().on_open_path)(p);
            }
        }
    }

    impl OxieWelcomeHandler {
        #[unsafe(method(openClicked:))]
        fn open_clicked(&self, _sender: Option<&NSButton>) {
            (self.ivars().on_open_panel)();
        }

        #[unsafe(method(clearClicked:))]
        fn clear_clicked(&self, _sender: Option<&NSButton>) {
            recent::clear_recent();
            self.reload();
        }
    }
);

impl OxieWelcomeHandler {
    fn reload(&self) {
        let list = recent::load_recent();
        let empty = list.is_empty();
        *self.ivars().items.borrow_mut() = list;
        if let Some(tv) = self.ivars().table.borrow().as_ref() {
            tv.reloadData();
        }
        if let Some(lbl) = self.ivars().empty_label.borrow().as_ref() {
            lbl.setHidden(!empty);
        }
        if let Some(btn) = self.ivars().clear_btn.borrow().as_ref() {
            btn.setHidden(empty);
        }
    }
}

pub struct WelcomeWindow {
    pub window: Retained<NSWindow>,
    handler: Retained<OxieWelcomeHandler>,
    /// Retained alive as part of the view tree.
    #[allow(dead_code)]
    drop_zone: Retained<OxieDropZoneView>,
}

impl WelcomeWindow {
    pub fn new(
        mtm: MainThreadMarker,
        on_open_path: Box<dyn Fn(PathBuf)>,
        on_open_panel: Box<dyn Fn()>,
        on_drop_path: Box<dyn Fn(PathBuf)>,
    ) -> Self {
        let win_w = 720.0;
        let win_h = 520.0;
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::FullSizeContentView;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(win_w, win_h)),
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str("Oxie"));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        unsafe { window.setReleasedWhenClosed(false) };

        let window_content = window.contentView().expect("welcome contentView");

        // Adaptive macOS vibrancy background so Light and Dark mode both look native.
        let bg = NSVisualEffectView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(win_w, win_h)),
        );
        bg.setMaterial(NSVisualEffectMaterial::WindowBackground);
        bg.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        bg.setState(NSVisualEffectState::Active);
        bg.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        window_content.addSubview(&bg);

        // Header brand block.
        let brand = NSTextField::labelWithString(&NSString::from_str("Oxie"), mtm);
        brand.setFrame(NSRect::new(
            NSPoint::new(42.0, win_h - 78.0),
            NSSize::new(200.0, 34.0),
        ));
        brand.setFont(Some(&NSFont::systemFontOfSize_weight(26.0, 0.45)));
        brand.setTextColor(Some(&NSColor::labelColor()));
        bg.addSubview(&brand);

        let tagline = NSTextField::labelWithString(
            &NSString::from_str("Fast PDF viewer for Mac"),
            mtm,
        );
        tagline.setFrame(NSRect::new(
            NSPoint::new(42.0, win_h - 101.0),
            NSSize::new(320.0, 18.0),
        ));
        tagline.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        tagline.setTextColor(Some(&NSColor::secondaryLabelColor()));
        bg.addSubview(&tagline);

        let handler: Retained<OxieWelcomeHandler> = unsafe {
            let this = mtm.alloc().set_ivars(WelcomeHandlerIvars {
                items: RefCell::new(Vec::new()),
                on_open_path,
                on_open_panel,
                table: RefCell::new(None),
                empty_label: RefCell::new(None),
                clear_btn: RefCell::new(None),
            });
            msg_send![super(this), init]
        };

        // Liquid Glass container wrapping the Dropbox-style dashed dropzone card.
        let dz_frame = NSRect::new(NSPoint::new(42.0, 218.0), NSSize::new(win_w - 84.0, 182.0));
        let glass_card = make_glass_surface(mtm, dz_frame, 18.0, true, None);
        bg.addSubview(&glass_card.outer);

        let dz_inner_frame = NSRect::new(NSPoint::new(0.0, 0.0), dz_frame.size);
        let drop_zone: Retained<OxieDropZoneView> = unsafe {
            let this = mtm.alloc().set_ivars(DropZoneIvars {
                hovered: Cell::new(false),
                on_open_url: on_drop_path,
            });
            msg_send![super(this), initWithFrame: dz_inner_frame]
        };
        let types = unsafe { NSArray::from_slice(&[NSPasteboardTypeFileURL]) };
        drop_zone.registerForDraggedTypes(&types);

        let blue = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.38, 1.0, 1.0);
        let icon = NSImageView::initWithFrame(
            mtm.alloc(),
            NSRect::new(
                NSPoint::new((dz_frame.size.width - 48.0) * 0.5, 114.0),
                NSSize::new(48.0, 48.0),
            ),
        );
        if let Some(img) = sf_symbol_sized("doc.richtext", "Drop PDF", 34.0, 0.0) {
            icon.setImage(Some(&img));
        }
        icon.setContentTintColor(Some(&blue));
        drop_zone.addSubview(&icon);

        let headline = NSTextField::labelWithString(&NSString::from_str("Drop a PDF here"), mtm);
        headline.setFrame(NSRect::new(
            NSPoint::new(0.0, 86.0),
            NSSize::new(dz_frame.size.width, 22.0),
        ));
        headline.setAlignment(NSTextAlignment::Center);
        headline.setFont(Some(&NSFont::systemFontOfSize_weight(16.0, 0.35)));
        headline.setTextColor(Some(&NSColor::labelColor()));
        drop_zone.addSubview(&headline);

        let sub = NSTextField::labelWithString(
            &NSString::from_str("Or browse files from your Mac"),
            mtm,
        );
        sub.setFrame(NSRect::new(
            NSPoint::new(0.0, 64.0),
            NSSize::new(dz_frame.size.width, 18.0),
        ));
        sub.setAlignment(NSTextAlignment::Center);
        sub.setFont(Some(&NSFont::systemFontOfSize(12.5)));
        sub.setTextColor(Some(&NSColor::secondaryLabelColor()));
        drop_zone.addSubview(&sub);

        let open_btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Open PDF..."),
                Some(&handler),
                Some(sel!(openClicked:)),
                mtm,
            )
        };
        open_btn.setBezelStyle(NSBezelStyle::Push);
        open_btn.setBezelColor(Some(&blue));
        apply_capsule_shape(&open_btn);
        open_btn.setFrame(NSRect::new(
            NSPoint::new((dz_frame.size.width - 140.0) * 0.5, 22.0),
            NSSize::new(140.0, 32.0),
        ));
        drop_zone.addSubview(&open_btn);

        glass_card.content.addSubview(&drop_zone);

        // Recent Documents section header + subtle separator.
        let recent_lbl = NSTextField::labelWithString(&NSString::from_str("Recent"), mtm);
        recent_lbl.setFrame(NSRect::new(
            NSPoint::new(42.0, 182.0),
            NSSize::new(120.0, 18.0),
        ));
        recent_lbl.setFont(Some(&NSFont::systemFontOfSize_weight(12.5, 0.35)));
        recent_lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
        bg.addSubview(&recent_lbl);

        let clear_btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Clear"),
                Some(&handler),
                Some(sel!(clearClicked:)),
                mtm,
            )
        };
        clear_btn.setBordered(false);
        clear_btn.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        clear_btn.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        clear_btn.setFrame(NSRect::new(
            NSPoint::new(win_w - 92.0, 179.0),
            NSSize::new(50.0, 22.0),
        ));
        bg.addSubview(&clear_btn);

        let sep = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(42.0, 174.0), NSSize::new(win_w - 84.0, 1.0)),
        );
        sep.setWantsLayer(true);
        if let Some(layer) = sep.layer() {
            layer.setBackgroundColor(Some(&NSColor::separatorColor().CGColor()));
        }
        bg.addSubview(&sep);

        let list_frame = NSRect::new(NSPoint::new(42.0, 22.0), NSSize::new(win_w - 84.0, 146.0));
        let scroll = NSScrollView::initWithFrame(mtm.alloc(), list_frame);
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);

        let table = NSTableView::initWithFrame(mtm.alloc(), list_frame);
        table.setHeaderView(None);
        table.setBackgroundColor(&NSColor::clearColor());
        let col = NSTableColumn::initWithIdentifier(mtm.alloc(), &NSString::from_str("recent"));
        col.setWidth(win_w - 84.0);
        table.addTableColumn(&col);
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(&*handler)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*handler)));
        }
        scroll.setDocumentView(Some(&table));
        bg.addSubview(&scroll);

        let empty_label = NSTextField::labelWithString(
            &NSString::from_str("Recently opened PDFs will appear here."),
            mtm,
        );
        empty_label.setFrame(NSRect::new(
            NSPoint::new(42.0, 88.0),
            NSSize::new(win_w - 84.0, 20.0),
        ));
        empty_label.setAlignment(NSTextAlignment::Center);
        empty_label.setFont(Some(&NSFont::systemFontOfSize(12.5)));
        empty_label.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        bg.addSubview(&empty_label);

        *handler.ivars().table.borrow_mut() = Some(table);
        *handler.ivars().empty_label.borrow_mut() = Some(empty_label);
        *handler.ivars().clear_btn.borrow_mut() = Some(clear_btn);
        handler.reload();

        window.center();

        Self {
            window,
            handler,
            drop_zone,
        }
    }

    pub fn reload_recent(&self) {
        self.handler.reload();
    }

    pub fn show(&self) {
        self.reload_recent();
        self.window.makeKeyAndOrderFront(None);
    }

    pub fn hide(&self) {
        self.window.orderOut(None);
    }
}
