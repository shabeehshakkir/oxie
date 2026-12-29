//! Layout, theme, and page tools at the bottom of the sidebar.

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAutoresizingMaskOptions, NSBox, NSBoxType, NSButton, NSColor, NSColorSpace, NSFont, NSMenu, NSMenuItem,
    NSSegmentDistribution, NSSegmentSwitchTracking, NSSegmentedControl, NSTextField, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use oxie_core::{LayoutMode, PageIndex, ReadingTheme};

use crate::glass::{apply_capsule_shape, sf_symbol_sized, theme_swatch_image};
use crate::sidebar::PageAction;
use crate::state::TabStateRc;

pub const FOOTER_HEIGHT: f64 = 128.0;
const ROW_HEIGHT: f64 = 36.0;
const MARGIN: f64 = 16.0;
const BTN_W: f64 = 28.0;
const BTN_H: f64 = 24.0;
const BTN_GAP: f64 = 4.0;
const SWATCH_SIZE: f64 = 22.0;

const LAYOUTS: [(LayoutMode, &str); 4] = [
    (LayoutMode::ContinuousSingle, "rectangle.grid.1x2"),
    (LayoutMode::SinglePage, "rectangle.portrait"),
    (LayoutMode::TwoPageSpread, "rectangle.split.2x1"),
    (LayoutMode::TwoPageCover, "book.closed"),
];
const THEMES: [ReadingTheme; 4] = [
    ReadingTheme::Normal,
    ReadingTheme::Sepia,
    ReadingTheme::SmartDark,
    ReadingTheme::HighContrast,
];

pub struct FooterCallbacks {
    pub on_layout: Box<dyn Fn(LayoutMode)>,
    pub on_theme: Box<dyn Fn(ReadingTheme)>,
    pub on_page_action: Box<dyn Fn(PageAction)>,
}

pub struct FooterIvars {
    cb: FooterCallbacks,
    state: TabStateRc,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieSidebarFooterHandler"]
    #[ivars = FooterIvars]
    pub struct FooterHandler;

    unsafe impl NSObjectProtocol for FooterHandler {}

    impl FooterHandler {
        #[unsafe(method(footerLayout:))]
        fn pick_layout(&self, sender: &NSSegmentedControl) {
            if let Some((mode, _)) = LAYOUTS.get(sender.selectedSegment() as usize) {
                (self.ivars().cb.on_layout)(*mode);
            }
        }

        #[unsafe(method(footerTheme:))]
        fn pick_theme(&self, sender: &NSButton) {
            if let Some(theme) = THEMES.get(sender.tag() as usize) {
                (self.ivars().cb.on_theme)(*theme);
            }
        }

        #[unsafe(method(footerRotate:))]
        fn rotate(&self, sender: &NSButton) {
            self.run_page_action(sender.tag());
        }

        #[unsafe(method(footerPageItem:))]
        fn page_item(&self, sender: &NSMenuItem) {
            self.run_page_action(sender.tag());
        }

        #[unsafe(method(footerInsertMenu:))]
        fn insert_menu(&self, sender: &NSButton) {
            self.pop_up(sender, &[&[("Blank Page", 3), ("Pages from PDF...", 4)]]);
        }

        #[unsafe(method(footerMoreMenu:))]
        fn more_menu(&self, sender: &NSButton) {
            self.pop_up(
                sender,
                &[
                    &[("Move Page Up", 5), ("Move Page Down", 6)],
                    &[("Extract Page to New PDF...", 7)],
                    &[("Delete Page", 8)],
                ],
            );
        }
    }
);

impl FooterHandler {
    fn active_page(&self) -> (PageIndex, u32) {
        let st = self.ivars().state.borrow();
        (st.active_page(), st.page_count())
    }

    fn run_page_action(&self, tag: isize) {
        let (page, _) = self.active_page();
        if let Some(action) = PageAction::from_tag(tag, page) {
            (self.ivars().cb.on_page_action)(action);
        }
    }

    fn pop_up(&self, sender: &NSButton, groups: &[&[(&str, isize)]]) {
        let mtm = MainThreadMarker::from(self);
        let (page, count) = self.active_page();
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Page"));
        menu.setAutoenablesItems(false);
        for (i, group) in groups.iter().enumerate() {
            if i > 0 {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            for &(title, tag) in *group {
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(title),
                        Some(sel!(footerPageItem:)),
                        &NSString::from_str(""),
                    )
                };
                item.setTag(tag);
                unsafe { item.setTarget(Some(self)) };
                item.setEnabled(match tag {
                    5 => page.0 > 0,
                    6 => page.0 + 1 < count,
                    8 => count > 1,
                    _ => true,
                });
                menu.addItem(&item);
            }
        }
        menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0.0, 0.0), Some(sender));
    }
}

pub struct SidebarFooter {
    pub view: Retained<NSView>,
    layouts: Retained<NSSegmentedControl>,
    theme_btns: Vec<Retained<NSButton>>,
    page_label: Retained<NSTextField>,
    /// The theme the swatches are drawn for.
    shown_theme: Cell<Option<ReadingTheme>>,
    #[allow(dead_code)]
    handler: Retained<FooterHandler>,
}

