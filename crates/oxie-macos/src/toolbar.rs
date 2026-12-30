use std::cell::{Cell, RefCell};
use std::rc::Weak;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSColor, NSImage, NSMenu, NSMenuItem, NSMenuToolbarItem, NSToolbar, NSToolbarDelegate,
    NSToolbarFlexibleSpaceItemIdentifier, NSToolbarItem, NSToolbarItemIdentifier,
    NSToolbarSidebarTrackingSeparatorItemIdentifier, NSToolbarSpaceItemIdentifier,
    NSToolbarToggleSidebarItemIdentifier,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSObject, NSObjectProtocol, NSString};

use crate::glass::{sf_symbol_sized, sf_symbol_tinted};
use crate::library_menu::LibraryMenu;
use crate::menus::build_toolbar_menu;
use crate::state::ToolGroup;
use crate::window::OxieWindowController;

const ID_BACK: &str = "oxie.back";
const ID_FORWARD: &str = "oxie.forward";
const ID_MARKUP: &str = "oxie.markup";
const ID_EDIT: &str = "oxie.edit";
const ID_ORGANIZE: &str = "oxie.organize";
const ID_TOOLS: &str = "oxie.tools";
const ID_FIND: &str = "oxie.find";
const ID_BOOKMARK: &str = "oxie.bookmark";
const ID_LIBRARY: &str = "oxie.library";
const ID_OPEN: &str = "oxie.open";
const ID_ASK: &str = "oxie.ask";

const MARKUP_SYMBOL: &str = "highlighter";
const MARKUP_TIP: &str = "Highlight, Underline & Draw (Cmd+Shift+M)";
const EDIT_SYMBOL: &str = "square.and.pencil";
const EDIT_TIP: &str = "Add Text & Fill Forms (Cmd+Shift+L)";

/// The books are filled once the PDF is among them.
fn library_symbol(kept: bool) -> &'static str {
    if kept { "books.vertical.fill" } else { "books.vertical" }
}

/// Load an Apple SF Symbol as a template `NSImage`.
pub fn sf_symbol(name: &str, desc: &str) -> Option<Retained<NSImage>> {
    sf_symbol_sized(name, desc, 14.0, 0.0)
}

pub struct ToolbarDelegateIvars {
    controller: RefCell<Weak<RefCell<OxieWindowController>>>,
    on_open: Box<dyn Fn()>,
    markup_item: RefCell<Option<Retained<NSToolbarItem>>>,
    edit_item: RefCell<Option<Retained<NSToolbarItem>>>,
    organize_item: RefCell<Option<Retained<NSToolbarItem>>>,
    bookmark_item: RefCell<Option<Retained<NSToolbarItem>>>,
    library_item: RefCell<Option<Retained<NSToolbarItem>>>,
    /// Fills the library button's menu, which does not keep it alive.
    library_menu: std::cell::OnceCell<Retained<LibraryMenu>>,
    in_library: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieToolbarDelegate"]
    #[ivars = ToolbarDelegateIvars]
    pub struct OxieToolbarDelegate;

    unsafe impl NSObjectProtocol for OxieToolbarDelegate {}

