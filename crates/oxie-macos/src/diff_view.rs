//! Native macOS Liquid Glass PDF comparison view (`Side by Side`, `Heatmap`, and `Text Diff`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezelStyle, NSBezierPath, NSBox, NSBoxType, NSButton, NSColor,
    NSCompositingOperation, NSEvent, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSImage, NSLineBreakMode, NSScrollView, NSSegmentDistribution, NSSegmentStyle,
    NSSegmentSwitchTracking, NSSegmentedControl, NSStringDrawing, NSTextAlignment, NSTextField,
    NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSDictionary, NSPoint, NSRect, NSSize, NSString,
};
use oxie_core::{DiffOpKind, DocumentDiff, PageDiff, PageRect, PageSize};

use crate::glass::{apply_capsule_shape, sf_symbol_sized};

const BAR_HEIGHT: f64 = 46.0;
const PAD_X: f64 = 24.0;
const PAD_Y: f64 = 20.0;
const COLUMN_GAP: f64 = 20.0;
const CAPTION_H: f64 = 24.0;
const BADGE_H: f64 = 30.0;
const TEXT_CARD_MAX_W: f64 = 860.0;
const TEXT_PAD_X: f64 = 22.0;
const TEXT_PAD_Y: f64 = 18.0;
const TEXT_HEADER_H: f64 = 32.0;
const TEXT_LINE_H: f64 = 22.0;
const TEXT_FONT_SIZE: f64 = 13.0;

const KEY_ESCAPE: u16 = 53;
const KEY_LEFT_ARROW: u16 = 123;
const KEY_RIGHT_ARROW: u16 = 124;

// Note on `oxie_core` diff types (reconciled by Phase 2 orchestrator if needed):
// - `DocumentDiff`: `total_added: usize`, `total_removed: usize`, `changed_pages: Vec<u32>`
// - `PageDiff`: `page_index: u32`, `ops: Vec<DiffOp>`, `left_changed_rects: Vec<PageRect>`, `right_changed_rects: Vec<PageRect>`
// - `DiffOp`: `kind: DiffOpKind`, `text: String`
// - `DiffOpKind`: `Equal`, `Insert`, `Delete`

pub struct DiffPagePreview {
    pub page_index: u32,
    pub left_img: Option<Retained<NSImage>>,
    pub right_img: Option<Retained<NSImage>>,
    pub heatmap_img: Option<Retained<NSImage>>,
    pub pixel_change_pct: f32,
    pub text_diff: PageDiff,
    pub left_page_size: Option<PageSize>,
    pub right_page_size: Option<PageSize>,
}

pub struct DiffSessionData {
    pub left_name: String,
    pub right_name: String,
    pub summary: DocumentDiff,
    pub previews: Vec<DiffPagePreview>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffDisplayMode {
    SideBySide,
    Heatmap,
    TextDiff,
}

impl DiffDisplayMode {
    fn segment_index(self) -> isize {
        match self {
            Self::SideBySide => 0,
            Self::Heatmap => 1,
            Self::TextDiff => 2,
        }
    }

    fn from_segment(index: isize) -> Self {
        match index {
            1 => Self::Heatmap,
            2 => Self::TextDiff,
            _ => Self::SideBySide,
        }
    }
}

type DiffSyncCallback = Rc<dyn Fn(&DiffState)>;

struct DiffState {
    data: Option<DiffSessionData>,
    current_pos: usize,
    mode: DiffDisplayMode,
    on_done: Rc<dyn Fn()>,
    on_ui_sync: RefCell<Option<DiffSyncCallback>>,
}

impl DiffState {
    fn is_preview_changed(p: &DiffPagePreview) -> bool {
        p.pixel_change_pct > 0.01
            || !p.text_diff.left_changed_rects.is_empty()
            || !p.text_diff.right_changed_rects.is_empty()
            || p.left_img.is_none() != p.right_img.is_none()
            || p.text_diff.has_changes
    }

    fn changed_positions(&self) -> Vec<usize> {
        let Some(data) = self.data.as_ref() else {
            return Vec::new();
        };
        data.previews
            .iter()
            .enumerate()
            .filter_map(|(i, p)| Self::is_preview_changed(p).then_some(i))
            .collect()
    }

    fn current_preview(&self) -> Option<(&DiffSessionData, &DiffPagePreview)> {
        let data = self.data.as_ref()?;
        let preview = data.previews.get(self.current_pos)?;
        Some((data, preview))
    }

    fn select_initial_page(&mut self) {
        let changed = self.changed_positions();
        self.current_pos = changed.first().copied().unwrap_or(0);
    }

    fn step_page(&mut self, delta: isize) {
        let Some(data) = self.data.as_ref() else {
            return;
        };
        let total = data.previews.len();
        if total <= 1 {
            return;
        }
        let changed = self.changed_positions();
        if !changed.is_empty() {
            if let Some(pos_in_changed) = changed.iter().position(|&i| i == self.current_pos) {
                let len = changed.len() as isize;
                let next_idx = (pos_in_changed as isize + delta).rem_euclid(len) as usize;
                self.current_pos = changed[next_idx];
            } else if delta >= 0 {
                self.current_pos = changed
                    .iter()
                    .copied()
                    .find(|&i| i > self.current_pos)
                    .unwrap_or(changed[0]);
            } else {
                self.current_pos = changed
                    .iter()
                    .copied()
                    .rfind(|&i| i < self.current_pos)
                    .unwrap_or(*changed.last().unwrap());
            }
        } else {
            let next = (self.current_pos as isize + delta).rem_euclid(total as isize) as usize;
            self.current_pos = next;
        }
    }

