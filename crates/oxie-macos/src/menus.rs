use objc2::rc::Retained;
use objc2::{MainThreadOnly, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::{MainThreadMarker, NSString};

pub fn build_main_menu(mtm: MainThreadMarker, app: &NSApplication) {
    let main_menu = NSMenu::new(mtm);

    // Oxie app menu
    let app_item = NSMenuItem::new(mtm);
    let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Oxie"));
    add_item(mtm, &app_menu, "About Oxie", Some(sel!(showAbout:)), "");
    add_item(
        mtm,
        &app_menu,
        "Reveal Crash & Activity Logs...",
        Some(sel!(revealLogs:)),
        "",
    );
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
    add_item(mtm, &file_menu, "Open...", Some(sel!(openDocument:)), "o");
    add_item_mod(
        mtm,
        &file_menu,
        "Welcome & Recent...",
        Some(sel!(showWelcome:)),
        "o",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    add_item(mtm, &file_menu, "New Tab", Some(sel!(newTab:)), "t");
    file_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(mtm, &file_menu, "Save", Some(sel!(saveDocument:)), "s");
    add_item_mod(
        mtm,
        &file_menu,
        "Save As...",
        Some(sel!(saveDocumentAs:)),
        "s",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
    file_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item_mod(
        mtm,
        &file_menu,
        "Export Notes as Markdown...",
        Some(sel!(exportNotesMarkdown:)),
        "e",
        NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
    );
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
        "Highlight & Add Note...",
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
    add_item(mtm, &edit_menu, "Find...", Some(sel!(toggleFind:)), "f");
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
        "Rotate Clockwise",
        Some(sel!(rotateClockwise:)),
        "r",
    );
    add_item_mod(
        mtm,
        &view_menu,
        "Rotate Counter-Clockwise",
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
        "Go to Page...",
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

    // Document menu (permanent PDF edits & page organization)
    let doc_item = NSMenuItem::new(mtm);
    let doc_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Document"));
    add_item(
        mtm,
        &doc_menu,
        "Rotate Page Clockwise (Saveable)",
        Some(sel!(docRotatePageCW:)),
        "",
    );
    add_item(
        mtm,
        &doc_menu,
        "Rotate Page Counter-Clockwise (Saveable)",
        Some(sel!(docRotatePageCCW:)),
        "",
    );
    doc_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(
        mtm,
        &doc_menu,
        "Insert Blank Page After",
        Some(sel!(docInsertBlank:)),
        "",
    );
    add_item(
        mtm,
        &doc_menu,
        "Insert PDF Pages After...",
        Some(sel!(docInsertPdf:)),
        "",
    );
    add_item(
        mtm,
        &doc_menu,
        "Move Page Up",
        Some(sel!(docMovePageUp:)),
        "",
    );
    add_item(
        mtm,
        &doc_menu,
        "Move Page Down",
        Some(sel!(docMovePageDown:)),
        "",
    );
    add_item(
        mtm,
        &doc_menu,
        "Extract Current Page...",
        Some(sel!(docExtractPage:)),
        "",
    );
    doc_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add_item(
        mtm,
        &doc_menu,
        "Delete Current Page",
        Some(sel!(docDeletePage:)),
        "",
    );
    doc_item.setSubmenu(Some(&doc_menu));
    main_menu.addItem(&doc_item);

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

fn add_item(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    title: &str,
    action: Option<objc2::runtime::Sel>,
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
    action: Option<objc2::runtime::Sel>,
    key: &str,
    mods: NSEventModifierFlags,
) -> Retained<NSMenuItem> {
    let item = add_item(mtm, menu, title, action, key);
    item.setKeyEquivalentModifierMask(mods);
    item
}