    unsafe impl NSToolbarDelegate for OxieToolbarDelegate {
        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn item_for_identifier(
            &self,
            _toolbar: &NSToolbar,
            item_identifier: &NSToolbarItemIdentifier,
            _flag: bool,
        ) -> Option<Retained<NSToolbarItem>> {
            let mtm = MainThreadMarker::from(self);
            let id = item_identifier.to_string();

            let make_item = |symbol: &str, label: &str, tip: &str, action, nav: bool| {
                let item = NSToolbarItem::initWithItemIdentifier(mtm.alloc(), item_identifier);
                item.setLabel(&NSString::from_str(label));
                item.setPaletteLabel(&NSString::from_str(label));
                item.setToolTip(Some(&NSString::from_str(tip)));
                if let Some(img) = sf_symbol(symbol, tip) {
                    item.setImage(Some(&img));
                }
                item.setBordered(true);
                item.setNavigational(nav);
                unsafe {
                    item.setTarget(Some(self));
                    item.setAction(Some(action));
                }
                item
            };

            let make_menu_item = |symbol: &str, label: &str, tip: &str, menu: Retained<NSMenu>| {
                let item =
                    NSMenuToolbarItem::initWithItemIdentifier(mtm.alloc(), item_identifier);
                item.setLabel(&NSString::from_str(label));
                item.setPaletteLabel(&NSString::from_str(label));
                item.setToolTip(Some(&NSString::from_str(tip)));
                if let Some(img) = sf_symbol(symbol, tip) {
                    item.setImage(Some(&img));
                }
                item.setShowsIndicator(false);
                item.setMenu(&menu);
                Retained::into_super(item)
            };

            match id.as_str() {
                crate::updates::TOOLBAR_ID => crate::updates::toolbar_item(mtm, item_identifier),
                ID_BACK => Some(make_item(
                    "chevron.left",
                    "Back",
                    "Go Back",
                    sel!(tbBack:),
                    true,
                )),
                ID_FORWARD => Some(make_item(
                    "chevron.right",
                    "Forward",
                    "Go Forward",
                    sel!(tbForward:),
                    true,
                )),
                ID_MARKUP => {
                    let item =
                        make_item(MARKUP_SYMBOL, "Markup", MARKUP_TIP, sel!(tbMarkup:), false);
                    *self.ivars().markup_item.borrow_mut() = Some(item.clone());
                    Some(item)
                }
                ID_EDIT => {
                    let item = make_item(EDIT_SYMBOL, "Edit", EDIT_TIP, sel!(tbEdit:), false);
                    *self.ivars().edit_item.borrow_mut() = Some(item.clone());
                    Some(item)
                }
                ID_ORGANIZE => {
                    let item = make_item(
                        "square.grid.2x2",
                        "Organize",
                        "Organize Pages (Cmd+Option+O)",
                        sel!(tbOrganize:),
                        false,
                    );
                    *self.ivars().organize_item.borrow_mut() = Some(item.clone());
                    Some(item)
                }
                ID_TOOLS => {
                    let menu = build_toolbar_menu(mtm);
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    for (title, symbol, action) in [
                        ("Document Info", "info.circle", sel!(tbShowInfo:)),
                        ("Show in Finder", "folder", sel!(tbReveal:)),
                    ] {
                        let mi = unsafe {
                            NSMenuItem::initWithTitle_action_keyEquivalent(
                                NSMenuItem::alloc(mtm),
                                &NSString::from_str(title),
                                Some(action),
                                &NSString::from_str(""),
                            )
                        };
                        mi.setImage(sf_symbol_sized(symbol, title, 13.0, 0.0).as_deref());
                        unsafe { mi.setTarget(Some(self)) };
                        menu.addItem(&mi);
                    }
                    Some(make_menu_item("ellipsis", "Tools", "Tools & Document Info", menu))
                }
                ID_FIND => Some(make_item(
                    "magnifyingglass",
                    "Find",
                    "Find in Document",
                    sel!(tbToggleFind:),
                    false,
                )),
                ID_BOOKMARK => {
                    let item = make_item(
                        "bookmark",
                        "Bookmark",
                        "Toggle Bookmark (Cmd+D)",
                        sel!(tbToggleBookmark:),
                        false,
                    );
                    *self.ivars().bookmark_item.borrow_mut() = Some(item.clone());
                    Some(item)
                }
                ID_LIBRARY => self.ivars().library_menu.get().map(|library| {
                    let symbol = library_symbol(self.ivars().in_library.get());
                    let item = make_menu_item(symbol, "Library", "Library", library.menu());
                    *self.ivars().library_item.borrow_mut() = Some(item.clone());
                    item
                }),
                ID_OPEN => Some(make_item(
                    "plus",
                    "Open",
                    "Open PDF in New Tab",
                    sel!(tbOpen:),
                    false,
                )),
                ID_ASK => Some(make_item(
                    "sparkles",
                    "Ask",
                    "Ask This PDF (Cmd+Option+A)",
                    sel!(tbAsk:),
                    false,
                )),
                _ => None,
            }
        }

        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn default_identifiers(
            &self,
            _toolbar: &NSToolbar,
        ) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            NSArray::from_retained_slice(&toolbar_item_ids())
        }

        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed_identifiers(
            &self,
            _toolbar: &NSToolbar,
        ) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            let mut ids = toolbar_item_ids();
            ids.push(NSString::from_str(crate::updates::TOOLBAR_ID));
            NSArray::from_retained_slice(&ids)
        }
    }

    impl OxieToolbarDelegate {
        #[unsafe(method(tbBack:))]
        fn tb_back(&self, _sender: Option<&NSToolbarItem>) {
            if let Some(rc) = self.ivars().controller.borrow().upgrade()
                && let Ok(mut c) = rc.try_borrow_mut()
            {
                c.go_back();
            }
        }

        #[unsafe(method(tbForward:))]
        fn tb_forward(&self, _sender: Option<&NSToolbarItem>) {
            if let Some(rc) = self.ivars().controller.borrow().upgrade()
                && let Ok(mut c) = rc.try_borrow_mut()
            {
                c.go_forward();
            }
        }

        #[unsafe(method(tbMarkup:))]
        fn tb_markup(&self, _sender: Option<&NSToolbarItem>) {
            if let Some(rc) = self.ivars().controller.borrow().upgrade()
                && let Ok(mut c) = rc.try_borrow_mut()
            {
                c.toggle_tools(ToolGroup::Markup);
            }
        }

        #[unsafe(method(tbEdit:))]
        fn tb_edit(&self, _sender: Option<&NSToolbarItem>) {
            if let Some(rc) = self.ivars().controller.borrow().upgrade()
                && let Ok(mut c) = rc.try_borrow_mut()
            {
                c.toggle_tools(ToolGroup::Edit);
            }
        }

        #[unsafe(method(tbOrganize:))]
        fn tb_organize(&self, _sender: Option<&NSToolbarItem>) {
            if let Some(rc) = self.ivars().controller.borrow().upgrade()
                && let Ok(mut c) = rc.try_borrow_mut()
            {
                c.toggle_organizer();
            }
        }

        #[unsafe(method(tbToggleFind:))]
        fn tb_find(&self, _sender: Option<&NSToolbarItem>) {
            if let Some(rc) = self.ivars().controller.borrow().upgrade()
                && let Ok(mut c) = rc.try_borrow_mut()
            {
                c.toggle_find();
            }
        }

        #[unsafe(method(tbToggleBookmark:))]
        fn tb_bookmark(&self, _sender: Option<&NSToolbarItem>) {
            if let Some(rc) = self.ivars().controller.borrow().upgrade()
                && let Ok(mut c) = rc.try_borrow_mut()
            {
                c.toggle_bookmark();
            }
        }

        #[unsafe(method(tbShowInfo:))]
        fn tb_info(&self, _sender: Option<&NSMenuItem>) {
            if let Some(rc) = self.ivars().controller.borrow().upgrade()
                && let Ok(c) = rc.try_borrow()
            {
                c.show_inspector();
            }
        }

        #[unsafe(method(tbReveal:))]
        fn tb_reveal(&self, _sender: Option<&NSMenuItem>) {
            if let Some(rc) = self.ivars().controller.borrow().upgrade()
                && let Ok(c) = rc.try_borrow()
            {
                c.reveal_in_finder();
            }
        }

        #[unsafe(method(tbAsk:))]
        fn tb_ask(&self, _sender: Option<&NSToolbarItem>) {
            if let Some(rc) = self.ivars().controller.borrow().upgrade()
                && let Ok(mut c) = rc.try_borrow_mut()
            {
                c.toggle_ask();
            }
        }

        #[unsafe(method(tbOpen:))]
        fn tb_open(&self, _sender: Option<&NSToolbarItem>) {
            (self.ivars().on_open)();
        }
    }
);