    fn summary_text(&self) -> String {
        let Some(data) = self.data.as_ref() else {
            return "No comparison loaded".to_string();
        };
        let changed_count = self
            .changed_positions()
            .len()
            .max(data.summary.changed_page_indices.len());
        let added = data.summary.total_insertions;
        let removed = data.summary.total_deletions;
        if changed_count == 0 && added == 0 && removed == 0 {
            format!("Comparing with {} · No differences found", data.right_name)
        } else {
            format!(
                "Comparing with {} · {} changed (+{} / -{})",
                data.right_name, changed_count, added, removed
            )
        }
    }

    fn page_indicator_text(&self) -> String {
        let Some((_, preview)) = self.current_preview() else {
            return "–".to_string();
        };
        format!("p. {}", preview.page_index + 1)
    }

    fn notify_sync(&self) {
        let cb = self.on_ui_sync.borrow().clone();
        if let Some(cb) = cb {
            cb(self);
        }
    }
}

pub struct DiffCanvasIvars {
    state: Rc<RefCell<DiffState>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieDiffCanvasView"]
    #[ivars = DiffCanvasIvars]
    pub struct OxieDiffCanvasView;

    impl OxieDiffCanvasView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty_rect: NSRect) {
            let bg = NSColor::windowBackgroundColor();
            bg.setFill();
            NSBezierPath::fillRect(dirty_rect);

            let state = self.ivars().state.borrow();
            let bounds = self.bounds();
            let Some((data, preview)) = state.current_preview() else {
                draw_empty_message("No pages to compare.", bounds);
                return;
            };

            match state.mode {
                DiffDisplayMode::SideBySide => {
                    draw_side_by_side(data, preview, bounds);
                }
                DiffDisplayMode::Heatmap => {
                    draw_heatmap(preview, bounds);
                }
                DiffDisplayMode::TextDiff => {
                    draw_text_diff(preview, bounds);
                }
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            match event.keyCode() {
                KEY_ESCAPE => {
                    let cb = self.ivars().state.borrow().on_done.clone();
                    cb();
                }
                KEY_LEFT_ARROW => {
                    let mut st = self.ivars().state.borrow_mut();
                    st.step_page(-1);
                    st.notify_sync();
                }
                KEY_RIGHT_ARROW => {
                    let mut st = self.ivars().state.borrow_mut();
                    st.step_page(1);
                    st.notify_sync();
                }
                _ => {}
            }
        }
    }
);

pub struct DiffBarIvars {
    state: Rc<RefCell<DiffState>>,
}

define_class!(
    #[unsafe(super(NSVisualEffectView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieDiffBar"]
    #[ivars = DiffBarIvars]
    pub struct OxieDiffBar;

    impl OxieDiffBar {
        #[unsafe(method(diffPrevPage:))]
        fn prev_page(&self, _sender: Option<&NSButton>) {
            let mut st = self.ivars().state.borrow_mut();
            st.step_page(-1);
            st.notify_sync();
        }

        #[unsafe(method(diffNextPage:))]
        fn next_page(&self, _sender: Option<&NSButton>) {
            let mut st = self.ivars().state.borrow_mut();
            st.step_page(1);
            st.notify_sync();
        }

        #[unsafe(method(diffModeChanged:))]
        fn mode_changed(&self, sender: &NSSegmentedControl) {
            let mut st = self.ivars().state.borrow_mut();
            st.mode = DiffDisplayMode::from_segment(sender.selectedSegment());
            st.notify_sync();
        }

        #[unsafe(method(diffDone:))]
        fn done(&self, _sender: Option<&NSButton>) {
            let cb = self.ivars().state.borrow().on_done.clone();
            cb();
        }
    }
);

pub struct PdfDiffView {
    pub view: Retained<NSView>,
    bar: Retained<OxieDiffBar>,
    scroll: Retained<NSScrollView>,
    pub canvas: Retained<OxieDiffCanvasView>,
    state: Rc<RefCell<DiffState>>,
    summary_label: Retained<NSTextField>,
    page_label: Retained<NSTextField>,
    prev_btn: Retained<NSButton>,
    next_btn: Retained<NSButton>,
    mode_seg: Retained<NSSegmentedControl>,
    top_chrome: Cell<f64>,
}

impl PdfDiffView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect, on_done: Rc<dyn Fn()>) -> Self {
        let view = NSView::initWithFrame(mtm.alloc(), frame);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        view.setHidden(true);

        let state = Rc::new(RefCell::new(DiffState {
            data: None,
            current_pos: 0,
            mode: DiffDisplayMode::SideBySide,
            on_done,
            on_ui_sync: RefCell::new(None),
        }));

