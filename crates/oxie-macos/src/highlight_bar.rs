//! Floating Liquid Glass bar centered beneath the toolbar. It shows the Markup or the Edit
//! tools, followed by 6 halo color swatches, Undo/Redo, and Save.

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSButton, NSCellImagePosition, NSColor, NSFont, NSTextAlignment, NSTextField,
    NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use crate::glass::{color_swatch_image, make_glass_surface, sf_symbol_sized, sf_symbol_tinted};
use crate::state::{EDIT_SWATCHES, EditTool, FormFillMode, ToolGroup, edit_rgb_for_rgba};

pub const HL_BAR_HEIGHT: f64 = 42.0;
pub const HL_BAR_TOP_MARGIN: f64 = 64.0;
pub const HL_BAR_FIND_OFFSET: f64 = 52.0;

const TOOLS_X: f64 = 14.0;
const TOOL_STEP: f64 = 30.0;
/// Room for the swatches and buttons after the tools.
const TRAILING_WIDTH: f64 = 332.0;

fn tools_end(group: ToolGroup) -> f64 {
    TOOLS_X + group.tools().len() as f64 * TOOL_STEP
}

const TOOL_SPECS: [(EditTool, &str, &str); 10] = [
    (EditTool::FormFill, "checklist", "Fill Forms, Tick Boxes & Edit Table Columns"),
    (EditTool::Highlight, "highlighter", "Highlight Text (click again for styles)"),
    (EditTool::Underline, "underline", "Underline Text (click again for styles)"),
    (EditTool::Strikeout, "strikethrough", "Strikethrough Text"),
    (EditTool::Text, "character.textbox", "Add Text"),
    (EditTool::Sign, "signature", "Sign"),
    (EditTool::Fields, "rectangle.and.hand.point.up.left", "Add Fields, Buttons & Links"),
    (EditTool::Ink, "scribble.variable", "Draw Freehand Ink"),
    (EditTool::Shape, "square.on.circle", "Shapes, Lines & Arrows"),
    (EditTool::Eraser, "eraser", "Erase Annotation"),
];

pub struct HighlightBarCallbacks {
    pub on_select_tool: Box<dyn Fn(EditTool)>,
    pub on_pick_color: Box<dyn Fn(usize)>,
    pub on_undo: Box<dyn Fn()>,
    pub on_redo: Box<dyn Fn()>,
    pub on_save: Box<dyn Fn()>,
    pub on_close: Box<dyn Fn()>,
}

pub struct HighlightBarIvars {
    cb: HighlightBarCallbacks,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieHighlightBarHandler"]
    #[ivars = HighlightBarIvars]
    pub struct OxieHighlightBarHandler;

    unsafe impl NSObjectProtocol for OxieHighlightBarHandler {}

    impl OxieHighlightBarHandler {
        #[unsafe(method(hlSelectTool:))]
        fn select_tool(&self, sender: &NSButton) {
            let idx = sender.tag() as usize;
            if let Some(&(tool, _, _)) = TOOL_SPECS.get(idx) {
                (self.ivars().cb.on_select_tool)(tool);
            }
        }

        #[unsafe(method(hlPickColor:))]
        fn pick_color(&self, sender: &NSButton) {
            (self.ivars().cb.on_pick_color)(sender.tag() as usize);
        }

        #[unsafe(method(hlUndo:))]
        fn undo(&self, _sender: Option<&NSButton>) {
            (self.ivars().cb.on_undo)();
        }

        #[unsafe(method(hlRedo:))]
        fn redo(&self, _sender: Option<&NSButton>) {
            (self.ivars().cb.on_redo)();
        }

        #[unsafe(method(hlSave:))]
        fn save(&self, _sender: Option<&NSButton>) {
            (self.ivars().cb.on_save)();
        }

        #[unsafe(method(hlClose:))]
        fn close(&self, _sender: Option<&NSButton>) {
            (self.ivars().cb.on_close)();
        }
    }
);