fn toolbar_item_ids() -> Vec<Retained<NSToolbarItemIdentifier>> {
    let toggle_sidebar = unsafe { NSToolbarToggleSidebarItemIdentifier };
    let tracking_sep = unsafe { NSToolbarSidebarTrackingSeparatorItemIdentifier };
    let space = unsafe { NSToolbarSpaceItemIdentifier };
    let flex = unsafe { NSToolbarFlexibleSpaceItemIdentifier };
    let mut ids = vec![
        NSString::from_str(&toggle_sidebar.to_string()),
        NSString::from_str(&tracking_sep.to_string()),
        NSString::from_str(ID_BACK),
        NSString::from_str(ID_FORWARD),
        NSString::from_str(&flex.to_string()),
        NSString::from_str(ID_MARKUP),
        NSString::from_str(ID_EDIT),
        NSString::from_str(ID_ORGANIZE),
        NSString::from_str(&space.to_string()),
        NSString::from_str(ID_BOOKMARK),
        NSString::from_str(ID_LIBRARY),
        NSString::from_str(ID_FIND),
        NSString::from_str(ID_TOOLS),
        NSString::from_str(&space.to_string()),
        NSString::from_str(ID_OPEN),
    ];
    // At the far right, above the panel it opens.
    if crate::ask::may_work() {
        // Its name is spelled out because macOS 13 does not have it.
        ids.push(NSString::from_str("NSToolbarInspectorTrackingSeparatorItemIdentifier"));
        ids.push(NSString::from_str(&flex.to_string()));
        ids.push(NSString::from_str(ID_ASK));
    }
    ids
}

