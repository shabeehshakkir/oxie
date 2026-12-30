use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSApplicationDelegate, NSApplicationTerminateReply, NSMenuItem, NSWindowOcclusionState,
    NSModalResponseOK, NSOpenPanel, NSSecureTextField, NSTextField, NSTextView, NSWindow, NSWindowDelegate,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSNotification, NSObject, NSObjectProtocol, NSRect, NSString, NSURL,
};
use oxie_core::{EngineError, LayoutMode, PageIndex, ReadingTheme};
use tracing::info;

use crate::menus::build_main_menu;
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
    _memory_pressure: RefCell<Option<MemoryPressureGuard>>,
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
            build_main_menu(mtm, &app);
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
            if initial.is_empty() {
                self.show_welcome(mtm);
            } else {
                for p in initial {
                    self.open_file_path(mtm, p);
                }
            }
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _app: &NSApplication, urls: &NSArray<NSURL>) {
            let mtm = MainThreadMarker::from(self);
            for url in urls.iter() {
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
            self.open_panel(MainThreadMarker::from(self));
        }

        #[unsafe(method(newTab:))]
        fn action_new_tab(&self, _sender: Option<&AnyObject>) {
            self.open_panel(MainThreadMarker::from(self));
        }

        #[unsafe(method(showWelcome:))]
        fn action_show_welcome(&self, _sender: Option<&AnyObject>) {
            self.show_welcome(MainThreadMarker::from(self));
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
                c.borrow_mut().save_document();
            }
        }

        #[unsafe(method(saveDocumentAs:))]
        fn action_save_doc_as(&self, _sender: Option<&AnyObject>) {
            if let Some(c) = self.active_controller() {
                OxieWindowController::save_document_as(&c);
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
            let mtm = MainThreadMarker::from(self);
            let Some(c) = self.active_controller() else {
                return;
            };
            let (suggested, markdown) = c.borrow().export_notes_markdown();
            let panel = objc2_app_kit::NSSavePanel::savePanel(mtm);
            panel.setNameFieldStringValue(&NSString::from_str(&suggested));
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
                NSString::from_str("md"),
            ])));
            if panel.runModal() == NSModalResponseOK
                && let Some(url) = panel.URL()
                && let Some(path) = url.path()
                && let Err(e) = std::fs::write(path.to_string(), markdown)
            {
                show_error_alert(mtm, "Export Failed", &e.to_string());
            }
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
                Some(ctrl) if !ctrl.borrow().has_unsaved_changes() => true,
                Some(ctrl) => {
                    let mtm = MainThreadMarker::from(self);
                    let alert = NSAlert::new(mtm);
                    alert.setAlertStyle(NSAlertStyle::Warning);
                    alert.setMessageText(&NSString::from_str("Do you want to save your changes?"));
                    alert.setInformativeText(&NSString::from_str(
                        "Your edits to this PDF will be lost if you don't save them.",
                    ));
                    alert.addButtonWithTitle(&NSString::from_str("Save"));
                    alert.addButtonWithTitle(&NSString::from_str("Don't Save"));
                    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
                    let resp = alert.runModal();
                    if resp == NSAlertFirstButtonReturn {
                        let mut c = ctrl.borrow_mut();
                        c.state.borrow_mut().after_save = AfterSave::Close;
                        c.save_document();
                        false
                    } else {
                        resp == NSAlertFirstButtonReturn + 1
                    }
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
                    c.state.borrow_mut().bump_and_request();
                    c.pdf_view.render_now();
                }
            }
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
            _memory_pressure: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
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
            .filter(|c| c.borrow().has_unsaved_changes())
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
                let mut c = c.borrow_mut();
                c.state.borrow_mut().after_save = AfterSave::Quit;
                c.save_document();
            }
            NSApplicationTerminateReply::TerminateCancel
        } else if choice == NSAlertFirstButtonReturn + 1 {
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

    fn open_panel(&self, mtm: MainThreadMarker) {
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(true);
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
            NSString::from_str("pdf"),
        ])));
        if panel.runModal() == NSModalResponseOK {
            for url in panel.URLs().iter() {
                if let Some(path) = url.path() {
                    self.open_file_path(mtm, PathBuf::from(path.to_string()));
                }
            }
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
                delegate.open_panel(MainThreadMarker::from(delegate));
            }),
            on_goto_dialog: Rc::new(move || {
                let delegate = unsafe { &*(self_ptr as *const Self) };
                delegate.show_goto_dialog(MainThreadMarker::from(delegate));
            }),
        };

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
                recent::record_recent(&path);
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
                self.ivars().windows.borrow_mut().push(ctrl);
                if let Some(ew) = existing_win {
                    ew.addTabbedWindow_ordered(
                        &new_win,
                        objc2_app_kit::NSWindowOrderingMode::Above,
                    );
                }
                self.sync_all_windows_chrome_soon();
            }
            Err(err) => {
                show_error_alert(mtm, "Could Not Open PDF", &format!("Could not open {}: {err}", path.display()));
            }
        }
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