        let scroll_h = (frame.size.height - BAR_HEIGHT).max(100.0);
        let canvas_ivars = DiffCanvasIvars {
            state: state.clone(),
        };
        let canvas: Retained<OxieDiffCanvasView> = unsafe {
            msg_send![
                super(OxieDiffCanvasView::alloc(mtm).set_ivars(canvas_ivars)),
                initWithFrame: NSRect::new(
                    NSPoint::new(0.0, 0.0),
                    NSSize::new(frame.size.width.max(320.0), scroll_h),
                )
            ]
        };
        canvas.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);

        let scroll = NSScrollView::initWithFrame(
            mtm.alloc(),
            NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(frame.size.width, scroll_h),
            ),
        );
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(&canvas));
        scroll.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        view.addSubview(&scroll);

        let bar_w = frame.size.width.max(540.0);
        let bar_ivars = DiffBarIvars {
            state: state.clone(),
        };
        let bar: Retained<OxieDiffBar> = unsafe {
            msg_send![
                super(OxieDiffBar::alloc(mtm).set_ivars(bar_ivars)),
                initWithFrame: NSRect::new(
                    NSPoint::new(0.0, frame.size.height - BAR_HEIGHT),
                    NSSize::new(bar_w, BAR_HEIGHT),
                )
            ]
        };
        bar.setMaterial(NSVisualEffectMaterial::Titlebar);
        bar.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
        bar.setState(NSVisualEffectState::Active);
        bar.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewMinYMargin,
        );

        let separator = NSBox::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(bar_w, 1.0)),
        );
        separator.setBoxType(NSBoxType::Separator);
        separator.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );
        bar.addSubview(&separator);

        let summary_w = (bar_w - 494.0).max(120.0);
        let summary_label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        let summary_font = NSFont::systemFontOfSize_weight(12.0, 0.25);
        summary_label.setFont(Some(&summary_font));
        summary_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        summary_label.setSelectable(false);
        summary_label.setFrame(NSRect::new(
            NSPoint::new(14.0, 14.0),
            NSSize::new(summary_w, 18.0),
        ));
        summary_label.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        bar.addSubview(&summary_label);

        let prev_btn = NSButton::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(bar_w - 474.0, 9.0), NSSize::new(28.0, 28.0)),
        );
        prev_btn.setBezelStyle(NSBezelStyle::Push);
        prev_btn.setTitle(&NSString::from_str(""));
        if let Some(img) = sf_symbol_sized("chevron.left", "Previous Changed Page", 12.0, 0.25) {
            prev_btn.setImage(Some(&img));
        }
        prev_btn.setToolTip(Some(&NSString::from_str("Previous Changed Page (Left Arrow)")));
        prev_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        unsafe {
            prev_btn.setTarget(Some(&bar));
            prev_btn.setAction(Some(sel!(diffPrevPage:)));
        }
        bar.addSubview(&prev_btn);

        let page_label = NSTextField::labelWithString(&NSString::from_str("–"), mtm);
        let page_font = NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.2);
        let secondary = NSColor::secondaryLabelColor();
        page_label.setFont(Some(&page_font));
        page_label.setTextColor(Some(&secondary));
        page_label.setAlignment(NSTextAlignment::Center);
        page_label.setSelectable(false);
        page_label.setFrame(NSRect::new(
            NSPoint::new(bar_w - 442.0, 14.0),
            NSSize::new(52.0, 18.0),
        ));
        page_label.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        bar.addSubview(&page_label);

        let next_btn = NSButton::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(bar_w - 386.0, 9.0), NSSize::new(28.0, 28.0)),
        );
        next_btn.setBezelStyle(NSBezelStyle::Push);
        next_btn.setTitle(&NSString::from_str(""));
        if let Some(img) = sf_symbol_sized("chevron.right", "Next Changed Page", 12.0, 0.25) {
            next_btn.setImage(Some(&img));
        }
        next_btn.setToolTip(Some(&NSString::from_str("Next Changed Page (Right Arrow)")));
        next_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        unsafe {
            next_btn.setTarget(Some(&bar));
            next_btn.setAction(Some(sel!(diffNextPage:)));
        }
        bar.addSubview(&next_btn);

        let seg_labels = NSArray::from_retained_slice(&[
            NSString::from_str("Side by Side"),
            NSString::from_str("Heatmap"),
            NSString::from_str("Text Diff"),
        ]);
        let mode_seg = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &seg_labels,
                NSSegmentSwitchTracking::SelectOne,
                Some(&bar),
                Some(sel!(diffModeChanged:)),
                mtm,
            )
        };
        mode_seg.setSegmentStyle(NSSegmentStyle::Automatic);
        mode_seg.setSegmentDistribution(NSSegmentDistribution::FillEqually);
        apply_capsule_shape(&mode_seg);
        mode_seg.setSelectedSegment(DiffDisplayMode::SideBySide.segment_index());
        mode_seg.setFrame(NSRect::new(
            NSPoint::new(bar_w - 344.0, 9.0),
            NSSize::new(256.0, 28.0),
        ));
        mode_seg.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        bar.addSubview(&mode_seg);

        let done_btn = NSButton::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(bar_w - 74.0, 9.0), NSSize::new(60.0, 28.0)),
        );
        done_btn.setBezelStyle(NSBezelStyle::Push);
        done_btn.setTitle(&NSString::from_str("Done"));
        let done_font = NSFont::systemFontOfSize_weight(12.0, 0.25);
        done_btn.setFont(Some(&done_font));
        done_btn.setToolTip(Some(&NSString::from_str("Close Compare (Esc)")));
        done_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        unsafe {
            done_btn.setTarget(Some(&bar));
            done_btn.setAction(Some(sel!(diffDone:)));
        }
        bar.addSubview(&done_btn);

        view.addSubview(&bar);

        let sync_summary = summary_label.clone();
        let sync_page = page_label.clone();
        let sync_prev = prev_btn.clone();
        let sync_next = next_btn.clone();
        let sync_seg = mode_seg.clone();
        let sync_canvas = canvas.clone();
        let sync_scroll = scroll.clone();
        *state.borrow().on_ui_sync.borrow_mut() = Some(Rc::new(move |st: &DiffState| {
            sync_summary.setStringValue(&NSString::from_str(&st.summary_text()));
            sync_page.setStringValue(&NSString::from_str(&st.page_indicator_text()));
            let total = st.data.as_ref().map_or(0, |d| d.previews.len());
            let changed_n = st.changed_positions().len();
            let can_step = changed_n > 1 || (changed_n == 0 && total > 1);
            sync_prev.setEnabled(can_step);
            sync_next.setEnabled(can_step);
            sync_seg.setSelectedSegment(st.mode.segment_index());

            let content = sync_scroll.contentSize();
            let view_w = content.width.max(320.0);
            let min_h = content.height.max(240.0);
            let desired_h = st
                .current_preview()
                .map_or(min_h, |(_, p)| compute_canvas_height(st.mode, p, view_w, min_h));
            sync_canvas.setFrameSize(NSSize::new(view_w, desired_h));
            sync_canvas.setNeedsDisplay(true);
        }));

        Self {
            view,
            bar,
            scroll,
            canvas,
            state,
            summary_label,
            page_label,
            prev_btn,
            next_btn,
            mode_seg,
            top_chrome: Cell::new(54.0),
        }
    }

    pub fn set_top_chrome(&self, top_chrome: f64) {
        self.top_chrome.set(top_chrome);
        let b = self.view.bounds();
        let bar_y = (b.size.height - top_chrome - BAR_HEIGHT).max(0.0);
        self.bar.setFrame(NSRect::new(
            NSPoint::new(0.0, bar_y),
            NSSize::new(b.size.width, BAR_HEIGHT),
        ));
        self.scroll.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(b.size.width, bar_y.max(40.0)),
        ));
        self.state.borrow().notify_sync();
    }

    pub fn show_diff(&self, data: DiffSessionData) {
        {
            let mut st = self.state.borrow_mut();
            st.data = Some(data);
            st.mode = DiffDisplayMode::SideBySide;
            st.select_initial_page();
        }
        crate::motion::set_shown(&self.view, true);
        self.set_top_chrome(self.top_chrome.get());
        self.scroll.contentView().scrollToPoint(NSPoint::new(0.0, 0.0));
        self.scroll.reflectScrolledClipView(&self.scroll.contentView());
        let _ = (
            &self.summary_label,
            &self.page_label,
            &self.prev_btn,
            &self.next_btn,
            &self.mode_seg,
        );
    }

    pub fn hide(&self) {
        crate::motion::set_shown(&self.view, false);
    }

    #[allow(dead_code)]
    pub fn is_open(&self) -> bool {
        !self.view.isHidden()
    }
}