impl SidebarFooter {
    pub fn new(mtm: MainThreadMarker, width: f64, state: TabStateRc, cb: FooterCallbacks) -> Self {
        let handler: Retained<FooterHandler> = unsafe {
            let this = mtm.alloc().set_ivars(FooterIvars { cb, state });
            msg_send![super(this), init]
        };
        let view = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, FOOTER_HEIGHT)),
        );
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );

        let line = NSBox::initWithFrame(
            mtm.alloc(),
            NSRect::new(
                NSPoint::new(MARGIN, FOOTER_HEIGHT - 1.0),
                NSSize::new(width - MARGIN * 2.0, 1.0),
            ),
        );
        line.setBoxType(NSBoxType::Separator);
        line.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        view.addSubview(&line);

        let row_y = |row: usize| FOOTER_HEIGHT - 8.0 - ROW_HEIGHT * (row + 1) as f64;
        let add_label = |row: usize, text: &str| {
            let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
            label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            label.setTextColor(Some(&NSColor::secondaryLabelColor()));
            label.setFrame(NSRect::new(
                NSPoint::new(MARGIN, row_y(row) + (ROW_HEIGHT - 16.0) * 0.5),
                NSSize::new(66.0, 16.0),
            ));
            view.addSubview(&label);
            label
        };
        let add_button = |row: usize, col: usize, tip: &str, tag: isize, action: Sel| {
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(""),
                    Some(&handler),
                    Some(action),
                    mtm,
                )
            };
            b.setBordered(false);
            b.setRefusesFirstResponder(true);
            b.setTag(tag);
            b.setToolTip(Some(&NSString::from_str(tip)));
            let from_right = (4 - col) as f64 * BTN_W + (3 - col) as f64 * BTN_GAP;
            b.setFrame(NSRect::new(
                NSPoint::new(
                    width - MARGIN - from_right,
                    row_y(row) + (ROW_HEIGHT - BTN_H) * 0.5,
                ),
                NSSize::new(BTN_W, BTN_H),
            ));
            b.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            b.setWantsLayer(true);
            if let Some(layer) = b.layer() {
                layer.setCornerRadius(6.0);
            }
            view.addSubview(&b);
            b
        };
        let set_symbol = |b: &NSButton, symbol: &str, tip: &str| {
            if let Some(img) = sf_symbol_sized(symbol, tip, 13.0, 0.0) {
                b.setImage(Some(&img));
            }
            b.setContentTintColor(Some(&NSColor::labelColor()));
        };

        add_label(0, "Layout");
        let layouts = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &NSArray::from_retained_slice(&LAYOUTS.map(|_| NSString::from_str(""))),
                NSSegmentSwitchTracking::SelectOne,
                Some(&handler),
                Some(sel!(footerLayout:)),
                mtm,
            )
        };
        layouts.setSegmentDistribution(NSSegmentDistribution::FillEqually);
        apply_capsule_shape(&layouts);
        layouts.setRefusesFirstResponder(true);
        for (i, (mode, symbol)) in LAYOUTS.iter().enumerate() {
            let tip = NSString::from_str(mode.label());
            layouts.setImage_forSegment(sf_symbol_sized(symbol, mode.label(), 12.0, 0.0).as_deref(), i as isize);
            layouts.setToolTip_forSegment(Some(&tip), i as isize);
        }
        // Each segment sits exactly over the button column below it.
        let layouts_w = LAYOUTS.len() as f64 * (BTN_W + BTN_GAP);
        layouts.setFrame(NSRect::new(
            NSPoint::new(
                width - MARGIN - layouts_w + BTN_GAP * 0.5,
                row_y(0) + (ROW_HEIGHT - BTN_H) * 0.5,
            ),
            NSSize::new(layouts_w, BTN_H),
        ));
        layouts.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        view.addSubview(&layouts);

        add_label(1, "Theme");
        let theme_btns = THEMES
            .iter()
            .enumerate()
            .map(|(i, theme)| {
                let b = add_button(1, i, theme.label(), i as isize, sel!(footerTheme:));
                b.setAccessibilityLabel(Some(&NSString::from_str(theme.label())));
                b
            })
            .collect();

        let page_label = add_label(2, "Page 1");
        for (col, symbol, tip, tag, action) in [
            (0, "rotate.left", "Rotate Page Left", 2, sel!(footerRotate:)),
            (1, "rotate.right", "Rotate Page Right", 1, sel!(footerRotate:)),
            (2, "plus.rectangle.on.rectangle", "Insert Pages", 0, sel!(footerInsertMenu:)),
            (3, "ellipsis", "More Page Actions", 0, sel!(footerMoreMenu:)),
        ] {
            set_symbol(&add_button(2, col, tip, tag, action), symbol, tip);
        }

        Self { view, layouts, theme_btns, page_label, shown_theme: Cell::new(None), handler }
    }

    pub fn sync(&self, layout: LayoutMode, theme: ReadingTheme, page: PageIndex) {
        let accent = NSColor::controlAccentColor();
        if let Some(i) = LAYOUTS.iter().position(|(mode, _)| *mode == layout) {
            self.layouts.setSelectedSegment(i as isize);
        }
        if self.shown_theme.replace(Some(theme)) != Some(theme) {
            let ring = accent
                .colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())
                .map(|c| [c.redComponent(), c.greenComponent(), c.blueComponent()])
                .map(|c| c.map(|v| v as f32));
            for (t, b) in THEMES.iter().zip(&self.theme_btns) {
                // High contrast wears the usual half-and-half contrast sign.
                let ink = (*t == ReadingTheme::HighContrast).then(|| t.apply([0.0; 3]));
                let ring = ring.filter(|_| *t == theme);
                let image = theme_swatch_image(t.apply([1.0; 3]), ink, ring, SWATCH_SIZE);
                b.setImage(image.as_deref());
            }
        }
        self.page_label
            .setStringValue(&NSString::from_str(&format!("Page {}", page.0 + 1)));
    }
}
