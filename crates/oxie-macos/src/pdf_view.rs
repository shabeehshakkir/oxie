use std::cell::{Cell, RefCell};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{ClassType, Message as _, AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSFocusRingType, NSForegroundColorAttributeName, NSKernAttributeName,
    NSColor, NSControl, NSControlTextEditingDelegate, NSCursor, NSDragOperation,
    NSDraggingDestination, NSDraggingInfo, NSEvent, NSEventPhase, NSFont, NSFontAttributeName,
    NSHapticFeedbackManager, NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime,
    NSHapticFeedbackPerformer, NSMenu, NSMenuItem, NSPasteboard, NSPasteboardTypeFileURL,
    NSPasteboardTypeString, NSPressureBehavior, NSPressureConfiguration, NSTextField,
    NSTextFieldDelegate, NSTextView, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSAttributedString, NSAttributedStringKey, NSDictionary,
    NSNotification, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRange, NSRect, NSSize, NSString, NSURL,
};
use objc2_metal::MTLPixelFormat;
use objc2_quartz_core::{CALayer, CAMetalLayer};
use oxie_core::{
    BASELINE_DROP, CheckStyle, DocumentCommand, FILL_INSET_PT, HighlightColor, FormField, FormFieldKind,
    FormFieldSource, LinkTarget, PageFormLayout, PageIndex, PagePoint, PageRect, PageTurner,
    ScrollPhase, SignatureArt, ViewportPoint, ControlAction, ControlKind, web_address,
    comb_characters, comb_font_size, fit_text, free_text_height, resize_free_rect, FREE_LINE_CENTER,
};

use crate::hover_preview::{HoverPreview, REST_MS};
use crate::placement::{Placement, PlacementView, Purpose, kept_on_page};
use crate::pen_tool::PenTool;
use crate::field_options::Answer;
use crate::field_tool::FieldTool;
use crate::shape_tool::{Change, ShapeTool, ShapeView};
use crate::signature_store;
use crate::notes::NoteItem;
use crate::state::{DocumentTabState, EditTool, FormFillMode, TabStateRc, TextSelection};
use crate::understand_popover::UnderstandTarget;

type OpenUrlCallback = Box<dyn Fn(std::path::PathBuf)>;
type UnderstandCallback = Box<dyn Fn(UnderstandTarget)>;

pub struct PdfViewCallbacks {
    /// Run one of the signing actions.
    pub on_sign: Box<dyn Fn(objc2::runtime::Sel)>,
    pub on_state_change: Box<dyn Fn()>,
    pub on_open_url: OpenUrlCallback,
    pub on_understand: UnderstandCallback,
    pub on_commit_highlight: Box<dyn Fn()>,
}

fn srgb([r, g, b]: [f32; 3], alpha: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r as f64, g as f64, b as f64, alpha)
}

const LONG_PRESS_MS: u64 = 400;
const MIDDLE_BUTTON: isize = 2;
const DRAG_CANCEL_THRESHOLD_PT: f32 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LookupMode {
    NativeApple,
    Annotate,
}

#[derive(Debug, Clone)]
struct ActiveInlineEditor {
    page: PageIndex,
    rect: PageRect,
    comb_rects: Option<Vec<PageRect>>,
    source: FormFieldSource,
    original_text: String,
    font_size_pt: f32,
    clear_existing: bool,
    /// Rect and size when the edit began.
    original_rect: PageRect,
    original_size: f32,
    /// New text outside any field: the box grows as lines are added.
    grows: bool,
}

pub struct InlineFieldIvars {
    owner_ptr: Cell<usize>,
    pending_combo: Cell<Option<(PageIndex, u32)>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieInlineFieldDelegate"]
    #[ivars = InlineFieldIvars]
    pub struct InlineFieldDelegate;

    unsafe impl NSObjectProtocol for InlineFieldDelegate {}

    unsafe impl NSControlTextEditingDelegate for InlineFieldDelegate {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(
            &self,
            _control: &NSControl,
            _tv: &NSTextView,
            command: objc2::runtime::Sel,
        ) -> bool {
            let ptr = self.ivars().owner_ptr.get();
            if ptr == 0 {
                false
            } else {
                let view = unsafe { &*(ptr as *const OxiePdfView) };
                if command == sel!(insertTab:) {
                    view.commit_and_advance_inline(false, false);
                    true
                } else if command == sel!(insertBacktab:) {
                    view.commit_and_advance_inline(true, false);
                    true
                } else if command == sel!(insertNewline:)
                    || (command == sel!(moveDown:) && view.is_single_line_editor())
                {
                    view.commit_and_advance_inline(false, true);
                    true
                } else if command == sel!(moveUp:) && view.is_single_line_editor() {
                    view.commit_and_advance_inline(true, true);
                    true
                } else if command == sel!(cancelOperation:) {
                    view.cancel_inline_editor();
                    true
                } else {
                    false
                }
            }
        }
    }

    unsafe impl NSTextFieldDelegate for InlineFieldDelegate {}

    impl InlineFieldDelegate {
        #[unsafe(method(controlTextDidChange:))]
        fn inline_text_did_change(&self, _notif: &NSNotification) {
            let ptr = self.ivars().owner_ptr.get();
            if ptr != 0 {
                let view = unsafe { &*(ptr as *const OxiePdfView) };
                view.grow_inline_editor();
                view.reflow_inline_editor();
            }
        }
    }

    impl InlineFieldDelegate {
        #[unsafe(method(comboOptionPicked:))]
        fn combo_option_picked(&self, sender: &NSMenuItem) {
            let ptr = self.ivars().owner_ptr.get();
            let Some((page, annot_index)) = self.ivars().pending_combo.take() else {
                return;
            };
            if ptr == 0 {
                return;
            }
            let view = unsafe { &*(ptr as *const OxiePdfView) };
            if let Some(rc) = view.ivars().state.borrow().clone() {
                rc.borrow_mut().submit_command(DocumentCommand::SelectFormOption {
                    page,
                    annot_index,
                    option_index: sender.tag() as i32,
                });
            }
        }
    }
);

pub struct OxiePdfViewIvars {
    state: RefCell<Option<TabStateRc>>,
    metal_layer: RefCell<Option<Retained<CAMetalLayer>>>,
    on_state_change: RefCell<Option<Box<dyn Fn()>>>,
    on_open_url: RefCell<Option<OpenUrlCallback>>,
    on_understand: RefCell<Option<UnderstandCallback>>,
    on_commit_highlight: RefCell<Option<Box<dyn Fn()>>>,
    inline_box: RefCell<Option<Retained<NSView>>>,
    inline_dividers: RefCell<Vec<Retained<CALayer>>>,
    /// Committed text kept on screen until the page has been redrawn with it.
    ghosts: RefCell<Vec<Retained<NSView>>>,
    inline_field: RefCell<Option<Retained<NSTextField>>>,
    inline_delegate: RefCell<Option<Retained<InlineFieldDelegate>>>,
    active_editor: RefCell<Option<ActiveInlineEditor>>,
    is_dragging_selection: Cell<bool>,
    is_panning: Cell<bool>,
    /// The middle button is held down to move the page.
    middle_pan: Cell<bool>,
    last_pan_pt: Cell<ViewportPoint>,
    last_click_pt: Cell<ViewportPoint>,
    page_turner: Cell<PageTurner>,
    press_gen: Cell<u64>,
    press_origin: Cell<ViewportPoint>,
    press_moved: Cell<bool>,
    press_triggered_long: Cell<bool>,
    deep_click_fired: Cell<bool>,
    pending_understand: Cell<Option<(PageIndex, ViewportPoint, bool, LookupMode)>>,
    last_safe_top: Cell<f64>,
    placement: RefCell<Option<Placement>>,
    shapes: ShapeTool,
    fields: FieldTool,
    pen: PenTool,
    preview: HoverPreview,
    on_sign: Box<dyn Fn(objc2::runtime::Sel)>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxiePdfView"]
    #[ivars = OxiePdfViewIvars]
    pub struct OxiePdfView;