fn infer_page_size(img: Option<&NSImage>, rects: &[PageRect], fallback: PageSize) -> PageSize {
    let mut size = if let Some(image) = img {
        let sz = image.size();
        if sz.width > 0.0 && sz.height > 0.0 {
            let aspect = sz.width / sz.height;
            PageSize::new(612.0, (612.0 / aspect) as f32)
        } else {
            fallback
        }
    } else {
        fallback
    };
    for r in rects {
        if r.right() > size.width_pt {
            size.width_pt = r.right();
        }
        if r.bottom() > size.height_pt {
            size.height_pt = r.bottom();
        }
    }
    size
}

fn fit_rect_centered(box_rect: NSRect, aspect: f64) -> NSRect {
    let safe_aspect = if aspect.is_finite() && aspect > 0.05 {
        aspect
    } else {
        612.0 / 792.0
    };
    let bw = box_rect.size.width.max(40.0);
    let bh = box_rect.size.height.max(40.0);
    let (w, h) = if bw / bh > safe_aspect {
        (bh * safe_aspect, bh)
    } else {
        (bw, bw / safe_aspect)
    };
    let x = box_rect.origin.x + (box_rect.size.width - w) * 0.5;
    let y = box_rect.origin.y + (box_rect.size.height - h) * 0.5;
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn compute_canvas_height(
    mode: DiffDisplayMode,
    preview: &DiffPagePreview,
    view_w: f64,
    min_h: f64,
) -> f64 {
    match mode {
        DiffDisplayMode::SideBySide => {
            let col_w = ((view_w - PAD_X * 2.0 - COLUMN_GAP) * 0.5).max(160.0);
            let left_sz = preview.left_page_size.unwrap_or_else(|| {
                infer_page_size(
                    preview.left_img.as_deref(),
                    &preview.text_diff.left_changed_rects,
                    PageSize::new(612.0, 792.0),
                )
            });
            let right_sz = preview.right_page_size.unwrap_or_else(|| {
                infer_page_size(
                    preview.right_img.as_deref(),
                    &preview.text_diff.right_changed_rects,
                    left_sz,
                )
            });
            let left_h = if left_sz.width_pt > 0.0 {
                col_w * (left_sz.height_pt / left_sz.width_pt) as f64
            } else {
                col_w * (792.0 / 612.0)
            };
            let right_h = if right_sz.width_pt > 0.0 {
                col_w * (right_sz.height_pt / right_sz.width_pt) as f64
            } else {
                col_w * (792.0 / 612.0)
            };
            let needed = PAD_Y * 2.0 + CAPTION_H + left_h.max(right_h);
            needed.max(min_h)
        }
        DiffDisplayMode::Heatmap => {
            let avail_w = (view_w - PAD_X * 2.0).max(200.0);
            let aspect = preview
                .heatmap_img
                .as_deref()
                .map(|img| {
                    let s = img.size();
                    if s.height > 0.0 {
                        s.width / s.height
                    } else {
                        612.0 / 792.0
                    }
                })
                .unwrap_or(612.0 / 792.0);
            let h = avail_w / aspect;
            let needed = PAD_Y * 2.0 + BADGE_H + h.min(min_h * 1.6);
            needed.max(min_h)
        }
        DiffDisplayMode::TextDiff => {
            let card_w = (view_w - PAD_X * 2.0).clamp(260.0, TEXT_CARD_MAX_W);
            let inner_w = (card_w - TEXT_PAD_X * 2.0).max(160.0);
            let lines = layout_text_diff_lines(preview, inner_w);
            let line_count = lines.len().max(1);
            let needed =
                PAD_Y * 2.0 + TEXT_HEADER_H + TEXT_PAD_Y * 2.0 + line_count as f64 * TEXT_LINE_H;
            needed.max(min_h)
        }
    }
}

fn draw_paper_card_chrome(rect: NSRect) {
    let shadow_rect = NSRect::new(
        NSPoint::new(rect.origin.x + 1.0, rect.origin.y + 3.0),
        rect.size,
    );
    let shadow_color = NSColor::blackColor().colorWithAlphaComponent(0.14);
    shadow_color.setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(shadow_rect, 4.0, 4.0).fill();

    let paper_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 4.0, 4.0);
    let white = NSColor::whiteColor();
    white.setFill();
    paper_path.fill();
}