pub struct HighlightBar {
    pub view: Retained<NSView>,
    tool_btns: Vec<(EditTool, &'static str, Retained<NSButton>)>,
    swatches: Vec<(usize, Retained<NSButton>)>,
    /// Everything after the tools, with its distance from the last one.
    trailing: Vec<(f64, Retained<NSView>)>,
    group: Cell<ToolGroup>,
    undo_btn: Retained<NSButton>,
    redo_btn: Retained<NSButton>,
    save_btn: Retained<NSButton>,
    /// Retained alive because AppKit holds weak references to control targets.
    #[allow(dead_code)]
    handler: Retained<OxieHighlightBarHandler>,
}

impl HighlightBar {
    pub fn new(
        mtm: MainThreadMarker,
        container_width: f64,
        container_height: f64,
        cb: HighlightBarCallbacks,
    ) -> Self {
        let group = ToolGroup::Markup;
        let width = tools_end(group) + TRAILING_WIDTH;
        let x = ((container_width - width) * 0.5).max(8.0);
        let y = (container_height - HL_BAR_HEIGHT - HL_BAR_TOP_MARGIN).max(8.0);
        let frame = NSRect::new(
            NSPoint::new(x, y),
            NSSize::new(width, HL_BAR_HEIGHT),
        );
        let glass = make_glass_surface(mtm, frame, HL_BAR_HEIGHT * 0.5, true, None);
        glass.outer.setHidden(true);
        glass.outer.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin,
        );

        let handler: Retained<OxieHighlightBarHandler> = unsafe {
            let this = mtm.alloc().set_ivars(HighlightBarIvars { cb });
            msg_send![super(this), init]
        };

