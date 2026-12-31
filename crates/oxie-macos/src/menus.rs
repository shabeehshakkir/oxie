use objc2::rc::Retained;
use objc2::runtime::{ProtocolObject, Sel};
use crate::glass::sf_symbol_sized;
use objc2::{MainThreadOnly, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuDelegate, NSMenuItem};
use objc2_foundation::{MainThreadMarker, NSString};

pub fn build_main_menu(
    mtm: MainThreadMarker,
    app: &NSApplication,
    beside: &ProtocolObject<dyn NSMenuDelegate>,
    library: &NSMenu,
) {
    let main_menu = NSMenu::new(mtm);

    // Oxie app menu
    let app_item = NSMenuItem::new(mtm);
    let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Oxie"));
    add_item(mtm, &app_menu, "About Oxie", Some(sel!(showAbout:)), "");
    crate::updates::start(mtm, &app_menu, 1);
    add_item(
        mtm,
        &app_menu,
        "Reveal Crash & Activity Logs…",
        Some(sel!(revealLogs:)),
        "",
    );
    let found = add_item(mtm, &app_menu, "Show Notes in Spotlight", Some(sel!(toggleSpotlight:)), "");
    found.setState(isize::from(crate::spotlight::is_on()));
    app_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &app_menu, "Hide Oxie", Some(sel!(hide:)), "h");
    add_item_mod(
        mtm,
        &app_menu,
        "Hide Others",
        Some(sel!(hideOtherApplications:)),
        "h",
        NSEventModifierFlags::Command | NSEventModifierFlags::Option,
    );
    add_item(
        mtm,
        &app_menu,
        "Show All",
        Some(sel!(unhideAllApplications:)),
        "",
    );
    app_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &app_menu, "Quit Oxie", Some(sel!(terminate:)), "q");
    app_item.setSubmenu(Some(&app_menu));
    main_menu.addItem(&app_item);

    // File menu
    let file_item = NSMenuItem::new(mtm);
    let file_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("File"));
    add_item(mtm, &file_menu, "New PDF", Some(sel!(newPdf:)), "n");
    add_item(mtm, &file_menu, "New PDF from Pictures…", Some(sel!(newPdfFromPictures:)), "");
    add_item(mtm, &file_menu, "New PDF from Clipboard", Some(sel!(newPdfFromClipboard:)), "");
    file_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &file_menu, "Open…", Some(sel!(openDocument:)), "o");
    add_item_mod(
        mtm,
        &file_menu,
        "Welcome & Recent…",
        Some(sel!(showWelcome:)),
        "o",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    add_item_mod(
        mtm,
        &file_menu,
        "Library",
        Some(sel!(showLibrary:)),
        "l",
        NSEventModifierFlags::Command | NSEventModifierFlags::Option,
    );
    // For the PDF in front.
    let library_item = add_item(mtm, &file_menu, "Organize in Library", None, "");
    library_item.setSubmenu(Some(library));
    add_item(mtm, &file_menu, "New Tab", Some(sel!(newTab:)), "t");
    file_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &file_menu, "Save", Some(sel!(saveDocument:)), "s");
    add_item_mod(
        mtm,
        &file_menu,
        "Save As…",
        Some(sel!(saveDocumentAs:)),
        "s",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    add_item(mtm, &file_menu, "Revert to Saved", Some(sel!(revertDocument:)), "");
    add_item(mtm, &file_menu, "Rename…", Some(sel!(renameDocument:)), "");
    file_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_export_group(mtm, &file_menu);
    add_item(mtm, &file_menu, "Print…", Some(sel!(printDocument:)), "p");
    file_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &file_menu, "Close", Some(sel!(performClose:)), "w");
    file_item.setSubmenu(Some(&file_menu));
    main_menu.addItem(&file_item);

    // Edit menu
    let edit_item = NSMenuItem::new(mtm);
    let edit_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Edit"));
    add_item(mtm, &edit_menu, "Undo", Some(sel!(undoEdit:)), "z");
    add_item_mod(
        mtm,
        &edit_menu,
        "Redo",
        Some(sel!(redoEdit:)),
        "z",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    edit_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &edit_menu, "Cut", Some(sel!(cut:)), "x");
    add_item(mtm, &edit_menu, "Copy", Some(sel!(copySelection:)), "c");
    add_item(mtm, &edit_menu, "Paste", Some(sel!(paste:)), "v");
    add_item_mod(
        mtm,
        &edit_menu,
        "Copy Exact Text",
        Some(sel!(copyExactSelection:)),
        "c",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    add_item_mod(
        mtm,
        &edit_menu,
        "Copy with Citation",
        Some(sel!(copyWithCitation:)),
        "c",
        NSEventModifierFlags::Command | NSEventModifierFlags::Option,
    );
    add_item(mtm, &edit_menu, "Select All", Some(sel!(selectAllText:)), "a");
    add_item_mod(
        mtm,
        &edit_menu,
        "Look Up",
        Some(sel!(lookupSelection:)),
        "d",
        NSEventModifierFlags::Command | NSEventModifierFlags::Control,
    );
    add_item_mod(
        mtm,
        &edit_menu,
        "Highlight & Add Note…",
        Some(sel!(annotateSelection:)),
        "n",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    add_item_mod(
        mtm,
        &edit_menu,
        "Quick Highlight",
        Some(sel!(quickHighlight:)),
        "h",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    add_item_mod(
        mtm,
        &edit_menu,
        "Markup Tools",
        Some(sel!(toggleMarkupBar:)),
        "m",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    add_item_mod(
        mtm,
        &edit_menu,
        "Edit Text & Fill Forms",
        Some(sel!(toggleFormFill:)),
        "l",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    let sign_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Signature"),
            None,
            &NSString::from_str(""),
        )
    };
    let sign_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Signature"));
    add_item(mtm, &sign_menu, "Place Signature", Some(sel!(signDocument:)), "");
    add_item(mtm, &sign_menu, "New Signature…", Some(sel!(newSignature:)), "");
    add_item(mtm, &sign_menu, "Today’s Date", Some(sel!(signWithDate:)), "");
    sign_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &sign_menu, "Sign with Certificate…", Some(sel!(signWithCertificate:)), "");
    add_item(mtm, &sign_menu, "Check Signatures…", Some(sel!(checkSignatures:)), "");
    sign_item.setSubmenu(Some(&sign_menu));
    edit_menu.addItem(&sign_item);
    edit_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &edit_menu, "Find…", Some(sel!(toggleFind:)), "f");
    add_item(
        mtm,
        &edit_menu,
        "Use Selection for Find",
        Some(sel!(useSelectionForFind:)),
        "e",
    );
    add_item(mtm, &edit_menu, "Find Next", Some(sel!(findNext:)), "g");
    add_item_mod(
        mtm,
        &edit_menu,
        "Find Previous",
        Some(sel!(findPrevious:)),
        "g",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    edit_item.setSubmenu(Some(&edit_menu));
    main_menu.addItem(&edit_item);

    // View menu
    let view_item = NSMenuItem::new(mtm);
    let view_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("View"));
    add_item_mod(
        mtm,
        &view_menu,
        "Toggle Sidebar",
        Some(sel!(toggleSidebar:)),
        "s",
        NSEventModifierFlags::Command | NSEventModifierFlags::Option,
    );
    for (tab, (title, key)) in
        [("Pages", "1"), ("Outline", "2"), ("Bookmarks & Notes", "3"), ("Search Results", "4")]
            .into_iter()
            .enumerate()
    {
        let item = add_item_mod(
            mtm,
            &view_menu,
            title,
            Some(sel!(showSidebarTab:)),
            key,
            NSEventModifierFlags::Command | NSEventModifierFlags::Option,
        );
        item.setTag(tab as isize);
    }
    view_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &view_menu, "Zoom In", Some(sel!(zoomIn:)), "=");
    add_item(mtm, &view_menu, "Zoom Out", Some(sel!(zoomOut:)), "-");
    add_item(mtm, &view_menu, "Actual Size", Some(sel!(actualSize:)), "0");
    add_item(mtm, &view_menu, "Fit Width", Some(sel!(fitWidth:)), "9");
    add_item(mtm, &view_menu, "Fit Page", Some(sel!(fitPage:)), "8");
    view_menu.addItem(&NSMenuItem::separatorItem(mtm));

    // Layout submenu
    let layout_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Layout"),
            None,
            &NSString::from_str(""),
        )
    };
    let layout_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Layout"));
    add_item(
        mtm,
        &layout_menu,
        "Continuous",
        Some(sel!(layoutContinuous:)),
        "",
    );
    add_item(
        mtm,
        &layout_menu,
        "Single Page",
        Some(sel!(layoutSingle:)),
        "",
    );
    add_item(
        mtm,
        &layout_menu,
        "Two-Page Spread",
        Some(sel!(layoutSpread:)),
        "",
    );
    add_item(
        mtm,
        &layout_menu,
        "Two-Page Cover",
        Some(sel!(layoutCover:)),
        "",
    );
    layout_item.setSubmenu(Some(&layout_menu));
    view_menu.addItem(&layout_item);

    // Reading Theme submenu
    let theme_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Reading Theme"),
            None,
            &NSString::from_str(""),
        )
    };
    let theme_menu =
        NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Reading Theme"));
    add_item(mtm, &theme_menu, "Normal", Some(sel!(themeNormal:)), "");
    add_item(
        mtm,
        &theme_menu,
        "Smart Dark",
        Some(sel!(themeSmartDark:)),
        "",
    );
    add_item(mtm, &theme_menu, "Sepia", Some(sel!(themeSepia:)), "");
    add_item(
        mtm,
        &theme_menu,
        "High Contrast",
        Some(sel!(themeHighContrast:)),
        "",
    );
    theme_item.setSubmenu(Some(&theme_menu));
    view_menu.addItem(&theme_item);

    view_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item_mod(
        mtm,
        &view_menu,
        "Hand Tool",
        Some(sel!(toggleHandTool:)),
        "p",
        NSEventModifierFlags::Command | NSEventModifierFlags::Option,
    );
    add_item_mod(
        mtm,
        &view_menu,
        "Reading Ruler",
        Some(sel!(toggleReadingRuler:)),
        "r",
        NSEventModifierFlags::Command | NSEventModifierFlags::Option,
    );
    add_item(
        mtm,
        &view_menu,
        "Rotate View Right",
        Some(sel!(rotateClockwise:)),
        "r",
    );
    add_item_mod(
        mtm,
        &view_menu,
        "Rotate View Left",
        Some(sel!(rotateCounterClockwise:)),
        "r",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    view_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(
        mtm,
        &view_menu,
        "Document Info",
        Some(sel!(showInspector:)),
        "i",
    );
    view_menu.addItem(&NSMenuItem::separatorItem(mtm));
    // The app fills this one in with the open PDFs.
    let beside_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Side by Side"));
    beside_menu.setAutoenablesItems(false);
    beside_menu.setDelegate(Some(beside));
    let beside_item = NSMenuItem::new(mtm);
    beside_item.setTitle(&NSString::from_str("Side by Side"));
    beside_item.setSubmenu(Some(&beside_menu));
    view_menu.addItem(&beside_item);
    add_item_mod(
        mtm,
        &view_menu,
        "Toggle Full Screen",
        Some(sel!(toggleFullScreen:)),
        "f",
        NSEventModifierFlags::Command | NSEventModifierFlags::Control,
    );
    view_item.setSubmenu(Some(&view_menu));
    main_menu.addItem(&view_item);

    // Go menu
    let go_item = NSMenuItem::new(mtm);
    let go_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Go"));
    add_item(mtm, &go_menu, "Next Page", Some(sel!(nextPage:)), "]");
    add_item(mtm, &go_menu, "Previous Page", Some(sel!(prevPage:)), "[");
    go_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &go_menu, "First Page", Some(sel!(firstPage:)), "");
    add_item(mtm, &go_menu, "Last Page", Some(sel!(lastPage:)), "");
    add_item_mod(
        mtm,
        &go_menu,
        "Go to Page…",
        Some(sel!(goToPageDialog:)),
        "g",
        NSEventModifierFlags::Command | NSEventModifierFlags::Option,
    );
    go_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &go_menu, "Back", Some(sel!(goBack:)), "");
    add_item(mtm, &go_menu, "Forward", Some(sel!(goForward:)), "");
    go_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(
        mtm,
        &go_menu,
        "Toggle Bookmark",
        Some(sel!(toggleBookmark:)),
        "d",
    );
    go_item.setSubmenu(Some(&go_menu));
    main_menu.addItem(&go_item);

    // Page menu: changes to the pages themselves.
    let page_item = NSMenuItem::new(mtm);
    let page_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Page"));
    let organize = add_icon_item(mtm, &page_menu, "Organize Pages", "square.grid.2x2", sel!(toolsOrganizePages:));
    set_shortcut(&organize, "o", NSEventModifierFlags::Option);
    add_pages_group(mtm, &page_menu);
    page_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_icon_item(mtm, &page_menu, "Rotate Page Left", "rotate.left", sel!(docRotatePageCCW:));
    add_icon_item(mtm, &page_menu, "Rotate Page Right", "rotate.right", sel!(docRotatePageCW:));
    add_crop_item(mtm, &page_menu);
    add_icon_item(mtm, &page_menu, "Move Page Up", "arrow.up", sel!(docMovePageUp:));
    add_icon_item(mtm, &page_menu, "Move Page Down", "arrow.down", sel!(docMovePageDown:));
    page_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_icon_item(mtm, &page_menu, "Extract Page…", "square.and.arrow.up", sel!(docExtractPage:));
    add_icon_item(mtm, &page_menu, "Delete Page", "trash", sel!(docDeletePage:));
    page_item.setSubmenu(Some(&page_menu));
    main_menu.addItem(&page_item);

    let tools_item = NSMenuItem::new(mtm);
    let tools_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Tools"));
    add_document_tools(mtm, &tools_menu);
    tools_menu.addItem(&NSMenuItem::separatorItem(mtm));
    for (title, symbol, action) in protect_items() {
        add_icon_item(mtm, &tools_menu, title, symbol, action);
    }
    tools_item.setSubmenu(Some(&tools_menu));
    main_menu.addItem(&tools_item);

    // Window menu
    let win_item = NSMenuItem::new(mtm);
    let win_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Window"));
    add_item(mtm, &win_menu, "Minimize", Some(sel!(performMiniaturize:)), "m");
    add_item(mtm, &win_menu, "Zoom", Some(sel!(performZoom:)), "");
    win_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(
        mtm,
        &win_menu,
        "Merge All Windows",
        Some(sel!(mergeAllWindows:)),
        "",
    );
    add_item(
        mtm,
        &win_menu,
        "Bring All to Front",
        Some(sel!(arrangeInFront:)),
        "",
    );
    win_item.setSubmenu(Some(&win_menu));
    main_menu.addItem(&win_item);
    app.setWindowsMenu(Some(&win_menu));

    app.setMainMenu(Some(&main_menu));
}

