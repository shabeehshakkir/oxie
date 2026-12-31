use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel};
use objc2_app_kit::{
    NSAnimatablePropertyContainer,
    NSApplication, NSAutoresizingMaskOptions, NSBackingStoreType,
    NSModalResponseOK, NSOpenPanel, NSScreen, NSSplitViewController,
    NSSplitViewItem, NSToolbar, NSToolbarDisplayMode, NSView, NSViewController,
    NSWindow, NSWindowStyleMask, NSWindowTabbingMode, NSWindowToolbarStyle, NSWorkspace,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSPoint, NSRect, NSSize, NSString, NSURL};
use oxie_core::{
    DocumentCommand, EngineError, HighlightColor, LayoutMode, MarkStyle, MarkupKind, NoteKind, PageIndex, PageSize,
    ReadingTheme,
};

use crate::diff_view::{DiffSessionData, PdfDiffView};
use crate::highlight_bar::{
    FormSubBar, HighlightBar, HighlightBarCallbacks, TextSubBar, step_text_size,
};
use crate::hud::{FloatingHud, HudCallbacks, NextVolume};
use crate::inspector::InspectorPanel;
use crate::mark_bar::{self, MarkBar};
use crate::motion::set_shown;
use crate::notes::{NoteRef, markup_color};
use crate::ask_panel::AskPanel;
use crate::translate_view::TranslationView;
use crate::redact_panel::RedactPanel;
use crate::organizer::{OrganizerCallbacks, PageOrganizerView};
use crate::pdf_view::{OxiePdfView, PdfViewCallbacks, existing_note_target, write_pasteboard};
use crate::search_bar::{SearchBar, SearchBarCallbacks, build_search_bar};
use crate::sidebar::{
    PageAction, SidebarAction, SidebarComponents, TAB_SEARCH, build_sidebar,
};
use crate::sidebar_footer::FooterCallbacks;
use crate::state::{
    AfterSave, DocumentTabState, EditTool, ToolGroup, FormFillMode, SharedGraphicsHandle, TabStateRc,
    edit_color_for_index,
};
use crate::field_bar::{FieldBar, FieldPick};
use crate::shape_bar::{Pick, ShapeBar};
use crate::shape_tool::Change;
use crate::signing::{SigningHandler, short_status};
use crate::toolbar::OxieToolbarDelegate;
use crate::understand_popover::{PopoverCallbacks, UnderstandPopover, UnderstandTarget};

const TOP_INSET_PT: f32 = 56.0;
const BOTTOM_INSET_PT: f32 = 72.0;

pub struct WindowCallbacks {
    pub on_open_url: Rc<dyn Fn(PathBuf)>,
    pub on_open_panel: Rc<dyn Fn()>,
    pub on_goto_dialog: Rc<dyn Fn()>,
}

pub struct OxieWindowController {
    pub window: Retained<NSWindow>,
    pub state: TabStateRc,
    pub pdf_view: Retained<OxiePdfView>,
    split_vc: Retained<NSSplitViewController>,
    sidebar: SidebarComponents,
    search_bar: SearchBar,
    pub highlight_bar: HighlightBar,
    pub signing: Retained<SigningHandler>,
    pub open_file: Rc<dyn Fn(PathBuf)>,
    form_sub_bar: FormSubBar,
    text_sub_bar: TextSubBar,
    shape_bar: ShapeBar,
    field_bar: FieldBar,
    mark_bar: MarkBar,
    hud: FloatingHud,
    next_volume: NextVolume,
    organizer: PageOrganizerView,
    organizer_hid_sidebar: bool,
    redact: Option<RedactPanel>,
    /// Made when it is first opened.
    ask: Option<AskPanel>,
    translation: Option<TranslationView>,
    /// The panel at the right shows the translation, not Ask.
    side_translates: bool,
    translate_popover: Option<TranslationView>,
    /// The page itself in another language, with a bar above it.
    page_translation: Option<TranslationView>,
    /// The place for it at the right edge, if this Mac can have it.
    ask_hid_sidebar: bool,
    ask_place: Option<(Retained<NSView>, Retained<NSSplitViewItem>)>,
    diff_view: PdfDiffView,
    inspector: InspectorPanel,
    understand: UnderstandPopover,
    /// Retained alive because `NSToolbar` holds a weak reference to its delegate.
    #[allow(dead_code)]
    toolbar_delegate: Retained<OxieToolbarDelegate>,
    find_visible: bool,
    /// Which tools the bar beneath the toolbar shows, if it is open.
    open_tools: Option<ToolGroup>,
    last_top_chrome: std::cell::Cell<f64>,
}

fn schedule_drain(slot: Arc<parking_lot::Mutex<Option<usize>>>) {
    let slot_retry = Arc::clone(&slot);
    DispatchQueue::main().exec_async(move || {
        let raw_opt = *slot.lock();
        let Some(raw) = raw_opt else {
            return;
        };
        // SAFETY: Weak pointer registered while controller lives; upgrade is safe.
        let weak = unsafe { &*(raw as *const Weak<RefCell<OxieWindowController>>) };
        let Some(rc) = weak.upgrade() else {
            return;
        };
        let err_info = match rc.try_borrow_mut() {
            Ok(mut ctrl) => {
                ctrl.drain_worker().map(|error| (ctrl.window.clone(), error))
            }
            Err(_) => {
                // Controller is temporarily borrowed (e.g., modal dialog or UI callback);
                // retry shortly so pending worker events are never lost and never panic.
                if let Ok(when) =
                    dispatch2::DispatchTime::try_from(std::time::Duration::from_millis(16))
                {
                    let _ = DispatchQueue::main().after(when, move || {
                        schedule_drain(slot_retry);
                    });
                }
                return;
            }
        };
        if let Some((window, (title, why))) = err_info {
            crate::saving::tell(&window, title, &why);
        }
    });
}