impl OxieToolbarDelegate {
    pub fn new(mtm: MainThreadMarker, on_open: Box<dyn Fn()>) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(ToolbarDelegateIvars {
            controller: RefCell::new(Weak::new()),
            on_open,
            markup_item: RefCell::new(None),
            edit_item: RefCell::new(None),
            organize_item: RefCell::new(None),
            bookmark_item: RefCell::new(None),
            library_item: RefCell::new(None),
            library_menu: std::cell::OnceCell::new(),
            in_library: Cell::new(false),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let weak = objc2::rc::Weak::from_retained(&this);
        let reader = Box::new(move || weak.load()?.ivars().controller.borrow().upgrade());
        let _ = this.ivars().library_menu.set(LibraryMenu::new(mtm, reader));
        this
    }

    pub fn bind_controller(&self, weak: Weak<RefCell<OxieWindowController>>) {
        *self.ivars().controller.borrow_mut() = weak;
    }

    /// Show whether the PDF is in the library.
    pub fn sync_library(&self, kept: bool) {
        let iv = self.ivars();
        if iv.in_library.replace(kept) != kept
            && let Some(item) = iv.library_item.borrow().as_ref()
        {
            item.setImage(sf_symbol(library_symbol(kept), "Library").as_deref());
        }
    }

    pub fn attach_to_toolbar(&self, toolbar: &NSToolbar) {
        toolbar.setDelegate(Some(ProtocolObject::from_ref(self)));
    }

    pub fn sync_state(
        &self,
        open_tools: Option<ToolGroup>,
        is_bookmarked: bool,
        organizer_open: bool,
    ) {
        let iv = self.ivars();
        let accent = NSColor::controlAccentColor();
        for (item, group, symbol, label) in [
            (&iv.markup_item, ToolGroup::Markup, MARKUP_SYMBOL, "Markup"),
            (&iv.edit_item, ToolGroup::Edit, EDIT_SYMBOL, "Edit"),
        ] {
            let image = if open_tools == Some(group) {
                sf_symbol_tinted(symbol, label, 14.0, 0.4, &accent)
            } else {
                sf_symbol(symbol, label)
            };
            if let (Some(item), Some(image)) = (item.borrow().as_ref(), image) {
                item.setImage(Some(&image));
            }
        }

        if let Some(org_item) = iv.organize_item.borrow().as_ref() {
            let image = if organizer_open {
                sf_symbol_tinted("square.grid.2x2.fill", "Organize", 14.0, 0.25, &accent)
            } else {
                sf_symbol("square.grid.2x2", "Organize")
            };
            if let Some(image) = image {
                org_item.setImage(Some(&image));
            }
        }

        if let Some(bm_item) = self.ivars().bookmark_item.borrow().as_ref() {
            if is_bookmarked {
                if let Some(img) =
                    sf_symbol_tinted("bookmark.fill", "Bookmarked", 14.0, 0.1, &accent)
                {
                    bm_item.setImage(Some(&img));
                }
            } else if let Some(img) = sf_symbol("bookmark", "Bookmark") {
                bm_item.setImage(Some(&img));
            }
        }
    }
}
