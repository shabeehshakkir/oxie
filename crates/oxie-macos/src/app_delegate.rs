use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSApplicationDelegate, NSApplicationTerminateReply, NSMenu, NSMenuDelegate, NSMenuItem, NSWindowOcclusionState,
    NSModalResponseOK, NSOpenPanel, NSSecureTextField, NSTextField, NSTextView, NSWindow, NSWindowDelegate,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSNotification, NSObject, NSObjectProtocol, NSRect, NSString, NSURL, NSUserActivity,
};
use oxie_core::{DocumentCommand, EngineError, LayoutMode, PageIndex, ReadingTheme};
use tracing::info;

use crate::menus::build_main_menu;
use crate::library_menu::LibraryMenu;
use crate::library_window;
use crate::recent;
use crate::state::{AfterSave, ToolGroup, SharedGraphics, SharedGraphicsHandle};
use crate::welcome::WelcomeWindow;
use crate::window::{OxieWindowController, WindowCallbacks};

const DISPATCH_MEMORYPRESSURE_WARN: usize = 0x2;
const DISPATCH_MEMORYPRESSURE_CRITICAL: usize = 0x4;

unsafe extern "C" {
    static _dispatch_source_type_memorypressure: libc::c_char;
    fn dispatch_source_create(
        type_: *const libc::c_char,
        handle: usize,
        mask: usize,
        queue: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn dispatch_source_set_event_handler(
        source: *mut std::ffi::c_void,
        handler: &block2::Block<dyn Fn()>,
    );
    fn dispatch_source_get_data(source: *mut std::ffi::c_void) -> usize;
    fn dispatch_resume(object: *mut std::ffi::c_void);
    fn dispatch_release(object: *mut std::ffi::c_void);
    static _dispatch_main_q: libc::c_char;
    fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
}

struct MemoryPressureGuard(*mut std::ffi::c_void);

impl Drop for MemoryPressureGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Source was created by `dispatch_source_create` and resumed.
            unsafe { dispatch_release(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

pub struct AppDelegateIvars {
    shared: RefCell<Option<SharedGraphicsHandle>>,
    windows: RefCell<Vec<Rc<RefCell<OxieWindowController>>>>,
    welcome: RefCell<Option<WelcomeWindow>>,
    initial_paths: RefCell<Vec<PathBuf>>,
    /// A link that Oxie was started to open.
    initial_link: RefCell<Option<crate::links::Link>>,
    _memory_pressure: RefCell<Option<MemoryPressureGuard>>,
    /// Fills the Library menu in the menu bar, which does not keep it alive.
    library_menu: std::cell::OnceCell<Retained<LibraryMenu>>,
}

/// The note that was chosen in Spotlight.
fn chosen_note(activity: &NSUserActivity) -> Option<crate::links::Link> {
    if activity.activityType().to_string() != crate::spotlight::ACTIVITY {
        return None;
    }
    let item = activity.userInfo()?.objectForKey(&NSString::from_str(crate::spotlight::ACTIVITY_ITEM))?;
    crate::links::parse(&item.downcast::<NSString>().ok()?.to_string())
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieAppDelegate"]
    #[ivars = AppDelegateIvars]
    pub struct OxieAppDelegate;

    unsafe impl NSObjectProtocol for OxieAppDelegate {}

    unsafe impl NSApplicationDelegate for OxieAppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notif: &NSNotification) {
            let mtm = MainThreadMarker::from(self);
            let app = NSApplication::sharedApplication(mtm);
            let self_ptr = self as *const Self as usize;
            // SAFETY: The delegate lives as long as the app, and menus open on the main thread.
            let front = move || unsafe { &*(self_ptr as *const Self) }.front_document();
            let library = self.ivars().library_menu.get_or_init(|| LibraryMenu::new(mtm, Box::new(front)));
            build_main_menu(mtm, &app, ProtocolObject::from_ref(self), &library.menu());
            crate::rename::watch_titles();
            NSWindow::setAllowsAutomaticWindowTabbing(true, mtm);

            match SharedGraphics::init() {
                Ok(g) => {
                    let shared = Rc::new(RefCell::new(g));
                    self.install_memory_pressure_monitor(shared.clone());
                    *self.ivars().shared.borrow_mut() = Some(shared);
                }
                Err(msg) => {
                    show_error_alert(mtm, "Oxie Startup Error", &msg);
                    return;
                }
            }

            let mut initial = crate::updates::take_reopened();
            initial.append(&mut self.ivars().initial_paths.borrow_mut());
            // Oxie did not get to ask about these.
            if let Some(drafts) = crate::drafts::all() {
                initial.extend(drafts.waiting());
            }
            initial.extend(crate::new_pdf::left_over());
            // A new PDF that was not kept.
            initial.retain(|p| p.exists() || !crate::new_pdf::is_untitled(p));
            if initial.is_empty() {
                self.show_welcome(mtm);
            } else {
                for p in initial {
                    self.open_file_path(mtm, p);
                }
            }
            if let Some(link) = self.ivars().initial_link.take() {
                self.follow(mtm, &link);
            }
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }

        #[unsafe(method(toggleSpotlight:))]
        fn toggle_spotlight(&self, item: &NSMenuItem) {
            let on = !crate::spotlight::is_on();
            crate::spotlight::set_on(on);
            item.setState(isize::from(on));
        }

        /// A note was chosen in Spotlight.
        #[unsafe(method(application:continueUserActivity:restorationHandler:))]
        fn continue_activity(&self, _app: &NSApplication, activity: &NSUserActivity, _restore: &AnyObject) -> bool {
            let link = chosen_note(activity);
            let known = link.is_some();
            if let Some(link) = link {
                if self.ivars().shared.borrow().is_some() {
                    self.follow(MainThreadMarker::from(self), &link);
                } else {
                    self.ivars().initial_link.replace(Some(link));
                }
            }
            known
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _app: &NSApplication, urls: &NSArray<NSURL>) {
            let mtm = MainThreadMarker::from(self);
            for url in urls.iter() {
                let link = url.absoluteString().and_then(|u| crate::links::parse(&u.to_string()));
                if let Some(link) = link {
                    if self.ivars().shared.borrow().is_some() {
                        self.follow(mtm, &link);
                    } else {
                        self.ivars().initial_link.replace(Some(link));
                    }
                    continue;
                }
                if !url.isFileURL() {
                    continue;
                }
                if let Some(path) = url.path() {
                    let p = PathBuf::from(path.to_string());
                    if self.ivars().shared.borrow().is_some() {
                        self.open_file_path(mtm, p);
                    } else {
                        self.ivars().initial_paths.borrow_mut().push(p);
                    }
                }
            }
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _app: &NSApplication, has_visible: bool) -> bool {
            if !has_visible {
                self.show_welcome(MainThreadMarker::from(self));
            }
            true
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _app: &NSApplication) -> NSApplicationTerminateReply {
            // Quitting does not close the windows one by one.
            self.save_reading_states();
            let reply = self.confirm_quit();
            if reply == NSApplicationTerminateReply::TerminateNow {
                crate::updates::quitting(&self.open_paths());
            }
            reply
        }

        #[unsafe(method(applicationDidResignActive:))]
        fn did_resign_active(&self, _notif: &NSNotification) {
            self.release_memory_if_left();
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _app: &NSApplication) -> bool {
            false
        }
    }

    impl OxieAppDelegate {
        #[unsafe(method(openDocument:))]
        fn action_open(&self, _sender: Option<&AnyObject>) {
            self.open_panel(MainThreadMarker::from(self), true);
        }

        #[unsafe(method(newPdf:))]
        fn action_new_pdf(&self, _sender: Option<&AnyObject>) {
            // The paper that is usual where the Mac is.
            let paper = objc2_app_kit::NSPrintInfo::sharedPrintInfo().paperSize();
            let size = oxie_core::PageSize::new(paper.width as f32, paper.height as f32);
            if self.create(&DocumentCommand::InsertBlankPage { at_index: 0, size })
                && let Some(c) = self.ivars().windows.borrow().last()
            {
                c.borrow_mut().begin_writing();
            }
        }

        #[unsafe(method(newPdfFromPictures:))]
        fn action_new_from_pictures(&self, _sender: Option<&AnyObject>) {
            if let Some(images) = crate::tools::choose_images(MainThreadMarker::from(self)) {
                self.create(&DocumentCommand::InsertImagePages { images, at_index: 0 });
            }
        }

        #[unsafe(method(newPdfFromClipboard:))]
        fn action_new_from_clipboard(&self, _sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::from(self);
            match crate::tools::copied_image(&objc2_app_kit::NSPasteboard::generalPasteboard()) {
                Some(image) => {
                    self.create(&DocumentCommand::InsertImagePages { images: vec![image], at_index: 0 });
                }
                None => show_error_alert(mtm, "There Is No Picture on the Clipboard", "Copy a picture first, then try again."),
            }
        }

        #[unsafe(method(newTab:))]
        fn action_new_tab(&self, _sender: Option<&AnyObject>) {
            self.open_panel(MainThreadMarker::from(self), true);
        }

        #[unsafe(method(showWelcome:))]
        fn action_show_welcome(&self, _sender: Option<&AnyObject>) {
            self.show_welcome(MainThreadMarker::from(self));
        }

        /// From the library, which makes room for the welcome screen.
        #[unsafe(method(goHome:))]
        fn action_go_home(&self, sender: Option<&objc2_app_kit::NSToolbarItem>) {
            let mtm = MainThreadMarker::from(self);
            self.show_welcome(mtm);
            let Some(bar) = sender.and_then(|s| s.toolbar()) else { return };
            let windows = NSApplication::sharedApplication(mtm).windows();
            if let Some(window) = windows.iter().find(|w| w.toolbar().is_some_and(|t| t == bar)) {
                window.close();
            }
        }

        #[unsafe(method(showLibrary:))]
        fn action_show_library(&self, _sender: Option<&AnyObject>) {
            self.show_library(MainThreadMarker::from(self));
        }

        #[unsafe(method(showAbout:))]
        fn action_about(&self, _sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::from(self);
            let alert = NSAlert::new(mtm);
            alert.setMessageText(&NSString::from_str("Oxie"));
            alert.setInformativeText(&NSString::from_str(
                "Fast macOS PDF viewer written in Rust with Metal rendering and bundled PDFium.",
            ));
            alert.setAlertStyle(NSAlertStyle::Informational);
            alert.runModal();
        }

        #[unsafe(method(revealLogs:))]
        fn action_reveal_logs(&self, _sender: Option<&AnyObject>) {
            crate::crash_log::reveal_logs_in_finder();
        }

        #[unsafe(method(copySelection:))]
        fn action_copy(&self, _sender: Option<&AnyObject>) {
            if let Some(tv) = self.focused_text() {
                unsafe { tv.copy(None) };
                return;
            }
            if let Some(library) = library_window::focused() {
                library.copy_selection();
                return;
            }
            if let Some(c) = self.active_controller() {
                c.borrow().copy_selection();
            }
        }

        #[unsafe(method(copyExactSelection:))]
        fn action_copy_exact(&self, _sender: Option<&AnyObject>) {
            if let Some(tv) = self.focused_text() {
                unsafe { tv.copy(None) };
                return;
            }
            if let Some(c) = self.active_controller() {
                c.borrow().copy_exact_selection();
            }
        }

        #[unsafe(method(copyWithCitation:))]
        fn action_copy_with_citation(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                OxieWindowController::copy_with_citation(&c);
            }
        }

        #[unsafe(method(showCitation:))]
        fn action_citation(&self, _sender: Option<&AnyObject>) {
            if let Some(library) = library_window::focused() {
                library.show_citation();
            } else if let Some(c) = self.active_controller() {
                c.borrow().show_citation();
            }
        }

        #[unsafe(method(placeBeside:))]
        fn action_place_beside(&self, sender: &NSMenuItem) {
            let Some(front) = self.active_controller() else { return };
            let find = |id: isize| {
                let windows = self.ivars().windows.borrow();
                windows.iter().find(|c| c.borrow().state.borrow().doc_id.0 as isize == id).cloned()
            };
            let other = if sender.tag() >= 0 {
                find(sender.tag())
            } else {
                let mtm = MainThreadMarker::from(self);
                self.open_panel(mtm, false).first().and_then(|path| self.window_showing(path))
            };
            if let Some(other) = other.filter(|o| !Rc::ptr_eq(o, &front)) {
                place_beside(&front, &other);
                self.sync_all_windows_chrome_soon();
            }
        }

        #[unsafe(method(printDocument:))]
        fn action_print(&self, _sender: Option<&AnyObject>) {
            let Some(c) = self.active_controller() else { return };
            let c = c.borrow();
            let mut st = c.state.borrow_mut();
            if !st.has_changes() {
                let path = st.path.clone();
                drop(st);
                self.print(&c, &path);
            } else if st.print_copy.is_none() {
                // The worker writes out the edited document first; `printReady:` follows.
                let copy = std::env::temp_dir().join(format!("oxie-print-{}-{}.pdf", std::process::id(), st.doc_id.0));
                st.print_copy = Some((copy.clone(), false));
                st.submit_save(oxie_core::SaveMode::WorkingCopy { path: copy });
            }
        }

        #[unsafe(method(printReady:))]
        fn print_ready(&self, window: &NSWindow) {
            let found = self.ivars().windows.borrow().iter().find(|c| *c.borrow().window == *window).cloned();
            let Some(c) = found else { return };
            let c = c.borrow();
            let copy = c.state.borrow_mut().print_copy.take();
            if let Some((copy, _)) = copy {
                self.print(&c, &copy);
                let _ = std::fs::remove_file(copy);
            }
        }

        #[unsafe(method(useSelectionForFind:))]
        fn action_use_sel_find(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().use_selection_for_find();
            }
        }

        #[unsafe(method(lookupSelection:))]
        fn action_lookup(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow().lookup_selection();
            }
        }

        #[unsafe(method(annotateSelection:))]
        fn action_annotate(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow().annotate_selection();
            }
        }

        #[unsafe(method(understandSelection:))]
        fn action_understand(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow().annotate_selection();
            }
        }

        #[unsafe(method(quickHighlight:))]
        fn action_quick_highlight(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().quick_highlight_selection();
            }
        }

        #[unsafe(method(highlightWithColor:))]
        fn action_highlight_with_color(&self, sender: Option<&objc2_app_kit::NSMenuItem>) {
            let Some(item) = sender else {
                return;
            };
            let color = oxie_core::HighlightColor::from_u8(item.tag() as u8);
            if let Some(c) = self.active_controller() {
                c.borrow_mut().highlight_with_color(color);
            }
        }

        #[unsafe(method(saveDocument:))]
        fn action_save_doc(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::saving::save(&c);
            }
        }

        #[unsafe(method(revertDocument:))]
        fn action_revert(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::saving::revert(&c);
            }
        }

        #[unsafe(method(keepDraft:))]
        fn keep_draft(&self, window: &NSWindow) {
            let found = self.ivars().windows.borrow().iter().find(|c| *c.borrow().window == *window).cloned();
            if let Some(c) = found {
                c.borrow().state.borrow_mut().keep_draft();
            }
        }

        #[unsafe(method(saveDocumentAs:))]
        fn action_save_doc_as(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::saving::save_as(&c);
            }
        }

        #[unsafe(method(renameDocument:))]
        fn action_rename(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                OxieWindowController::ask_for_name(&c);
            }
        }

        #[unsafe(method(undoEdit:))]
        fn action_undo_edit(&self, _sender: Option<&AnyObject>) {
            if let Some(um) = self.focused_text().and_then(|tv| tv.undoManager())
                && um.canUndo()
            {
                um.undo();
                return;
            }
            if let Some(c) = self.active_controller() {
                c.borrow_mut().undo();
            }
        }

        #[unsafe(method(redoEdit:))]
        fn action_redo_edit(&self, _sender: Option<&AnyObject>) {
            if let Some(um) = self.focused_text().and_then(|tv| tv.undoManager())
                && um.canRedo()
            {
                um.redo();
                return;
            }
            if let Some(c) = self.active_controller() {
                c.borrow_mut().redo();
            }
        }

        #[unsafe(method(toggleMarkupBar:))]
        fn action_toggle_markup_bar(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().toggle_tools(ToolGroup::Markup);
            }
        }

        #[unsafe(method(toggleFormFill:))]
        fn action_toggle_form_fill(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().toggle_tools(ToolGroup::Edit);
            }
        }

        #[unsafe(method(signDocument:))]
        fn action_sign(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().start_signing(objc2::sel!(signLatest:));
            }
        }

        #[unsafe(method(newSignature:))]
        fn action_new_signature(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().start_signing(objc2::sel!(signNew:));
            }
        }

        #[unsafe(method(signWithDate:))]
        fn action_sign_date(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().start_signing(objc2::sel!(signDate:));
            }
        }

        #[unsafe(method(signWithCertificate:))]
        fn action_sign_certificate(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().start_signing(objc2::sel!(signCertificate:));
            }
        }

        #[unsafe(method(checkSignatures:))]
        fn action_check_signatures(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow().signing.soon(objc2::sel!(signReport:));
            }
        }

        #[unsafe(method(docRotatePageCW:))]
        fn action_doc_rotate_cw(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                let p = c.borrow().active_page();
                OxieWindowController::handle_page_action(&c, crate::sidebar::PageAction::RotateCW(p));
            }
        }

        #[unsafe(method(docRotatePageCCW:))]
        fn action_doc_rotate_ccw(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                let p = c.borrow().active_page();
                OxieWindowController::handle_page_action(&c, crate::sidebar::PageAction::RotateCCW(p));
            }
        }

        #[unsafe(method(docInsertBlank:))]
        fn action_doc_insert_blank(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                let p = c.borrow().active_page();
                OxieWindowController::handle_page_action(
                    &c,
                    crate::sidebar::PageAction::InsertBlankAfter(p),
                );
            }
        }

        #[unsafe(method(docInsertPdf:))]
        fn action_doc_insert_pdf(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                let p = c.borrow().active_page();
                OxieWindowController::handle_page_action(
                    &c,
                    crate::sidebar::PageAction::InsertPdfAfter(p),
                );
            }
        }

        #[unsafe(method(docMovePageUp:))]
        fn action_doc_move_up(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                let p = c.borrow().active_page();
                OxieWindowController::handle_page_action(&c, crate::sidebar::PageAction::MoveUp(p));
            }
        }

        #[unsafe(method(docMovePageDown:))]
        fn action_doc_move_down(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                let p = c.borrow().active_page();
                OxieWindowController::handle_page_action(&c, crate::sidebar::PageAction::MoveDown(p));
            }
        }

        #[unsafe(method(docExtractPage:))]
        fn action_doc_extract(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                let p = c.borrow().active_page();
                OxieWindowController::handle_page_action(&c, crate::sidebar::PageAction::Extract(p));
            }
        }

        #[unsafe(method(docDeletePage:))]
        fn action_doc_delete(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                let p = c.borrow().active_page();
                OxieWindowController::handle_page_action(&c, crate::sidebar::PageAction::Delete(p));
            }
        }

        #[unsafe(method(toolsAddBlankPages:))]
        fn action_tools_add_blank(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_add_blank_pages(&c);
            }
        }

        #[unsafe(method(toolsOrganizePages:))]
        fn action_tools_organize(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller()
                && let Ok(mut ctrl) = c.try_borrow_mut()
            {
                ctrl.toggle_organizer();
            }
        }

        #[unsafe(method(toolsCropMargins:))]
        fn action_tools_crop(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_crop_margins(&c, None);
            }
        }

        #[unsafe(method(toolsRecognizeOcr:))]
        fn action_tools_ocr(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_recognize_text_ocr(&c);
            }
        }

        #[unsafe(method(toolsComparePdf:))]
        fn action_tools_compare(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_compare_pdf(&c);
            }
        }

        #[unsafe(method(askThisPdf:))]
        fn action_ask(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().toggle_ask();
            }
        }

        #[unsafe(method(toolsRedactText:))]
        fn action_tools_redact(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().open_redact_panel();
            }
        }

        #[unsafe(method(toolsScrubMetadata:))]
        fn action_tools_scrub(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_scrub_metadata(&c);
            }
        }

        #[unsafe(method(toolsEncryptPdf:))]
        fn action_tools_encrypt(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_encrypt_pdf(&c);
            }
        }

        #[unsafe(method(toolsInsertPdfPages:))]
        fn action_tools_insert_pdf(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_insert_pdf_pages(&c);
            }
        }

        #[unsafe(method(toolsInsertImages:))]
        fn action_tools_insert_images(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_insert_images(&c);
            }
        }

        #[unsafe(method(toolsAppendPdfs:))]
        fn action_tools_append_pdfs(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_append_pdfs(&c);
            }
        }

        #[unsafe(method(toolsMergePdfs:))]
        fn action_tools_merge_pdfs(&self, _sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::from(self);
            let Some(shared) = self.ivars().shared.borrow().clone() else {
                return;
            };
            let self_ptr = self as *const Self as usize;
            crate::tools::prompt_merge_pdfs_new_file(mtm, &shared, move |merged_path| {
                // SAFETY: Runs on main thread while delegate lives for the app lifetime.
                let delegate = unsafe { &*(self_ptr as *const Self) };
                delegate.open_file_path(MainThreadMarker::from(delegate), merged_path);
            });
        }

        #[unsafe(method(toolsSplitPdf:))]
        fn action_tools_split_pdf(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_split_pdf(&c);
            }
        }

        #[unsafe(method(toolsCompressPdf:))]
        fn action_tools_compress(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::compress_sheet::export(&c);
            }
        }

        #[unsafe(method(toolsConvertToWord:))]
        fn action_tools_convert_word(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_convert_to_word(&c);
            }
        }

        #[unsafe(method(toolsExportPlainText:))]
        fn action_tools_export_txt(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                crate::tools::prompt_export_plain_text(&c);
            }
        }

        #[unsafe(method(exportNotesMarkdown:))]
        fn action_export_notes(&self, _sender: Option<&AnyObject>) {
            let Some(c) = self.active_controller() else {
                return;
            };
            let (suggested, markdown) = c.borrow().export_notes_markdown();
            let (window, path) = (c.borrow().window.clone(), c.borrow().state.borrow().path.clone());
            let to = crate::saving::Destination {
                name: &suggested,
                extension: "md",
                message: "",
                folder: crate::new_pdf::home(&path),
            };
            crate::saving::ask_where(&window.clone(), &to, move |to| {
                if let Some(Err(e)) = to.map(|to| std::fs::write(to, markdown)) {
                    crate::saving::tell(&window, "The notes were not exported.", &e.to_string());
                }
            });
        }

        #[unsafe(method(toggleBookmark:))]
        fn action_toggle_bookmark(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().toggle_bookmark();
            }
        }

        #[unsafe(method(toggleHandTool:))]
        fn action_hand_tool(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().toggle_hand_tool();
            }
        }

        #[unsafe(method(toggleReadingRuler:))]
        fn action_reading_ruler(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().toggle_reading_ruler();
            }
        }

        #[unsafe(method(rotateClockwise:))]
        fn action_rotate_cw(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().rotate_cw();
            }
        }

        #[unsafe(method(rotateCounterClockwise:))]
        fn action_rotate_ccw(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().rotate_ccw();
            }
        }

        #[unsafe(method(showInspector:))]
        fn action_inspector(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow().show_inspector();
            }
        }

        #[unsafe(method(selectAllText:))]
        fn action_select_all(&self, _sender: Option<&AnyObject>) {
            if let Some(tv) = self.focused_text() {
                unsafe { tv.selectAll(None) };
                return;
            }
            if let Some(library) = library_window::focused() {
                library.select_all();
                return;
            }
            if let Some(c) = self.active_controller() {
                c.borrow_mut().select_all();
            }
        }

        #[unsafe(method(toggleFind:))]
        fn action_toggle_find(&self, _sender: Option<&AnyObject>) {
            if let Some(library) = library_window::focused() {
                library.focus_search();
                return;
            }
            if let Some(c) = self.active_controller() {
                c.borrow_mut().toggle_find();
            }
        }

        #[unsafe(method(findNext:))]
        fn action_find_next(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().next_match();
            }
        }

        #[unsafe(method(findPrevious:))]
        fn action_find_prev(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().prev_match();
            }
        }

        #[unsafe(method(toggleSidebar:))]
        fn action_sidebar(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().toggle_sidebar();
            }
        }

        #[unsafe(method(showSidebarTab:))]
        fn action_sidebar_tab(&self, sender: &NSMenuItem) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().show_sidebar_tab(sender.tag());
            }
        }

        #[unsafe(method(zoomIn:))]
        fn action_zoom_in(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().zoom_in();
            }
        }

        #[unsafe(method(zoomOut:))]
        fn action_zoom_out(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().zoom_out();
            }
        }

        #[unsafe(method(actualSize:))]
        fn action_actual_size(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().actual_size();
            }
        }

        #[unsafe(method(fitWidth:))]
        fn action_fit_width(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().fit_width();
            }
        }

        #[unsafe(method(fitPage:))]
        fn action_fit_page(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().fit_page();
            }
        }

        #[unsafe(method(layoutContinuous:))]
        fn action_layout_cont(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().set_layout_mode(LayoutMode::ContinuousSingle);
            }
        }

        #[unsafe(method(layoutSingle:))]
        fn action_layout_single(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().set_layout_mode(LayoutMode::SinglePage);
            }
        }

        #[unsafe(method(layoutSpread:))]
        fn action_layout_spread(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().set_layout_mode(LayoutMode::TwoPageSpread);
            }
        }

        #[unsafe(method(layoutCover:))]
        fn action_layout_cover(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().set_layout_mode(LayoutMode::TwoPageCover);
            }
        }

        #[unsafe(method(themeNormal:))]
        fn action_theme_normal(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().set_theme(ReadingTheme::Normal);
            }
        }

        #[unsafe(method(themeSmartDark:))]
        fn action_theme_dark(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().set_theme(ReadingTheme::SmartDark);
            }
        }

        #[unsafe(method(themeSepia:))]
        fn action_theme_sepia(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().set_theme(ReadingTheme::Sepia);
            }
        }

        #[unsafe(method(themeHighContrast:))]
        fn action_theme_hc(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().set_theme(ReadingTheme::HighContrast);
            }
        }

        #[unsafe(method(nextPage:))]
        fn action_next_page(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().next_page();
            }
        }

        #[unsafe(method(prevPage:))]
        fn action_prev_page(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().prev_page();
            }
        }

        #[unsafe(method(firstPage:))]
        fn action_first_page(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().jump_to_page(PageIndex::new(0));
            }
        }

        #[unsafe(method(lastPage:))]
        fn action_last_page(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                let last = c.borrow().state.borrow().page_count().saturating_sub(1);
                c.borrow_mut().jump_to_page(PageIndex::new(last));
            }
        }

        #[unsafe(method(goToPageDialog:))]
        fn action_go_to_page(&self, _sender: Option<&AnyObject>) {
            self.show_goto_dialog(MainThreadMarker::from(self));
        }

        #[unsafe(method(goBack:))]
        fn action_go_back(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().go_back();
            }
        }

        #[unsafe(method(goForward:))]
        fn action_go_forward(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                c.borrow_mut().go_forward();
            }
        }
    }

    unsafe impl NSMenuDelegate for OxieAppDelegate {
        #[unsafe(method(menuNeedsUpdate:))]
        fn fill_beside_menu(&self, menu: &NSMenu) {
            let mtm = MainThreadMarker::from(self);
            menu.removeAllItems();
            let front = self.active_controller();
            // Windows cannot be put next to each other in full screen.
            let can = front.as_ref().is_some_and(|c| !is_full_screen(&c.borrow().window));
            let add = |title: &str, tag: isize| {
                let item = NSMenuItem::new(mtm);
                item.setTitle(&NSString::from_str(title));
                item.setTag(tag);
                item.setEnabled(can);
                unsafe {
                    item.setTarget(Some(self));
                    item.setAction(Some(sel!(placeBeside:)));
                }
                menu.addItem(&item);
            };
            for c in self.ivars().windows.borrow().iter() {
                if front.as_ref().is_some_and(|f| !Rc::ptr_eq(f, c)) {
                    let c = c.borrow();
                    let st = c.state.borrow();
                    add(&st.title, st.doc_id.0 as isize);
                }
            }
            if menu.numberOfItems() > 0 {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            add("Choose PDF…", -1);
        }
    }

    unsafe impl NSWindowDelegate for OxieAppDelegate {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, sender: &NSWindow) -> bool {
            let target_ptr = sender as *const NSWindow as usize;
            let ctrl = self
                .ivars()
                .windows
                .borrow()
                .iter()
                .find(|c| Retained::as_ptr(&c.borrow().window) as usize == target_ptr)
                .cloned();
            match ctrl {
                None => true,
                Some(ctrl) if !ctrl.borrow().needs_saving() => true,
                Some(ctrl) => {
                    crate::saving::ask_before_closing(&ctrl);
                    false
                }
            }
        }

        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, notif: &NSNotification) {
            self.sync_window_for_notif(notif);
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn window_did_become_key(&self, notif: &NSNotification) {
            self.sync_window_for_notif(notif);
            self.follow_file(notif);
            self.library_changed();
        }

        #[unsafe(method(windowDidBecomeMain:))]
        fn window_did_become_main(&self, notif: &NSNotification) {
            self.watch_page(notif, true);
        }

        #[unsafe(method(windowDidResignMain:))]
        fn window_did_resign_main(&self, notif: &NSNotification) {
            self.watch_page(notif, false);
        }

        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn window_did_change_occlusion(&self, notif: &NSNotification) {
            let Some(obj) = notif.object() else {
                return;
            };
            let ptr = Retained::as_ptr(&obj) as usize;
            for c in self.ivars().windows.borrow().iter() {
                let Ok(c) = c.try_borrow() else {
                    continue;
                };
                let shown = c.window.occlusionState().contains(NSWindowOcclusionState::Visible);
                if shown && Retained::as_ptr(&c.window) as usize == ptr {
                    // Its images may have been released while it was out of sight.
                    c.pdf_view.sync_drawable_size();
                    c.state.borrow_mut().bump_and_request();
                    c.pdf_view.render_now();
                }
            }
            self.rest_soon();
        }

        #[unsafe(method(restHidden))]
        fn rest_hidden(&self) {
            for c in self.ivars().windows.borrow().iter() {
                if let Ok(c) = c.try_borrow()
                    && !c.window.occlusionState().contains(NSWindowOcclusionState::Visible)
                {
                    c.pdf_view.rest();
                }
            }
            // SAFETY: This only hands free pages back to the system.
            unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
        }

        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, notif: &NSNotification) {
            let Some(obj) = notif.object() else {
                return;
            };
            let closing_ptr = Retained::as_ptr(&obj) as usize;
            for c in self.ivars().windows.borrow().iter() {
                if let Ok(c) = c.try_borrow()
                    && Retained::as_ptr(&c.window) as usize == closing_ptr
                {
                    c.close_redact_panel();
                    c.stop_asking();
                    // Whatever was in a new one has been asked about.
                    crate::new_pdf::discard(&c.state.borrow().path);
                }
            }
            let removed = {
                let mut list = self.ivars().windows.borrow_mut();
                let before = list.len();
                list.retain(|c| Retained::as_ptr(&c.borrow().window) as usize != closing_ptr);
                if list.len() < before {
                    info!("Closed window; {} open window(s) remaining", list.len());
                    true
                } else {
                    false
                }
            };
            if removed {
                self.sync_all_windows_chrome_soon();
            }
        }
    }
);