fn draw_paper_card_border(rect: NSRect) {
    let paper_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 4.0, 4.0);
    let sep = NSColor::separatorColor().colorWithAlphaComponent(0.45);
    sep.setStroke();
    paper_path.setLineWidth(0.75);
    paper_path.stroke();
}

fn draw_missing_card(rect: NSRect, text: &str) {
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 6.0, 6.0);
    let fill = NSColor::controlBackgroundColor();
    fill.setFill();
    path.fill();

    let stroke = NSColor::separatorColor().colorWithAlphaComponent(0.6);
    stroke.setStroke();
    path.setLineWidth(1.0);
    let dash = [5.0_f64, 4.0_f64];
    unsafe { path.setLineDash_count_phase(dash.as_ptr(), 2, 0.0) };
    path.stroke();

    let font = NSFont::systemFontOfSize_weight(12.5, 0.1);
    let color = NSColor::secondaryLabelColor();
    let box_rect = NSRect::new(
        NSPoint::new(rect.origin.x + 12.0, rect.origin.y + rect.size.height * 0.5 - 10.0),
        NSSize::new((rect.size.width - 24.0).max(40.0), 20.0),
    );
    draw_aligned_label(text, box_rect, &font, &color, NSTextAlignment::Center);
}

fn map_page_rect(r: PageRect, page_sz: PageSize, paper: NSRect) -> Option<NSRect> {
    if page_sz.width_pt <= 0.0 || page_sz.height_pt <= 0.0 || r.width <= 0.0 || r.height <= 0.0 {
        return None;
    }
    let sx = paper.size.width / page_sz.width_pt as f64;
    let sy = paper.size.height / page_sz.height_pt as f64;
    let x0 = (paper.origin.x + r.x as f64 * sx).max(paper.origin.x);
    let y0 = (paper.origin.y + r.y as f64 * sy).max(paper.origin.y);
    let x1 = (paper.origin.x + r.right() as f64 * sx).min(paper.origin.x + paper.size.width);
    let y1 = (paper.origin.y + r.bottom() as f64 * sy).min(paper.origin.y + paper.size.height);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(NSRect::new(
        NSPoint::new(x0, y0),
        NSSize::new((x1 - x0).max(2.0), (y1 - y0).max(2.0)),
    ))
}

fn draw_change_overlays(
    rects: &[PageRect],
    page_sz: PageSize,
    paper: NSRect,
    fill_color: &NSColor,
    stroke_color: &NSColor,
) {
    for &r in rects {
        let Some(mapped) = map_page_rect(r, page_sz, paper) else {
            continue;
        };
        let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(mapped, 2.0, 2.0);
        fill_color.setFill();
        path.fill();
        stroke_color.setStroke();
        path.setLineWidth(1.25);
        path.stroke();
    }
}