        let make_icon_btn = |bx: f64, bw: f64, symbol: &str, tip: &str, tag: isize, action| {
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(""),
                    Some(&handler),
                    Some(action),
                    mtm,
                )
            };
            b.setBordered(false);
            b.setImagePosition(NSCellImagePosition::ImageOnly);
            b.setTag(tag);
            b.setToolTip(Some(&NSString::from_str(tip)));
            if let Some(img) = sf_symbol_sized(symbol, tip, 13.0, 0.2) {
                b.setImage(Some(&img));
            }
            b.setFrame(NSRect::new(NSPoint::new(bx, 7.0), NSSize::new(bw, 28.0)));
            glass.content.addSubview(&b);
            b
        };

        let add_divider = |dx: f64| {
            let div = NSView::initWithFrame(
                mtm.alloc(),
                NSRect::new(NSPoint::new(dx, 11.0), NSSize::new(1.0, 20.0)),
            );
            div.setWantsLayer(true);
            if let Some(layer) = div.layer() {
                layer.setBackgroundColor(Some(&NSColor::separatorColor().CGColor()));
            }
            glass.content.addSubview(&div);
            div
        };

        let mut tool_btns = Vec::new();
        for (idx, &(tool, sym, tip)) in TOOL_SPECS.iter().enumerate() {
            let b = make_icon_btn(
                TOOLS_X,
                28.0,
                sym,
                tip,
                idx as isize,
                sel!(hlSelectTool:),
            );
            tool_btns.push((tool, sym, b));
        }

        // The rest is placed after the tools by `show_group`.
        let mut trailing = vec![(6.0, add_divider(0.0))];

        // 6 Apple-style halo color swatches.
        let mut swatches = Vec::new();
        for (idx, sw) in EDIT_SWATCHES.iter().enumerate() {
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(""),
                    Some(&handler),
                    Some(sel!(hlPickColor:)),
                    mtm,
                )
            };
            b.setBordered(false);
            b.setImagePosition(NSCellImagePosition::ImageOnly);
            b.setTag(idx as isize);
            b.setToolTip(Some(&NSString::from_str(sw.label)));
            if let Some(img) = color_swatch_image(sw.rgb.0, sw.rgb.1, sw.rgb.2, 22.0, idx == 0) {
                b.setImage(Some(&img));
            }
            b.setFrame(NSRect::new(
                NSPoint::new(0.0, 7.0),
                NSSize::new(26.0, 28.0),
            ));
            glass.content.addSubview(&b);
            trailing.push((16.0 + idx as f64 * 27.0, Retained::into_super(Retained::into_super(b.clone()))));
            swatches.push((idx, b));
        }

        trailing.push((184.0, add_divider(0.0)));

        // Undo / Redo / Save / Close.
        let undo_btn = make_icon_btn(
            0.0,
            28.0,
            "arrow.uturn.backward",
            "Undo (Cmd+Z)",
            0,
            sel!(hlUndo:),
        );
        let redo_btn = make_icon_btn(
            0.0,
            28.0,
            "arrow.uturn.forward",
            "Redo (Cmd+Shift+Z)",
            0,
            sel!(hlRedo:),
        );
        let save_btn = make_icon_btn(
            0.0,
            28.0,
            "square.and.arrow.down",
            "Save PDF (Cmd+S)",
            0,
            sel!(hlSave:),
        );
        let close_btn = make_icon_btn(
            0.0,
            26.0,
            "xmark",
            "Close (Esc)",
            0,
            sel!(hlClose:),
        );
        close_btn.setContentTintColor(Some(&NSColor::secondaryLabelColor()));

        for (dx, b) in [(192.0, &undo_btn), (222.0, &redo_btn), (254.0, &save_btn), (292.0, &close_btn)] {
            trailing.push((dx, Retained::into_super(Retained::into_super(b.clone()))));
        }

        let bar = Self {
            view: glass.outer,
            tool_btns,
            swatches,
            trailing,
            group: Cell::new(group),
            undo_btn,
            redo_btn,
            save_btn,
            handler,
        };
        bar.show_group(group);
        bar
    }

    /// The signature menu opens beneath this.
    pub fn sign_button(&self) -> Retained<NSButton> {
        let sign = self.tool_btns.iter().find(|(t, ..)| *t == EditTool::Sign);
        sign.expect("the bar has every tool").2.clone()
    }

    /// Show one set of tools. `reposition` then gives the bar its new width.
    pub fn show_group(&self, group: ToolGroup) {
        self.group.set(group);
        for (tool, _, btn) in &self.tool_btns {
            let at = group.tools().iter().position(|t| t == tool);
            btn.setHidden(at.is_none());
            if let Some(at) = at {
                btn.setFrameOrigin(NSPoint::new(TOOLS_X + at as f64 * TOOL_STEP, 7.0));
            }
        }
        for (dx, view) in &self.trailing {
            view.setFrameOrigin(NSPoint::new(tools_end(group) + dx, view.frame().origin.y));
        }
    }

    pub fn sync(
        &self,
        active_tool: EditTool,
        active_rgba: [u8; 4],
        can_undo: bool,
        can_redo: bool,
        is_dirty: bool,
    ) {
        let (ar, ag, ab) = edit_rgb_for_rgba(active_rgba);
        let tint = match self.group.get() {
            ToolGroup::Markup => NSColor::colorWithSRGBRed_green_blue_alpha(ar, ag, ab, 1.0),
            ToolGroup::Edit => NSColor::controlAccentColor(),
        };

        for (tool, sym, btn) in &self.tool_btns {
            if *tool == active_tool {
                btn.setContentTintColor(Some(&tint));
                if let Some(img) = sf_symbol_tinted(sym, tool.label(), 13.5, 0.35, &tint) {
                    btn.setImage(Some(&img));
                }
            } else {
                btn.setContentTintColor(Some(&NSColor::labelColor()));
                if let Some(img) = sf_symbol_sized(sym, tool.label(), 13.0, 0.15) {
                    btn.setImage(Some(&img));
                }
            }
        }

        for &(idx, ref btn) in &self.swatches {
            let sw = &EDIT_SWATCHES[idx];
            let selected = sw.rgba[0] == active_rgba[0]
                && sw.rgba[1] == active_rgba[1]
                && sw.rgba[2] == active_rgba[2];
            if let Some(img) = color_swatch_image(sw.rgb.0, sw.rgb.1, sw.rgb.2, 22.0, selected) {
                btn.setImage(Some(&img));
            }
        }

        self.undo_btn.setEnabled(can_undo);
        let undo_col = if can_undo {
            NSColor::labelColor()
        } else {
            NSColor::tertiaryLabelColor()
        };
        self.undo_btn.setContentTintColor(Some(&undo_col));

        self.redo_btn.setEnabled(can_redo);
        let redo_col = if can_redo {
            NSColor::labelColor()
        } else {
            NSColor::tertiaryLabelColor()
        };
        self.redo_btn.setContentTintColor(Some(&redo_col));

        if is_dirty {
            let blue = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.38, 1.0, 1.0);
            self.save_btn.setContentTintColor(Some(&blue));
            if let Some(img) =
                sf_symbol_tinted("square.and.arrow.down.fill", "Save Changes", 13.5, 0.25, &blue)
            {
                self.save_btn.setImage(Some(&img));
            }
        } else {
            self.save_btn
                .setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            if let Some(img) = sf_symbol_sized("square.and.arrow.down", "Save PDF", 13.0, 0.15) {
                self.save_btn.setImage(Some(&img));
            }
        }
    }

    pub fn set_visible(&self, visible: bool) {
        crate::motion::set_shown(&self.view, visible);
    }

    pub fn reposition(
        &self,
        container_width: f64,
        container_height: f64,
        top_margin: f64,
        find_visible: bool,
    ) {
        let width = tools_end(self.group.get()) + TRAILING_WIDTH;
        let x = ((container_width - width) * 0.5).max(8.0);
        let offset = if find_visible {
            HL_BAR_FIND_OFFSET
        } else {
            0.0
        };
        let y = (container_height - HL_BAR_HEIGHT - top_margin - offset).max(8.0);
        self.view.setFrame(NSRect::new(
            NSPoint::new(x, y),
            NSSize::new(width, HL_BAR_HEIGHT),
        ));
    }
}