impl OxieAppDelegate {
    pub fn new(mtm: MainThreadMarker, initial_paths: Vec<PathBuf>) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(AppDelegateIvars {
            shared: RefCell::new(None),
            windows: RefCell::new(Vec::new()),
            welcome: RefCell::new(None),
            initial_paths: RefCell::new(initial_paths),
            initial_link: RefCell::new(None),
            _memory_pressure: RefCell::new(None),
            library_menu: std::cell::OnceCell::new(),
        });
        unsafe { msg_send![super(this), init] }
    }

    /// Print the PDF at `file`, which is the document of `c` with its latest edits.
    fn print(&self, c: &OxieWindowController, file: &Path) {
        let mtm = MainThreadMarker::from(self);
        let (path, title) = {
            let st = c.state.borrow();
            (st.path.clone(), st.title.clone())
        };
        let ask = |again| ask_for_password(mtm, &path, again);
        if let Err(message) = crate::printing::print(mtm, &c.window, file, &title, ask) {
            show_error_alert(mtm, "Could Not Print", &message);
        }
    }

    /// Open the PDF of a link at its page.
    fn follow(&self, mtm: MainThreadMarker, link: &crate::links::Link) {
        let Some(path) = crate::links::find(link) else {
            show_error_alert(
                mtm,
                "The PDF for This Link Was Not Found",
                "It may have been renamed or deleted, or the link was made on another Mac.",
            );
            return;
        };
        self.open_file_path(mtm, path.clone());
        if let Some(c) = self.window_showing(&path) {
            c.borrow_mut().show_place(&link.place);
        }
    }

    /// The PDFs that are open, with the one in front last, so that it is in front again when
    /// they are opened in this order.
    fn open_paths(&self) -> Vec<PathBuf> {
        let windows = self.ivars().windows.borrow();
        let front = NSApplication::sharedApplication(MainThreadMarker::from(self)).mainWindow();
        let is_front = |c: &&Rc<RefCell<OxieWindowController>>| front.as_ref().is_some_and(|f| *f == c.borrow().window);
        let path = |c: &Rc<RefCell<OxieWindowController>>| c.borrow().state.borrow().path.clone();
        let mut paths: Vec<PathBuf> = windows.iter().map(path).collect();
        if let Some(front) = windows.iter().find(is_front).map(path) {
            paths.push(front);
        }
        paths
    }

    fn confirm_quit(&self) -> NSApplicationTerminateReply {
        let unsaved: Vec<_> = self
            .ivars()
            .windows
            .borrow()
            .iter()
            .filter(|c| c.borrow().needs_saving())
            .cloned()
            .collect();
        if unsaved.is_empty() {
            return NSApplicationTerminateReply::TerminateNow;
        }
        if unsaved.iter().any(|c| c.borrow().state.borrow().after_save == AfterSave::Quit) {
            // Still saving. The last one to finish quits.
            return NSApplicationTerminateReply::TerminateCancel;
        }
        let alert = NSAlert::new(MainThreadMarker::from(self));
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&NSString::from_str(&match unsaved.as_slice() {
            [one] => format!("Do you want to save your changes to “{}”?", one.borrow().state.borrow().title),
            many => format!("Do you want to save your changes to {} documents?", many.len()),
        }));
        alert.setInformativeText(&NSString::from_str(
            "Your edits, highlights and notes will be lost if you don’t save them.",
        ));
        for title in ["Save", "Don’t Save", "Cancel"] {
            alert.addButtonWithTitle(&NSString::from_str(title));
        }
        let choice = alert.runModal();
        if choice == NSAlertFirstButtonReturn {
            for c in unsaved {
                c.borrow().state.borrow_mut().after_save = AfterSave::Quit;
                crate::saving::save(&c);
            }
            NSApplicationTerminateReply::TerminateCancel
        } else if choice == NSAlertFirstButtonReturn + 1 {
            for c in unsaved {
                c.borrow().state.borrow().throw_away();
            }
            NSApplicationTerminateReply::TerminateNow
        } else {
            crate::updates::quit_cancelled();
            NSApplicationTerminateReply::TerminateCancel
        }
    }

    /// Keep only what is on screen in memory once Oxie has been in the background for a while.
    fn release_memory_if_left(&self) {
        let Ok(when) = dispatch2::DispatchTime::try_from(std::time::Duration::from_secs(20)) else {
            return;
        };
        let this = self as *const Self as usize;
        let _ = dispatch2::DispatchQueue::main().after(when, move || {
            // SAFETY: The app delegate lives as long as the app, and this runs on the main queue.
            let this = unsafe { &*(this as *const Self) };
            let app = NSApplication::sharedApplication(MainThreadMarker::from(this));
            if !app.isActive() {
                this.trim_to_screen(0.0);
            }
        });
    }

    /// Shrink the image caches to `ratio` of their limit, sparing what is on screen.
    fn trim_to_screen(&self, ratio: f32) {
        let (mut pages, mut tiles) = (HashSet::new(), HashSet::new());
        for c in self.ivars().windows.borrow().iter() {
            // Every window is spared when one cannot be asked.
            let Ok(c) = c.try_borrow() else {
                return;
            };
            if c.window.occlusionState().contains(NSWindowOcclusionState::Visible) {
                let (p, t) = c.state.borrow().on_screen();
                pages.extend(p);
                tiles.extend(t);
            }
        }
        if let Some(shared) = self.ivars().shared.borrow().as_ref()
            && let Ok(mut g) = shared.try_borrow_mut()
        {
            g.trim_memory(ratio, &pages, &tiles);
        }
    }

    fn install_memory_pressure_monitor(&self, _shared: SharedGraphicsHandle) {
        let mask = DISPATCH_MEMORYPRESSURE_WARN | DISPATCH_MEMORYPRESSURE_CRITICAL;
        let main_queue = (&raw const _dispatch_main_q) as *mut std::ffi::c_void;
        let source = unsafe {
            dispatch_source_create(&_dispatch_source_type_memorypressure, 0, mask, main_queue)
        };
        if source.is_null() {
            return;
        }
        let source_addr = source as usize;
        let delegate_addr = self as *const Self as usize;
        let handler = RcBlock::new(move || {
            let flags = unsafe { dispatch_source_get_data(source_addr as *mut std::ffi::c_void) };
            let ratio = if flags & DISPATCH_MEMORYPRESSURE_CRITICAL != 0 {
                0.15
            } else if flags & DISPATCH_MEMORYPRESSURE_WARN != 0 {
                0.50
            } else {
                return;
            };
            // SAFETY: Handler runs on main queue and delegate lives for app lifetime.
            let delegate = unsafe { &*(delegate_addr as *const Self) };
            delegate.trim_to_screen(ratio);
            info!("Trimmed caches under macOS memory pressure (ratio={ratio})");
        });
        unsafe {
            dispatch_source_set_event_handler(source, &handler);
            dispatch_resume(source);
        }
        *self.ivars()._memory_pressure.borrow_mut() = Some(MemoryPressureGuard(source));
    }

    fn show_welcome(&self, mtm: MainThreadMarker) {
        let mut slot = self.ivars().welcome.borrow_mut();
        if let Some(w) = slot.as_ref() {
            w.show();
            return;
        }
        let self_ptr = self as *const Self as usize;
        let w = WelcomeWindow::new(
            mtm,
            Rc::new(move |p| {
                let delegate = unsafe { &*(self_ptr as *const Self) };
                delegate.open_file_path(MainThreadMarker::from(delegate), p);
            }),
        );
        w.show();
        *slot = Some(w);
    }

    fn show_library(&self, mtm: MainThreadMarker) {
        let Some(shared) = self.ivars().shared.borrow().clone() else {
            return;
        };
        let self_ptr = self as *const Self as usize;
        // SAFETY: The delegate lives as long as the app, and these run on the main thread.
        let delegate = move || unsafe { &*(self_ptr as *const Self) };
        let engine = shared.borrow().pdf_engine.clone();
        library_window::show(
            mtm,
            engine,
            Rc::new(move |p, place| {
                delegate().open_file_path(MainThreadMarker::from(delegate()), p.clone());
                if let (Some(place), Some(c)) = (place, delegate().window_showing(&p)) {
                    c.borrow_mut().show_place(&place);
                }
            }),
            Box::new(move || delegate().save_reading_states()),
            Box::new(move || delegate().open_notes()),
        );
        if let Some(w) = self.ivars().welcome.borrow().as_ref() {
            w.hide();
        }
    }

    fn save_reading_states(&self) {
        // The one in front goes last, which makes it the most recent.
        let order = NSApplication::sharedApplication(MainThreadMarker::from(self)).orderedWindows();
        let mut windows = self.ivars().windows.borrow().clone();
        windows.sort_by_key(|c| {
            let place = c.try_borrow().ok().and_then(|c| order.iter().position(|w| w == c.window));
            std::cmp::Reverse(place.unwrap_or(usize::MAX))
        });
        for c in &windows {
            if let Ok(c) = c.try_borrow()
                && let Ok(state) = c.state.try_borrow()
            {
                state.save_reading_state();
            }
        }
    }

    /// Bring forward the window that already shows `path`.
    fn show_if_open(&self, path: &Path) -> bool {
        let window = self.window_showing(path).map(|c| c.borrow().window.clone());
        if let Some(window) = &window {
            window.makeKeyAndOrderFront(None);
        }
        window.is_some()
    }

    fn window_showing(&self, path: &Path) -> Option<Rc<RefCell<OxieWindowController>>> {
        let same = |p: &Path| std::fs::canonicalize(p).ok();
        let wanted = same(path)?;
        let windows = self.ivars().windows.borrow();
        let shows = |c: &&Rc<RefCell<OxieWindowController>>| {
            let shown = c.try_borrow().ok().and_then(|c| Some(c.state.try_borrow().ok()?.path.clone()));
            shown.and_then(|p| same(&p)).is_some_and(|p| p == wanted)
        };
        windows.iter().find(shows).cloned()
    }

    fn open_notes(&self) -> Vec<(PathBuf, Vec<crate::library_text::Note>)> {
        let notes = |c: &Rc<RefCell<OxieWindowController>>| {
            let c = c.try_borrow().ok()?;
            let state = c.state.try_borrow().ok()?;
            Some((state.path.clone(), state.notes_for_library()?))
        };
        self.ivars().windows.borrow().iter().filter_map(notes).collect()
    }

    fn show_goto_dialog(&self, mtm: MainThreadMarker) {
        let Some(c) = self.active_controller() else {
            return;
        };
        let total = c.borrow().state.borrow().page_count();
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str("Go to Page"));
        alert.setInformativeText(&NSString::from_str(&format!(
            "Enter a page number between 1 and {total}:"
        )));
        alert.addButtonWithTitle(&NSString::from_str("Go"));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        let input = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(
                objc2_foundation::NSPoint::new(0.0, 0.0),
                objc2_foundation::NSSize::new(120.0, 24.0),
            ),
        );
        alert.setAccessoryView(Some(&input));
        let resp = alert.runModal();
        if resp == NSAlertFirstButtonReturn
            && let Ok(num) = input.stringValue().to_string().trim().parse::<u32>()
            && num >= 1
        {
            c.borrow_mut().jump_to_page(PageIndex::new(num - 1));
        }
    }

    fn sync_window_for_notif(&self, notif: &NSNotification) {
        let Some(obj) = notif.object() else {
            return;
        };
        let target_ptr = Retained::as_ptr(&obj) as usize;
        let ctrl = self
            .ivars()
            .windows
            .borrow()
            .iter()
            .find(|c| Retained::as_ptr(&c.borrow().window) as usize == target_ptr)
            .cloned();
        if let Some(ctrl) = ctrl
            && let Ok(c) = ctrl.try_borrow()
        {
            c.sync_top_chrome();
        }
    }

    /// Only pages in the window in front count as read.
    fn watch_page(&self, notif: &NSNotification, in_front: bool) {
        let (Some(window), Ok(windows)) = (notif.object(), self.ivars().windows.try_borrow()) else { return };
        for c in windows.iter().filter_map(|c| c.try_borrow().ok()) {
            if std::ptr::eq(Retained::as_ptr(&c.window).cast::<AnyObject>(), &*window) {
                c.watch_page(in_front);
            }
        }
    }

    /// The file may have been renamed in Finder while the window was behind.
    fn follow_file(&self, notif: &NSNotification) {
        let Some(window) = notif.object() else { return };
        let shows = |c: &&Rc<RefCell<OxieWindowController>>| {
            c.try_borrow().is_ok_and(|c| std::ptr::eq(Retained::as_ptr(&c.window).cast::<AnyObject>(), &*window))
        };
        let Some(ctrl) = self.ivars().windows.borrow().iter().find(shows).cloned() else { return };
        let moved = ctrl.try_borrow().ok().and_then(|c| match c.state.try_borrow_mut().ok()?.whereabouts() {
            crate::state::Whereabouts::Moved(path) => Some(path),
            _ => None,
        });
        if let Some(path) = moved {
            crate::saving::follow(&ctrl, path);
        }
    }

    fn sync_all_windows_chrome_soon(&self) {
        let snapshot: Vec<_> = self.ivars().windows.borrow().iter().cloned().collect();
        for w in snapshot {
            if let Ok(c) = w.try_borrow() {
                c.sync_top_chrome();
            }
        }
        let self_ptr = self as *const Self as usize;
        dispatch2::DispatchQueue::main().exec_async(move || {
            // SAFETY: Delegate lives for the application lifetime and block executes on main queue.
            let delegate = unsafe { &*(self_ptr as *const Self) };
            let live: Vec<_> = delegate.ivars().windows.borrow().iter().cloned().collect();
            for w in live {
                if let Ok(c) = w.try_borrow() {
                    c.sync_top_chrome();
                }
            }
        });
    }

    /// The text view being typed in: a form field, the search field or a note.
    fn focused_text(&self) -> Option<Retained<NSTextView>> {
        let app = NSApplication::sharedApplication(MainThreadMarker::from(self));
        let window = app
            .keyWindow()
            .or_else(|| Some(self.active_controller()?.borrow().window.clone()))?;
        window.firstResponder()?.downcast().ok()
    }

    fn active_controller(&self) -> Option<Rc<RefCell<OxieWindowController>>> {
        // Commands for a document must not reach one behind the library.
        if library_window::focused().is_some() {
            return None;
        }
        let mtm = MainThreadMarker::from(self);
        let app = NSApplication::sharedApplication(mtm);
        let key = app.keyWindow();
        let list = self.ivars().windows.borrow();
        // A panel acts for the window it belongs to.
        let key = key.map(|w| w.parentWindow().unwrap_or(w));
        if let Some(ref kw) = key
            && let Some(found) = list
                .iter()
                .find(|c| Retained::as_ptr(&c.borrow().window) == Retained::as_ptr(kw))
        {
            return Some(found.clone());
        }
        list.last().cloned()
    }

    /// Like `active_controller`, but not one behind another window, such as the welcome screen.
    fn front_document(&self) -> Option<Rc<RefCell<OxieWindowController>>> {
        self.active_controller().filter(|c| c.try_borrow().is_ok_and(|c| c.window.isMainWindow()))
    }

    /// Have the library buttons of the open PDFs show what is in the library now.
    fn library_changed(&self) {
        let windows = self.ivars().windows.borrow().clone();
        for c in windows.iter().filter_map(|c| c.try_borrow().ok()) {
            c.sync_library_button();
        }
    }

    /// Let the user choose PDFs, open them, and say which they were.
    fn open_panel(&self, mtm: MainThreadMarker, several: bool) -> Vec<PathBuf> {
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(several);
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
            NSString::from_str("pdf"),
        ])));
        if panel.runModal() != NSModalResponseOK {
            return Vec::new();
        }
        let paths: Vec<_> =
            panel.URLs().iter().filter_map(|url| Some(PathBuf::from(url.path()?.to_string()))).collect();
        for path in &paths {
            self.open_file_path(mtm, path.clone());
        }
        paths
    }

    /// Open a new PDF with these pages. Gives whether that worked.
    fn create(&self, pages: &DocumentCommand) -> bool {
        let mtm = MainThreadMarker::from(self);
        let Some(shared) = self.ivars().shared.borrow().clone() else { return false };
        let engine = shared.borrow().pdf_engine.clone();
        match crate::new_pdf::create(&engine, pages) {
            Ok(path) => {
                self.open_file_path(mtm, path.clone());
                self.window_showing(&path).is_some()
            }
            Err(e) => {
                show_error_alert(mtm, "Could Not Make a New PDF", &e.to_string());
                false
            }
        }
    }

    /// Let the documents behind others rest, but not at once: tabs are often left for a
    /// moment only.
    fn rest_soon(&self) {
        let (action, none) = (sel!(restHidden), None::<&AnyObject>);
        unsafe {
            let _: () = msg_send![objc2::class!(NSObject), cancelPreviousPerformRequestsWithTarget: self, selector: action, object: none];
            let _: () = msg_send![self, performSelector: action, withObject: none, afterDelay: 20.0_f64];
        }
    }

    fn open_file_path(&self, mtm: MainThreadMarker, path: PathBuf) {
        let Some(shared) = self.ivars().shared.borrow().clone() else {
            return;
        };
        if self.show_if_open(&path) {
            if let Some(w) = self.ivars().welcome.borrow().as_ref() {
                w.hide();
            }
            return;
        }
        let self_ptr = self as *const Self as usize;
        let callbacks = || WindowCallbacks {
            on_open_url: Rc::new(move |p| {
                let delegate = unsafe { &*(self_ptr as *const Self) };
                delegate.open_file_path(MainThreadMarker::from(delegate), p);
            }),
            on_open_panel: Rc::new(move || {
                let delegate = unsafe { &*(self_ptr as *const Self) };
                delegate.open_panel(MainThreadMarker::from(delegate), true);
            }),
            on_goto_dialog: Rc::new(move || {
                let delegate = unsafe { &*(self_ptr as *const Self) };
                delegate.show_goto_dialog(MainThreadMarker::from(delegate));
            }),
        };

        crate::moved::follow_opened(&path);
        let mut password: Option<String> = None;
        let opened = loop {
            match OxieWindowController::open(mtm, shared.clone(), &path, password.as_deref(), callbacks()) {
                Err(EngineError::PasswordRequired) => match ask_for_password(mtm, &path, password.is_some()) {
                    Some(typed) => password = Some(typed),
                    None => return,
                },
                result => break result,
            }
        };
        match opened {
            Ok(ctrl) => {
                if !crate::new_pdf::is_untitled(&path) {
                    recent::record_recent(&path);
                }
                if let Some(w) = self.ivars().welcome.borrow().as_ref() {
                    w.reload_recent();
                    w.hide();
                }
                let new_win = ctrl.borrow().window.clone();
                new_win.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(self)));
                info!("Opened PDF: {}", path.display());
                let existing_win = self
                    .ivars()
                    .windows
                    .borrow()
                    .last()
                    .map(|existing| existing.borrow().window.clone());
                self.ivars().windows.borrow_mut().push(ctrl.clone());
                if let Some(ew) = existing_win {
                    ew.addTabbedWindow_ordered(
                        &new_win,
                        objc2_app_kit::NSWindowOrderingMode::Above,
                    );
                }
                self.sync_all_windows_chrome_soon();
                self.rest_soon();
                crate::saving::restore(&ctrl);
            }
            Err(err) => {
                show_error_alert(mtm, "Could Not Open PDF", &format!("Could not open {}: {err}", path.display()));
            }
        }
    }
}