type Entry = (&'static str, &'static str, Sel);

fn protect_items() -> [Entry; 3] {
    [
        ("Redact Text…", "eye.slash", sel!(toolsRedactText:)),
        ("Remove Hidden Data…", "eraser", sel!(toolsScrubMetadata:)),
        ("Protect with Password…", "lock", sel!(toolsEncryptPdf:)),
    ]
}

/// The tools behind the toolbar's menu button. The menu bar has the same ones, each in one
/// place: exports in File, page changes in Page, the rest in Tools.
pub fn build_toolbar_menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Tools"));
    add_pages_group(mtm, &menu);
    add_crop_item(mtm, &menu);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_document_tools(mtm, &menu);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    for (title, symbol, action) in protect_items() {
        add_icon_item(mtm, &menu, title, symbol, action);
    }
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_export_group(mtm, &menu);
    menu
}

fn add_document_tools(mtm: MainThreadMarker, menu: &NSMenu) {
    add_icon_item(mtm, menu, "Citation…", "quote.opening", sel!(showCitation:));
    if crate::ask::may_work() {
        let ask = add_icon_item(mtm, menu, "Ask This PDF", "sparkles", sel!(askThisPdf:));
        set_shortcut(&ask, "a", NSEventModifierFlags::Option);
        add_icon_item(mtm, menu, "Translate Page", "translate", sel!(translatePage:));
    }
    let ocr = add_icon_item(mtm, menu, "Recognize Text…", "text.viewfinder", sel!(toolsRecognizeOcr:));
    set_shortcut(&ocr, "o", NSEventModifierFlags::Shift);
    let compare = add_icon_item(mtm, menu, "Compare PDFs…", "rectangle.split.2x1", sel!(toolsComparePdf:));
    set_shortcut(&compare, "d", NSEventModifierFlags::Option);
    add_icon_item(mtm, menu, "Merge PDFs…", "arrow.triangle.merge", sel!(toolsMergePdfs:));
    add_icon_item(mtm, menu, "Split PDF…", "scissors", sel!(toolsSplitPdf:));
}