pub const FORM_SUB_WIDTH: f64 = 386.0;
pub const FORM_SUB_HEIGHT: f64 = 34.0;
pub const FORM_SUB_GAP: f64 = 6.0;

const FORM_MODE_SPECS: [(FormFillMode, &str, &str); 5] = [
    (FormFillMode::Auto, "Auto", "Smart Form Fill: tick boxes, edit cells, toggle marks (1)"),
    (FormFillMode::Tick, "✓ Tick", "Stamp Tick Mark on Click (2)"),
    (FormFillMode::Cross, "✕ Cross", "Stamp Cross Mark on Click (3)"),
    (FormFillMode::Dot, "● Dot", "Stamp Filled Dot on Click (4)"),
    (FormFillMode::Text, "Text", "Type Text Inside Cells or Anywhere (5)"),
];

pub struct FormSubBarIvars {
    on_select: Box<dyn Fn(FormFillMode)>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieFormSubBarHandler"]
    #[ivars = FormSubBarIvars]
    pub struct OxieFormSubBarHandler;

    unsafe impl NSObjectProtocol for OxieFormSubBarHandler {}

    impl OxieFormSubBarHandler {
        #[unsafe(method(formSelectMode:))]
        fn select_mode(&self, sender: &NSButton) {
            let idx = sender.tag() as usize;
            if let Some(&(mode, _, _)) = FORM_MODE_SPECS.get(idx) {
                (self.ivars().on_select)(mode);
            }
        }
    }
);

pub struct FormSubBar {
    pub view: Retained<NSView>,
    btns: Vec<(FormFillMode, Retained<NSButton>)>,
    #[allow(dead_code)]
    handler: Retained<OxieFormSubBarHandler>,
}