    impl OxiePdfView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(showFieldOptions))]
        fn field_options_due(&self) {
            self.show_field_options();
        }

        #[unsafe(method(formMarkTick:))]
        fn form_mark_tick(&self, _sender: Option<&NSMenuItem>) {
            self.apply_context_mark(Some(CheckStyle::Check));
        }

        #[unsafe(method(formMarkCross:))]
        fn form_mark_cross(&self, _sender: Option<&NSMenuItem>) {
            self.apply_context_mark(Some(CheckStyle::Cross));
        }

        #[unsafe(method(formMarkDot:))]
        fn form_mark_dot(&self, _sender: Option<&NSMenuItem>) {
            self.apply_context_mark(Some(CheckStyle::Dot));
        }

        #[unsafe(method(formClearMark:))]
        fn form_clear_mark(&self, _sender: Option<&NSMenuItem>) {
            self.apply_context_mark(None);
        }

        #[unsafe(method(copyTableCsv:))]
        fn copy_table_csv(&self, _sender: Option<&NSMenuItem>) {
            self.copy_table_at_last_click(oxie_core::TableFormat::Csv, "Copied table as CSV");
        }

        #[unsafe(method(copyTableTsv:))]
        fn copy_table_tsv(&self, _sender: Option<&NSMenuItem>) {
            self.copy_table_at_last_click(oxie_core::TableFormat::Tsv, "Copied table");
        }

        #[unsafe(method(copyTableMarkdown:))]
        fn copy_table_markdown(&self, _sender: Option<&NSMenuItem>) {
            self.copy_table_at_last_click(oxie_core::TableFormat::Markdown, "Copied table as Markdown");
        }

        #[unsafe(method(redactSelection:))]
        fn redact_selection(&self, _sender: Option<&NSMenuItem>) {
            let Some(rc) = self.ivars().state.borrow().clone() else {
                return;
            };
            let regions: Vec<oxie_core::RedactionRegion> = {
                let st = rc.borrow();
                let Some(sel) = st.selection else {
                    return;
                };
                let ((p_start, c_start), (p_end, c_end)) = sel.ordered();
                let mut out = Vec::new();
                for p in p_start.0..=p_end.0 {
                    let page = PageIndex::new(p);
                    let Some(text) = st.search_index.page_text(page) else {
                        continue;
                    };
                    let lo = if p == p_start.0 { c_start } else { 0 };
                    let hi = if p == p_end.0 {
                        c_end.min(text.chars.len())
                    } else {
                        text.chars.len()
                    };
                    if lo >= hi {
                        continue;
                    }
                    let rects: Vec<PageRect> = text.chars[lo..hi]
                        .iter()
                        .filter(|c| !c.ch.is_control() && c.rect.width > 0.0 && c.rect.height > 0.0)
                        .map(|c| c.rect)
                        .collect();
                    for rect in oxie_core::coalesce_line_rects(&rects) {
                        out.push(oxie_core::RedactionRegion { page, rect });
                    }
                }
                out
            };
            if regions.is_empty() {
                return;
            }
            let mtm = MainThreadMarker::from(self);
            let alert = objc2_app_kit::NSAlert::new(mtm);
            alert.setAlertStyle(objc2_app_kit::NSAlertStyle::Critical);
            alert.setMessageText(&NSString::from_str("Redact Selection?"));
            alert.setInformativeText(&NSString::from_str(
                "The selected text is blacked out and removed from the file. Saving makes this permanent. Until then you can undo it.",
            ));
            alert.addButtonWithTitle(&NSString::from_str("Redact"));
            alert.addButtonWithTitle(&NSString::from_str("Cancel"));
            if alert.runModal() == objc2_app_kit::NSAlertFirstButtonReturn
                && let Ok(mut st) = rc.try_borrow_mut()
            {
                st.selection = None;
                st.submit_command(DocumentCommand::RedactRegions { regions });
            }
        }

        #[unsafe(method(wantsLayer))]
        fn wants_layer(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method_id(makeBackingLayer))]
        fn make_backing_layer(&self) -> Retained<CALayer> {
            let layer = CAMetalLayer::new();
            layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
            layer.setFramebufferOnly(true);
            layer.setPresentsWithTransaction(false);
            if let Some(rc) = self.ivars().state.borrow().as_ref() {
                let st = rc.borrow();
                let g = st.shared.borrow();
                layer.setDevice(Some(g.renderer.device()));
            }
            *self.ivars().metal_layer.borrow_mut() = Some(layer.clone());
            Retained::into_super(layer)
        }

        #[unsafe(method(layout))]
        fn view_layout(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            let safe_top = self.safeAreaInsets().top;
            if (safe_top - self.ivars().last_safe_top.get()).abs() > 0.5 {
                self.ivars().last_safe_top.set(safe_top);
                self.notify_change();
            }
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, new_size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: new_size] };
            self.sync_drawable_size();
            self.render_now();
            self.notify_change();
            self.sharpen_soon();
        }

        #[unsafe(method(sharpen))]
        fn sharpen(&self) {
            if let Some(rc) = self.ivars().state.borrow().as_ref() {
                rc.borrow_mut().bump_and_request();
            }
            self.render_now();
        }

        /// Moved to a screen with finer or coarser pixels.
        #[unsafe(method(viewDidChangeBackingProperties))]
        fn did_change_backing(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidChangeBackingProperties] };
            let scale = self.window().map(|w| w.backingScaleFactor() as f32);
            let Some(rc) = self.ivars().state.borrow().clone() else {
                return;
            };
            if scale.is_none_or(|s| rc.borrow().viewport.backing_scale == s) {
                return;
            }
            self.sync_drawable_size();
            rc.borrow_mut().bump_and_request();
            self.render_now();
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            self.ivars().preview.close();
            self.clear_ghosts();
            let Some(rc) = self.ivars().state.borrow().clone() else {
                return;
            };
            let (dx, dy) = if event.hasPreciseScrollingDeltas() {
                (
                    event.scrollingDeltaX() as f32,
                    event.scrollingDeltaY() as f32,
                )
            } else {
                (
                    event.scrollingDeltaX() as f32 * 24.0,
                    event.scrollingDeltaY() as f32 * 24.0,
                )
            };
            {
                let mut st = rc.borrow_mut();
                let layout = st.layout.clone();
                let phase = if !event.momentumPhase().is_empty() {
                    ScrollPhase::Momentum
                } else if event.phase().contains(NSEventPhase::Began) {
                    ScrollPhase::Began
                } else if !event.phase().is_empty() {
                    ScrollPhase::Moving
                } else {
                    ScrollPhase::Wheel
                };
                let mut turner = self.ivars().page_turner.get();
                // Not the event's own time, which synthetic events leave at zero.
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0.0, |d| d.as_secs_f64());
                turner.scroll(&mut st.viewport, (-dx, -dy), phase, now, &layout);
                self.ivars().page_turner.set(turner);
                st.bump_and_request();
            }
            self.render_now();
            self.notify_change();
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify_with_event(&self, event: &NSEvent) {
            self.ivars().preview.close();
            self.clear_ghosts();
            let Some(rc) = self.ivars().state.borrow().clone() else {
                return;
            };
            let mag = event.magnification() as f32;
            let factor = (1.0 + mag).max(0.2);
            let loc = self.event_point(event);
            {
                let mut st = rc.borrow_mut();
                let layout = st.layout.clone();
                st.viewport.zoom_at_screen_point(factor, loc, &layout);
                st.bump_and_request();
            }
            self.render_now();
            self.notify_change();
        }

        /// Two fingers turning anywhere on the page turn the signature being placed.
        #[unsafe(method(rotateWithEvent:))]
        fn rotate_with_event(&self, event: &NSEvent) {
            let view = self.ivars().placement.borrow().as_ref().map(|p| p.view.clone());
            if let Some(view) = view {
                view.rotate_by(event);
            }
        }

        #[unsafe(method(smartMagnifyWithEvent:))]
        fn smart_magnify_with_event(&self, event: &NSEvent) {
            let Some(rc) = self.ivars().state.borrow().clone() else {
                return;
            };
            let loc = self.event_point(event);
            {
                let mut st = rc.borrow_mut();
                let layout = st.layout.clone();
                if st.viewport.zoom < 1.8 {
                    let factor = 2.0 / st.viewport.zoom.max(0.1);
                    st.viewport.zoom_at_screen_point(factor, loc, &layout);
                } else {
                    st.viewport.fit_width(&layout);
                }
                st.bump_and_request();
            }
            self.render_now();
            self.notify_change();
        }

        /// 3-finger trackpad tap / system Look Up gesture opens native Apple Look Up.
        #[unsafe(method(quickLookWithEvent:))]
        fn quick_look_with_event(&self, event: &NSEvent) {
            let loc = self.event_point(event);
            self.ivars().last_click_pt.set(loc);
            self.ivars().press_triggered_long.set(true);
            self.ivars().is_dragging_selection.set(false);
            self.ivars()
                .press_gen
                .set(self.ivars().press_gen.get().wrapping_add(1));
            self.trigger_understand_at(loc, false, LookupMode::NativeApple);
        }

        /// Force Touch deep click (stage 2) on MacBook trackpads opens native Apple Look Up.
        #[unsafe(method(pressureChangeWithEvent:))]
        fn pressure_change_with_event(&self, event: &NSEvent) {
            let stage = event.stage();
            if stage < 2 {
                self.ivars().deep_click_fired.set(false);
                return;
            }
            if !self.ivars().deep_click_fired.get() && !self.ivars().press_moved.get() {
                self.ivars().deep_click_fired.set(true);
                self.ivars().press_triggered_long.set(true);
                self.ivars().is_dragging_selection.set(false);
                self.ivars()
                    .press_gen
                    .set(self.ivars().press_gen.get().wrapping_add(1));
                let loc = self.event_point(event);
                self.ivars().last_click_pt.set(loc);
                self.trigger_understand_at(loc, false, LookupMode::NativeApple);
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {}

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().preview.close();
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let Some(rc) = self.ivars().state.borrow().clone() else {
                return;
            };
            let loc = self.event_point(event);
            self.preview_link_at(loc);
            let (ruler, hand, edit_tool, form_mode, over_link, over_text, hover_changed, over_cb, over_cell, stamp_moved) = {
                let mut st = rc.borrow_mut();
                let ruler = st.reading_ruler;
                if ruler {
                    st.cursor_y_screen = Some(loc.y);
                    st.needs_redraw = true;
                }
                let hand = st.hand_tool;
                let edit_tool = st.edit_tool;
                let form_mode = st.form_mode;
                let over_link = st.link_at_screen(loc).is_some();
                let page_hit = st.screen_to_page_point(loc);
                let include_flat = st.fills_flat();
                let new_hover_pt = if edit_tool == EditTool::FormFill { page_hit } else { None };
                let stamp_moved = form_mode.check_style().is_some() && new_hover_pt != st.hover_page_pt;
                st.hover_page_pt = new_hover_pt;
                if stamp_moved {
                    st.needs_redraw = true;
                }
                let hit_field = if !hand && (include_flat || edit_tool == EditTool::Browse) {
                    page_hit.and_then(|(page, ppt)| {
                        st.form_layouts
                            .get(&page)
                            .and_then(|fl| fl.hit_test(ppt, include_flat))
                            .map(|f| (page, f.id, f.kind.is_checkbox_like(), f.kind.is_text_editable()))
                    })
                } else {
                    None
                };
                let new_hover = hit_field.map(|(p, id, _, _)| (p, id));
                let hover_changed = new_hover != st.hovered_field;
                if hover_changed {
                    st.hovered_field = new_hover;
                    st.needs_redraw = true;
                }
                let over_cb = hit_field.is_some_and(|(_, _, cb, _)| cb);
                let over_cell = hit_field.is_some_and(|(_, _, _, ed)| ed);
                let over_text = if !hand && !over_link {
                    page_hit
                        .and_then(|(page, ppt)| {
                            st.search_index
                                .page_text(page)
                                .and_then(|t| t.char_index_at(ppt, 3.0))
                        })
                        .is_some()
                } else {
                    false
                };
                (ruler, hand, edit_tool, form_mode, over_link, over_text, hover_changed, over_cb, over_cell, stamp_moved)
            };

            let over_shape = {
                let (st, v) = (rc.borrow(), self.ivars());
                st.screen_to_page_point(loc).is_some_and(|(page, at)| match edit_tool {
                    EditTool::Shape => v.shapes.would_move(&st, page, at),
                    EditTool::Fields => v.fields.would_move(&st, page, at),
                    _ => false,
                })
            };
            let uses_buttons = matches!(edit_tool, EditTool::Browse | EditTool::FormFill);
            let over_link = over_link || (uses_buttons && rc.borrow().button_at(loc).is_some());
            if hand || over_shape {
                NSCursor::openHandCursor().set();
            } else if over_cb
                || (edit_tool == EditTool::FormFill && form_mode.check_style().is_some())
                || edit_tool == EditTool::Eraser
                || (over_link && !matches!(edit_tool, EditTool::Shape | EditTool::Fields))
            {
                NSCursor::pointingHandCursor().set();
            } else if over_cell || edit_tool == EditTool::Text || edit_tool.is_markup_selection() {
                NSCursor::IBeamCursor().set();
            } else if matches!(edit_tool, EditTool::Ink | EditTool::Shape | EditTool::Fields | EditTool::Sign) {
                NSCursor::crosshairCursor().set();
            } else if edit_tool == EditTool::FormFill || over_text {
                NSCursor::IBeamCursor().set();
            } else {
                NSCursor::arrowCursor().set();
            }
            if ruler || hover_changed || stamp_moved {
                self.render_now();
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.ivars().preview.close();
            let shown = self.ivars().state.borrow().as_ref().and_then(|rc| rc.borrow_mut().shown_areas.take());
            if shown.is_some() {
                self.render_now();
            }
            let was_editing = self.ivars().active_editor.borrow().is_some();
            self.commit_inline_editor(true);
            if self.ivars().placement.borrow().is_some() {
                // Clicking next to a signature puts it down. One to be certified waits for its button.
                self.settle_mark();
                return;
            }
            let Some(rc) = self.ivars().state.borrow().clone() else {
                return;
            };
            let loc = self.event_point(event);
            self.ivars().last_click_pt.set(loc);
            self.ivars().press_origin.set(loc);
            self.ivars().press_moved.set(false);
            self.ivars().press_triggered_long.set(false);
            self.ivars().deep_click_fired.set(false);
            self.ivars().pending_understand.set(None);

            let this_gen = self.ivars().press_gen.get().wrapping_add(1);
            self.ivars().press_gen.set(this_gen);

            if rc.borrow().hand_tool {
                self.ivars().is_panning.set(true);
                self.ivars().last_pan_pt.set(loc);
                NSCursor::closedHandCursor().set();
                return;
            }

            let (active_tool, form_mode) = {
                let st = rc.borrow();
                (st.edit_tool, st.form_mode)
            };
            let shift_down = event
                .modifierFlags()
                .contains(objc2_app_kit::NSEventModifierFlags::Shift);
            let clicked_page_pt = rc.borrow().screen_to_page_point(loc);
            if let Some((page, _)) = clicked_page_pt {
                let changed = {
                    let mut st = rc.borrow_mut();
                    let before = st.active_page();
                    let layout = st.layout.clone();
                    st.viewport.set_current_page(page, &layout);
                    st.active_page() != before
                };
                if changed {
                    self.notify_change();
                }
            }
            if matches!(active_tool, EditTool::FormFill | EditTool::Text | EditTool::Sign)
                && let Some((page, at)) = clicked_page_pt
            {
                if self.lift_signature_at(page, at) {
                    return;
                }
                if active_tool == EditTool::Sign {
                    self.sign_at(page, at);
                    return;
                }
            }
            if active_tool == EditTool::Fields {
                if let Some((page, at)) = clicked_page_pt {
                    self.ivars().fields.press(&mut rc.borrow_mut(), page, at);
                } else {
                    self.settle_field();
                }
                self.render_now();
                self.notify_change();
                if event.clickCount() == 2 && self.ivars().fields.picked().is_none() {
                    // Still held down by this click.
                    self.ivars().fields.release(&mut rc.borrow_mut());
                    self.show_field_options();
                }
                return;
            }
            if matches!(active_tool, EditTool::FormFill | EditTool::Browse) {
                let action = rc.borrow().button_at(loc).cloned();
                if let Some(action) = action {
                    self.run_button(&action);
                    return;
                }
            }
            // Interactive AcroForm fields work in Browse mode; FormFill also activates
            // detected flat checkboxes, radio buttons, ruled/borderless columns, and blank lines.
            if matches!(active_tool, EditTool::FormFill | EditTool::Browse) {
                let in_form_tool = active_tool == EditTool::FormFill;
                let include_flat = rc.borrow().fills_flat();
                let hit_opt = clicked_page_pt.and_then(|(page, ppt)| {
                    let st = rc.borrow();
                    st.form_layouts
                        .get(&page)
                        .and_then(|fl| fl.hit_test(ppt, include_flat))
                        .cloned()
                });
                if let Some(field) = hit_opt {
                    if in_form_tool
                        && let Some(style) = form_mode.check_style()
                        && matches!(field.source, FormFieldSource::DetectedFlat)
                        && field.kind.is_checkbox_like()
                    {
                        if shift_down {
                            tracing::info!("Clear checkmark on page {}", field.page.0 + 1);
                            rc.borrow_mut().submit_command(DocumentCommand::ClearCheckmark {
                                page: field.page,
                                rect: field.rect,
                            });
                        } else {
                            let color = rc.borrow().form_ink_color();
                            tracing::info!(
                                "Stamp {:?} inside box on page {}",
                                style,
                                field.page.0 + 1
                            );
                            rc.borrow_mut().submit_command(DocumentCommand::StampCheckmark {
                                page: field.page,
                                rect: field.rect,
                                style,
                                color,
                            });
                        }
                        return;
                    }
                    if in_form_tool && form_mode == FormFillMode::Text && field.kind.is_checkbox_like() {
                        // In explicit Text mode, let the user type even inside a small cell.
                        self.open_inline_editor_for(&field, false, false);
                        return;
                    }
                    if !in_form_tool || form_mode == FormFillMode::Auto || field.is_acro() || form_mode == FormFillMode::Text {
                        self.activate_form_field(&field, false);
                        return;
                    }
                }
                if active_tool == EditTool::FormFill
                    && let Some((page, ppt)) = clicked_page_pt
                {
                    if let Some(style) = form_mode.check_style() {
                        let color = rc.borrow().form_ink_color();
                        let rect = PageRect::new(ppt.x - 7.0, ppt.y - 7.0, 14.0, 14.0);
                        tracing::info!(
                            "Stamp freehand {:?} at ({:.1},{:.1}) on page {}",
                            style,
                            ppt.x,
                            ppt.y,
                            page.0 + 1
                        );
                        rc.borrow_mut().submit_command(DocumentCommand::StampCheckmark {
                            page,
                            rect,
                            style,
                            color,
                        });
                        return;
                    }
                    // No field here: edit the text under the pointer, or start a new entry.
                    self.type_at(page, ppt, was_editing);
                    return;
                }
            }
            if active_tool == EditTool::Ink {
                if let Some((page, ppt)) = clicked_page_pt {
                    self.ivars().pen.press(&rc.borrow(), self, page, ppt);
                }
                return;
            }
            if active_tool == EditTool::Shape {
                if let Some((page, at)) = clicked_page_pt {
                    let ghost = self.ivars().shapes.press(&mut rc.borrow_mut(), page, at);
                    self.keep_until_drawn(ghost);
                } else {
                    self.settle_shape();
                }
                self.render_now();
                self.notify_change();
                return;
            }
            if active_tool == EditTool::Text {
                if let Some((page, ppt)) = clicked_page_pt {
                    // On a blank, line up with it; anywhere else, type right there.
                    let field = {
                        let st = rc.borrow();
                        st.form_layouts
                            .get(&page)
                            .and_then(|fl| fl.hit_test(ppt, true))
                            .filter(|f| f.kind.is_text_editable())
                            .cloned()
                    };
                    match field {
                        Some(field) => self.activate_form_field(&field, false),
                        None => self.type_at(page, ppt, was_editing),
                    }
                }
                return;
            }
            if active_tool == EditTool::Eraser {
                if let Some((page, ppt)) = clicked_page_pt {
                    tracing::info!("Erase at ({:.1},{:.1}) on page {}", ppt.x, ppt.y, page.0 + 1);
                    rc.borrow_mut().submit_command(DocumentCommand::RemoveAnnotationAt {
                        page,
                        point: ppt,
                    });
                }
                return;
            }

            let inner = rc.borrow().inner_link_at(loc);
            if let Some(spot) = inner {
                rc.borrow_mut().follow(&spot);
                self.render_now();
                self.notify_change();
                return;
            }
            let link_target = rc.borrow().link_at_screen(loc);
            if let Some(LinkTarget::ExternalUri(uri)) = link_target {
                if let Some(url) = NSURL::URLWithString(&NSString::from_str(&uri)) {
                    NSWorkspace::sharedWorkspace().openURL(&url);
                }
                return;
            }

            let clicks = event.clickCount();
            let mut st = rc.borrow_mut();
            let page_hit = st.screen_to_page_point(loc);
            if let Some((page, ppt)) = page_hit {
                if clicks == 1 {
                    if !st.search_index.has_page(page) {
                        st.ensure_page_text_priority(page);
                    }
                    self.schedule_long_press(loc, this_gen);
                }
                if let Some(char_idx) = st
                    .search_index
                    .page_text(page)
                    .and_then(|t| t.char_index_at(ppt, 6.0))
                {
                    if clicks >= 3 {
                        let mut commit = false;
                        if let Some(text) = st.search_index.page_text(page) {
                            let (lo, hi) = text.block_range_at(char_idx);
                            st.selection = Some(TextSelection::from_span(page, lo, hi));
                            commit = st.highlight_mode;
                        }
                        self.ivars().is_dragging_selection.set(false);
                        if commit {
                            st.needs_redraw = true;
                            drop(st);
                            if let Some(cb) = self.ivars().on_commit_highlight.borrow().as_ref() {
                                cb();
                            }
                            return;
                        }
                    } else if clicks == 2 {
                        let mut commit = false;
                        if let Some(text) = st.search_index.page_text(page) {
                            let (lo, hi) = text.word_range_at(char_idx);
                            st.selection = Some(TextSelection::from_span(page, lo, hi));
                            commit = st.highlight_mode;
                        }
                        self.ivars().is_dragging_selection.set(false);
                        if commit {
                            st.needs_redraw = true;
                            drop(st);
                            if let Some(cb) = self.ivars().on_commit_highlight.borrow().as_ref() {
                                cb();
                            }
                            return;
                        }
                    } else {
                        st.selection = Some(TextSelection {
                            anchor_page: page,
                            anchor_char: char_idx,
                            focus_page: page,
                            focus_char: char_idx,
                        });
                        self.ivars().is_dragging_selection.set(true);
                    }
                } else {
                    st.selection = None;
                    self.ivars().is_dragging_selection.set(false);
                }
            } else {
                st.selection = None;
                self.ivars().is_dragging_selection.set(false);
            }
            st.needs_redraw = true;
            drop(st);
            self.render_now();
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let Some(rc) = self.ivars().state.borrow().clone() else {
                return;
            };
            let loc = self.event_point(event);
            let origin = self.ivars().press_origin.get();
            if (loc.x - origin.x).hypot(loc.y - origin.y) > DRAG_CANCEL_THRESHOLD_PT {
                self.ivars().press_moved.set(true);
                self.ivars()
                    .press_gen
                    .set(self.ivars().press_gen.get().wrapping_add(1));
            }

            if self.ivars().is_panning.get() {
                self.pan_to(loc);
                return;
            }

            if self.ivars().pen.is_drawing() {
                let st = rc.borrow();
                if let Some((page, to)) = st.screen_to_page_point(loc) {
                    self.ivars().pen.drag(&st, page, to);
                }
                return;
            }

            if self.ivars().shapes.is_dragging() {
                let even = event.modifierFlags().contains(objc2_app_kit::NSEventModifierFlags::Shift);
                {
                    let st = rc.borrow();
                    if let Some((page, to)) = st.screen_to_page_point(loc) {
                        self.ivars().shapes.drag(&st, page, to, even);
                    }
                }
                self.track_shape();
                return;
            }

            if self.ivars().fields.is_dragging() {
                let even = event.modifierFlags().contains(objc2_app_kit::NSEventModifierFlags::Shift);
                {
                    let st = rc.borrow();
                    if let Some((page, to)) = st.screen_to_page_point(loc) {
                        self.ivars().fields.drag(&st, page, to, even);
                    }
                }
                self.track_field();
                return;
            }

            if !self.ivars().is_dragging_selection.get() {
                return;
            }
            let mut st = rc.borrow_mut();
            if let Some(mut sel) = st.selection {
                let hit = st.screen_to_page_point(loc).or_else(|| {
                    let doc_pt = st.viewport.screen_to_doc(loc);
                    let page_layout = st.layout.page(sel.focus_page)?;
                    let disp_pt = oxie_core::PagePoint::new(
                        doc_pt.x - page_layout.rect.x,
                        doc_pt.y - page_layout.rect.y,
                    );
                    let orig = st.page_sizes.get(sel.focus_page.as_usize()).copied()?;
                    Some((
                        sel.focus_page,
                        oxie_core::unrotate_page_point(disp_pt, orig, st.rotation),
                    ))
                });
                if let Some((focus_page, ppt)) = hit
                    && let Some(idx) = st
                        .search_index
                        .page_text(focus_page)
                        .and_then(|t| t.nearest_char_index(ppt))
                {
                    sel.focus_page = focus_page;
                    sel.focus_char = idx;
                    st.selection = Some(sel);
                    st.needs_redraw = true;
                }
            }
            drop(st);
            self.render_now();
        }

        /// The middle button moves the page with any tool, like the hand does.
        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            if event.buttonNumber() != MIDDLE_BUTTON || self.ivars().state.borrow().is_none() {
                return;
            }
            self.ivars().preview.close();
            self.clear_ghosts();
            self.ivars().middle_pan.set(true);
            self.ivars().last_pan_pt.set(self.event_point(event));
            NSCursor::closedHandCursor().set();
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_mouse_dragged(&self, event: &NSEvent) {
            if self.ivars().middle_pan.get() {
                self.pan_to(self.event_point(event));
                NSCursor::closedHandCursor().set();
            }
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            if event.buttonNumber() == MIDDLE_BUTTON && self.ivars().middle_pan.replace(false) {
                // Back to the cursor for what is under it now.
                let _: () = unsafe { msg_send![self, mouseMoved: event] };
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let was_moved = self.ivars().press_moved.get();
            let was_long = self.ivars().press_triggered_long.get();
            self.ivars().deep_click_fired.set(false);
            self.ivars()
                .press_gen
                .set(self.ivars().press_gen.get().wrapping_add(1));
            self.ivars().is_dragging_selection.set(false);
            if self.ivars().is_panning.get() {
                self.ivars().is_panning.set(false);
                NSCursor::openHandCursor().set();
                return;
            }
            if let Some(rc) = self.ivars().state.borrow().clone() {
                if self.ivars().pen.is_drawing() {
                    let ghost = self.ivars().pen.release(&mut rc.borrow_mut());
                    self.ivars().ghosts.borrow_mut().extend(ghost);
                    self.render_now();
                    return;
                }
                if self.ivars().fields.is_dragging() {
                    self.ivars().fields.release(&mut rc.borrow_mut());
                    self.render_now();
                    self.notify_change();
                    return;
                }
                if self.ivars().shapes.is_dragging() {
                    self.ivars().shapes.release();
                    self.track_shape();
                    self.notify_change();
                    return;
                }
            }
            if was_moved && !was_long {
                let commit = self
                    .ivars()
                    .state
                    .borrow()
                    .as_ref()
                    .is_some_and(|rc| {
                        let st = rc.borrow();
                        st.highlight_mode && st.selection.is_some()
                    });
                if commit {
                    if let Some(cb) = self.ivars().on_commit_highlight.borrow().as_ref() {
                        cb();
                    }
                    return;
                }
            }
            // Clicking directly on an existing highlight opens its study note popover.
            if !was_moved && !was_long && event.clickCount() == 1 {
                let loc = self.event_point(event);
                // The press put down a one-character selection to drag from. A click selects nothing.
                if let Some(rc) = self.ivars().state.borrow().clone() {
                    rc.borrow_mut().selection = None;
                    self.render_now();
                }
                self.open_existing_highlight_at(loc);
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            self.ivars().preview.close();
            let Some(rc) = self.ivars().state.borrow().clone() else {
                return;
            };
            let code = event.keyCode();
            let shift = event
                .modifierFlags()
                .contains(objc2_app_kit::NSEventModifierFlags::Shift);
            if self.ivars().shapes.has_selection() && self.shape_key(code, shift) {
                return;
            }
            if self.ivars().fields.has_selection() && self.field_key(code, shift) {
                return;
            }
            let mut handled = true;
            {
                let mut st = rc.borrow_mut();
                let layout = st.layout.clone();
                let step = (st.viewport.viewport_height * 0.85).max(120.0);
                match code {
                    49 => {
                        st.viewport
                            .step_by(if shift { -step } else { step }, &layout);
                        st.bump_and_request();
                    }
                    125 => {
                        st.viewport.step_by(64.0, &layout);
                        st.bump_and_request();
                    }
                    126 => {
                        st.viewport.step_by(-64.0, &layout);
                        st.bump_and_request();
                    }
                    121 => {
                        st.viewport.step_by(step, &layout);
                        st.bump_and_request();
                    }
                    116 => {
                        st.viewport.step_by(-step, &layout);
                        st.bump_and_request();
                    }
                    115 => {
                        st.viewport.jump_to_page(PageIndex::new(0), &layout, true);
                        st.bump_and_request();
                    }
                    119 => {
                        let last = st.page_count().saturating_sub(1);
                        st.viewport
                            .jump_to_page(PageIndex::new(last), &layout, true);
                        st.bump_and_request();
                    }
                    4 => {
                        st.hand_tool = !st.hand_tool;
                        if st.hand_tool {
                            NSCursor::openHandCursor().set();
                        } else {
                            NSCursor::arrowCursor().set();
                        }
                    }
                    53 => {
                        st.selection = None;
                        st.highlight_mode = false;
                        st.edit_tool = EditTool::Browse;
                        st.hover_page_pt = None;
                        self.ivars().pen.cancel();
                        st.needs_redraw = true;
                        st.close_highlight_bar_requested = true;
                        st.needs_redraw = true;
                    }
                    18 if st.edit_tool == EditTool::FormFill => {
                        st.form_mode = FormFillMode::Auto;
                        st.needs_redraw = true;
                    }
                    19 if st.edit_tool == EditTool::FormFill => {
                        st.form_mode = FormFillMode::Tick;
                        st.needs_redraw = true;
                    }
                    20 if st.edit_tool == EditTool::FormFill => {
                        st.form_mode = FormFillMode::Cross;
                        st.needs_redraw = true;
                    }
                    21 if st.edit_tool == EditTool::FormFill => {
                        st.form_mode = FormFillMode::Dot;
                        st.needs_redraw = true;
                    }
                    23 if st.edit_tool == EditTool::FormFill => {
                        st.form_mode = FormFillMode::Text;
                        st.needs_redraw = true;
                    }
                    _ => handled = false,
                }
            }
            if handled {
                self.render_now();
                self.notify_change();
            } else {
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            let mtm = MainThreadMarker::from(self);
            let loc = self.event_point(event);
            self.ivars().last_click_pt.set(loc);

            self.ivars().state.borrow().clone().map(|rc| {
                let mut selected = rc.borrow().selected_clean_text();
                if selected.is_none() {
                    let mut st = rc.borrow_mut();
                    if let Some((page, ppt)) = st.screen_to_page_point(loc) {
                        if let Some(text) = st.search_index.page_text(page)
                            && let Some(char_idx) = text.char_index_at(ppt, 10.0)
                        {
                            let (lo, hi) = text.word_range_at(char_idx);
                            let word = text.clean_text(lo, hi);
                            if !word.is_empty() {
                                st.selection = Some(TextSelection::from_span(page, lo, hi));
                                st.needs_redraw = true;
                                selected = Some(word);
                            }
                        } else if !st.search_index.has_page(page) {
                            st.ensure_page_text_priority(page);
                        }
                    }
                }
                let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(""));

                let add_self = |title: &str, action| {
                    let item = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str(title),
                            Some(action),
                            &NSString::from_str(""),
                        )
                    };
                    unsafe { item.setTarget(Some(self)) };
                    menu.addItem(&item);
                };

                let add = |title: &str, action| {
                    let item = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str(title),
                            Some(action),
                            &NSString::from_str(""),
                        )
                    };
                    unsafe { item.setTarget(None) };
                    menu.addItem(&item);
                };

                let show_mark_menu = {
                    let st = rc.borrow();
                    let in_form = st.edit_tool == EditTool::FormFill;
                    let on_cb = st.screen_to_page_point(loc).is_some_and(|(page, ppt)| {
                        st.form_layouts
                            .get(&page)
                            .and_then(|fl| fl.hit_test(ppt, in_form))
                            .is_some_and(|f| f.kind.is_checkbox_like())
                    });
                    in_form || on_cb
                };
                if show_mark_menu {
                    add_self("Stamp Tick ✓", sel!(formMarkTick:));
                    add_self("Stamp Cross ✕", sel!(formMarkCross:));
                    add_self("Stamp Dot ●", sel!(formMarkDot:));
                    add_self("Clear Mark", sel!(formClearMark:));
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                }

                let on_table = {
                    let st = rc.borrow();
                    st.screen_to_page_point(loc).is_some_and(|(page, ppt)| {
                        st.form_layouts.get(&page).is_some_and(|fl| fl.table_at(ppt).is_some())
                    })
                };
                if on_table {
                    add_self("Copy Table", sel!(copyTableTsv:));
                    add_self("Copy Table as CSV", sel!(copyTableCsv:));
                    add_self("Copy Table as Markdown", sel!(copyTableMarkdown:));
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                }

                if let Some(ref txt) = selected {
                    let active_color = rc.borrow().active_highlight_color;
                    let short: String = txt.split_whitespace().take(3).collect::<Vec<_>>().join(" ");
                    let label = if short.chars().count() > 26 {
                        format!(
                            "Look Up \"{}…\"",
                            &short[..short.char_indices().nth(23).map_or(short.len(), |(i, _)| i)]
                        )
                    } else {
                        format!("Look Up \"{short}\"")
                    };
                    add(&label, sel!(lookupSelection:));
                    if crate::ask::may_work() {
                        add("Translate", sel!(translateSelection:));
                    }
                    let hl_label = format!("Highlight ({})", active_color.label());
                    add(&hl_label, sel!(quickHighlight:));

                    let color_menu_item = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str("Highlight Color"),
                            None,
                            &NSString::from_str(""),
                        )
                    };
                    let color_submenu = NSMenu::initWithTitle(
                        NSMenu::alloc(mtm),
                        &NSString::from_str("Highlight Color"),
                    );
                    for color in oxie_core::HighlightColor::ALL {
                        let mi = unsafe {
                            NSMenuItem::initWithTitle_action_keyEquivalent(
                                NSMenuItem::alloc(mtm),
                                &NSString::from_str(color.label()),
                                Some(sel!(highlightWithColor:)),
                                &NSString::from_str(""),
                            )
                        };
                        mi.setTag(color.to_u8() as isize);
                        let (r, g, b) = color.swatch_rgb();
                        if let Some(dot) = crate::glass::color_dot_image(r, g, b, 12.0) {
                            mi.setImage(Some(&dot));
                        }
                        if color == active_color {
                            mi.setState(1);
                        }
                        unsafe { mi.setTarget(None) };
                        color_submenu.addItem(&mi);
                    }
                    color_menu_item.setSubmenu(Some(&color_submenu));
                    menu.addItem(&color_menu_item);

                    add("Highlight & Add Note…", sel!(annotateSelection:));
                    add("Copy Clean Text", sel!(copySelection:));
                    add("Copy Exact Text", sel!(copyExactSelection:));
                    add("Copy with Citation", sel!(copyWithCitation:));
                    add("Search in Document", sel!(useSelectionForFind:));
                    add_self("Redact Selection…", sel!(redactSelection:));
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                }

                add("Toggle Bookmark", sel!(toggleBookmark:));
                add("Toggle Reading Ruler", sel!(toggleReadingRuler:));
                add("Toggle Hand Tool", sel!(toggleHandTool:));
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                add("Rotate View Right", sel!(rotateClockwise:));
                add("Rotate View Left", sel!(rotateCounterClockwise:));
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                add("Fit Width", sel!(fitWidth:));
                add("Fit Page", sel!(fitPage:));
                add("Document Info", sel!(showInspector:));
                menu
            })
        }
    }

    unsafe impl NSObjectProtocol for OxiePdfView {}

    unsafe impl NSDraggingDestination for OxiePdfView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, _sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            NSDragOperation::Copy
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let pb = sender.draggingPasteboard();
            let raw_str = unsafe { pb.stringForType(NSPasteboardTypeFileURL) };
            if let Some(s) = raw_str
                && let Some(url) = NSURL::URLWithString(&s)
                && let Some(path) = url.path()
                && let Some(cb) = self.ivars().on_open_url.borrow().as_ref()
            {
                cb(std::path::PathBuf::from(path.to_string()));
                true
            } else {
                false
            }
        }
    }
);