fn draw_side_by_side(data: &DiffSessionData, preview: &DiffPagePreview, bounds: NSRect) {
    let col_w = ((bounds.size.width - PAD_X * 2.0 - COLUMN_GAP) * 0.5).max(120.0);
    let avail_h = (bounds.size.height - PAD_Y * 2.0 - CAPTION_H).max(120.0);
    let left_box = NSRect::new(
        NSPoint::new(PAD_X, PAD_Y + CAPTION_H),
        NSSize::new(col_w, avail_h),
    );
    let right_box = NSRect::new(
        NSPoint::new(PAD_X + col_w + COLUMN_GAP, PAD_Y + CAPTION_H),
        NSSize::new(col_w, avail_h),
    );

    let caption_font = NSFont::systemFontOfSize_weight(11.5, 0.25);
    let caption_color = NSColor::secondaryLabelColor();
    draw_aligned_label(
        &data.left_name,
        NSRect::new(NSPoint::new(left_box.origin.x, PAD_Y), NSSize::new(col_w, 18.0)),
        &caption_font,
        &caption_color,
        NSTextAlignment::Center,
    );
    draw_aligned_label(
        &data.right_name,
        NSRect::new(NSPoint::new(right_box.origin.x, PAD_Y), NSSize::new(col_w, 18.0)),
        &caption_font,
        &caption_color,
        NSTextAlignment::Center,
    );

    let left_sz = preview.left_page_size.unwrap_or_else(|| {
        infer_page_size(
            preview.left_img.as_deref(),
            &preview.text_diff.left_changed_rects,
            PageSize::new(612.0, 792.0),
        )
    });
    let right_sz = preview.right_page_size.unwrap_or_else(|| {
        infer_page_size(
            preview.right_img.as_deref(),
            &preview.text_diff.right_changed_rects,
            left_sz,
        )
    });

    let left_aspect = (left_sz.width_pt / left_sz.height_pt.max(1.0)) as f64;
    let right_aspect = (right_sz.width_pt / right_sz.height_pt.max(1.0)) as f64;
    let left_paper = fit_rect_centered(left_box, left_aspect);
    let right_paper = fit_rect_centered(right_box, right_aspect);

    if let Some(img) = preview.left_img.as_deref() {
        draw_paper_card_chrome(left_paper);
        img.drawInRect_fromRect_operation_fraction(
            left_paper,
            NSRect::new(NSPoint::new(0.0, 0.0), img.size()),
            NSCompositingOperation::SourceOver,
            1.0,
        );
        let red_fill =
            NSColor::colorWithSRGBRed_green_blue_alpha(235.0 / 255.0, 65.0 / 255.0, 65.0 / 255.0, 0.22);
        let red_stroke =
            NSColor::colorWithSRGBRed_green_blue_alpha(235.0 / 255.0, 65.0 / 255.0, 65.0 / 255.0, 0.85);
        draw_change_overlays(
            &preview.text_diff.left_changed_rects,
            left_sz,
            left_paper,
            &red_fill,
            &red_stroke,
        );
        draw_paper_card_border(left_paper);
    } else {
        draw_missing_card(left_paper, "Page not in document");
    }

    if let Some(img) = preview.right_img.as_deref() {
        draw_paper_card_chrome(right_paper);
        img.drawInRect_fromRect_operation_fraction(
            right_paper,
            NSRect::new(NSPoint::new(0.0, 0.0), img.size()),
            NSCompositingOperation::SourceOver,
            1.0,
        );
        let green_fill =
            NSColor::colorWithSRGBRed_green_blue_alpha(45.0 / 255.0, 190.0 / 255.0, 95.0 / 255.0, 0.22);
        let green_stroke =
            NSColor::colorWithSRGBRed_green_blue_alpha(45.0 / 255.0, 190.0 / 255.0, 95.0 / 255.0, 0.85);
        draw_change_overlays(
            &preview.text_diff.right_changed_rects,
            right_sz,
            right_paper,
            &green_fill,
            &green_stroke,
        );
        draw_paper_card_border(right_paper);
    } else {
        draw_missing_card(right_paper, "Page not in document");
    }
}

fn draw_heatmap(preview: &DiffPagePreview, bounds: NSRect) {
    let pct = preview.pixel_change_pct.max(0.0);
    let badge_text = if pct <= 0.005 {
        "No pixel changes".to_string()
    } else {
        format!("{pct:.1}% pixels changed")
    };
    let badge_font = NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.35);
    let badge_fg = if pct <= 0.005 {
        NSColor::colorWithSRGBRed_green_blue_alpha(30.0 / 255.0, 145.0 / 255.0, 72.0 / 255.0, 1.0)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(195.0 / 255.0, 62.0 / 255.0, 42.0 / 255.0, 1.0)
    };
    let badge_bg = if pct <= 0.005 {
        NSColor::colorWithSRGBRed_green_blue_alpha(45.0 / 255.0, 190.0 / 255.0, 95.0 / 255.0, 0.16)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(235.0 / 255.0, 65.0 / 255.0, 65.0 / 255.0, 0.14)
    };
    draw_pill_badge(
        &badge_text,
        NSPoint::new(bounds.size.width * 0.5, PAD_Y + 11.0),
        &badge_font,
        &badge_fg,
        &badge_bg,
    );

    let avail_box = NSRect::new(
        NSPoint::new(PAD_X, PAD_Y + BADGE_H),
        NSSize::new(
            (bounds.size.width - PAD_X * 2.0).max(120.0),
            (bounds.size.height - PAD_Y * 2.0 - BADGE_H).max(120.0),
        ),
    );

    if let Some(img) = preview.heatmap_img.as_deref() {
        let img_sz = img.size();
        let aspect = if img_sz.height > 0.0 {
            img_sz.width / img_sz.height
        } else {
            612.0 / 792.0
        };
        let paper = fit_rect_centered(avail_box, aspect);
        draw_paper_card_chrome(paper);
        img.drawInRect_fromRect_operation_fraction(
            paper,
            NSRect::new(NSPoint::new(0.0, 0.0), img_sz),
            NSCompositingOperation::SourceOver,
            1.0,
        );
        draw_paper_card_border(paper);
    } else {
        let paper = fit_rect_centered(avail_box, 612.0 / 792.0);
        draw_missing_card(paper, "No heatmap available for this page");
    }
}

#[derive(Clone)]
struct WrappedToken {
    kind: DiffOpKind,
    text: String,
    width: f64,
}