impl FormSubBar {
    pub fn new(
        mtm: MainThreadMarker,
        container_width: f64,
        container_height: f64,
        on_select: Box<dyn Fn(FormFillMode)>,
    ) -> Self {
        let x = ((container_width - FORM_SUB_WIDTH) * 0.5).max(8.0);
        let y = (container_height - HL_BAR_TOP_MARGIN - HL_BAR_HEIGHT - FORM_SUB_GAP - FORM_SUB_HEIGHT).max(8.0);
        let frame = NSRect::new(
            NSPoint::new(x, y),
            NSSize::new(FORM_SUB_WIDTH, FORM_SUB_HEIGHT),
        );
        let glass = make_glass_surface(mtm, frame, FORM_SUB_HEIGHT * 0.5, true, None);
        glass.outer.setHidden(true);
        glass.outer.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin,
        );

        let handler: Retained<OxieFormSubBarHandler> = unsafe {
            let this = mtm.alloc().set_ivars(FormSubBarIvars { on_select });
            msg_send![super(this), init]
        };

        let mut btns = Vec::new();
        let mut bx = 8.0;
        let widths = [64.0, 74.0, 78.0, 70.0, 64.0];
        for (idx, &(mode, label, tip)) in FORM_MODE_SPECS.iter().enumerate() {
            let bw = widths[idx];
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(label),
                    Some(&handler),
                    Some(sel!(formSelectMode:)),
                    mtm,
                )
            };
            b.setBordered(false);
            b.setWantsLayer(true);
            b.setTag(idx as isize);
            b.setToolTip(Some(&NSString::from_str(tip)));
            b.setFont(Some(&objc2_app_kit::NSFont::systemFontOfSize_weight(12.0, 0.25)));
            b.setFrame(NSRect::new(NSPoint::new(bx, 5.0), NSSize::new(bw, 24.0)));
            if let Some(layer) = b.layer() {
                layer.setCornerRadius(12.0);
            }
            glass.content.addSubview(&b);
            btns.push((mode, b));
            bx += bw + 5.0;
        }

        Self {
            view: glass.outer,
            btns,
            handler,
        }
    }

    pub fn sync(&self, active: FormFillMode) {
        let active_bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.38, 1.0, 0.90);
        let clear_bg = NSColor::clearColor();
        let white = NSColor::whiteColor();
        let fg = NSColor::labelColor();
        for (mode, btn) in &self.btns {
            let selected = *mode == active;
            if let Some(layer) = btn.layer() {
                let cg = if selected {
                    active_bg.CGColor()
                } else {
                    clear_bg.CGColor()
                };
                layer.setBackgroundColor(Some(&cg));
            }
            btn.setContentTintColor(Some(if selected { &white } else { &fg }));
        }
    }

    pub fn set_visible(&self, visible: bool) {
        crate::motion::set_shown(&self.view, visible);
    }

    pub fn reposition(
        &self,
        container_width: f64,
        container_height: f64,
        top_margin: f64,
        find_visible: bool,
    ) {
        let x = ((container_width - FORM_SUB_WIDTH) * 0.5).max(8.0);
        let offset = if find_visible {
            HL_BAR_FIND_OFFSET
        } else {
            0.0
        };
        let y = (container_height
            - HL_BAR_HEIGHT
            - top_margin
            - offset
            - FORM_SUB_GAP
            - FORM_SUB_HEIGHT)
            .max(8.0);
        self.view.setFrame(NSRect::new(
            NSPoint::new(x, y),
            NSSize::new(FORM_SUB_WIDTH, FORM_SUB_HEIGHT),
        ));
    }
}

pub const TEXT_SIZES: [f32; 14] =
    [6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 14.0, 16.0, 18.0, 20.0, 24.0, 28.0, 36.0];
const TEXT_SUB_WIDTH: f64 = 156.0;