impl OxiePdfView {
    pub fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        state: TabStateRc,
        cb: PdfViewCallbacks,
    ) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(OxiePdfViewIvars {
            state: RefCell::new(Some(state)),
            metal_layer: RefCell::new(None),
            on_state_change: RefCell::new(Some(cb.on_state_change)),
            on_open_url: RefCell::new(Some(cb.on_open_url)),
            on_understand: RefCell::new(Some(cb.on_understand)),
            on_commit_highlight: RefCell::new(Some(cb.on_commit_highlight)),
            inline_box: RefCell::new(None),
            inline_dividers: RefCell::new(Vec::new()),
            ghosts: RefCell::new(Vec::new()),
            inline_field: RefCell::new(None),
            inline_delegate: RefCell::new(None),
            active_editor: RefCell::new(None),
            is_dragging_selection: Cell::new(false),
            is_panning: Cell::new(false),
            middle_pan: Cell::new(false),
            last_pan_pt: Cell::new(ViewportPoint::new(0.0, 0.0)),
            last_click_pt: Cell::new(ViewportPoint::new(120.0, 120.0)),
            page_turner: Cell::new(PageTurner::default()),
            press_gen: Cell::new(0),
            press_origin: Cell::new(ViewportPoint::new(0.0, 0.0)),
            press_moved: Cell::new(false),
            press_triggered_long: Cell::new(false),
            deep_click_fired: Cell::new(false),
            pending_understand: Cell::new(None),
            last_safe_top: Cell::new(-1.0),
            placement: RefCell::new(None),
            shapes: ShapeTool::default(),
            fields: FieldTool::default(),
            pen: PenTool::default(),
            preview: HoverPreview::default(),
            on_sign: cb.on_sign,
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        let pcfg = NSPressureConfiguration::initWithPressureBehavior(
            NSPressureConfiguration::alloc(),
            NSPressureBehavior::PrimaryDeepClick,
        );
        view.setPressureConfiguration(Some(&pcfg));
        let types = unsafe { NSArray::from_slice(&[NSPasteboardTypeFileURL]) };
        view.registerForDraggedTypes(&types);
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);

        let delegate: Retained<InlineFieldDelegate> = unsafe {
            let this = mtm.alloc().set_ivars(InlineFieldIvars {
                owner_ptr: Cell::new(0),
                pending_combo: Cell::new(None),
            });
            msg_send![super(this), init]
        };
        delegate
            .ivars()
            .owner_ptr
            .set(Retained::as_ptr(&view) as usize);

        let field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(120.0, 22.0)),
        );
        field.setBezeled(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        // The box matches the field on the page; the text field inside it is placed so
        // that typing appears where the saved text will be.
        let inline_box = NSView::initWithFrame(mtm.alloc(), field.frame());
        inline_box.setHidden(true);
        inline_box.setWantsLayer(true);
        if let Some(layer) = inline_box.layer() {
            layer.setMasksToBounds(true);
            let blue = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.38, 1.0, 0.95);
            layer.setBorderColor(Some(&blue.CGColor()));
        }
        unsafe {
            field.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        }
        inline_box.addSubview(&field);
        view.addSubview(&inline_box);
        *view.ivars().inline_box.borrow_mut() = Some(inline_box);
        *view.ivars().inline_field.borrow_mut() = Some(field);
        *view.ivars().inline_delegate.borrow_mut() = Some(delegate);

        view.sync_drawable_size();
        view
    }

    fn copy_table_at_last_click(&self, format: oxie_core::TableFormat, flash: &str) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let loc = self.ivars().last_click_pt.get();
        let formatted = {
            let st = rc.borrow();
            let Some((page, ppt)) = st.screen_to_page_point(loc) else {
                return;
            };
            let Some(fl) = st.form_layouts.get(&page) else {
                return;
            };
            fl.table_at(ppt).map(|table| oxie_core::format_table(table, format))
        };
        if let Some(text) = formatted {
            write_pasteboard(&text);
            if let Ok(mut st) = rc.try_borrow_mut() {
                st.status_flash = Some(flash.to_string());
                st.status_dirty = true;
            }
            if let Some(cb) = self.ivars().on_state_change.borrow().as_ref() {
                cb();
            }
        }
    }

    fn apply_context_mark(&self, style: Option<CheckStyle>) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let loc = self.ivars().last_click_pt.get();
        let target = {
            let st = rc.borrow();
            let include_flat = st.edit_tool == EditTool::FormFill;
            st.screen_to_page_point(loc).map(|(page, ppt)| {
                let rect = st
                    .form_layouts
                    .get(&page)
                    .and_then(|fl| fl.hit_test(ppt, include_flat))
                    .filter(|f| f.kind.is_checkbox_like())
                    .map_or_else(
                        || PageRect::new(ppt.x - 7.0, ppt.y - 7.0, 14.0, 14.0),
                        |f| f.rect,
                    );
                (page, rect, st.form_ink_color())
            })
        };
        if let Some((page, rect, color)) = target {
            match style {
                Some(s) => rc.borrow_mut().submit_command(DocumentCommand::StampCheckmark {
                    page,
                    rect,
                    style: s,
                    color,
                }),
                None => rc.borrow_mut().submit_command(DocumentCommand::ClearCheckmark {
                    page,
                    rect,
                }),
            }
        }
    }

    fn activate_form_field(&self, field: &FormField, select_all: bool) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        match (&field.source, &field.kind) {
            (FormFieldSource::AcroWidget { annot_index }, FormFieldKind::CheckBox { .. })
            | (FormFieldSource::AcroWidget { annot_index }, FormFieldKind::RadioButton { .. }) => {
                NSHapticFeedbackManager::defaultPerformer()
                    .performFeedbackPattern_performanceTime(
                        NSHapticFeedbackPattern::Alignment,
                        NSHapticFeedbackPerformanceTime::Now,
                    );
                rc.borrow_mut().submit_command(DocumentCommand::ToggleFormCheckbox {
                    page: field.page,
                    annot_index: *annot_index,
                });
            }
            (FormFieldSource::DetectedFlat, FormFieldKind::CheckBox { checked }) => {
                NSHapticFeedbackManager::defaultPerformer()
                    .performFeedbackPattern_performanceTime(
                        NSHapticFeedbackPattern::Alignment,
                        NSHapticFeedbackPerformanceTime::Now,
                    );
                if *checked {
                    rc.borrow_mut().submit_command(DocumentCommand::ClearCheckmark {
                        page: field.page,
                        rect: field.rect,
                    });
                } else {
                    let color = rc.borrow().form_ink_color();
                    rc.borrow_mut().submit_command(DocumentCommand::StampCheckmark {
                        page: field.page,
                        rect: field.rect,
                        style: CheckStyle::Check,
                        color,
                    });
                }
            }
            (FormFieldSource::DetectedFlat, FormFieldKind::RadioButton { checked }) => {
                NSHapticFeedbackManager::defaultPerformer()
                    .performFeedbackPattern_performanceTime(
                        NSHapticFeedbackPattern::Alignment,
                        NSHapticFeedbackPerformanceTime::Now,
                    );
                if *checked {
                    rc.borrow_mut().submit_command(DocumentCommand::ClearCheckmark {
                        page: field.page,
                        rect: field.rect,
                    });
                } else {
                    let color = rc.borrow().form_ink_color();
                    rc.borrow_mut().submit_command(DocumentCommand::StampCheckmark {
                        page: field.page,
                        rect: field.rect,
                        style: CheckStyle::Dot,
                        color,
                    });
                }
            }
            (
                FormFieldSource::AcroWidget { annot_index },
                FormFieldKind::ComboBox { options, selected, .. },
            )
            | (
                FormFieldSource::AcroWidget { annot_index },
                FormFieldKind::ListBox { options, selected },
            ) => {
                let Some(delegate) = self.ivars().inline_delegate.borrow().clone() else {
                    return;
                };
                delegate
                    .ivars()
                    .pending_combo
                    .set(Some((field.page, *annot_index)));
                let mtm = MainThreadMarker::from(self);
                let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Options"));
                for (i, label) in options.iter().enumerate() {
                    let mi = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(mtm),
                            &NSString::from_str(label),
                            Some(sel!(comboOptionPicked:)),
                            &NSString::from_str(""),
                        )
                    };
                    mi.setTag(i as isize);
                    if *selected == Some(i) {
                        mi.setState(1);
                    }
                    unsafe { mi.setTarget(Some(&delegate)) };
                    menu.addItem(&mi);
                }
                let pt = rc
                    .borrow()
                    .page_rect_to_screen(field.page, field.rect)
                    .map(|r| NSPoint::new(r[0] as f64, (r[1] + r[3]) as f64))
                    .unwrap_or(NSPoint::new(120.0, 120.0));
                menu.popUpMenuPositioningItem_atLocation_inView(None, pt, Some(self));
            }
            (_, kind) if kind.is_text_editable() => {
                let clear_existing = matches!(field.source, FormFieldSource::DetectedFlat)
                    && !kind.current_text().is_empty();
                self.open_inline_editor_for(field, clear_existing, select_all);
            }
            _ => {}
        }
    }

    /// Edit the text under the pointer, or start a new entry there.
    fn type_at(&self, page: PageIndex, pt: PagePoint, was_editing: bool) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let entry = {
            let st = rc.borrow();
            let Some(size) = st.page_sizes.get(page.as_usize()).copied() else {
                return;
            };
            let text = st.search_index.page_text(page);
            let mut entry = st.form_layouts.get(&page).map_or_else(
                || PageFormLayout::empty(page).entry_at(pt, text, size),
                |fl| fl.entry_at(pt, text, size),
            );
            if st.edit_tool == EditTool::Text && entry.kind.current_text().is_empty() {
                let size = st.text_size_pt;
                entry.font_size_pt = size;
                entry.rect.height = free_text_height("", entry.rect.width, size);
                entry.rect.y = (pt.y - FREE_LINE_CENTER * size).max(0.0);
            }
            entry
        };
        let has_text = !entry.kind.current_text().is_empty();
        // A click on empty paper while typing just finishes that edit.
        if has_text || !was_editing {
            self.open_inline_editor_for(&entry, has_text, false);
        }
    }

    /// Size of the text being edited, when the Text tool can change it.
    pub fn inline_text_size(&self) -> Option<f32> {
        self.ivars()
            .active_editor
            .borrow()
            .as_ref()
            .filter(|e| e.comb_rects.is_none() && matches!(e.source, FormFieldSource::DetectedFlat))
            .map(|e| e.font_size_pt)
    }

    /// Change the size of the text being edited, keeping its baseline.
    pub fn set_inline_text_size(&self, size: f32) {
        if self.inline_text_size().is_none() {
            return;
        }
        let text = self.inline_text();
        if let Some(e) = self.ivars().active_editor.borrow_mut().as_mut() {
            let fitted = fit_text(&text, e.rect.width, e.rect.height, e.font_size_pt);
            let line = if e.grows { text.as_str() } else { "" };
            e.rect = resize_free_rect(e.rect, fitted.first_line_center, fitted.size, size, line);
            e.font_size_pt = size;
        }
        self.track_inline_editor();
        self.reflow_inline_editor();
    }

    /// The text in the inline editor, including what is being typed.
    fn inline_text(&self) -> String {
        let Some(tf) = self.ivars().inline_field.borrow().clone() else {
            return String::new();
        };
        tf.currentEditor()
            .map_or_else(|| tf.stringValue(), |e| e.string())
            .to_string()
    }

    /// Give a growing entry room for all of its lines.
    fn grow_inline_editor(&self) {
        let text = self.inline_text();
        let changed = self.ivars().active_editor.borrow_mut().as_mut().is_some_and(|e| {
            let h = free_text_height(&text, e.rect.width, e.font_size_pt);
            let changed = e.grows && (h - e.rect.height).abs() > 0.1;
            if changed {
                e.rect.height = h;
            }
            changed
        });
        if changed {
            self.track_inline_editor();
        }
    }

    fn open_inline_editor_for(&self, field: &FormField, clear_existing: bool, select_all: bool) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let (Some(tf), Some(inline_box)) = (
            self.ivars().inline_field.borrow().clone(),
            self.ivars().inline_box.borrow().clone(),
        ) else {
            return;
        };
        let is_new_entry = field.id == u32::MAX;
        let uses_text_tool = rc.borrow().edit_tool == EditTool::Text;
        let (screen_rect, theme) = {
            let mut st = rc.borrow_mut();
            st.active_inline_field = (!is_new_entry).then_some((field.page, field.id));
            st.needs_redraw = true;
            let sr = st
                .page_rect_to_screen(field.page, field.rect)
                .map(screen_arr_to_rect);
            (sr, st.viewport.theme)
        };
        let Some(frame) = screen_rect else {
            return;
        };
        let current = field.kind.current_text().to_string();
        let comb_rects = match &field.kind {
            FormFieldKind::CombField { cell_rects, .. } => Some(cell_rects.clone()),
            _ => None,
        };

        // Match the page rather than the system appearance: in macOS dark mode the
        // default colors would put a black box on white paper.
        let paper = theme.apply([1.0, 1.0, 1.0]);
        let appearance_name = unsafe {
            if paper[0] < 0.5 {
                NSAppearanceNameDarkAqua
            } else {
                NSAppearanceNameAqua
            }
        };
        inline_box.setAppearance(NSAppearance::appearanceNamed(appearance_name).as_deref());
        inline_box.setFrame(frame);
        if let Some(layer) = inline_box.layer() {
            // The page's own field outline is hidden behind an opaque box.
            let needs_border = is_new_entry || !current.is_empty();
            layer.setBorderWidth(if needs_border { 1.5 } else { 0.0 });
            // Only cover the page when there is old text to hide.
            let alpha = if current.is_empty() { 0.0 } else { 1.0 };
            layer.setBackgroundColor(Some(&srgb(paper, alpha).CGColor()));
        }

        tf.setStringValue(&NSString::from_str(&current));
        *self.ivars().active_editor.borrow_mut() = Some(ActiveInlineEditor {
            page: field.page,
            rect: field.rect,
            comb_rects,
            source: field.source,
            original_text: current.clone(),
            font_size_pt: field.font_size_pt,
            clear_existing,
            original_rect: field.rect,
            original_size: field.font_size_pt,
            grows: is_new_entry && current.is_empty() && uses_text_tool,
        });
        self.layout_dividers();
        inline_box.setHidden(false);
        if let Some(win) = self.window() {
            let _ = win.makeFirstResponder(Some(&tf));
        }
        self.reflow_inline_editor();
        // Clicking puts the caret after the text; tabbing in selects it for replacement.
        if !select_all && let Some(editor) = tf.currentEditor() {
            editor.setSelectedRange(NSRange::new(current.encode_utf16().count(), 0));
        }
        self.render_now();
    }

    /// Size and place the inline text exactly as it will be written to the page.
    fn reflow_inline_editor(&self) {
        let Some(editor) = self.ivars().active_editor.borrow().clone() else {
            return;
        };
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let (Some(tf), Some(inline_box)) = (
            self.ivars().inline_field.borrow().clone(),
            self.ivars().inline_box.borrow().clone(),
        ) else {
            return;
        };
        let Ok((zoom, ink)) = rc.try_borrow().map(|st| {
            let [r, g, b, _] = st.form_ink_color();
            let ink = [r, g, b].map(|c| c as f32 / 255.0);
            (st.viewport.zoom, st.viewport.theme.apply(ink))
        }) else {
            return;
        };
        let text_view = tf
            .currentEditor()
            .and_then(|e| e.downcast::<NSTextView>().ok());
        // Leave an input method's uncommitted text alone.
        if let Some(tv) = &text_view {
            let composing: bool = unsafe { msg_send![&**tv, hasMarkedText] };
            if composing {
                return;
            }
        }

        let box_size = inline_box.frame().size;
        let (w, h) = (box_size.width as f32 / zoom, box_size.height as f32 / zoom);
        let text = text_view
            .as_ref()
            .map_or_else(|| tf.stringValue(), |tv| tv.string())
            .to_string();

        let (size, center, line_count, slot_w) = if let Some(cells) = &editor.comb_rects {
            let fitted: String = comb_characters(&text, cells.len()).into_iter().collect();
            // Trailing spaces are still being typed: they skip slots.
            if fitted != text.trim_end() || text.chars().count() > cells.len() {
                match &text_view {
                    Some(tv) => tv.setString(&NSString::from_str(&fitted)),
                    None => tf.setStringValue(&NSString::from_str(&fitted)),
                }
            }
            let slot_w = w / cells.len() as f32;
            (comb_font_size(editor.font_size_pt, slot_w, h), h * 0.5, 1, Some(slot_w))
        } else {
            let fitted = fit_text(&text, w, h, editor.font_size_pt);
            (fitted.size, fitted.first_line_center, fitted.lines.len(), None)
        };

        let font_px = (size * zoom) as f64;
        let font = if slot_w.is_some() {
            NSFont::monospacedSystemFontOfSize_weight(font_px, 0.0)
        } else {
            NSFont::fontWithName_size(&NSString::from_str("Helvetica"), font_px)
                .unwrap_or_else(|| NSFont::systemFontOfSize(font_px))
        };
        let zoom = zoom as f64;
        // NSTextField pads its text by this much on each side.
        let pad = 2.0;
        let (x, kern) = match slot_w {
            Some(slot_w) => {
                let slot = slot_w as f64 * zoom;
                let advance = font.maximumAdvancement().width;
                ((slot - advance) * 0.5 - pad, slot - advance)
            }
            None => (FILL_INSET_PT as f64 * zoom - pad, 0.0),
        };
        let line_h = (font.ascender() - font.descender() + font.leading()).ceil();
        let baseline = (center + BASELINE_DROP * size) as f64 * zoom;
        // A wrapping text field also pads its first line.
        let top_pad = if line_count > 1 { 3.0 } else { 0.0 };
        let top = baseline - font.ascender() - top_pad;
        let height = line_h * line_count as f64 + 4.0;
        // Extra width in combs keeps the last character's spacing from scrolling the text.
        let width = box_size.width - x + if slot_w.is_some() { box_size.width } else { 0.0 };

        let color = srgb(ink, 1.0);
        tf.setFont(Some(&font));
        tf.setTextColor(Some(&color));
        let single_line = line_count == 1 && h < size * 2.2;
        tf.setUsesSingleLineMode(single_line || slot_w.is_some());
        tf.setFrame(NSRect::new(
            NSPoint::new(x, box_size.height - top - height),
            NSSize::new(width.max(8.0), height),
        ));

        if let Some(tv) = text_view {
            let kern = NSNumber::new_f64(kern);
            let attrs = unsafe {
                NSDictionary::<NSAttributedStringKey, AnyObject>::from_slices(
                    &[
                        NSFontAttributeName,
                        NSForegroundColorAttributeName,
                        NSKernAttributeName,
                    ],
                    &[
                        &*font as &AnyObject,
                        &*color as &AnyObject,
                        &*kern as &AnyObject,
                    ],
                )
            };
            let len = tv.string().length();
            unsafe {
                let storage: Option<Retained<AnyObject>> = msg_send![&*tv, textStorage];
                if let Some(storage) = storage {
                    let _: () = msg_send![
                        &*storage,
                        setAttributes: &*attrs,
                        range: NSRange::new(0, len)
                    ];
                }
                let _: () = msg_send![&*tv, setTypingAttributes: &*attrs];
                let _: () = msg_send![&*tv, setInsertionPointColor: &*color];
            }
        }
    }

    /// Slot dividers for a comb whose printed ones are hidden behind the editor.
    fn layout_dividers(&self) {
        let mut lines = self.ivars().inline_dividers.borrow_mut();
        for line in lines.drain(..) {
            line.removeFromSuperlayer();
        }
        let editor = self.ivars().active_editor.borrow().clone();
        let (Some(editor), Some(rc), Some(inline_box)) = (
            editor,
            self.ivars().state.borrow().clone(),
            self.ivars().inline_box.borrow().clone(),
        ) else {
            return;
        };
        let (Some(cells), Some(layer)) = (&editor.comb_rects, inline_box.layer()) else {
            return;
        };
        if editor.original_text.is_empty() {
            return;
        }
        let ink = srgb(rc.borrow().viewport.theme.apply([0.0, 0.0, 0.0]), 0.8);
        let size = inline_box.frame().size;
        for cell in &cells[1..] {
            let x = (cell.x - editor.rect.x) / editor.rect.width;
            let line = CALayer::new();
            line.setBackgroundColor(Some(&ink.CGColor()));
            line.setFrame(NSRect::new(
                NSPoint::new(x as f64 * size.width, 0.0),
                NSSize::new(1.0, size.height),
            ));
            layer.addSublayer(&line);
            lines.push(line);
        }
    }

    /// Keep the editor on its field while the page scrolls or zooms beneath it.
    fn track_inline_editor(&self) {
        let Some(editor) = self.ivars().active_editor.borrow().clone() else {
            return;
        };
        let (Some(rc), Some(inline_box)) = (
            self.ivars().state.borrow().clone(),
            self.ivars().inline_box.borrow().clone(),
        ) else {
            return;
        };
        if !rc.borrow().shows_page(editor.page) {
            // The page was turned away from: keep what was typed.
            self.commit_inline_editor(true);
            self.clear_ghosts();
            return;
        }
        let Some(frame) = rc
            .borrow()
            .page_rect_to_screen(editor.page, editor.rect)
            .map(screen_arr_to_rect)
        else {
            return;
        };
        let old = inline_box.frame();
        if old == frame {
            return;
        }
        inline_box.setFrame(frame);
        if old.size != frame.size {
            self.layout_dividers();
            self.reflow_inline_editor();
        }
    }

    fn is_single_line_editor(&self) -> bool {
        self.ivars()
            .inline_field
            .borrow()
            .as_ref()
            .is_some_and(|tf| tf.usesSingleLineMode())
    }

    /// Leave a copy of the text just committed in place. Without it the text would
    /// blink out until the page is redrawn.
    fn leave_ghost(&self, is_comb: bool) {
        let (Some(inline_box), Some(tf)) = (
            self.ivars().inline_box.borrow().clone(),
            self.ivars().inline_field.borrow().clone(),
        ) else {
            return;
        };
        let mtm = MainThreadMarker::from(self);
        let ghost = NSView::initWithFrame(mtm.alloc(), inline_box.frame());
        ghost.setWantsLayer(true);
        if let (Some(layer), Some(src)) = (ghost.layer(), inline_box.layer()) {
            layer.setMasksToBounds(true);
            layer.setBackgroundColor(src.backgroundColor().as_deref());
        }
        ghost.setAppearance(inline_box.appearance().as_deref());
        let single_line = tf.usesSingleLineMode();
        let text = tf.stringValue();
        let label = if single_line {
            NSTextField::labelWithString(&text, mtm)
        } else {
            NSTextField::wrappingLabelWithString(&text, mtm)
        };
        label.setSelectable(false);
        label.setFont(tf.font().as_deref());
        label.setTextColor(tf.textColor().as_deref());
        // Comb slots also need the editor's letter spacing.
        if is_comb
            && let Some(tv) = tf.currentEditor().and_then(|e| e.downcast::<NSTextView>().ok())
        {
            let storage: Option<Retained<NSAttributedString>> =
                unsafe { msg_send![&*tv, textStorage] };
            if let Some(text) = storage {
                label.setAttributedStringValue(&NSAttributedString::initWithAttributedString(
                    NSAttributedString::alloc(),
                    &text,
                ));
            }
        }
        label.setUsesSingleLineMode(single_line);
        label.setFrame(tf.frame());
        ghost.addSubview(&label);
        self.addSubview(&ghost);
        self.ivars().ghosts.borrow_mut().push(ghost);
    }

    fn clear_ghosts(&self) {
        for ghost in self.ivars().ghosts.borrow_mut().drain(..) {
            ghost.removeFromSuperview();
        }
    }

    fn hide_inline_editor(&self) {
        if let Some(inline_box) = self.ivars().inline_box.borrow().as_ref() {
            inline_box.setHidden(true);
        }
    }

    pub fn commit_inline_editor(&self, focus_pdf: bool) {
        let Some(editor) = self.ivars().active_editor.borrow_mut().take() else {
            return;
        };
        let Some(tf) = self.ivars().inline_field.borrow().clone() else {
            return;
        };
        let new_val = tf.stringValue().to_string();
        let resized = !new_val.trim().is_empty()
            && !editor.original_text.is_empty()
            && (editor.font_size_pt - editor.original_size).abs() > 0.05;
        let changed = resized || new_val.trim_end() != editor.original_text.trim_end();
        if changed {
            self.leave_ghost(editor.comb_rects.is_some());
        }
        self.hide_inline_editor();
        if let Some(rc) = self.ivars().state.borrow().clone()
            && let Ok(mut st) = rc.try_borrow_mut()
        {
            st.active_inline_field = None;
            st.needs_redraw = true;
            if changed {
                st.note_field_filled(editor.page, editor.original_rect, new_val.trim_end());
                match editor.source {
                    FormFieldSource::AcroWidget { annot_index } => {
                        tracing::info!(
                            "Commit AcroForm text on page {} annot {}",
                            editor.page.0 + 1,
                            annot_index
                        );
                        st.submit_command(DocumentCommand::SetFormTextValue {
                            page: editor.page,
                            annot_index,
                            value: new_val,
                        });
                    }
                    FormFieldSource::DetectedFlat => {
                        let color = st.form_ink_color();
                        if let Some(cell_rects) = editor.comb_rects {
                            tracing::info!(
                                "Commit comb field ({} slots) on page {}",
                                cell_rects.len(),
                                editor.page.0 + 1
                            );
                            st.submit_command(DocumentCommand::EditCombText {
                                page: editor.page,
                                cell_rects,
                                new_text: new_val,
                                font_size_pt: editor.font_size_pt,
                                color,
                                clear_existing: editor.clear_existing,
                            });
                        } else {
                            tracing::info!(
                                "Commit flat cell edit on page {} (clear_existing={})",
                                editor.page.0 + 1,
                                editor.clear_existing
                            );
                            st.submit_command(DocumentCommand::EditCellText {
                                page: editor.page,
                                rect: editor.rect,
                                new_text: new_val,
                                font_size_pt: editor.font_size_pt,
                                color,
                                clear_existing: editor.clear_existing,
                                clear_rect: Some(editor.original_rect),
                            });
                        }
                    }
                }
            }
        }
        if focus_pdf && let Some(win) = self.window() {
            let _ = win.makeFirstResponder(Some(self));
        }
        self.render_now();
    }

    fn commit_and_advance_inline(&self, backwards: bool, same_column: bool) {
        let next_field = {
            let ed_opt = self.ivars().active_editor.borrow().clone();
            let rc_opt = self.ivars().state.borrow().clone();
            if let (Some(ed), Some(rc)) = (ed_opt, rc_opt) {
                let st = rc.borrow();
                let include_flat = st.fills_flat();
                st.form_layouts.get(&ed.page).and_then(|fl| {
                    let fid = fl.field_at_rect(ed.original_rect)?.id;
                    let below = same_column
                        .then(|| fl.next_in_same_column(fid, backwards, include_flat))
                        .flatten();
                    let on_page = below.or_else(|| {
                        fl.next_field(fid, backwards, include_flat)
                            .filter(|f| (f.id < fid) == backwards)
                    });
                    // Past the last field, carry on to the neighbouring page.
                    let step = if backwards { -1 } else { 1 };
                    on_page
                        .or_else(|| {
                            let page = PageIndex::new(ed.page.0.checked_add_signed(step)?);
                            st.form_layouts
                                .get(&page)?
                                .edge_text_field(backwards, st.fills_flat())
                        })
                        .cloned()
                })
            } else {
                None
            }
        };
        self.commit_inline_editor(next_field.is_none());
        if let Some(next) = next_field {
            if let Some(rc) = self.ivars().state.borrow().clone() {
                rc.borrow_mut().scroll_field_into_view(next.page, next.rect);
            }
            self.activate_form_field(&next, true);
        }
    }

    pub fn cancel_inline_editor(&self) {
        let _ = self.ivars().active_editor.borrow_mut().take();
        self.hide_inline_editor();
        if let Some(rc) = self.ivars().state.borrow().clone() {
            let mut st = rc.borrow_mut();
            st.active_inline_field = None;
            st.needs_redraw = true;
        }
        if let Some(win) = self.window() {
            let _ = win.makeFirstResponder(Some(self));
        }
        self.render_now();
    }

    /// Show where the link at `loc` leads, once the pointer has rested on it.
    fn preview_link_at(&self, loc: ViewportPoint) {
        let Some(rc) = self.ivars().state.borrow().clone() else { return };
        let spot = {
            let st = rc.borrow();
            if st.edit_tool == EditTool::Browse { st.inner_link_at(loc) } else { None }
        };
        let Some(visit) = self.ivars().preview.point_at(spot) else { return };
        let Ok(when) = DispatchTime::try_from(Duration::from_millis(REST_MS)) else { return };
        let view: usize = Retained::into_raw(self.retain()) as usize;
        let _ = DispatchQueue::main().after(when, move || {
            // SAFETY: This takes back what was retained above, on the same thread.
            let Some(view) = (unsafe { Retained::from_raw(view as *mut Self) }) else { return };
            let (Some(spot), Some(rc)) = (view.ivars().preview.visited(visit), view.ivars().state.borrow().clone())
            else {
                return;
            };
            let backing_scale = view.window().map_or(2.0, |w| w.backingScaleFactor()) as f32;
            let st = rc.borrow();
            st.scheduler.submit(oxie_cache::SchedulerRequest::RenderPreview {
                doc_id: st.doc_id,
                spot,
                visit,
                backing_scale,
            });
        });
    }

    /// Show the preview that has been drawn, if the pointer is still on its link.
    pub fn show_preview(&self) {
        let Some(rc) = self.ivars().state.borrow().clone() else { return };
        let Some((visit, image, size)) = rc.borrow_mut().preview.take() else { return };
        let Some(spot) = self.ivars().preview.visited(visit) else { return };
        let Some(at) = rc.borrow().page_rect_to_screen(spot.page, spot.rect) else { return };
        self.ivars().preview.show(MainThreadMarker::from(self), self, screen_arr_to_rect(at), &image, size);
    }

    fn schedule_long_press(&self, target_loc: ViewportPoint, this_gen: u64) {
        let view_ptr = self as *const Self as usize;
        if let Ok(when) = DispatchTime::try_from(Duration::from_millis(LONG_PRESS_MS)) {
            let _ = DispatchQueue::main().after(when, move || {
                // SAFETY: Main-queue timer checks view generation; cancelled on mouseUp/drag/deep-click.
                let v = unsafe { &*(view_ptr as *const Self) };
                if v.ivars().press_gen.get() == this_gen && !v.ivars().press_moved.get() {
                    v.ivars().press_triggered_long.set(true);
                    v.ivars().is_dragging_selection.set(false);
                    NSHapticFeedbackManager::defaultPerformer()
                        .performFeedbackPattern_performanceTime(
                            NSHapticFeedbackPattern::Alignment,
                            NSHapticFeedbackPerformanceTime::Now,
                        );
                    v.trigger_understand_at(target_loc, false, LookupMode::NativeApple);
                }
            });
        }
    }

    pub fn fulfill_pending_understand(&self, ready_pages: &[PageIndex]) {
        if let Some((page, loc, pref, mode)) = self.ivars().pending_understand.get()
            && ready_pages.contains(&page)
        {
            self.ivars().pending_understand.set(None);
            self.trigger_understand_at(loc, pref, mode);
        }
    }

    fn live_or_last_point(&self) -> ViewportPoint {
        let pt = self
            .window()
            .map(|w| {
                let p = self.convertPoint_fromView(w.mouseLocationOutsideOfEventStream(), None);
                ViewportPoint::new(p.x as f32, p.y as f32)
            })
            .filter(|p| {
                let b = self.bounds();
                p.x >= b.origin.x as f32
                    && p.y >= b.origin.y as f32
                    && p.x <= (b.origin.x + b.size.width) as f32
                    && p.y <= (b.origin.y + b.size.height) as f32
            })
            .unwrap_or_else(|| self.ivars().last_click_pt.get());
        self.ivars().last_click_pt.set(pt);
        pt
    }

    /// Move the page along with the pointer.
    fn pan_to(&self, loc: ViewportPoint) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let prev = self.ivars().last_pan_pt.replace(loc);
        {
            let mut st = rc.borrow_mut();
            let layout = st.layout.clone();
            st.viewport.scroll_by(prev.x - loc.x, prev.y - loc.y, &layout);
            st.bump_and_request();
        }
        self.render_now();
        self.notify_change();
    }

    fn active_selection_anchor(&self) -> Option<(String, NSRect)> {
        let rc = self.ivars().state.borrow().clone()?;
        let st = rc.borrow();
        let (page, rects, quote) = st.selection_snapshot()?;
        let anchor = rects
            .first()
            .and_then(|r| st.page_rect_to_screen(page, *r))
            .map(screen_arr_to_rect)
            .unwrap_or_else(|| point_anchor(self.ivars().last_click_pt.get()));
        Some((quote, anchor))
    }

    pub fn lookup_current_or_hover(&self) {
        if let Some((quote, anchor)) = self.active_selection_anchor() {
            self.show_apple_lookup_at(&quote, anchor);
        } else {
            let live_pt = self.live_or_last_point();
            self.trigger_understand_at(live_pt, true, LookupMode::NativeApple);
        }
    }

    pub fn annotate_current_or_hover(&self) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let target = {
            let st = rc.borrow();
            if let Some((page, rects, quote)) = st.selection_snapshot() {
                let anchor = rects
                    .first()
                    .and_then(|r| st.page_rect_to_screen(page, *r))
                    .map(screen_arr_to_rect)
                    .unwrap_or_else(|| point_anchor(self.ivars().last_click_pt.get()));
                Some(UnderstandTarget::NewSelection {
                    page,
                    rects,
                    quote,
                    anchor_rect: anchor,
                })
            } else {
                None
            }
        };
        if let Some(t) = target {
            if let Some(cb) = self.ivars().on_understand.borrow().as_ref() {
                cb(t);
            }
        } else {
            let live_pt = self.live_or_last_point();
            self.trigger_understand_at(live_pt, true, LookupMode::Annotate);
        }
    }

    /// The selected text, and where it begins in this view.
    pub fn selection_place(&self) -> Option<(String, NSRect)> {
        let rc = self.ivars().state.borrow().clone()?;
        let st = rc.borrow();
        let (page, rects, _) = st.selection_snapshot()?;
        let start = rects.first().and_then(|r| st.page_rect_to_screen(page, *r)).map(screen_arr_to_rect);
        let anchor = start.unwrap_or_else(|| point_anchor(self.ivars().last_click_pt.get()));
        Some((st.selected_clean_text()?, crate::understand_popover::clamp_anchor_rect(anchor, self.bounds())))
    }

    fn open_existing_highlight_at(&self, loc: ViewportPoint) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let target = {
            let st = rc.borrow();
            st.screen_to_page_point(loc)
                .and_then(|(page, ppt)| st.note_at(page, ppt))
                .map(|item| existing_note_target(&st, item))
        };
        if let Some(t) = target
            && let Some(cb) = self.ivars().on_understand.borrow().as_ref()
        {
            cb(t);
        }
    }

    fn trigger_understand_at(
        &self,
        loc: ViewportPoint,
        prefer_existing_selection: bool,
        mode: LookupMode,
    ) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let target = {
            let mut st = rc.borrow_mut();
            // 1. In Annotate mode, editing an existing highlight at cursor takes priority.
            if mode == LookupMode::Annotate
                && let Some((page, ppt)) = st.screen_to_page_point(loc)
                && let Some(item) = st.note_at(page, ppt)
            {
                Some(existing_note_target(&st, item))
            } else if prefer_existing_selection
                && let Some((page, rects, quote)) = st.selection_snapshot()
            {
                let anchor = rects
                    .first()
                    .and_then(|r| st.page_rect_to_screen(page, *r))
                    .map(screen_arr_to_rect)
                    .unwrap_or_else(|| point_anchor(loc));
                Some(UnderstandTarget::NewSelection {
                    page,
                    rects,
                    quote,
                    anchor_rect: anchor,
                })
            } else if let Some((page, ppt)) = st.screen_to_page_point(loc) {
                if !st.search_index.has_page(page) {
                    st.ensure_page_text_priority(page);
                    self.ivars()
                        .pending_understand
                        .set(Some((page, loc, prefer_existing_selection, mode)));
                    None
                } else if let Some(text) = st.search_index.page_text(page) {
                    let hit = text.char_index_at(ppt, 14.0).or_else(|| {
                        let idx = text.nearest_char_index(ppt)?;
                        let r = text.chars.get(idx)?.rect;
                        let cx = r.x + r.width * 0.5;
                        let cy = r.y + r.height * 0.5;
                        if (ppt.x - cx).hypot(ppt.y - cy) <= 22.0 {
                            Some(idx)
                        } else {
                            None
                        }
                    });
                    if let Some(char_idx) = hit {
                        let existing_span = st.selection.and_then(|sel| {
                            let ((p0, c0), (p1, c1)) = sel.ordered();
                            if p0 == page && p1 == page && char_idx >= c0 && char_idx < c1 && c1 - c0 > 1 {
                                Some((c0, c1))
                            } else {
                                None
                            }
                        });
                        let (lo, hi) = existing_span.unwrap_or_else(|| text.word_range_at(char_idx));
                        let rects = text.selection_rects(lo, hi);
                        let quote = text.clean_text(lo, hi);
                        st.selection = Some(TextSelection::from_span(page, lo, hi));
                        st.needs_redraw = true;
                        if !rects.is_empty() && !quote.is_empty() {
                            let anchor = rects
                                .first()
                                .and_then(|r| st.page_rect_to_screen(page, *r))
                                .map(screen_arr_to_rect)
                                .unwrap_or_else(|| point_anchor(loc));
                            Some(UnderstandTarget::NewSelection {
                                page,
                                rects,
                                quote,
                                anchor_rect: anchor,
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(t) = target {
            self.ivars().pending_understand.set(None);
            self.render_now();
            match mode {
                LookupMode::NativeApple => {
                    self.show_apple_lookup_at(t.quote(), t.anchor_rect());
                }
                LookupMode::Annotate => {
                    if let Some(cb) = self.ivars().on_understand.borrow().as_ref() {
                        cb(t);
                    }
                }
            }
        }
    }

    pub fn copy_clean_selection_to_pasteboard(&self) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let Some(text) = rc.borrow().selected_clean_text() else {
            return;
        };
        write_pasteboard(&text);
    }

    pub fn copy_raw_selection_to_pasteboard(&self) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let Some(text) = rc.borrow().selected_raw_text() else {
            return;
        };
        write_pasteboard(&text);
    }

    pub fn lookup_apple_native(&self, term: &str) {
        let anchor = self
            .active_selection_anchor()
            .map(|(_, a)| a)
            .unwrap_or_else(|| point_anchor(self.ivars().last_click_pt.get()));
        self.show_apple_lookup_at(term, anchor);
    }

    fn show_apple_lookup_at(&self, term: &str, anchor: NSRect) {
        let normalized = crate::lookup::normalize_lookup_term(term);
        let word = if normalized.is_empty() {
            term.trim()
        } else {
            normalized.as_str()
        };
        if word.is_empty() {
            return;
        }
        let font_pt = (anchor.size.height * 0.85).clamp(11.0, 36.0);
        let font = NSFont::systemFontOfSize(font_pt);
        let font_obj: &AnyObject = unsafe { &*Retained::as_ptr(&font).cast::<AnyObject>() };
        let key: &NSAttributedStringKey = unsafe { NSFontAttributeName };
        let attrs = NSDictionary::<NSAttributedStringKey, AnyObject>::from_slices(
            &[key],
            &[font_obj],
        );
        let attr = unsafe {
            NSAttributedString::initWithString_attributes(
                NSAttributedString::alloc(),
                &NSString::from_str(word),
                Some(&attrs),
            )
        };
        let b = self.bounds();
        let baseline = NSPoint::new(
            anchor
                .origin
                .x
                .clamp(b.origin.x + 4.0, (b.origin.x + b.size.width - 4.0).max(b.origin.x + 4.0)),
            (anchor.origin.y + anchor.size.height * 0.82)
                .clamp(b.origin.y + 12.0, (b.origin.y + b.size.height - 4.0).max(b.origin.y + 12.0)),
        );
        self.showDefinitionForAttributedString_atPoint(Some(&attr), baseline);
    }

    /// While the sidebar slides or the window is resized, the size changes with every frame. What
    /// is already drawn is good enough for that. Draw the pages sharp when it stops.
    fn sharpen_soon(&self) {
        let none: Option<&AnyObject> = None;
        unsafe {
            let class = NSObject::class();
            let _: () = msg_send![
                class,
                cancelPreviousPerformRequestsWithTarget: self,
                selector: sel!(sharpen),
                object: none
            ];
            let _: () = msg_send![self, performSelector: sel!(sharpen), withObject: none, afterDelay: 0.06_f64];
        }
    }

    /// Give back the memory that is only needed to show the page. It is made again by
    /// `sync_drawable_size`.
    pub fn rest(&self) {
        if let Some(layer) = self.ivars().metal_layer.borrow().as_ref() {
            layer.setDrawableSize(NSSize::new(1.0, 1.0));
        }
        // The layer lets go of its large images only when it is drawn at the new size.
        self.render_now();
        if let Some(rc) = self.ivars().state.borrow().as_ref()
            && let Ok(mut st) = rc.try_borrow_mut()
        {
            st.search_index.close_all_pages();
        }
    }

    pub fn sync_drawable_size(&self) {
        let bounds = self.bounds();
        let scale = self
            .window()
            .map(|w| w.backingScaleFactor())
            .unwrap_or(2.0)
            .max(1.0);
        if let Some(layer) = self.ivars().metal_layer.borrow().as_ref() {
            layer.setContentsScale(scale);
            layer.setDrawableSize(NSSize::new(
                (bounds.size.width * scale).max(1.0),
                (bounds.size.height * scale).max(1.0),
            ));
        }
        if let Some(rc) = self.ivars().state.borrow().as_ref() {
            let st = &mut *rc.borrow_mut();
            st.viewport.backing_scale = scale as f32;
            st.viewport.resize(bounds.size.width.max(1.0) as f32, bounds.size.height.max(1.0) as f32, &st.layout);
        }
    }

    pub fn render_now(&self) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let Some(layer) = self.ivars().metal_layer.borrow().clone() else {
            return;
        };
        let mut st = rc.borrow_mut();
        let scene = st.build_scene();
        let shared = st.shared.clone();
        st.needs_redraw = false;
        drop(st);

        let g = shared.borrow();
        let _ = g.renderer.render_to_layer(&layer, &scene);
        drop(g);
        self.track_inline_editor();
        self.track_placement();
        self.track_shape();
        self.track_field();
        self.ivars().pen.track(&rc.borrow());
        let has_ghosts = !self.ivars().ghosts.borrow().is_empty();
        if has_ghosts && rc.borrow().is_page_view_current() {
            self.clear_ghosts();
        }
    }

    /// Put a signature on the page, ready to be moved. It goes into `area` if there is one,
    /// or else in the middle of what is on screen.
    pub fn place(&self, purpose: Purpose, area: Option<(PageIndex, PageRect)>) {
        self.settle_placement();
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let (natural, most) = match &purpose {
            Purpose::Mark { art, .. } => ((art.width, art.height), (170.0, 52.0)),
            Purpose::Certify { size, .. } => (*size, (f32::MAX, f32::MAX)),
        };
        let mut st = rc.borrow_mut();
        let (page, area) = area.unwrap_or_else(|| {
            let b = (st.viewport.viewport_width, st.viewport.viewport_height);
            let page = st.active_page();
            let size = st.page_sizes[page.as_usize()];
            let (page, at) = st
                .screen_to_page_point(ViewportPoint::new(b.0 * 0.5, b.1 * 0.5))
                .unwrap_or((page, PagePoint::new(size.width_pt * 0.5, size.height_pt * 0.5)));
            (page, PageRect::new(at.x - 300.0, at.y - 300.0, 600.0, 600.0))
        });
        let k = (most.0 / natural.0)
            .min(most.1 / natural.1)
            .min(area.width / natural.0)
            .min(area.height / natural.1);
        let k = if matches!(purpose, Purpose::Certify { .. }) && area.width >= 600.0 { 1.0 } else { k };
        let (w, h) = (natural.0 * k, natural.1 * k);
        let size = st.page_sizes[page.as_usize()];
        let rect = PageRect::new(
            (area.x + (area.width - w) * 0.5).clamp(0.0, (size.width_pt - w).max(0.0)),
            (area.y + (area.height - h) * 0.5).clamp(0.0, (size.height_pt - h).max(0.0)),
            w,
            h,
        );
        st.scroll_field_into_view(page, rect);
        drop(st);
        self.begin_placement(page, rect, 0.0, purpose);
    }

    fn begin_placement(&self, page: PageIndex, rect: PageRect, degrees: f32, purpose: Purpose) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let turns = (rc.borrow().rotation.degrees() / 90) as u8;
        let view = PlacementView::new(MainThreadMarker::from(self), self, &purpose, turns);
        self.addSubview(&view);
        *self.ivars().placement.borrow_mut() = Some(Placement { page, rect, degrees, purpose, view: view.clone() });
        self.render_now();
        self.notify_change();
        if let Some(window) = self.window() {
            window.makeFirstResponder(Some(&view));
        }
    }

    /// The blank next to a "Signature" label on the page being read, if it is still free.
    pub fn signature_area(&self) -> Option<(PageIndex, PageRect)> {
        let rc = self.ivars().state.borrow().clone()?;
        let st = rc.borrow();
        let page = st.active_page();
        let layout = st.form_layouts.get(&page)?;
        let r = oxie_core::signature_spot(st.search_index.page_text(page)?, &layout.fields)?;
        let height = r.height.clamp(28.0, 46.0);
        let area = PageRect::new(r.x, r.bottom() - height, r.width.min(180.0), height);
        let taken = layout.signatures.iter().any(|s| {
            s.rect.x < area.right() && s.rect.right() > area.x && s.rect.y < area.bottom() && s.rect.bottom() > area.y
        });
        (!taken).then_some((page, area))
    }

    /// Room for a date in ordinary text size, in the middle of what is on screen.
    pub fn date_area(&self, art: &SignatureArt) -> Option<(PageIndex, PageRect)> {
        let rc = self.ivars().state.borrow().clone()?;
        let st = rc.borrow();
        let middle = ViewportPoint::new(st.viewport.viewport_width * 0.5, st.viewport.viewport_height * 0.5);
        let (page, at) = st.screen_to_page_point(middle)?;
        let (w, h) = (11.0 * art.aspect(), 11.0);
        Some((page, PageRect::new(at.x - w * 0.5, at.y - h * 0.5, w, h)))
    }

    /// Put the latest signature where the page was clicked, or offer to make one.
    fn sign_at(&self, page: PageIndex, at: PagePoint) {
        let Some(art) = signature_store::load().into_iter().next() else {
            (self.ivars().on_sign)(sel!(signShowMenu:));
            return;
        };
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let [r, g, b, _] = rc.borrow().form_ink_color();
        let area = PageRect::new(at.x - 85.0, at.y - 26.0, 170.0, 52.0);
        self.place(Purpose::Mark { art, color: [r, g, b], lifted_from: None }, Some((page, area)));
    }

    /// Pick up a signature that is already on the page.
    fn lift_signature_at(&self, page: PageIndex, at: PagePoint) -> bool {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return false;
        };
        let found = {
            let mut st = rc.borrow_mut();
            let Some(layout) = st.form_layouts.get_mut(&page) else {
                return false;
            };
            let Some(i) = layout.signatures.iter().rposition(|s| {
                let (x, y) = oxie_core::turned(s.rect, -s.degrees, (at.x, at.y));
                s.rect.contains(PagePoint::new(x, y))
            }) else {
                return false;
            };
            let found = layout.signatures.remove(i);
            st.submit_command(DocumentCommand::LiftSignature { page, rect: found.rect });
            found
        };
        let (rect, degrees, color) = (found.rect, found.degrees, found.color);
        let lifted_from = Some((page, rect, degrees, color));
        self.begin_placement(page, rect, degrees, Purpose::Mark { art: found.art, color, lifted_from });
        true
    }

    pub fn page_point(&self, event: &NSEvent) -> Option<(PageIndex, PagePoint)> {
        let at = self.event_point(event);
        self.ivars().state.borrow().as_ref()?.borrow().screen_to_page_point(at)
    }

    /// The straight box of the signature being placed, and how far it is turned.
    pub fn placement_box(&self) -> Option<(PageRect, f32)> {
        self.ivars().placement.borrow().as_ref().map(|p| (p.rect, p.degrees))
    }

    pub fn turn_placement(&self, degrees: f32) {
        let before = self.placement_box().map_or(0.0, |b| b.1);
        if let Some(p) = self.ivars().placement.borrow_mut().as_mut() {
            p.degrees = degrees;
        }
        // Felt on the trackpad when it becomes straight.
        if degrees % 45.0 == 0.0 && before != degrees {
            NSHapticFeedbackManager::defaultPerformer().performFeedbackPattern_performanceTime(
                NSHapticFeedbackPattern::Alignment,
                NSHapticFeedbackPerformanceTime::Now,
            );
        }
        self.track_placement();
    }

    /// Make the signature being placed larger or smaller about its middle.
    pub fn scale_placement(&self, factor: f32) {
        let Some((page, r)) = self.ivars().placement.borrow().as_ref().map(|p| (p.page, p.rect)) else {
            return;
        };
        self.move_placement(page, true, |(w, h)| {
            let k = factor.min(w / r.width).min(h / r.height).max(14.0 / r.width);
            let (width, height) = (r.width * k, r.height * k);
            PageRect::new(r.x + (r.width - width) * 0.5, r.y + (r.height - height) * 0.5, width, height)
        });
    }

    /// Change where the signature is. `to` gets the size of its page.
    pub fn move_placement(&self, page: PageIndex, same_page: bool, to: impl FnOnce((f32, f32)) -> PageRect) {
        if let Some(p) = self.ivars().placement.borrow_mut().as_mut()
            && let Some(rc) = self.ivars().state.borrow().as_ref()
            && !(same_page && page != p.page)
            && let Some(size) = rc.borrow().page_sizes.get(page.as_usize())
        {
            p.page = page;
            p.rect = to((size.width_pt, size.height_pt));
        }
        self.track_placement();
    }

    pub fn nudge_placement(&self, dx: f32, dy: f32) {
        let Some((page, r, degrees)) =
            self.ivars().placement.borrow().as_ref().map(|p| (p.page, p.rect, p.degrees))
        else {
            return;
        };
        self.move_placement(page, true, |(w, h)| {
            kept_on_page(PageRect::new(r.x + dx, r.y + dy, r.width, r.height), degrees, (w, h))
        });
    }

    /// Give the signature being placed the color now selected.
    pub fn recolor_placement(&self) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let [r, g, b, _] = rc.borrow().active_edit_color;
        self.restyle_shape(&Change::Color([r, g, b]));
        let [r, g, b, _] = rc.borrow().form_ink_color();
        if let Some(p) = self.ivars().placement.borrow_mut().as_mut()
            && let Purpose::Mark { color, .. } = &mut p.purpose
        {
            *color = [r, g, b];
            p.view.show(&p.purpose);
        }
    }

    pub fn accept_placement(&self) {
        let certify =
            matches!(self.ivars().placement.borrow().as_ref().map(|p| &p.purpose), Some(Purpose::Certify { .. }));
        if certify {
            (self.ivars().on_sign)(sel!(signPlaced:));
        } else {
            self.settle_mark();
        }
    }

    /// Put down what is being placed: ink goes onto the page, an unfinished certificate signature goes.
    pub fn settle_placement(&self) {
        self.ivars().pen.cancel();
        self.settle_shape();
        self.settle_field();
        self.settle_mark();
        drop(self.take_placement());
    }

    fn settle_mark(&self) {
        let is_mark =
            matches!(self.ivars().placement.borrow().as_ref().map(|p| &p.purpose), Some(Purpose::Mark { .. }));
        if !is_mark {
            return;
        }
        let Some(p) = self.ivars().placement.borrow_mut().take() else {
            return;
        };
        self.put_down(&p, p.page, p.rect);
        // Shown until the page has been redrawn with it.
        p.view.settle();
        self.ivars().ghosts.borrow_mut().push(Retained::into_super(p.view));
        self.end_placement();
    }

    fn put_down(&self, p: &Placement, page: PageIndex, rect: PageRect) {
        let (Some(rc), Purpose::Mark { art, color, lifted_from }) = (self.ivars().state.borrow().clone(), &p.purpose)
        else {
            return;
        };
        let mut st = rc.borrow_mut();
        if *lifted_from == Some((page, rect, p.degrees, *color)) {
            // Nothing changed, so leave no edit behind.
            st.submit_undo();
            return;
        }
        st.submit_command(DocumentCommand::PlaceSignature {
            page,
            rect,
            degrees: p.degrees,
            color: *color,
            art: art.clone(),
            lifted: lifted_from.is_some(),
        });
    }

    /// Stop placing. A signature that was on the page before is deleted or put back.
    pub fn discard_placement(&self, delete: bool) {
        let Some(p) = self.ivars().placement.borrow_mut().take() else {
            return;
        };
        if !delete && matches!(p.purpose, Purpose::Mark { lifted_from: Some(_), .. })
            && let Some(rc) = self.ivars().state.borrow().as_ref()
        {
            rc.borrow_mut().submit_undo();
        }
        p.view.removeFromSuperview();
        // It may be in the middle of handling this click.
        let _ = Retained::autorelease_ptr(p.view);
        self.end_placement();
    }

    pub fn take_placement(&self) -> Option<(PageIndex, PageRect, f32, Purpose)> {
        let p = self.ivars().placement.borrow_mut().take()?;
        p.view.removeFromSuperview();
        let _ = Retained::autorelease_ptr(p.view);
        self.end_placement();
        Some((p.page, p.rect, p.degrees, p.purpose))
    }

    fn end_placement(&self) {
        if let Some(window) = self.window() {
            window.makeFirstResponder(Some(self));
        }
        self.render_now();
        self.notify_change();
    }

    fn track_shape(&self) {
        if let Some(rc) = self.ivars().state.borrow().as_ref() {
            self.ivars().shapes.track(&rc.borrow(), self, MainThreadMarker::from(self));
        }
    }

    /// Change the look of the selected shape, if there is one.
    pub fn restyle_shape(&self, change: &Change) {
        self.ivars().shapes.restyle(change);
        self.track_shape();
    }

    /// Put the selected shape on the page.
    pub fn settle_shape(&self) {
        let Some(rc) = self.ivars().state.borrow().clone() else {
            return;
        };
        let ghost = self.ivars().shapes.settle(&mut rc.borrow_mut());
        self.keep_until_drawn(ghost);
    }

    fn keep_until_drawn(&self, view: Option<Retained<ShapeView>>) {
        self.ivars().ghosts.borrow_mut().extend(view.map(Retained::into_super));
    }

    pub fn fields(&self) -> &FieldTool {
        &self.ivars().fields
    }

    fn track_field(&self) {
        let Some(rc) = self.ivars().state.borrow().clone() else { return };
        let ask = self.ivars().fields.track(&mut rc.borrow_mut(), self, MainThreadMarker::from(self));
        if ask {
            // Not while the page is being drawn.
            let none = None::<&AnyObject>;
            let _: () = unsafe {
                msg_send![self, performSelector: sel!(showFieldOptions), withObject: none, afterDelay: 0.0_f64]
            };
        }
    }

    /// Put down the picked field, button or link where it is now.
    pub fn settle_field(&self) {
        crate::field_options::close();
        if let Some(rc) = self.ivars().state.borrow().clone() {
            self.ivars().fields.settle(&mut rc.borrow_mut());
        }
    }

    /// Change what is picked, and show that.
    fn edit_field(&self, change: impl FnOnce(&FieldTool, &mut DocumentTabState)) {
        if let Some(rc) = self.ivars().state.borrow().clone() {
            change(&self.ivars().fields, &mut rc.borrow_mut());
        }
        self.render_now();
        self.notify_change();
    }

    /// Give a picked button this color.
    pub fn recolor_field(&self, color: [u8; 3]) {
        if let Some(rc) = self.ivars().state.borrow().clone() {
            self.ivars().fields.recolor(&mut rc.borrow_mut(), color);
        }
    }

    /// Ask what the picked field, button or link is called and does.
    pub fn show_field_options(&self) {
        let fields = &self.ivars().fields;
        let (Some((_, control)), Some(frame), Some(rc)) =
            (fields.picked(), fields.frame(), self.ivars().state.borrow().clone())
        else {
            return;
        };
        if control.kind == ControlKind::Other {
            return;
        }
        let page_count = rc.borrow().page_count();
        let this = self.retain();
        let done = Box::new(move |answer| {
            this.edit_field(|fields, st| match answer {
                Answer::Changed(control) => fields.change(st, control),
                Answer::Delete => fields.delete(st),
            });
            if let Some(window) = this.window() {
                window.makeFirstResponder(Some(&this));
            }
        });
        crate::field_options::show(self, frame, control, page_count, done);
    }

    /// Keys for the picked field. Gives whether this was one.
    fn field_key(&self, code: u16, far: bool) -> bool {
        let step = if far { 10.0 } else { 1.0 };
        let by = match code {
            36 | 76 => {
                self.show_field_options();
                return true;
            }
            53 => {
                self.settle_field();
                self.render_now();
                self.notify_change();
                return true;
            }
            51 | 117 => {
                self.edit_field(FieldTool::delete);
                return true;
            }
            123 => (-step, 0.0),
            124 => (step, 0.0),
            125 => (0.0, step),
            126 => (0.0, -step),
            _ => return false,
        };
        self.edit_field(|fields, st| fields.nudge(st, by.0, by.1));
        true
    }

    /// Do what a button in the PDF is for.
    fn run_button(&self, action: &ControlAction) {
        let Some(rc) = self.ivars().state.borrow().clone() else { return };
        match action {
            ControlAction::None => return,
            ControlAction::Page(page) => rc.borrow_mut().go_to_page(*page),
            ControlAction::Web(address) => {
                // Only addresses: anything else could open a program.
                let url = web_address(address).and_then(|a| NSURL::URLWithString(&NSString::from_str(&a)));
                if let Some(url) = url {
                    NSWorkspace::sharedWorkspace().openURL(&url);
                }
                return;
            }
            ControlAction::Print => {
                let app = objc2_app_kit::NSApplication::sharedApplication(MainThreadMarker::from(self));
                let none = None::<&AnyObject>;
                let _: () = unsafe {
                    msg_send![&*app, sendAction: sel!(printDocument:), to: none, from: none]
                };
                return;
            }
            ControlAction::ClearForm => rc.borrow_mut().submit_command(DocumentCommand::ClearForm),
        }
        self.render_now();
        self.notify_change();
    }

    /// Keys for the selected shape. Gives whether this was one.
    fn shape_key(&self, code: u16, far: bool) -> bool {
        let shapes = &self.ivars().shapes;
        let step = if far { 10.0 } else { 1.0 };
        let by = match code {
            36 | 53 | 76 => {
                self.settle_shape();
                self.render_now();
                self.notify_change();
                return true;
            }
            51 | 117 => {
                shapes.delete();
                self.render_now();
                self.notify_change();
                return true;
            }
            123 => (-step, 0.0),
            124 => (step, 0.0),
            125 => (0.0, step),
            126 => (0.0, -step),
            _ => return false,
        };
        if let Some(rc) = self.ivars().state.borrow().as_ref() {
            shapes.nudge(&rc.borrow(), by.0, by.1);
        }
        self.track_shape();
        true
    }

    /// Keep the signature being placed on its spot while the page scrolls and zooms.
    fn track_placement(&self) {
        let placement = self.ivars().placement.borrow();
        let (Some(p), Some(rc)) = (placement.as_ref(), self.ivars().state.borrow().clone()) else {
            return;
        };
        let st = rc.borrow();
        p.view.setHidden(!st.shows_page(p.page));
        if let Some(frame) = st.page_rect_to_screen(p.page, p.rect).map(screen_arr_to_rect) {
            p.view.follow(frame, p.degrees);
        }
    }

    fn event_point(&self, event: &NSEvent) -> ViewportPoint {
        let pt = self.convertPoint_fromView(event.locationInWindow(), None);
        ViewportPoint::new(pt.x as f32, pt.y as f32)
    }

    fn notify_change(&self) {
        if let Some(cb) = self.ivars().on_state_change.borrow().as_ref() {
            cb();
        }
    }
}

/// The popover target for a note that already exists, anchored to where it is on screen.
pub fn existing_note_target(st: &DocumentTabState, item: NoteItem) -> UnderstandTarget {
    let anchor_rect = item
        .rects
        .first()
        .and_then(|r| st.page_rect_to_screen(item.page, *r))
        .map(screen_arr_to_rect)
        .unwrap_or_default();
    UnderstandTarget::ExistingAnnotation {
        source: item.source,
        page: item.page,
        quote: item.quote,
        note: item.note,
        color: HighlightColor::nearest(item.color),
        anchor_rect,
    }
}

fn screen_arr_to_rect(r: [f32; 4]) -> NSRect {
    NSRect::new(
        NSPoint::new(r[0] as f64, r[1] as f64),
        NSSize::new((r[2] as f64).max(4.0), (r[3] as f64).max(10.0)),
    )
}

fn point_anchor(pt: ViewportPoint) -> NSRect {
    NSRect::new(NSPoint::new(pt.x as f64, pt.y as f64), NSSize::new(2.0, 2.0))
}

pub fn write_pasteboard(text: &str) {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    unsafe {
        let _ = pb.setString_forType(&NSString::from_str(text), NSPasteboardTypeString);
    }
}