fn measure_text_width(text: &str, font: &NSFont) -> f64 {
    let s = NSString::from_str(text);
    let color = NSColor::labelColor();
    let attrs = NSDictionary::<NSString, AnyObject>::from_slices(
        &[
            unsafe { NSFontAttributeName },
            unsafe { NSForegroundColorAttributeName },
        ],
        &[font as &AnyObject, &*color as &AnyObject],
    );
    unsafe { s.sizeWithAttributes(Some(&attrs)) }.width
}

fn layout_text_diff_lines(preview: &DiffPagePreview, max_width: f64) -> Vec<Vec<WrappedToken>> {
    let font = NSFont::systemFontOfSize_weight(TEXT_FONT_SIZE, 0.0);
    let mut lines: Vec<Vec<WrappedToken>> = Vec::new();
    let mut cur_line: Vec<WrappedToken> = Vec::new();
    let mut cur_w = 0.0_f64;

    for op in &preview.text_diff.spans {
        if op.text.is_empty() {
            continue;
        }
        let mut parts = op.text.split('\n').peekable();
        while let Some(part) = parts.next() {
            for chunk in part.split_inclusive(' ') {
                if chunk.is_empty() {
                    continue;
                }
                let w = measure_text_width(chunk, &font).max(1.0);
                if cur_w + w > max_width && !cur_line.is_empty() {
                    lines.push(std::mem::take(&mut cur_line));
                    cur_w = 0.0;
                }
                cur_line.push(WrappedToken {
                    kind: op.kind,
                    text: chunk.to_string(),
                    width: w,
                });
                cur_w += w;
            }
            if parts.peek().is_some() {
                lines.push(std::mem::take(&mut cur_line));
                cur_w = 0.0;
            }
        }
    }

    if !cur_line.is_empty() {
        lines.push(cur_line);
    }
    lines
}

fn draw_text_diff(preview: &DiffPagePreview, bounds: NSRect) {
    let card_w = (bounds.size.width - PAD_X * 2.0).clamp(260.0, TEXT_CARD_MAX_W);
    let card_x = (bounds.size.width - card_w) * 0.5;
    let inner_w = (card_w - TEXT_PAD_X * 2.0).max(160.0);
    let lines = layout_text_diff_lines(preview, inner_w);
    let content_h = (lines.len().max(1) as f64) * TEXT_LINE_H;
    let card_h = (TEXT_HEADER_H + TEXT_PAD_Y * 2.0 + content_h)
        .max((bounds.size.height - PAD_Y * 2.0).min(240.0));
    let card_rect = NSRect::new(NSPoint::new(card_x, PAD_Y), NSSize::new(card_w, card_h));

    // Card surface using controlBackgroundColor so Dark Mode looks crisp.
    let shadow_rect = NSRect::new(
        NSPoint::new(card_rect.origin.x + 1.0, card_rect.origin.y + 3.0),
        card_rect.size,
    );
    let shadow = NSColor::blackColor().colorWithAlphaComponent(0.12);
    shadow.setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(shadow_rect, 10.0, 10.0).fill();

    let card_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(card_rect, 10.0, 10.0);
    let bg = NSColor::controlBackgroundColor();
    bg.setFill();
    card_path.fill();
    let border = NSColor::separatorColor().colorWithAlphaComponent(0.5);
    border.setStroke();
    card_path.setLineWidth(0.75);
    card_path.stroke();

    // Header row.
    let header_font = NSFont::systemFontOfSize_weight(12.0, 0.35);
    let secondary = NSColor::secondaryLabelColor();
    let header_title = format!("Page {} Text Diff", preview.page_index + 1);
    draw_aligned_label(
        &header_title,
        NSRect::new(
            NSPoint::new(card_x + TEXT_PAD_X, PAD_Y + 9.0),
            NSSize::new(inner_w * 0.6, 18.0),
        ),
        &header_font,
        &secondary,
        NSTextAlignment::Left,
    );

    let added = preview.text_diff.insertions;
    let removed = preview.text_diff.deletions;
    let stats_font = NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.3);
    let stats = format!("+{added} / -{removed}");
    draw_aligned_label(
        &stats,
        NSRect::new(
            NSPoint::new(card_x + TEXT_PAD_X + inner_w * 0.6, PAD_Y + 9.0),
            NSSize::new(inner_w * 0.4, 18.0),
        ),
        &stats_font,
        &secondary,
        NSTextAlignment::Right,
    );

    // Header divider.
    let div_y = PAD_Y + TEXT_HEADER_H;
    let div = NSBezierPath::bezierPath();
    div.moveToPoint(NSPoint::new(card_x, div_y));
    div.lineToPoint(NSPoint::new(card_x + card_w, div_y));
    let div_color = NSColor::separatorColor().colorWithAlphaComponent(0.45);
    div_color.setStroke();
    div.setLineWidth(0.75);
    div.stroke();

    if lines.is_empty() {
        let empty_rect = NSRect::new(
            NSPoint::new(card_x + TEXT_PAD_X, div_y + TEXT_PAD_Y),
            NSSize::new(inner_w, 28.0),
        );
        let empty_font = NSFont::systemFontOfSize_weight(12.5, 0.0);
        draw_aligned_label(
            "No text differences on this page.",
            empty_rect,
            &empty_font,
            &secondary,
            NSTextAlignment::Center,
        );
        return;
    }

    let text_font = NSFont::systemFontOfSize_weight(TEXT_FONT_SIZE, 0.0);
    let equal_fg = NSColor::labelColor();
    let ins_fg =
        NSColor::colorWithSRGBRed_green_blue_alpha(26.0 / 255.0, 128.0 / 255.0, 62.0 / 255.0, 1.0);
    let ins_bg =
        NSColor::colorWithSRGBRed_green_blue_alpha(45.0 / 255.0, 190.0 / 255.0, 95.0 / 255.0, 0.22);
    let del_fg =
        NSColor::colorWithSRGBRed_green_blue_alpha(190.0 / 255.0, 42.0 / 255.0, 42.0 / 255.0, 1.0);
    let del_bg =
        NSColor::colorWithSRGBRed_green_blue_alpha(235.0 / 255.0, 65.0 / 255.0, 65.0 / 255.0, 0.20);

    let mut y = div_y + TEXT_PAD_Y;
    for line in &lines {
        let mut x = card_x + TEXT_PAD_X;
        for tok in line {
            let fg = match tok.kind {
                DiffOpKind::Equal => &equal_fg,
                DiffOpKind::Insert => &ins_fg,
                DiffOpKind::Delete => &del_fg,
            };
            if tok.kind != DiffOpKind::Equal && !tok.text.trim().is_empty() {
                let bg = if tok.kind == DiffOpKind::Insert {
                    &ins_bg
                } else {
                    &del_bg
                };
                let pill = NSRect::new(
                    NSPoint::new(x - 1.0, y + 1.0),
                    NSSize::new(tok.width + 2.0, TEXT_LINE_H - 4.0),
                );
                bg.setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pill, 3.0, 3.0).fill();
            }

            let s = NSString::from_str(&tok.text);
            let attrs = NSDictionary::<NSString, AnyObject>::from_slices(
                &[
                    unsafe { NSFontAttributeName },
                    unsafe { NSForegroundColorAttributeName },
                ],
                &[&*text_font as &AnyObject, fg as &AnyObject],
            );
            unsafe { s.drawAtPoint_withAttributes(NSPoint::new(x, y + 2.0), Some(&attrs)) };

            if tok.kind == DiffOpKind::Delete && !tok.text.trim().is_empty() {
                let strike_y = y + TEXT_LINE_H * 0.5 - 1.0;
                let strike = NSBezierPath::bezierPath();
                strike.moveToPoint(NSPoint::new(x, strike_y));
                strike.lineToPoint(NSPoint::new(x + tok.width, strike_y));
                let strike_color = del_fg.colorWithAlphaComponent(0.75);
                strike_color.setStroke();
                strike.setLineWidth(1.0);
                strike.stroke();
            }
            x += tok.width;
        }
        y += TEXT_LINE_H;
    }
}