impl OxieWindowController {
    pub fn open(
        mtm: MainThreadMarker,
        shared: SharedGraphicsHandle,
        path: &Path,
        password: Option<&str>,
        callbacks: WindowCallbacks,
    ) -> Result<Rc<RefCell<Self>>, EngineError> {
        let wake_slot: Arc<parking_lot::Mutex<Option<usize>>> =
            Arc::new(parking_lot::Mutex::new(None));
        let wake_slot_cb = Arc::clone(&wake_slot);

        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            schedule_drain(Arc::clone(&wake_slot_cb));
        });

        let state = DocumentTabState::open(shared, path, password, wake)?;
        let doc_title = state.title.clone();
        let state_rc: TabStateRc = Rc::new(RefCell::new(state));
        {
            let mut st = state_rc.borrow_mut();
            st.viewport.top_inset_pt = TOP_INSET_PT;
            st.viewport.bottom_inset_pt = BOTTOM_INSET_PT;
        }

        // Most of a laptop screen, without filling a large one.
        let (win_w, win_h) = NSScreen::mainScreen(mtm).map_or((1220.0, 820.0), |s| {
            let room = s.visibleFrame().size;
            ((room.width * 0.86).clamp(640.0, 1440.0), (room.height * 0.92).clamp(440.0, 1100.0))
        });
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::FullSizeContentView;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                NSRect::new(NSPoint::new(120.0, 100.0), NSSize::new(win_w, win_h)),
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str(&doc_title));
        window.setMinSize(NSSize::new(640.0, 440.0));
        window.setTabbingMode(NSWindowTabbingMode::Preferred);
        window.setAcceptsMouseMovedEvents(true);
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        unsafe { window.setReleasedWhenClosed(false) };

        let weak_holder: Rc<RefCell<Weak<RefCell<OxieWindowController>>>> =
            Rc::new(RefCell::new(Weak::new()));

        // Native macOS 26/27 NSSplitViewController giving automatic full-height Liquid Glass sidebar.
        let split_vc = NSSplitViewController::new(mtm);

        let wh_side = weak_holder.clone();
        let wh_layout = weak_holder.clone();
        let wh_theme = weak_holder.clone();
        let wh_footer_act = weak_holder.clone();
        let sidebar = build_sidebar(
            mtm,
            state_rc.clone(),
            Box::new(move |action| {
                if let Some(rc) = wh_side.borrow().upgrade() {
                    OxieWindowController::handle_sidebar_action(&rc, action);
                }
            }),
            FooterCallbacks {
                on_layout: Box::new(move |mode| {
                    if let Some(rc) = wh_layout.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.set_layout_mode(mode);
                    }
                }),
                on_theme: Box::new(move |theme| {
                    if let Some(rc) = wh_theme.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.set_theme(theme);
                    }
                }),
                on_page_action: Box::new(move |action| {
                    if let Some(rc) = wh_footer_act.borrow().upgrade() {
                        OxieWindowController::handle_page_action(&rc, action);
                    }
                }),
            },
        );
        let sidebar_vc = NSViewController::new(mtm);
        sidebar_vc.setView(&sidebar.view);
        let sidebar_item = NSSplitViewItem::sidebarWithViewController(&sidebar_vc);
        sidebar_item.setAllowsFullHeightLayout(true);
        sidebar_item.setCanCollapse(true);
        sidebar_item.setMinimumThickness(224.0);
        sidebar_item.setMaximumThickness(320.0);
        split_vc.addSplitViewItem(&sidebar_item);

        let right_w = win_w - 232.0;
        let main_container = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(right_w, win_h)),
        );
        main_container.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );

        // Full-bleed Metal PDF canvas extending under the translucent toolbar and HUD.
        let wh_change = weak_holder.clone();
        let wh_understand = weak_holder.clone();
        let wh_commit_hl = weak_holder.clone();
        let open_url_cb = callbacks.on_open_url.clone();
        let signing = SigningHandler::new(mtm);
        let signing_from_page = signing.clone();
        let pdf_view = OxiePdfView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(right_w, win_h)),
            state_rc.clone(),
            PdfViewCallbacks {
                on_state_change: Box::new(move || {
                    if let Some(rc) = wh_change.borrow().upgrade()
                        && let Ok(mut ctrl) = rc.try_borrow_mut()
                    {
                        ctrl.handle_view_state_change();
                    }
                }),
                on_open_url: Box::new(move |p| open_url_cb(p)),
                on_sign: Box::new(move |action| signing_from_page.soon(action)),
                on_understand: Box::new(move |target| {
                    if let Some(rc) = wh_understand.borrow().upgrade() {
                        rc.borrow().show_understand(target);
                    }
                }),
                on_commit_highlight: Box::new(move || {
                    if let Some(rc) = wh_commit_hl.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.commit_selection_markup();
                    }
                }),
            },
        );
        pdf_view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        main_container.addSubview(&pdf_view);

        // Floating Liquid Glass Find pill (top-right, below translucent toolbar).
        let wh_query = weak_holder.clone();
        let wh_opts = weak_holder.clone();
        let wh_prev_m = weak_holder.clone();
        let wh_next_m = weak_holder.clone();
        let wh_close_m = weak_holder.clone();
        let search_bar = build_search_bar(
            mtm,
            right_w,
            win_h,
            SearchBarCallbacks {
                on_query: Box::new(move |q| {
                    if let Some(rc) = wh_query.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.set_search_query(&q);
                    }
                }),
                on_options: Box::new(move |opts| {
                    if let Some(rc) = wh_opts.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.set_search_options(opts);
                    }
                }),
                on_prev: Box::new(move || {
                    if let Some(rc) = wh_prev_m.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.prev_match();
                    }
                }),
                on_next: Box::new(move || {
                    if let Some(rc) = wh_next_m.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.next_match();
                    }
                }),
                on_close: Box::new(move || {
                    if let Some(rc) = wh_close_m.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.hide_find();
                    }
                }),
            },
        );
        main_container.addSubview(&search_bar.view);

        // Floating Liquid Glass Markup and Edit bars (centered beneath toolbar when open).
        let wh_ed_tool = weak_holder.clone();
        let wh_ed_color = weak_holder.clone();
        let wh_ed_undo = weak_holder.clone();
        let wh_ed_redo = weak_holder.clone();
        let wh_ed_save = weak_holder.clone();
        let wh_ed_close = weak_holder.clone();
        let highlight_bar = HighlightBar::new(
            mtm,
            right_w,
            win_h,
            HighlightBarCallbacks {
                on_select_tool: Box::new(move |tool| {
                    if let Some(rc) = wh_ed_tool.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        let again = {
                            let st = c.state.borrow();
                            st.edit_tool == tool && st.selection.is_none()
                        };
                        // The picked tool clicked once more: its styles.
                        let open = c.mark_bar.open.get();
                        c.mark_bar.open.set(if again { !open } else { open && tool.is_markup_selection() });
                        c.select_edit_tool(tool);
                        if tool == EditTool::Sign {
                            c.signing.soon(sel!(signShowMenu:));
                        }
                        // Text selected beforehand is what to mark.
                        if tool.is_markup_selection() {
                            c.commit_selection_markup();
                        }
                    }
                }),
                on_pick_color: Box::new(move |idx| {
                    if let Some(rc) = wh_ed_color.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.pick_edit_color_index(idx);
                    }
                }),
                on_undo: Box::new(move || {
                    if let Some(rc) = wh_ed_undo.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.undo();
                    }
                }),
                on_redo: Box::new(move || {
                    if let Some(rc) = wh_ed_redo.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.redo();
                    }
                }),
                on_save: Box::new(move || {
                    if let Some(rc) = wh_ed_save.borrow().upgrade()
                        && rc.try_borrow_mut().is_ok()
                    {
                        crate::saving::save(&rc);
                    }
                }),
                on_close: Box::new(move || {
                    if let Some(rc) = wh_ed_close.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.close_highlight_bar();
                    }
                }),
            },
        );
        main_container.addSubview(&highlight_bar.view);

        let wh_form_mode = weak_holder.clone();
        let form_sub_bar = FormSubBar::new(
            mtm,
            right_w,
            win_h,
            Box::new(move |mode| {
                if let Some(rc) = wh_form_mode.borrow().upgrade()
                    && let Ok(mut c) = rc.try_borrow_mut()
                {
                    c.select_form_mode(mode);
                }
            }),
        );
        main_container.addSubview(&form_sub_bar.view);

        let wh_text_size = weak_holder.clone();
        let text_sub_bar = TextSubBar::new(
            mtm,
            Box::new(move |larger| {
                if let Some(rc) = wh_text_size.borrow().upgrade()
                    && let Ok(mut c) = rc.try_borrow_mut()
                {
                    c.step_text_size(larger);
                }
            }),
        );
        main_container.addSubview(&text_sub_bar.view);

        let wh_shape = weak_holder.clone();
        let shape_bar = ShapeBar::new(
            mtm,
            Box::new(move |pick| {
                if let Some(rc) = wh_shape.borrow().upgrade()
                    && let Ok(mut c) = rc.try_borrow_mut()
                {
                    c.pick_shape(pick);
                }
            }),
        );
        main_container.addSubview(&shape_bar.view);

        let wh_field = weak_holder.clone();
        let field_bar = FieldBar::new(
            mtm,
            Box::new(move |pick| {
                if let Some(rc) = wh_field.borrow().upgrade()
                    && let Ok(c) = rc.try_borrow()
                {
                    c.pick_field(pick);
                }
            }),
        );
        main_container.addSubview(&field_bar.view);

        let wh_mark = weak_holder.clone();
        let mark_bar = MarkBar::new(
            mtm,
            Box::new(move |kind, style| {
                if let Some(rc) = wh_mark.borrow().upgrade()
                    && let Ok(mut c) = rc.try_borrow_mut()
                {
                    mark_bar::choose(kind, style);
                    // Text selected beforehand is what to mark.
                    c.commit_selection_markup();
                    c.refresh_status();
                }
            }),
        );
        main_container.addSubview(&mark_bar.view);

        // Floating interactive Liquid Glass bottom page & zoom HUD pill.
        let wh_p = weak_holder.clone();
        let wh_n = weak_holder.clone();
        let wh_zo = weak_holder.clone();
        let wh_zi = weak_holder.clone();
        let wh_fw = weak_holder.clone();
        let wh_fp = weak_holder.clone();
        let goto_cb = callbacks.on_goto_dialog.clone();
        let hud = FloatingHud::new(
            mtm,
            right_w,
            HudCallbacks {
                on_prev: Box::new(move || {
                    if let Some(rc) = wh_p.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.prev_page();
                    }
                }),
                on_next: Box::new(move || {
                    if let Some(rc) = wh_n.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.next_page();
                    }
                }),
                on_goto: Box::new(move || goto_cb()),
                on_zoom_out: Box::new(move || {
                    if let Some(rc) = wh_zo.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.zoom_out();
                    }
                }),
                on_zoom_in: Box::new(move || {
                    if let Some(rc) = wh_zi.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.zoom_in();
                    }
                }),
                on_fit_width: Box::new(move || {
                    if let Some(rc) = wh_fw.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.fit_width();
                    }
                }),
                on_fit_page: Box::new(move || {
                    if let Some(rc) = wh_fp.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.fit_page();
                    }
                }),
            },
        );
        main_container.addSubview(&hud.view);
        let next_volume = NextVolume::new(mtm, right_w, callbacks.on_open_url.clone());
        main_container.addSubview(&next_volume.view);

        let wh_org_done = weak_holder.clone();
        let wh_org_open = weak_holder.clone();
        let wh_org_cmd = weak_holder.clone();
        let wh_org_ext = weak_holder.clone();
        let wh_org_crop = weak_holder.clone();
        let wh_org_split = weak_holder.clone();
        let wh_org_blank = weak_holder.clone();
        let wh_org_pdf = weak_holder.clone();
        let wh_org_img = weak_holder.clone();
        let wh_org_undo = weak_holder.clone();
        let wh_org_redo = weak_holder.clone();
        let organizer = PageOrganizerView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(right_w, win_h)),
            state_rc.clone(),
            OrganizerCallbacks {
                on_done: Rc::new(move || {
                    if let Some(rc) = wh_org_done.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.set_organizer_open(false);
                    }
                }),
                on_open_page: Rc::new(move |page| {
                    if let Some(rc) = wh_org_open.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.set_organizer_open(false);
                        c.jump_to_page(page);
                    }
                }),
                on_command: Rc::new(move |cmd| {
                    if let Some(rc) = wh_org_cmd.borrow().upgrade()
                        && let Ok(c) = rc.try_borrow()
                    {
                        c.state.borrow_mut().submit_command(cmd);
                    }
                }),
                on_extract: Rc::new(move |pages| {
                    if let Some(rc) = wh_org_ext.borrow().upgrade() {
                        crate::tools::prompt_extract_selected_pages(&rc, pages);
                    }
                }),
                on_crop: Rc::new(move |pages| {
                    if let Some(rc) = wh_org_crop.borrow().upgrade() {
                        let pre = (!pages.is_empty()).then_some(pages);
                        crate::tools::prompt_crop_margins(&rc, pre);
                    }
                }),
                on_split: Rc::new(move |groups| {
                    if let Some(rc) = wh_org_split.borrow().upgrade() {
                        crate::tools::prompt_split_with_groups(&rc, groups);
                    }
                }),
                on_insert_blank: Rc::new(move |at_index| {
                    if let Some(rc) = wh_org_blank.borrow().upgrade()
                        && let Ok(c) = rc.try_borrow()
                    {
                        let mut st = c.state.borrow_mut();
                        let size = st
                            .page_sizes
                            .get(at_index.saturating_sub(1) as usize)
                            .copied()
                            .unwrap_or(PageSize::new(612.0, 792.0));
                        st.submit_command(DocumentCommand::InsertBlankPage { at_index, size });
                    }
                }),
                on_insert_pdf: Rc::new(move || {
                    if let Some(rc) = wh_org_pdf.borrow().upgrade() {
                        crate::tools::prompt_insert_pdf_pages(&rc);
                    }
                }),
                on_insert_images: Rc::new(move || {
                    if let Some(rc) = wh_org_img.borrow().upgrade() {
                        crate::tools::prompt_insert_images(&rc);
                    }
                }),
                on_undo: Rc::new(move || {
                    if let Some(rc) = wh_org_undo.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.undo();
                    }
                }),
                on_redo: Rc::new(move || {
                    if let Some(rc) = wh_org_redo.borrow().upgrade()
                        && let Ok(mut c) = rc.try_borrow_mut()
                    {
                        c.redo();
                    }
                }),
            },
        );
        main_container.addSubview(&organizer.view);

        let wh_diff_done = weak_holder.clone();
        let diff_view = PdfDiffView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(right_w, win_h)),
            Rc::new(move || {
                if let Some(rc) = wh_diff_done.borrow().upgrade()
                    && let Ok(mut c) = rc.try_borrow_mut()
                {
                    c.close_diff_view();
                }
            }),
        );
        main_container.addSubview(&diff_view.view);

        let main_vc = NSViewController::new(mtm);
        main_vc.setView(&main_container);
        let main_item = NSSplitViewItem::splitViewItemWithViewController(&main_vc);
        main_item.setMinimumThickness(420.0);
        split_vc.addSplitViewItem(&main_item);
        let ask_place = crate::ask::may_work().then(|| {
            let size = NSSize::new(320.0, win_h);
            let place = NSView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::new(0.0, 0.0), size));
            let vc = NSViewController::new(mtm);
            vc.setView(&place);
            let item = NSSplitViewItem::inspectorWithViewController(&vc);
            item.setAllowsFullHeightLayout(true);
            item.setCanCollapse(true);
            item.setMinimumThickness(280.0);
            item.setMaximumThickness(460.0);
            item.setCollapsed(true);
            split_vc.addSplitViewItem(&item);
            (place, item)
        });

        window.setContentViewController(Some(&split_vc));

        // Attach native Unified NSToolbar after split view controller so tracking separator binds.
        let open_panel_cb = callbacks.on_open_panel.clone();
        let toolbar_delegate = OxieToolbarDelegate::new(mtm, Box::new(move || open_panel_cb()));
        let toolbar = NSToolbar::initWithIdentifier(
            mtm.alloc(),
            &NSString::from_str("OxieLiquidToolbar"),
        );
        toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
        toolbar.setAllowsUserCustomization(false);
        toolbar_delegate.attach_to_toolbar(&toolbar);
        window.setToolbar(Some(&toolbar));

        let wh_save_n = weak_holder.clone();
        let wh_upd_n = weak_holder.clone();
        let wh_del_n = weak_holder.clone();
        let wh_srch_n = weak_holder.clone();
        let wh_apple_n = weak_holder.clone();
        let understand = UnderstandPopover::new(
            mtm,
            PopoverCallbacks {
                on_save_new: Box::new(move |page, rects, _quote, note, color| {
                    if let Some(rc) = wh_save_n.borrow().upgrade() {
                        let c = rc.borrow();
                        let rgba = markup_color(NoteKind::Markup(MarkupKind::Highlight), color.rgb());
                        {
                            let mut st = c.state.borrow_mut();
                            st.set_highlight_color_synced(color);
                            st.submit_command(DocumentCommand::AddMarkup {
                                page,
                                kind: MarkupKind::Highlight,
                                style: mark_bar::chosen(MarkupKind::Highlight),
                                rects,
                                color: rgba,
                                note,
                            });
                        }
                        c.sidebar.reload_bookmarks();
                        c.pdf_view.render_now();
                        c.refresh_status();
                    }
                }),
                on_update: Box::new(move |id, note, color| {
                    if let Some(rc) = wh_upd_n.borrow().upgrade() {
                        let c = rc.borrow();
                        c.state.borrow_mut().update_note(id, &note, color);
                        c.sidebar.reload_bookmarks();
                        c.pdf_view.render_now();
                    }
                }),
                on_delete: Box::new(move |id| {
                    if let Some(rc) = wh_del_n.borrow().upgrade() {
                        let c = rc.borrow();
                        c.state.borrow_mut().remove_note(id);
                        c.sidebar.reload_bookmarks();
                        c.pdf_view.render_now();
                    }
                }),
                on_search_in_pdf: Box::new(move |term| {
                    if let Some(rc) = wh_srch_n.borrow().upgrade() {
                        let mut c = rc.borrow_mut();
                        c.find_visible = true;
                        set_shown(&c.search_bar.view, true);
                        c.sync_top_chrome();
                        c.search_bar.field.setStringValue(&NSString::from_str(&term));
                        c.set_search_query(&term);
                        c.sidebar.show_tab(TAB_SEARCH);
                    }
                }),
                on_apple_lookup: Box::new(move |term| {
                    if let Some(rc) = wh_apple_n.borrow().upgrade() {
                        rc.borrow().pdf_view.lookup_apple_native(&term);
                    }
                }),
            },
        );
        let inspector = InspectorPanel::new(mtm);
        let controller = Rc::new(RefCell::new(Self {
            window,
            state: state_rc.clone(),
            pdf_view,
            split_vc,
            sidebar,
            search_bar,
            highlight_bar,
            signing: signing.clone(),
            open_file: callbacks.on_open_url.clone(),
            form_sub_bar,
            text_sub_bar,
            shape_bar,
            field_bar,
            mark_bar,
            hud,
            next_volume,
            organizer,
            organizer_hid_sidebar: false,
            redact: None,
            ask: None,
            translation: None,
            side_translates: false,
            translate_popover: None,
            page_translation: None,
            ask_place,
            ask_hid_sidebar: false,
            diff_view,
            inspector,
            understand,
            toolbar_delegate: toolbar_delegate.clone(),
            find_visible: false,
            open_tools: None,
            last_top_chrome: std::cell::Cell::new(0.0),
        }));

        *weak_holder.borrow_mut() = Rc::downgrade(&controller);
        toolbar_delegate.bind_controller(Rc::downgrade(&controller));
        signing.bind(Rc::downgrade(&controller));

        let leaked_weak = Box::into_raw(Box::new(Rc::downgrade(&controller)));
        *wake_slot.lock() = Some(leaked_weak as usize);

        {
            let c = controller.borrow();
            c.pdf_view.sync_drawable_size();
            {
                let mut st = c.state.borrow_mut();
                let layout = st.layout.clone();
                let start_page = st.initial_saved_page.take().unwrap_or(PageIndex::new(0));
                st.viewport.fit_width(&layout);
                st.viewport.jump_to_page(start_page, &layout, false);
                st.bump_and_request();
            }
            c.pdf_view.render_now();
            c.refresh_status();
            let _ = c.window.makeFirstResponder(Some(&c.pdf_view));
            c.window.center();
            c.window.makeKeyAndOrderFront(None);
            c.sync_top_chrome();
            c.sync_library_button();
        }

        Ok(controller)
    }

    /// Gives what went wrong, if anything did.
    pub fn drain_worker(&mut self) -> Option<(&'static str, String)> {
        let (
            structure,
            visual,
            thumbs_dirty,
            outline_dirty,
            search_dirty,
            bm_dirty,
            status_dirty,
            ready_pages,
            last_error,
        ) = {
            let mut st = self.state.borrow_mut();
            let v = st.drain_worker_events();
            let t = st.thumbnails_dirty;
            let o = st.outline_dirty;
            let s = st.search_results_dirty;
            let b = st.bookmarks_dirty;
            let sd = st.status_dirty;
            let rp = std::mem::take(&mut st.text_pages_ready);
            let err = st.last_error.take();
            st.thumbnails_dirty = false;
            st.outline_dirty = false;
            st.search_results_dirty = false;
            st.bookmarks_dirty = false;
            st.status_dirty = false;
            let structure = std::mem::take(&mut st.structure_changed);
            (structure, v, t, o, s, b, sd, rp, err)
        };
        if self.state.borrow().name_changed {
            self.file_changed_name();
        }
        self.plan_draft();
        if std::mem::take(&mut self.state.borrow_mut().sign_ready) {
            self.signing.soon(sel!(signFinish:));
        }
        if self.state.borrow().print_copy.as_ref().is_some_and(|c| c.1) {
            let app = NSApplication::sharedApplication(MainThreadMarker::from(&*self.window));
            // From the run loop, because printing needs this controller.
            let window: &AnyObject = &self.window;
            unsafe {
                if let Some(delegate) = app.delegate() {
                    let _: () = msg_send![&*delegate, performSelector: sel!(printReady:), withObject: window, afterDelay: 0.0_f64];
                }
            }
        }
        let reveal_path = self.state.borrow_mut().pending_reveal_path.take();
        if let Some(path) = reveal_path {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            if path.is_dir() {
                NSWorkspace::sharedWorkspace().openURL(&url);
            } else {
                let urls = NSArray::from_retained_slice(&[url]);
                NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);
            }
        }
        self.finish_after_save(last_error.is_some());
        if let Some(panel) = self.redact.as_ref().filter(|p| p.is_open()) {
            if structure {
                panel.handler.document_changed();
            }
            if !ready_pages.is_empty() {
                panel.handler.pages_changed(&ready_pages);
            }
        }
        if !ready_pages.is_empty() {
            if let Some(panel) = &self.ask {
                panel.pages_read();
            }
            for panel in self.translation.iter().chain(&self.page_translation) {
                panel.pages_ready(&ready_pages);
            }
            self.pdf_view.fulfill_pending_understand(&ready_pages);
        }
        self.pdf_view.show_preview();
        if visual {
            self.pdf_view.render_now();
            self.refresh_status();
        } else if status_dirty {
            self.refresh_status();
        }
        if thumbs_dirty {
            self.sidebar.reload_pages();
        }
        if self.organizer.is_open() && (thumbs_dirty || visual || status_dirty) {
            self.organizer.reload();
        }
        if outline_dirty {
            self.sidebar.reload_outline();
        }
        if search_dirty {
            self.sidebar.reload_search();
        }
        if bm_dirty {
            self.sidebar.reload_bookmarks();
        }
        last_error
    }

    /// Close the window or quit, if that was waiting for the document to be saved.
    fn finish_after_save(&self, failed: bool) {
        let mut st = self.state.borrow_mut();
        if failed {
            st.after_save = AfterSave::Stay;
            crate::updates::quit_cancelled();
        }
        if st.after_save == AfterSave::Stay || st.is_dirty {
            return;
        }
        let next = std::mem::replace(&mut st.after_save, AfterSave::Stay);
        drop(st);
        // From the run loop, because closing needs this controller.
        let nothing: Option<&AnyObject> = None;
        unsafe {
            if next == AfterSave::Close {
                let _: () = msg_send![&*self.window, performSelector: sel!(close), withObject: nothing, afterDelay: 0.0_f64];
            } else {
                let app = NSApplication::sharedApplication(MainThreadMarker::from(&*self.window));
                let _: () = msg_send![&*app, performSelector: sel!(terminate:), withObject: nothing, afterDelay: 0.0_f64];
            }
        }
    }

    /// Take note of the page on show, to know what has been read.
    pub fn watch_page(&self, in_front: bool) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.watch_page(in_front);
        }
    }

    pub fn refresh_status(&self) {
        for panel in self.translation.iter().chain(&self.page_translation) {
            panel.page_shown();
        }
        self.watch_page(self.window.isMainWindow());
        let (
            active_page,
            total,
            pct,
            layout_mode,
            theme,
            rot_deg,
            search_status,
            is_bookmarked,
            active_rgba,
            edit_tool,
            form_mode,
            is_dirty,
            can_undo,
            can_redo,
            flash,
        ) = {
            let st = self.state.borrow();
            let ap = st.active_page();
            let total = st.page_count().max(1);
            let pct = (st.viewport.zoom * 100.0).round() as i32;
            let search_status = if !st.search_query.is_empty() {
                if st.search_error.is_some() {
                    "Bad regex".to_string()
                } else if st.search_matches.is_empty() {
                    if st.search_index.is_complete() {
                        "0 / 0".to_string()
                    } else {
                        format!(
                            "{}/{}…",
                            st.search_index.indexed_count(),
                            st.search_index.total_pages()
                        )
                    }
                } else {
                    let cur = st.active_match.map_or(1, |i| i + 1);
                    format!("{cur} / {}", st.search_matches.len())
                }
            } else {
                String::new()
            };
            (
                ap,
                total,
                pct,
                st.viewport.layout_mode,
                st.viewport.theme,
                st.rotation.degrees(),
                search_status,
                st.is_bookmarked(ap),
                st.active_edit_color,
                st.edit_tool,
                st.form_mode,
                st.is_dirty,
                st.can_undo,
                st.can_redo,
                st.status_flash.clone(),
            )
        };

        let active_num = active_page.0 + 1;
        self.hud.update(active_num, total, pct);
        self.next_volume.sync(&self.state.borrow());
        {
            let st = self.state.borrow();
            self.hud.set_zoom_steps(
                st.viewport.can_zoom_out(&st.layout),
                st.viewport.can_zoom_in(&st.layout),
            );
        }
        self.window.setDocumentEdited(is_dirty);
        let rot_str = if rot_deg == 0 {
            String::new()
        } else {
            format!("  ·  {rot_deg}°")
        };
        let bm_mark = if is_bookmarked { "  ·  ★" } else { "" };
        let edited_mark = if is_dirty { "  ·  Edited" } else { "" };
        let signed = short_status(&self.state.borrow().signatures).map_or_else(String::new, |s| format!("  ·  {s}"));
        let tool_str = if edit_tool == EditTool::FormFill {
            format!("  ·  {} ({})", edit_tool.label(), form_mode.label())
        } else if edit_tool != EditTool::Browse {
            format!("  ·  {}", edit_tool.label())
        } else if let Some(msg) = flash {
            format!("  ·  {msg}")
        } else {
            String::new()
        };
        self.window.setSubtitle(&NSString::from_str(&format!(
            "Page {active_num} of {total}{rot_str}{bm_mark}{edited_mark}{signed}{tool_str}"
        )));
        self.search_bar
            .count_label
            .setStringValue(&NSString::from_str(&search_status));
        self.sidebar.set_active_page(active_page);
        self.sidebar.sync_active_match();
        self.sidebar.footer.sync(layout_mode, theme, active_page);
        self.highlight_bar
            .sync(edit_tool, active_rgba, can_undo, can_redo, is_dirty);
        self.form_sub_bar.sync(form_mode);
        self.form_sub_bar
            .set_visible(self.open_tools.is_some() && edit_tool == EditTool::FormFill);
        self.text_sub_bar
            .set_visible(self.open_tools.is_some() && edit_tool == EditTool::Text);
        self.shape_bar
            .set_visible(self.open_tools.is_some() && edit_tool == EditTool::Shape);
        self.shape_bar.sync(self.state.borrow().shape_style);
        self.field_bar.set_visible(self.open_tools.is_some() && edit_tool == EditTool::Fields);
        let fields = self.pdf_view.fields();
        self.field_bar.sync(fields.kind(), fields.picked().is_some());
        let styles = edit_tool.markup_kind().filter(|k| MarkStyle::choices(*k).len() > 1);
        if let Some(kind) = styles {
            self.mark_bar.sync(kind, [active_rgba[0], active_rgba[1], active_rgba[2]]);
        }
        self.mark_bar.set_visible(self.open_tools.is_some() && styles.is_some() && self.mark_bar.open.get());
        let size = self.pdf_view.inline_text_size();
        self.text_sub_bar
            .sync(size.unwrap_or_else(|| self.state.borrow().text_size_pt));
        self.toolbar_delegate.sync_state(
            self.open_tools,
            is_bookmarked,
            self.organizer.is_open(),
        );
    }

    pub fn sync_library_button(&self) {
        if let Ok(path) = self.state.try_borrow().map(|s| s.path.clone()) {
            self.toolbar_delegate.sync_library(crate::library_menu::is_kept(&path));
        }
    }

    pub fn handle_view_state_change(&mut self) {
        let should_close = {
            let mut st = self.state.borrow_mut();
            std::mem::take(&mut st.close_highlight_bar_requested)
        };
        if should_close && self.open_tools.is_some() {
            self.close_highlight_bar();
        } else {
            self.refresh_status();
        }
        self.sync_top_chrome();
    }

    pub fn top_chrome_height(&self) -> f64 {
        let safe_top = self.pdf_view.safeAreaInsets().top;
        let clr = self.window.contentLayoutRect();
        let win_h = self
            .window
            .contentView()
            .map_or(self.pdf_view.bounds().size.height, |v| v.frame().size.height);
        let clr_top = (win_h - (clr.origin.y + clr.size.height)).max(0.0);
        let tab_bar_visible = self
            .window
            .tabGroup()
            .is_some_and(|tg| tg.isTabBarVisible() || tg.windows().count() > 1);
        let min_chrome = if tab_bar_visible { 96.0 } else { 54.0 };
        safe_top.max(clr_top).max(min_chrome)
    }

    pub fn sync_top_chrome(&self) {
        let top_chrome = self.top_chrome_height();
        let top_margin = top_chrome + 10.0;
        let sz = self.pdf_view.bounds().size;
        self.highlight_bar
            .reposition(sz.width, sz.height, top_margin, self.find_visible);
        self.form_sub_bar
            .reposition(sz.width, sz.height, top_margin, self.find_visible);
        self.text_sub_bar
            .reposition(sz.width, sz.height, top_margin, self.find_visible);
        self.shape_bar
            .reposition(sz.width, sz.height, top_margin, self.find_visible);
        self.field_bar
            .reposition(sz.width, sz.height, top_margin, self.find_visible);
        self.mark_bar
            .reposition(sz.width, sz.height, top_margin, self.find_visible);
        self.search_bar.reposition(sz.width, sz.height, top_margin);
        if let Some(bar) = &self.page_translation {
            bar.reposition(sz.width, sz.height, top_margin, self.find_visible);
        }
        self.sidebar.lay_out();
        self.organizer.set_top_chrome(top_chrome);
        self.diff_view.set_top_chrome(top_chrome);

        let prev = self.last_top_chrome.get();
        if (top_chrome - prev).abs() > 0.5 {
            self.last_top_chrome.set(top_chrome);
            let needs_render = if let Ok(mut st) = self.state.try_borrow_mut() {
                let target_inset = (top_chrome as f32) + 4.0;
                if (st.viewport.top_inset_pt - target_inset).abs() > 0.5 {
                    let page = st.active_page();
                    let layout = st.layout.clone();
                    let mut top = st.viewport.clone();
                    top.jump_to_page(page, &layout, false);
                    let at_page_top = (st.viewport.scroll_y - top.scroll_y).abs() <= 1.0;
                    st.viewport.top_inset_pt = target_inset;
                    st.viewport.clamp_scroll(&layout);
                    if at_page_top {
                        st.viewport.jump_to_page(page, &layout, false);
                    }
                    st.needs_redraw = true;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if needs_render {
                self.pdf_view.render_now();
            }
        }
    }

    pub fn toggle_sidebar(&mut self) {
        unsafe { self.split_vc.toggleSidebar(None) };
    }

    pub fn hide_sidebar(&self) {
        if let Some(sidebar) = self.split_vc.splitViewItems().firstObject() {
            sidebar.setCollapsed(true);
        }
    }

    pub fn toggle_find(&mut self) {
        if self.find_visible {
            self.hide_find();
        } else {
            self.show_find();
        }
    }

    /// Open the find bar and put the cursor in it, picking up the last search.
    pub fn show_find(&mut self) {
        self.find_visible = true;
        set_shown(&self.search_bar.view, true);
        self.sync_top_chrome();
        let last = self.search_bar.field.stringValue().to_string();
        if !last.is_empty() && self.state.borrow().search_query != last {
            self.set_search_query(&last);
        }
        let _ = self.window.makeFirstResponder(Some(&self.search_bar.field));
    }

    pub fn hide_find(&mut self) {
        self.find_visible = false;
        set_shown(&self.search_bar.view, false);
        self.sync_top_chrome();
        self.state.borrow_mut().set_search_query("");
        self.sidebar.reload_search();
        self.sidebar.end_search();
        self.pdf_view.render_now();
        self.refresh_status();
        let _ = self.window.makeFirstResponder(Some(&self.pdf_view));
    }

    pub fn set_search_query(&mut self, query: &str) {
        if !query.is_empty() {
            self.sidebar.begin_search();
        }
        self.state.borrow_mut().set_search_query(query);
        self.state.borrow_mut().bump_and_request();
        self.sidebar.reload_search();
        self.pdf_view.render_now();
        self.refresh_status();
    }

    /// Let the name be edited where it is shown.
    pub fn ask_for_name(this: &Rc<RefCell<Self>>) {
        let c = this.borrow();
        let (name, original) = {
            let st = c.state.borrow();
            (st.title.clone(), st.original_title())
        };
        let weak = Rc::downgrade(this);
        let done = move |name: String| {
            if let Some(c) = weak.upgrade() {
                c.borrow().rename(name);
            }
        };
        crate::rename::ask(&c.window, &name, &original, Box::new(done));
    }

    fn rename(&self, name: String) {
        let title = {
            let mut st = self.state.borrow_mut();
            let original = st.original_title();
            let own = !name.is_empty() && name != original;
            st.title = if own { name } else { original };
            crate::library::edit(|l| {
                if own {
                    l.titles.insert(st.path.clone(), st.title.clone());
                } else {
                    l.titles.remove(&st.path);
                }
            });
            st.title.clone()
        };
        self.window.setTitle(&NSString::from_str(&title));
        crate::library_window::refresh();
    }

    /// Go to a place that was picked in the library, and mark what was searched for there.
    pub fn show_place(&mut self, place: &crate::library_list::Place) {
        self.jump_to_page(place.page);
        if let Some(point) = place.point {
            self.state.borrow_mut().reveal_point(place.page, point);
            self.pdf_view.render_now();
        }
        let Some(query) = &place.find else { return };
        let page = place.page;
        self.find_visible = true;
        set_shown(&self.search_bar.view, true);
        self.search_bar.field.setStringValue(&NSString::from_str(query));
        self.sync_top_chrome();
        self.sidebar.begin_search();
        self.state.borrow_mut().search_from(query, page);
        self.state.borrow_mut().bump_and_request();
        self.sidebar.reload_search();
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn set_search_options(&mut self, options: oxie_search::SearchOptions) {
        self.state.borrow_mut().set_search_options(options);
        self.state.borrow_mut().bump_and_request();
        self.sidebar.reload_search();
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn use_selection_for_find(&mut self) {
        let Some(sel_text) = self.state.borrow().selected_clean_text() else {
            return;
        };
        let query = sel_text.trim().to_string();
        if query.is_empty() {
            return;
        }
        self.find_visible = true;
        set_shown(&self.search_bar.view, true);
        self.sync_top_chrome();
        self.search_bar.field.setStringValue(&NSString::from_str(&query));
        self.set_search_query(&query);
        self.sidebar.show_tab(TAB_SEARCH);
    }

    pub fn jump_to_search_match(&mut self, idx: usize) {
        self.state.borrow_mut().jump_to_search_match(idx);
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn rotate_cw(&mut self) {
        let next = self.state.borrow().rotation.cw();
        self.state.borrow_mut().set_rotation(next);
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn rotate_ccw(&mut self) {
        let next = self.state.borrow().rotation.ccw();
        self.state.borrow_mut().set_rotation(next);
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn toggle_bookmark(&mut self) {
        let page = self.state.borrow().active_page();
        self.toggle_bookmark_on(page);
    }

    pub fn open_redact_panel(&mut self) {
        if self.organizer.is_open() {
            self.set_organizer_open(false);
        }
        self.close_highlight_bar();
        if self.redact.is_none() {
            let mtm = MainThreadMarker::from(&*self.window);
            self.redact = RedactPanel::new(mtm, self.state.clone(), self.pdf_view.clone());
        }
        if let Some(panel) = &self.redact {
            panel.open(&self.window, self.top_chrome_height());
        }
    }

    /// Slide the Ask panel in at the right, or out again.
    pub fn toggle_ask(&mut self) {
        self.toggle_side(false);
    }

    fn toggle_side(&mut self, translates: bool) {
        let open = !self.side_is_open() || self.side_translates != translates;
        self.set_side_open(open, translates);
    }

    /// Show the page in another language, or as it is printed again.
    pub fn toggle_translation(&mut self) {
        if self.page_translation.as_ref().is_some_and(TranslationView::is_open) {
            self.end_page_translation();
            return;
        }
        if self.side_translates {
            self.set_side_open(false, true);
        }
        if self.open_tools.is_some() {
            self.close_highlight_bar();
        }
        self.set_organizer_open(false);
        let mtm = MainThreadMarker::from(&*self.window);
        if self.page_translation.is_none() {
            let known = self.translation.as_ref().map(TranslationView::known).unwrap_or_default();
            let bar = TranslationView::on_page(mtm, self.state.clone(), self.pdf_view.clone(), known);
            if let Some(over) = unsafe { self.pdf_view.superview() } {
                over.addSubview(&bar.view);
            }
            self.page_translation = Some(bar);
        }
        self.sync_top_chrome();
        if let Some(bar) = &self.page_translation {
            bar.begin();
            crate::motion::set_shown(&bar.view, true);
        }
    }

    pub fn end_page_translation(&self) {
        if let Some(bar) = self.page_translation.as_ref().filter(|b| b.is_open()) {
            bar.end();
            crate::motion::set_shown(&bar.view, false);
        }
    }

    /// Show the translation beside the page, which takes the place of Ask.
    pub fn translate_beside(&mut self) {
        self.end_page_translation();
        self.set_side_open(true, true);
    }

    /// Show the translation of the selected text beside it.
    pub fn translate_selection(&mut self) {
        let Some((text, at)) = self.pdf_view.selection_place() else { return };
        let mtm = MainThreadMarker::from(&*self.window);
        let popover = self
            .translate_popover
            .get_or_insert_with(|| TranslationView::in_popover(mtm, self.state.clone(), self.pdf_view.clone()));
        popover.show_text(&text, at);
    }

    fn side_is_open(&self) -> bool {
        self.ask_place.as_ref().is_some_and(|(_, item)| !item.isCollapsed())
    }

    fn set_side_open(&mut self, open: bool, translates: bool) {
        if !open && !self.side_is_open() {
            return;
        }
        if open {
            self.stop_asking();
            self.side_translates = translates;
        }
        if open {
            self.close_redact_panel();
            self.set_organizer_open(false);
        }
        let Some((place, item)) = &self.ask_place else { return };
        let mtm = MainThreadMarker::from(&*self.window);
        let put = |view: &NSView| {
            view.setFrame(place.bounds());
            view.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            place.addSubview(view);
        };
        if self.side_translates && self.translation.is_none() {
            let known = self.page_translation.as_ref().map(TranslationView::known).unwrap_or_default();
            let panel = TranslationView::new(mtm, self.state.clone(), self.pdf_view.clone(), known);
            put(&panel.view);
            self.translation = Some(panel);
        } else if !self.side_translates && self.ask.is_none() {
            let panel = AskPanel::new(mtm, self.state.clone(), self.pdf_view.clone());
            put(&panel.view);
            self.ask = Some(panel);
        }
        if let Some(panel) = &self.ask {
            panel.view.setHidden(self.side_translates);
        }
        if let Some(panel) = &self.translation {
            panel.view.setHidden(!self.side_translates);
        }
        // In a small window the page would be squeezed between the two.
        const ROOM_FOR_BOTH: f64 = 1020.0;
        if let Some(sidebar) = self.split_vc.splitViewItems().firstObject() {
            if open && !sidebar.isCollapsed() && self.window.frame().size.width < ROOM_FOR_BOTH {
                self.ask_hid_sidebar = true;
                sidebar.animator().setCollapsed(true);
            } else if !open && std::mem::take(&mut self.ask_hid_sidebar) {
                sidebar.animator().setCollapsed(false);
            }
        }
        if item.isCollapsed() == open {
            item.animator().setCollapsed(!open);
        }
        if !open {
            self.stop_asking();
        } else if self.side_translates {
            if let Some(panel) = &self.translation {
                panel.begin();
            }
        } else if let Some(panel) = &self.ask {
            panel.begin();
        }
    }

    /// Stop answers and translations.
    pub fn stop_asking(&self) {
        if let Some(panel) = &self.ask {
            panel.end();
        }
        if let Some(panel) = &self.translation {
            panel.end();
        }
    }

    pub fn close_redact_panel(&self) {
        if let Some(panel) = &self.redact {
            panel.close();
        }
    }

    pub fn toggle_organizer(&mut self) {
        let next = !self.organizer.is_open();
        self.set_organizer_open(next);
    }

    pub fn set_organizer_open(&mut self, open: bool) {
        if open {
            self.end_page_translation();
        }
        // The grid shows the same pages as the sidebar, larger: give it the room.
        if let Some(sidebar) = self.split_vc.splitViewItems().firstObject() {
            if open && !self.organizer.is_open() {
                self.organizer_hid_sidebar = !sidebar.isCollapsed();
                sidebar.animator().setCollapsed(true);
            } else if !open && std::mem::take(&mut self.organizer_hid_sidebar) {
                sidebar.animator().setCollapsed(false);
            }
        }
        if open {
            self.diff_view.hide();
            self.close_highlight_bar();
            self.find_visible = false;
            set_shown(&self.search_bar.view, false);
            set_shown(&self.hud.view, false);
            self.organizer.prepare_open();
            set_shown(&self.organizer.view, true);
            self.sync_top_chrome();
            let _ = self.window.makeFirstResponder(Some(&self.organizer.grid));
        } else {
            set_shown(&self.organizer.view, false);
            set_shown(&self.hud.view, true);
            self.pdf_view.render_now();
            let _ = self.window.makeFirstResponder(Some(&self.pdf_view));
        }
        self.refresh_status();
    }

    pub fn open_diff_view(&mut self, data: DiffSessionData) {
        self.close_highlight_bar();
        if self.organizer.is_open() {
            self.set_organizer_open(false);
        }
        self.find_visible = false;
        set_shown(&self.search_bar.view, false);
        set_shown(&self.hud.view, false);
        self.diff_view.show_diff(data);
        self.sync_top_chrome();
        let _ = self.window.makeFirstResponder(Some(&self.diff_view.canvas));
        self.refresh_status();
    }

    pub fn close_diff_view(&mut self) {
        self.diff_view.hide();
        set_shown(&self.hud.view, true);
        self.pdf_view.render_now();
        let _ = self.window.makeFirstResponder(Some(&self.pdf_view));
        self.refresh_status();
    }

    fn toggle_bookmark_on(&self, page: PageIndex) {
        self.state.borrow_mut().toggle_bookmark(page);
        self.sidebar.reload_bookmarks();
        self.sidebar.reload_pages();
        self.refresh_status();
    }

    /// Show one of the sidebar's tabs, opening the sidebar if it is hidden.
    pub fn show_sidebar_tab(&mut self, tab: isize) {
        let hidden = self.split_vc.splitViewItems().firstObject().is_some_and(|i| i.isCollapsed());
        if hidden {
            self.toggle_sidebar();
        }
        self.sidebar.show_tab(tab);
        if tab == TAB_SEARCH {
            self.show_find();
        }
    }

    fn show_note(&mut self, source: NoteRef) {
        {
            let mut st = self.state.borrow_mut();
            let Some(item) = st.note(source) else {
                return;
            };
            if let Some(first) = item.rects.first() {
                st.reveal_rect(item.page, *first);
            }
        }
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn handle_sidebar_action(ctrl: &Rc<RefCell<Self>>, action: SidebarAction) {
        if let SidebarAction::Page(page_action) = action {
            Self::handle_page_action(ctrl, page_action);
            return;
        }
        if matches!(action, SidebarAction::ExportNotes) {
            let mtm = MainThreadMarker::from(&*ctrl.borrow().window);
            let app = NSApplication::sharedApplication(mtm);
            unsafe { app.sendAction_to_from(sel!(exportNotesMarkdown:), None, None) };
            return;
        }
        let Ok(mut c) = ctrl.try_borrow_mut() else {
            return;
        };
        match action {
            SidebarAction::Jump(page) => c.jump_to_page(page),
            SidebarAction::JumpToMatch(idx) => c.jump_to_search_match(idx),
            SidebarAction::ShowNote(source) => c.show_note(source),
            SidebarAction::EditNote(source) => {
                c.show_note(source);
                let target = {
                    let st = c.state.borrow();
                    st.note(source).map(|item| existing_note_target(&st, item))
                };
                if let Some(target) = target {
                    c.show_understand(target);
                }
            }
            SidebarAction::RecolorNote(source, color) => {
                let text = c.state.borrow().note(source).map(|n| n.note);
                if let Some(text) = text {
                    c.state.borrow_mut().update_note(source, &text, color);
                    c.sidebar.reload_bookmarks();
                    c.pdf_view.render_now();
                }
            }
            SidebarAction::RemoveNote(source) => {
                c.state.borrow_mut().remove_note(source);
                c.sidebar.reload_bookmarks();
                c.pdf_view.render_now();
            }
            SidebarAction::CopyText(text) => write_pasteboard(&text),
            SidebarAction::Search => c.show_find(),
            SidebarAction::Page(_) | SidebarAction::ExportNotes => {}
        }
    }

    pub fn toggle_hand_tool(&mut self) {
        let mut st = self.state.borrow_mut();
        st.hand_tool = !st.hand_tool;
    }

    pub fn toggle_reading_ruler(&mut self) {
        let mut st = self.state.borrow_mut();
        st.reading_ruler = !st.reading_ruler;
        if !st.reading_ruler {
            st.cursor_y_screen = None;
        }
        drop(st);
        self.pdf_view.render_now();
    }

    pub fn show_inspector(&self) {
        let mtm = MainThreadMarker::from(&*self.window);
        self.state.borrow_mut().index_all_pages();
        let snap = self.state.borrow().inspector_snapshot();
        self.inspector.show(mtm, &snap);
    }

    pub fn next_match(&mut self) {
        self.state.borrow_mut().next_search_match();
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn prev_match(&mut self) {
        self.state.borrow_mut().prev_search_match();
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn zoom_in(&mut self) {
        {
            let mut st = self.state.borrow_mut();
            let layout = st.layout.clone();
            let target = st.viewport.zoom * 1.25;
            st.viewport.set_zoom_centered(target, &layout);
            st.bump_and_request();
        }
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn zoom_out(&mut self) {
        {
            let mut st = self.state.borrow_mut();
            let layout = st.layout.clone();
            let target = st.viewport.zoom / 1.25;
            st.viewport.set_zoom_centered(target, &layout);
            st.bump_and_request();
        }
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn actual_size(&mut self) {
        {
            let mut st = self.state.borrow_mut();
            let layout = st.layout.clone();
            st.viewport.actual_size(&layout);
            st.bump_and_request();
        }
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn fit_width(&mut self) {
        {
            let mut st = self.state.borrow_mut();
            let layout = st.layout.clone();
            st.viewport.fit_width(&layout);
            st.bump_and_request();
        }
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn fit_page(&mut self) {
        {
            let mut st = self.state.borrow_mut();
            let layout = st.layout.clone();
            st.viewport.fit_page(&layout);
            st.bump_and_request();
        }
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn set_layout_mode(&mut self, mode: LayoutMode) {
        self.state.borrow_mut().set_layout_mode(mode);
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn set_theme(&mut self, theme: ReadingTheme) {
        self.state.borrow_mut().set_theme(theme);
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn reveal_in_finder(&self) {
        let path = self.state.borrow().path.clone();
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let urls = NSArray::from_retained_slice(&[url]);
        NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);
    }

    pub fn jump_to_page(&mut self, page: PageIndex) {
        {
            let mut st = self.state.borrow_mut();
            let max = st.page_count().saturating_sub(1);
            let clamped = PageIndex::new(page.0.min(max));
            let layout = st.layout.clone();
            st.viewport.jump_to_page(clamped, &layout, true);
            st.bump_and_request();
        }
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn next_page(&mut self) {
        self.step_page(true);
    }

    pub fn prev_page(&mut self) {
        self.step_page(false);
    }

    fn step_page(&mut self, forward: bool) {
        let target = {
            let st = self.state.borrow();
            let cur = st.active_page();
            st.layout.adjacent_row(cur, forward).unwrap_or(cur)
        };
        self.jump_to_page(target);
    }

    pub fn go_back(&mut self) {
        {
            let mut st = self.state.borrow_mut();
            let layout = st.layout.clone();
            if st.viewport.go_back(&layout).is_some() {
                st.bump_and_request();
            }
        }
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn go_forward(&mut self) {
        {
            let mut st = self.state.borrow_mut();
            let layout = st.layout.clone();
            if st.viewport.go_forward(&layout).is_some() {
                st.bump_and_request();
            }
        }
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn copy_selection(&self) {
        self.pdf_view.copy_clean_selection_to_pasteboard();
    }

    pub fn copy_exact_selection(&self) {
        self.pdf_view.copy_raw_selection_to_pasteboard();
    }

    /// Copy the selected text as a quote, with its source and a link back to it. What is not
    /// known about the source is looked up, and the copy is completed when it arrives.
    pub fn copy_with_citation(this: &Rc<RefCell<Self>>) {
        if !this.borrow().write_quote() {
            return;
        }
        let (path, engine) = {
            let c = this.borrow();
            let st = c.state.borrow();
            (st.path.clone(), st.shared.borrow().pdf_engine.clone())
        };
        let known = crate::references::known(&path).is_some();
        let weak = Rc::downgrade(this);
        let selection = this.borrow().state.borrow().selection;
        crate::references::complete(engine, vec![path.clone()], move || {
            let Some(c) = weak.upgrade() else { return };
            let c = c.borrow();
            let same = c.state.borrow().selection == selection;
            if !known && same && crate::quote::is_still_there() && crate::references::known(&path).is_some() {
                c.write_quote();
            }
        });
    }

    fn write_quote(&self) -> bool {
        let (text, citation, link) = {
            let st = self.state.borrow();
            let (Some(text), Some((first, last, point))) = (st.selected_clean_text(), st.selected_place()) else {
                return false;
            };
            let reference = st.reference();
            let count = st.page_sizes.len() as u32;
            let printed = |p: PageIndex| reference.printed_page(p.0, count, &st.metadata.page_labels);
            let pages = if first == last { printed(first) } else { format!("{}–{}", printed(first), printed(last)) };
            let citation = reference.in_text(crate::references::style(), &pages);
            (text, citation, crate::links::make(&st.path, first, point))
        };
        self.state.borrow_mut().status_flash = Some(format!("Copied with {citation}"));
        let (rich, plain) = crate::quote::quoted(&text, &citation, &link);
        crate::quote::copy(&[rich], &plain);
        self.refresh_status();
        true
    }

    pub fn show_citation(&self) {
        let st = self.state.borrow();
        let engine = st.shared.borrow().pdf_engine.clone();
        let (path, guess) = (st.path.clone(), st.reference());
        drop(st);
        let mtm = MainThreadMarker::from(&*self.window);
        crate::reference_sheet::show(mtm, &self.window, engine, &path, guess, Box::new(crate::library_window::refresh_titles));
    }

    pub fn lookup_selection(&self) {
        self.pdf_view.lookup_current_or_hover();
    }

    pub fn annotate_selection(&self) {
        self.pdf_view.annotate_current_or_hover();
    }

    pub fn show_understand(&self, target: UnderstandTarget) {
        let (count, default_color) = {
            let st = self.state.borrow();
            (st.count_term_in_pdf(target.quote()), st.active_highlight_color)
        };
        self.understand
            .show(&self.pdf_view, target, count, default_color);
    }

    pub fn quick_highlight_selection(&mut self) {
        self.commit_selection_markup_with_kind(MarkupKind::Highlight);
    }

    pub fn commit_selection_markup(&mut self) {
        let kind = self
            .state
            .borrow()
            .edit_tool
            .markup_kind()
            .unwrap_or(MarkupKind::Highlight);
        self.commit_selection_markup_with_kind(kind);
    }

    fn commit_selection_markup_with_kind(&mut self, kind: MarkupKind) {
        let snap = {
            let st = self.state.borrow();
            st.selection_snapshot()
                .map(|(p, r, q)| (p, r, q, st.active_edit_color))
        };
        if let Some((page, rects, _quote, rgba)) = snap {
            let color = markup_color(NoteKind::Markup(kind), [rgba[0], rgba[1], rgba[2]]);
            {
                let mut st = self.state.borrow_mut();
                st.submit_command(DocumentCommand::AddMarkup {
                    page,
                    kind,
                    style: mark_bar::chosen(kind),
                    rects,
                    color,
                    note: String::new(),
                });
                st.selection = None;
            }
            self.pdf_view.render_now();
            self.refresh_status();
        }
    }

    /// Open a set of tools with its main one selected, or close it if it is open.
    pub fn toggle_tools(&mut self, group: ToolGroup) {
        if self.open_tools == Some(group) {
            self.close_highlight_bar();
            return;
        }
        // The tools work on what is printed.
        self.end_page_translation();
        self.open_tools = Some(group);
        self.highlight_bar.show_group(group);
        self.select_edit_tool(group.tools()[0]);
        self.highlight_bar.set_visible(true);
    }

    /// Open the Edit tools, ready for typing on an empty page.
    pub fn begin_writing(&mut self) {
        self.toggle_tools(ToolGroup::Edit);
        self.select_edit_tool(EditTool::Text);
    }

    /// Open the Edit tools and run one of the signing actions.
    pub fn start_signing(&mut self, action: objc2::runtime::Sel) {
        if self.open_tools != Some(ToolGroup::Edit) {
            self.toggle_tools(ToolGroup::Edit);
        }
        self.select_edit_tool(EditTool::Sign);
        self.signing.soon(action);
    }

    pub fn close_highlight_bar(&mut self) {
        self.pdf_view.settle_placement();
        self.pdf_view.commit_inline_editor(true);
        self.open_tools = None;
        {
            let mut st = self.state.borrow_mut();
            st.highlight_mode = false;
            st.edit_tool = EditTool::Browse;
            st.needs_redraw = true;
            st.close_highlight_bar_requested = false;
            st.hover_page_pt = None;
            st.needs_redraw = true;
        }
        self.highlight_bar.set_visible(false);
        self.form_sub_bar.set_visible(false);
        self.text_sub_bar.set_visible(false);
        self.shape_bar.set_visible(false);
        self.field_bar.set_visible(false);
        self.mark_bar.open.set(false);
        self.mark_bar.set_visible(false);
        self.pdf_view.render_now();
        self.refresh_status();
    }

    fn pick_field(&self, pick: FieldPick) {
        match pick {
            FieldPick::Kind(kind) => {
                self.pdf_view.settle_field();
                self.pdf_view.fields().choose_kind(kind);
            }
            FieldPick::Options => self.pdf_view.show_field_options(),
            FieldPick::Blanks => {
                self.pdf_view.settle_field();
                let mut st = self.state.borrow_mut();
                let page = st.active_page();
                let controls = crate::field_tool::fields_for_blanks(&st, page);
                if controls.is_empty() {
                    drop(st);
                    let text = "Lines and boxes to fill in are found by their shape. Place fields yourself where there are none.";
                    crate::saving::tell(&self.window, "No blanks were found on this page.", text);
                    return;
                }
                st.submit_command(DocumentCommand::PutControls { page, controls, framed: false });
            }
        }
        self.pdf_view.render_now();
        self.refresh_status();
    }

    fn pick_shape(&mut self, pick: Pick) {
        if matches!(pick, Pick::Kind(_)) {
            // The next one is another shape. The selected one stays what it is.
            self.pdf_view.settle_shape();
        }
        let change = {
            let mut st = self.state.borrow_mut();
            let style = &mut st.shape_style;
            match pick {
                Pick::Kind(kind) => {
                    style.kind = kind;
                    None
                }
                Pick::Width(width) => {
                    style.width = width;
                    Some(Change::Width(width))
                }
                Pick::Dashed => {
                    style.dashed = !style.dashed;
                    Some(Change::Dashed(style.dashed))
                }
                Pick::Fill(fill) => {
                    style.fill = fill;
                    Some(Change::Fill(fill))
                }
            }
        };
        if let Some(change) = change {
            self.pdf_view.restyle_shape(&change);
        }
        self.pdf_view.render_now();
        self.refresh_status();
    }

    /// Put everything still being typed or placed into the document. Gives whether any of
    /// its changes are not saved.
    pub fn has_unsaved_changes(&self) -> bool {
        self.pdf_view.commit_inline_editor(true);
        self.pdf_view.settle_placement();
        self.state.borrow().has_changes()
    }

    /// Whether closing it now would lose something.
    pub fn needs_saving(&self) -> bool {
        self.has_unsaved_changes() || crate::new_pdf::has_content(&self.state.borrow().path)
    }

    pub fn select_form_mode(&mut self, mode: FormFillMode) {
        {
            let mut st = self.state.borrow_mut();
            st.form_mode = mode;
            st.needs_redraw = true;
        }
        self.form_sub_bar.sync(mode);
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn select_edit_tool(&mut self, tool: EditTool) {
        self.pdf_view.settle_placement();
        self.pdf_view.commit_inline_editor(true);
        {
            let mut st = self.state.borrow_mut();
            st.edit_tool = tool;
            st.highlight_mode = tool.is_markup_selection();
            st.hand_tool = false;
            st.hover_page_pt = None;
            st.needs_redraw = true;
            if matches!(tool, EditTool::FormFill | EditTool::Fields) {
                let vis = st.layout.visible_pages(st.viewport.visible_doc_rect());
                for p in vis {
                    let pg = PageIndex::new(p as u32);
                    if st.search_index.has_page(pg) {
                        if !st.pending_text_refresh.contains(&pg)
                            && (!st.form_has_text.contains(&pg) || !st.form_layouts.contains_key(&pg))
                        {
                            st.form_requested.insert(pg);
                            st.form_has_text.insert(pg);
                            let pt = st.search_index.page_text(pg).cloned();
                            let doc_id = st.doc_id;
                            st.scheduler.submit(oxie_cache::SchedulerRequest::ExtractFormLayout {
                                doc_id,
                                page: pg,
                                page_text: pt,
                            });
                        }
                    } else {
                        st.ensure_page_text_priority(pg);
                    }
                }
            }
        }
        self.sync_top_chrome();
        self.form_sub_bar
            .set_visible(self.open_tools.is_some() && tool == EditTool::FormFill);
        self.text_sub_bar
            .set_visible(self.open_tools.is_some() && tool == EditTool::Text);
        self.pdf_view.render_now();
        self.refresh_status();
    }

    pub fn pick_edit_color_index(&mut self, idx: usize) {
        let rgba = edit_color_for_index(idx);
        let has_markup_sel = {
            let mut st = self.state.borrow_mut();
            st.active_edit_color = rgba;
            if idx < 4 {
                st.active_highlight_color = HighlightColor::from_u8(idx as u8);
            }
            st.needs_redraw = true;
            st.selection_snapshot().is_some() && st.edit_tool.is_markup_selection()
        };
        self.pdf_view.recolor_placement();
        self.pdf_view.recolor_field([rgba[0], rgba[1], rgba[2]]);
        if has_markup_sel {
            self.commit_selection_markup();
        } else {
            self.pdf_view.render_now();
            self.refresh_status();
        }
    }

    pub fn highlight_with_color(&mut self, color: HighlightColor) {
        let has_selection = {
            let mut st = self.state.borrow_mut();
            st.set_highlight_color_synced(color);
            st.needs_redraw = true;
            st.selection_snapshot().is_some()
        };
        if has_selection {
            self.quick_highlight_selection();
        } else {
            self.pdf_view.render_now();
            self.refresh_status();
        }
    }

    pub fn undo(&mut self) {
        self.pdf_view.settle_placement();
        self.state.borrow_mut().submit_undo();
    }

    pub fn redo(&mut self) {
        self.state.borrow_mut().submit_redo();
    }

    /// The document went on under another file name.
    pub fn file_changed_name(&self) {
        let (path, title) = {
            let mut st = self.state.borrow_mut();
            st.name_changed = false;
            (st.path.clone(), st.title.clone())
        };
        self.window.setTitle(&NSString::from_str(&title));
        crate::recent::record_recent(&path);
        crate::library_window::refresh();
        self.plan_draft();
        self.refresh_status();
        self.sync_library_button();
    }

    /// Have the latest edits kept on the side soon. Larger files take longer to write, so they
    /// are written less often.
    fn plan_draft(&self) {
        let mut st = self.state.borrow_mut();
        if !st.draft_due || std::mem::replace(&mut st.draft_planned, true) {
            return;
        }
        let delay = (4.0 + st.file_size_bytes as f64 / 5e6).min(60.0);
        drop(st);
        let app = NSApplication::sharedApplication(MainThreadMarker::from(&*self.window));
        let window: &AnyObject = &self.window;
        if let Some(delegate) = app.delegate() {
            unsafe {
                let _: () = msg_send![&*delegate, performSelector: sel!(keepDraft:), withObject: window, afterDelay: delay];
            }
        }
    }

    /// Step the Text tool's size, resizing the text being typed if there is any.
    pub fn step_text_size(&mut self, larger: bool) {
        let current = self
            .pdf_view
            .inline_text_size()
            .unwrap_or_else(|| self.state.borrow().text_size_pt);
        let size = step_text_size(current, larger);
        self.state.borrow_mut().text_size_pt = size;
        self.pdf_view.set_inline_text_size(size);
        self.text_sub_bar.sync(size);
    }

    pub fn handle_page_action(ctrl: &Rc<RefCell<Self>>, action: PageAction) {
        match action {
            PageAction::RotateCW(page) => {
                if let Ok(c) = ctrl.try_borrow() {
                    c.state.borrow_mut().submit_command(DocumentCommand::RotatePage {
                        page,
                        quarter_turns_cw: 1,
                    });
                }
            }
            PageAction::RotateCCW(page) => {
                if let Ok(c) = ctrl.try_borrow() {
                    c.state.borrow_mut().submit_command(DocumentCommand::RotatePage {
                        page,
                        quarter_turns_cw: -1,
                    });
                }
            }
            PageAction::InsertBlankAfter(page) => {
                if let Ok(c) = ctrl.try_borrow() {
                    let size = c
                        .state
                        .borrow()
                        .page_sizes
                        .get(page.as_usize())
                        .copied()
                        .unwrap_or(PageSize::new(612.0, 792.0));
                    c.state
                        .borrow_mut()
                        .submit_command(DocumentCommand::InsertBlankPage {
                            at_index: page.0 + 1,
                            size,
                        });
                }
            }
            PageAction::InsertPdfAfter(page) => {
                let mtm = MainThreadMarker::from(&*ctrl.borrow().window);
                let panel = NSOpenPanel::openPanel(mtm);
                panel.setCanChooseFiles(true);
                panel.setCanChooseDirectories(false);
                panel.setAllowsMultipleSelection(false);
                #[allow(deprecated)]
                panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
                    NSString::from_str("pdf"),
                ])));
                if panel.runModal() == NSModalResponseOK
                    && let Some(url) = panel.URL()
                    && let Some(path) = url.path()
                    && let Ok(c) = ctrl.try_borrow()
                {
                    c.state
                        .borrow_mut()
                        .submit_command(DocumentCommand::InsertPdfPages {
                            source_path: PathBuf::from(path.to_string()),
                            at_index: page.0 + 1,
                        });
                }
            }
            PageAction::MoveUp(page) => {
                if page.0 > 0
                    && let Ok(c) = ctrl.try_borrow()
                {
                    c.state.borrow_mut().submit_command(DocumentCommand::MovePage {
                        from: page,
                        to: PageIndex::new(page.0 - 1),
                    });
                }
            }
            PageAction::MoveDown(page) => {
                if let Ok(c) = ctrl.try_borrow() {
                    let count = c.state.borrow().page_count();
                    if page.0 + 1 < count {
                        c.state.borrow_mut().submit_command(DocumentCommand::MovePage {
                            from: page,
                            to: PageIndex::new(page.0 + 1),
                        });
                    }
                }
            }
            PageAction::Extract(page) => crate::tools::prompt_extract_selected_pages(ctrl, vec![page]),
            PageAction::ToggleBookmark(page) => {
                if let Ok(c) = ctrl.try_borrow() {
                    c.toggle_bookmark_on(page);
                }
            }
            PageAction::Delete(page) => {
                if let Ok(c) = ctrl.try_borrow() {
                    c.state
                        .borrow_mut()
                        .submit_command(DocumentCommand::DeletePage { page });
                }
            }
        }
    }

    pub fn active_page(&self) -> PageIndex {
        self.state.borrow().active_page()
    }

    pub fn export_notes_markdown(&self) -> (String, String) {
        let st = self.state.borrow();
        let suggested = format!("{} Notes.md", st.title.trim_end_matches(".pdf"));
        (suggested, st.export_notes_markdown())
    }

    pub fn select_all(&mut self) {
        self.state.borrow_mut().select_all_on_active_page();
        self.pdf_view.render_now();
    }
}