fn add_crop_item(mtm: MainThreadMarker, menu: &NSMenu) {
    let crop = add_icon_item(mtm, menu, "Crop Margins…", "crop", sel!(toolsCropMargins:));
    set_shortcut(&crop, "k", NSEventModifierFlags::Option);
}

fn add_pages_group(mtm: MainThreadMarker, menu: &NSMenu) {
    let sub = add_group(mtm, menu, "Add Pages", "doc.badge.plus");
    add_icon_item(mtm, &sub, "Blank Pages…", "doc", sel!(toolsAddBlankPages:));
    add_icon_item(mtm, &sub, "Pages from PDF…", "doc.on.doc", sel!(toolsInsertPdfPages:));
    add_icon_item(mtm, &sub, "Images…", "photo", sel!(toolsInsertImages:));
    add_icon_item(mtm, &sub, "Whole PDFs at End…", "text.append", sel!(toolsAppendPdfs:));
}

fn add_export_group(mtm: MainThreadMarker, menu: &NSMenu) {
    let sub = add_group(mtm, menu, "Export As", "square.and.arrow.up");
    add_icon_item(mtm, &sub, "Compressed PDF…", "arrow.down.right.and.arrow.up.left", sel!(toolsCompressPdf:));
    add_icon_item(mtm, &sub, "Word…", "doc.richtext", sel!(toolsConvertToWord:));
    add_icon_item(mtm, &sub, "Plain Text…", "doc.plaintext", sel!(toolsExportPlainText:));
    let notes = add_icon_item(mtm, &sub, "Notes (Markdown)…", "note.text", sel!(exportNotesMarkdown:));
    set_shortcut(&notes, "e", NSEventModifierFlags::Shift);
}