fn draw_pill_badge(
    text: &str,
    center: NSPoint,
    font: &NSFont,
    fg: &NSColor,
    bg: &NSColor,
) {
    let s = NSString::from_str(text);
    let attrs = NSDictionary::<NSString, AnyObject>::from_slices(
        &[
            unsafe { NSFontAttributeName },
            unsafe { NSForegroundColorAttributeName },
        ],
        &[font as &AnyObject, fg as &AnyObject],
    );
    let sz = unsafe { s.sizeWithAttributes(Some(&attrs)) };
    let pad_x = 11.0;
    let pad_y = 4.0;
    let rect = NSRect::new(
        NSPoint::new(center.x - sz.width * 0.5 - pad_x, center.y - sz.height * 0.5 - pad_y),
        NSSize::new(sz.width + pad_x * 2.0, sz.height + pad_y * 2.0),
    );
    let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        rect,
        rect.size.height * 0.5,
        rect.size.height * 0.5,
    );
    bg.setFill();
    pill.fill();
    let pt = NSPoint::new(center.x - sz.width * 0.5, center.y - sz.height * 0.5);
    unsafe { s.drawAtPoint_withAttributes(pt, Some(&attrs)) };
}

fn draw_empty_message(text: &str, bounds: NSRect) {
    let font = NSFont::systemFontOfSize_weight(13.0, 0.15);
    let color = NSColor::secondaryLabelColor();
    let rect = NSRect::new(
        NSPoint::new(PAD_X, (bounds.size.height - 22.0) * 0.5),
        NSSize::new((bounds.size.width - PAD_X * 2.0).max(80.0), 22.0),
    );
    draw_aligned_label(text, rect, &font, &color, NSTextAlignment::Center);
}

fn draw_aligned_label(
    text: &str,
    rect: NSRect,
    font: &NSFont,
    color: &NSColor,
    alignment: NSTextAlignment,
) {
    let para = unsafe {
        let cls = AnyClass::get(c"NSMutableParagraphStyle").unwrap();
        let p: Retained<AnyObject> = msg_send![cls, new];
        let _: () = msg_send![&*p, setAlignment: alignment];
        let _: () = msg_send![&*p, setLineBreakMode: NSLineBreakMode::ByTruncatingTail];
        p
    };
    let s = NSString::from_str(text);
    let para_key = NSString::from_str("NSParagraphStyle");
    let keys = [
        unsafe { NSFontAttributeName },
        unsafe { NSForegroundColorAttributeName },
        &*para_key,
    ];
    let vals: [&AnyObject; 3] = [font, color, &para];
    let attrs: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &vals);
    unsafe { s.drawInRect_withAttributes(rect, Some(&attrs)) };
}