fn with_delegate<R>(mtm: MainThreadMarker, f: impl FnOnce(&OxieAppDelegate) -> R) -> Option<R> {
    let delegate = NSApplication::sharedApplication(mtm).delegate()?;
    let delegate: &AnyObject = (*delegate).as_ref();
    delegate.downcast_ref::<OxieAppDelegate>().map(f)
}

/// Whether one of the windows shows the PDF at `path`.
pub fn is_open(mtm: MainThreadMarker, path: &Path) -> bool {
    with_delegate(mtm, |d| d.window_showing(path).is_some()).unwrap_or(false)
}

/// Bring the library forward.
pub fn show_library(mtm: MainThreadMarker) {
    with_delegate(mtm, |d| d.show_library(mtm));
}

/// Show in the open PDFs what changed in the library.
pub fn library_changed(mtm: MainThreadMarker) {
    with_delegate(mtm, OxieAppDelegate::library_changed);
}

fn is_full_screen(window: &NSWindow) -> bool {
    window.styleMask().contains(objc2_app_kit::NSWindowStyleMask::FullScreen)
}

/// Give each of two PDFs half of the screen, the one in front on the left.
fn place_beside(front: &Rc<RefCell<OxieWindowController>>, other: &Rc<RefCell<OxieWindowController>>) {
    let window = |c: &Rc<RefCell<OxieWindowController>>| c.borrow().window.clone();
    let (left, right) = (window(front), window(other));
    let Some(screen) = left.screen() else { return };
    if is_full_screen(&right) {
        return;
    }
    // Tabs share one window, so the other PDF needs one of its own.
    if left.tabbedWindows().is_some_and(|tabs| tabs.containsObject(&right)) {
        right.moveTabToNewWindow(None);
    }
    let all = screen.visibleFrame();
    let half = (all.size.width / 2.0).floor();
    for (c, window, x) in [(other, &right, half), (front, &left, 0.0)] {
        let frame = NSRect::new(
            objc2_foundation::NSPoint::new(all.origin.x + x, all.origin.y),
            objc2_foundation::NSSize::new(half, all.size.height),
        );
        window.setFrame_display(frame, true);
        window.makeKeyAndOrderFront(None);
        let mut c = c.borrow_mut();
        // The pages need the room more than the list of them.
        if half < 1000.0 {
            c.hide_sidebar();
        }
        c.fit_width();
    }
}

fn ask_for_password(mtm: MainThreadMarker, path: &Path, again: bool) -> Option<String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(&format!("“{name}” is protected")));
    alert.setInformativeText(&NSString::from_str(if again {
        "That password didn’t work. Try again."
    } else {
        "Enter its password to open it."
    }));
    alert.addButtonWithTitle(&NSString::from_str("Open"));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    let field = NSSecureTextField::initWithFrame(
        mtm.alloc(),
        NSRect::new(
            objc2_foundation::NSPoint::new(0.0, 0.0),
            objc2_foundation::NSSize::new(240.0, 24.0),
        ),
    );
    alert.setAccessoryView(Some(&field));
    alert.window().setInitialFirstResponder(Some(&field));
    (alert.runModal() == NSAlertFirstButtonReturn).then(|| field.stringValue().to_string())
}

fn show_error_alert(mtm: MainThreadMarker, title: &str, detail: &str) {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(detail));
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.runModal();
}