fn add_group(mtm: MainThreadMarker, menu: &NSMenu, title: &str, symbol: &str) -> Retained<NSMenu> {
    let item = add_item(mtm, menu, title, None, "");
    item.setImage(sf_symbol_sized(symbol, title, 13.0, 0.0).as_deref());
    let sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
    item.setSubmenu(Some(&sub));
    sub
}

fn add_icon_item(mtm: MainThreadMarker, menu: &NSMenu, title: &str, symbol: &str, action: Sel) -> Retained<NSMenuItem> {
    let item = add_item(mtm, menu, title, Some(action), "");
    item.setImage(sf_symbol_sized(symbol, title, 13.0, 0.0).as_deref());
    item
}

/// Command, `extra` and a key.
fn set_shortcut(item: &NSMenuItem, key: &str, extra: NSEventModifierFlags) {
    item.setKeyEquivalent(&NSString::from_str(key));
    item.setKeyEquivalentModifierMask(NSEventModifierFlags::Command | extra);
}

fn add_item(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    title: &str,
    action: Option<Sel>,
    key: &str,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            &NSString::from_str(key),
        )
    };
    menu.addItem(&item);
    item
}

fn add_item_mod(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    title: &str,
    action: Option<Sel>,
    key: &str,
    mods: NSEventModifierFlags,
) -> Retained<NSMenuItem> {
    let item = add_item(mtm, menu, title, action, key);
    item.setKeyEquivalentModifierMask(mods);
    item
}