/// The next standard size above or below `size`.
pub fn step_text_size(size: f32, larger: bool) -> f32 {
    if larger {
        TEXT_SIZES.into_iter().find(|s| *s > size + 0.05)
    } else {
        TEXT_SIZES.into_iter().rev().find(|s| *s < size - 0.05)
    }
    .unwrap_or(size)
}

pub struct TextSubBarIvars {
    on_step: Box<dyn Fn(bool)>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieTextSubBarHandler"]
    #[ivars = TextSubBarIvars]
    pub struct OxieTextSubBarHandler;

    unsafe impl NSObjectProtocol for OxieTextSubBarHandler {}

    impl OxieTextSubBarHandler {
        #[unsafe(method(textStepSize:))]
        fn step_size(&self, sender: &NSButton) {
            (self.ivars().on_step)(sender.tag() == 1);
        }
    }
);

/// Text size control shown beneath the edit bar while the Text tool is active.
pub struct TextSubBar {
    pub view: Retained<NSView>,
    size_label: Retained<NSTextField>,
    #[allow(dead_code)]
    handler: Retained<OxieTextSubBarHandler>,
}

impl TextSubBar {
    pub fn new(mtm: MainThreadMarker, on_step: Box<dyn Fn(bool)>) -> Self {
        let frame = NSRect::new(
            NSPoint::new(8.0, 8.0),
            NSSize::new(TEXT_SUB_WIDTH, FORM_SUB_HEIGHT),
        );
        let glass = make_glass_surface(mtm, frame, FORM_SUB_HEIGHT * 0.5, true, None);
        glass.outer.setHidden(true);
        glass.outer.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        let handler: Retained<OxieTextSubBarHandler> = unsafe {
            let this = mtm.alloc().set_ivars(TextSubBarIvars { on_step });
            msg_send![super(this), init]
        };
        let specs = [("A\u{2212}", "Smaller Text", 0, 8.0), ("A+", "Larger Text", 1, 104.0)];
        for (label, tip, tag, x) in specs {
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(label),
                    Some(&handler),
                    Some(sel!(textStepSize:)),
                    mtm,
                )
            };
            b.setBordered(false);
            b.setTag(tag);
            // Pressing a size button must not end the edit in progress.
            b.setRefusesFirstResponder(true);
            b.setContentTintColor(Some(&NSColor::labelColor()));
            b.setToolTip(Some(&NSString::from_str(tip)));
            b.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, 0.25)));
            b.setFrame(NSRect::new(NSPoint::new(x, 5.0), NSSize::new(44.0, 24.0)));
            glass.content.addSubview(&b);
        }
        let size_label = NSTextField::labelWithString(&NSString::from_str("12 pt"), mtm);
        size_label.setAlignment(NSTextAlignment::Center);
        size_label.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, 0.0)));
        size_label.setFrame(NSRect::new(NSPoint::new(52.0, 8.0), NSSize::new(52.0, 17.0)));
        glass.content.addSubview(&size_label);
        Self { view: glass.outer, size_label, handler }
    }

    pub fn sync(&self, size_pt: f32) {
        let text = format!("{} pt", (size_pt * 10.0).round() / 10.0);
        self.size_label.setStringValue(&NSString::from_str(&text));
    }

    pub fn set_visible(&self, visible: bool) {
        crate::motion::set_shown(&self.view, visible);
    }

    pub fn reposition(
        &self,
        container_width: f64,
        container_height: f64,
        top_margin: f64,
        find_visible: bool,
    ) {
        let offset = if find_visible { HL_BAR_FIND_OFFSET } else { 0.0 };
        let below = HL_BAR_HEIGHT + top_margin + offset + FORM_SUB_GAP + FORM_SUB_HEIGHT;
        self.view.setFrame(NSRect::new(
            NSPoint::new(
                ((container_width - TEXT_SUB_WIDTH) * 0.5).max(8.0),
                (container_height - below).max(8.0),
            ),
            NSSize::new(TEXT_SUB_WIDTH, FORM_SUB_HEIGHT),
        ));
    }
}
