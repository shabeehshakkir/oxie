//! Compact native macOS `NSPopover` for highlighting passages and saving study notes,
//! paired with a direct button to open macOS's native Apple Look Up panel.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBezelStyle, NSButton, NSColor, NSFont, NSLineBreakMode, NSPopover, NSPopoverBehavior,
    NSTextField, NSView, NSViewController,
};
use objc2_foundation::{
    MainThreadMarker, NSObject, NSObjectProtocol, NSPoint, NSRect, NSRectEdge, NSSize, NSString,
};
use oxie_core::{HighlightColor, PageIndex, PageRect};

use crate::glass::apply_capsule_shape;
use crate::lookup;
use crate::notes::NoteRef;

const POP_W: f64 = 368.0;
const POP_H: f64 = 228.0;

#[derive(Debug, Clone)]
pub enum UnderstandTarget {
    ExistingAnnotation {
        source: NoteRef,
        page: PageIndex,
        quote: String,
        note: String,
        color: HighlightColor,
        anchor_rect: NSRect,
    },
    NewSelection {
        page: PageIndex,
        rects: Vec<PageRect>,
        quote: String,
        anchor_rect: NSRect,
    },
}

impl UnderstandTarget {
    pub fn anchor_rect(&self) -> NSRect {
        match self {
            Self::ExistingAnnotation { anchor_rect, .. } => *anchor_rect,
            Self::NewSelection { anchor_rect, .. } => *anchor_rect,
        }
    }

    pub fn quote(&self) -> &str {
        match self {
            Self::ExistingAnnotation { quote, .. } => quote,
            Self::NewSelection { quote, .. } => quote,
        }
    }
}

pub type SaveNewCallback =
    Box<dyn Fn(PageIndex, Vec<PageRect>, String, String, HighlightColor)>;

pub struct PopoverCallbacks {
    pub on_save_new: SaveNewCallback,
    pub on_update: Box<dyn Fn(NoteRef, String, HighlightColor)>,
    pub on_delete: Box<dyn Fn(NoteRef)>,
    pub on_search_in_pdf: Box<dyn Fn(String)>,
    pub on_apple_lookup: Box<dyn Fn(String)>,
}

struct ActiveContext {
    existing_id: Option<NoteRef>,
    page: PageIndex,
    rects: Vec<PageRect>,
    quote: String,
    color: HighlightColor,
}

pub struct PopoverHandlerIvars {
    ctx: RefCell<Option<ActiveContext>>,
    callbacks: PopoverCallbacks,
    popover: RefCell<Option<Retained<NSPopover>>>,
    term_label: RefCell<Option<Retained<NSTextField>>>,
    count_btn: RefCell<Option<Retained<NSButton>>>,
    note_field: RefCell<Option<Retained<NSTextField>>>,
    save_btn: RefCell<Option<Retained<NSButton>>>,
    delete_btn: RefCell<Option<Retained<NSButton>>>,
    swatches: RefCell<Vec<Retained<NSButton>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieUnderstandHandler"]
    #[ivars = PopoverHandlerIvars]
    pub struct OxieUnderstandHandler;

    unsafe impl NSObjectProtocol for OxieUnderstandHandler {}

    impl OxieUnderstandHandler {
        #[unsafe(method(selectSwatch:))]
        fn select_swatch(&self, sender: &NSButton) {
            let color = HighlightColor::from_u8(sender.tag() as u8);
            let existing_id = {
                let mut ctx_opt = self.ivars().ctx.borrow_mut();
                let Some(ctx) = ctx_opt.as_mut() else {
                    return;
                };
                ctx.color = color;
                ctx.existing_id
            };
            self.refresh_swatches(color);
            if let Some(id) = existing_id {
                let note = self.current_note_text();
                (self.ivars().callbacks.on_update)(id, note, color);
            }
        }

        #[unsafe(method(searchInPdfClicked:))]
        fn search_in_pdf(&self, _sender: Option<&NSButton>) {
            let quote = self
                .ivars()
                .ctx
                .borrow()
                .as_ref()
                .map(|c| c.quote.clone())
                .unwrap_or_default();
            if let Some(pop) = self.ivars().popover.borrow().as_ref() {
                pop.close();
            }
            if !quote.is_empty() {
                (self.ivars().callbacks.on_search_in_pdf)(quote);
            }
        }

        #[unsafe(method(appleLookupClicked:))]
        fn apple_lookup(&self, _sender: Option<&NSButton>) {
            let quote = self
                .ivars()
                .ctx
                .borrow()
                .as_ref()
                .map(|c| c.quote.clone())
                .unwrap_or_default();
            if let Some(pop) = self.ivars().popover.borrow().as_ref() {
                pop.close();
            }
            if !quote.is_empty() {
                (self.ivars().callbacks.on_apple_lookup)(quote);
            }
        }

        #[unsafe(method(saveClicked:))]
        fn save_clicked(&self, _sender: Option<&NSButton>) {
            let note = self.current_note_text();
            let snapshot = {
                let ctx_opt = self.ivars().ctx.borrow();
                ctx_opt.as_ref().map(|c| {
                    (c.existing_id, c.page, c.rects.clone(), c.quote.clone(), c.color)
                })
            };
            if let Some((existing_id, page, rects, quote, color)) = snapshot {
                if let Some(id) = existing_id {
                    (self.ivars().callbacks.on_update)(id, note, color);
                } else {
                    (self.ivars().callbacks.on_save_new)(page, rects, quote, note, color);
                }
            }
            if let Some(pop) = self.ivars().popover.borrow().as_ref() {
                pop.close();
            }
        }

        #[unsafe(method(deleteClicked:))]
        fn delete_clicked(&self, _sender: Option<&NSButton>) {
            let id_opt = self
                .ivars()
                .ctx
                .borrow()
                .as_ref()
                .and_then(|c| c.existing_id);
            if let Some(id) = id_opt {
                (self.ivars().callbacks.on_delete)(id);
            }
            if let Some(pop) = self.ivars().popover.borrow().as_ref() {
                pop.close();
            }
        }
    }
);

impl OxieUnderstandHandler {
    fn current_note_text(&self) -> String {
        self.ivars()
            .note_field
            .borrow()
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
    }

    fn refresh_swatches(&self, active: HighlightColor) {
        let swatches = self.ivars().swatches.borrow();
        for btn in swatches.iter() {
            let c = HighlightColor::from_u8(btn.tag() as u8);
            if let Some(layer) = btn.layer() {
                if c == active {
                    layer.setBorderWidth(2.5);
                    layer.setBorderColor(Some(&NSColor::labelColor().CGColor()));
                } else {
                    layer.setBorderWidth(1.0);
                    layer.setBorderColor(Some(&NSColor::separatorColor().CGColor()));
                }
            }
        }
    }
}

pub struct UnderstandPopover {
    popover: Retained<NSPopover>,
    handler: Retained<OxieUnderstandHandler>,
}

impl UnderstandPopover {
    pub fn new(mtm: MainThreadMarker, callbacks: PopoverCallbacks) -> Self {
        let handler: Retained<OxieUnderstandHandler> = unsafe {
            let this = mtm.alloc().set_ivars(PopoverHandlerIvars {
                ctx: RefCell::new(None),
                callbacks,
                popover: RefCell::new(None),
                term_label: RefCell::new(None),
                count_btn: RefCell::new(None),
                note_field: RefCell::new(None),
                save_btn: RefCell::new(None),
                delete_btn: RefCell::new(None),
                swatches: RefCell::new(Vec::new()),
            });
            msg_send![super(this), init]
        };

        let view = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(POP_W, POP_H)),
        );

        // Header row: quote/term + wide "N in PDF" pill + native "Look Up" button.
        let term_label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        term_label.setFrame(NSRect::new(
            NSPoint::new(16.0, POP_H - 40.0),
            NSSize::new(166.0, 24.0),
        ));
        term_label.setFont(Some(&NSFont::systemFontOfSize_weight(15.5, 0.4)));
        term_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        view.addSubview(&term_label);

        let count_btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(""),
                Some(&handler),
                Some(sel!(searchInPdfClicked:)),
                mtm,
            )
        };
        count_btn.setBezelStyle(NSBezelStyle::Push);
        apply_capsule_shape(&count_btn);
        count_btn.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(10.5, 0.25)));
        count_btn.setFrame(NSRect::new(
            NSPoint::new(186.0, POP_H - 40.0),
            NSSize::new(88.0, 24.0),
        ));
        view.addSubview(&count_btn);

        let apple_btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Look Up"),
                Some(&handler),
                Some(sel!(appleLookupClicked:)),
                mtm,
            )
        };
        apple_btn.setBezelStyle(NSBezelStyle::Push);
        apply_capsule_shape(&apple_btn);
        apple_btn.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.15)));
        apple_btn.setFrame(NSRect::new(
            NSPoint::new(280.0, POP_H - 40.0),
            NSSize::new(72.0, 24.0),
        ));
        view.addSubview(&apple_btn);

        // Highlight color swatches row.
        let hl_lbl = NSTextField::labelWithString(&NSString::from_str("Highlight"), mtm);
        hl_lbl.setFrame(NSRect::new(NSPoint::new(16.0, 146.0), NSSize::new(68.0, 18.0)));
        hl_lbl.setFont(Some(&NSFont::systemFontOfSize_weight(11.5, 0.3)));
        hl_lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
        view.addSubview(&hl_lbl);

        let mut swatches = Vec::new();
        for (idx, color) in HighlightColor::ALL.iter().enumerate() {
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(""),
                    Some(&handler),
                    Some(sel!(selectSwatch:)),
                    mtm,
                )
            };
            b.setBordered(false);
            b.setTag(color.to_u8() as isize);
            b.setToolTip(Some(&NSString::from_str(color.label())));
            b.setFrame(NSRect::new(
                NSPoint::new(90.0 + idx as f64 * 32.0, 143.0),
                NSSize::new(24.0, 24.0),
            ));
            b.setWantsLayer(true);
            if let Some(layer) = b.layer() {
                let (r, g, bl) = color.swatch_rgb();
                let nsc = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, bl, 1.0);
                layer.setBackgroundColor(Some(&nsc.CGColor()));
                layer.setCornerRadius(12.0);
                layer.setMasksToBounds(true);
            }
            view.addSubview(&b);
            swatches.push(b);
        }

        // Study Note field.
        let note_lbl = NSTextField::labelWithString(&NSString::from_str("Note"), mtm);
        note_lbl.setFrame(NSRect::new(NSPoint::new(16.0, 114.0), NSSize::new(120.0, 16.0)));
        note_lbl.setFont(Some(&NSFont::systemFontOfSize_weight(11.5, 0.3)));
        note_lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
        view.addSubview(&note_lbl);

        let note_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(16.0, 54.0), NSSize::new(POP_W - 32.0, 54.0)),
        );
        note_field.setPlaceholderString(Some(&NSString::from_str(
            "Add a note",
        )));
        note_field.setFont(Some(&NSFont::systemFontOfSize(12.5)));
        view.addSubview(&note_field);

        // Action row.
        let delete_btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Remove"),
                Some(&handler),
                Some(sel!(deleteClicked:)),
                mtm,
            )
        };
        delete_btn.setBezelStyle(NSBezelStyle::Push);
        apply_capsule_shape(&delete_btn);
        delete_btn.setContentTintColor(Some(&NSColor::systemRedColor()));
        delete_btn.setFrame(NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(82.0, 28.0)));
        delete_btn.setHidden(true);
        view.addSubview(&delete_btn);

        let save_btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Save Highlight"),
                Some(&handler),
                Some(sel!(saveClicked:)),
                mtm,
            )
        };
        save_btn.setBezelStyle(NSBezelStyle::Push);
        // The default button: Return saves.
        save_btn.setKeyEquivalent(&NSString::from_str("\r"));
        apply_capsule_shape(&save_btn);
        save_btn.setFrame(NSRect::new(
            NSPoint::new(POP_W - 190.0, 14.0),
            NSSize::new(174.0, 28.0),
        ));
        view.addSubview(&save_btn);

        let vc = NSViewController::new(mtm);
        vc.setView(&view);

        let popover = NSPopover::new(mtm);
        popover.setBehavior(NSPopoverBehavior::Semitransient);
        popover.setContentViewController(Some(&vc));

        *handler.ivars().popover.borrow_mut() = Some(popover.clone());
        *handler.ivars().term_label.borrow_mut() = Some(term_label);
        *handler.ivars().count_btn.borrow_mut() = Some(count_btn);
        *handler.ivars().note_field.borrow_mut() = Some(note_field);
        *handler.ivars().save_btn.borrow_mut() = Some(save_btn);
        *handler.ivars().delete_btn.borrow_mut() = Some(delete_btn);
        *handler.ivars().swatches.borrow_mut() = swatches;

        Self { popover, handler }
    }

    pub fn close(&self) {
        if self.popover.isShown() {
            self.popover.close();
        }
    }

    pub fn show(
        &self,
        relative_to: &NSView,
        target: UnderstandTarget,
        pdf_match_count: usize,
        default_color: HighlightColor,
    ) {
        let anchor_rect = clamp_anchor_rect(target.anchor_rect(), relative_to.bounds());
        let (existing_id, page, rects, quote, note, color) = match target {
            UnderstandTarget::ExistingAnnotation {
                source,
                page,
                quote,
                note,
                color,
                ..
            } => (Some(source), page, Vec::new(), quote, note, color),
            UnderstandTarget::NewSelection {
                page,
                rects,
                quote,
                ..
            } => (None, page, rects, quote, String::new(), default_color),
        };

        let term = lookup::normalize_lookup_term(&quote);
        let is_existing = existing_id.is_some();
        *self.handler.ivars().ctx.borrow_mut() = Some(ActiveContext {
            existing_id,
            page,
            rects,
            quote: quote.clone(),
            color,
        });

        let heading = if term.is_empty() {
            quote.trim().to_string()
        } else {
            term
        };
        if let Some(lbl) = self.handler.ivars().term_label.borrow().as_ref() {
            lbl.setStringValue(&NSString::from_str(&heading));
        }
        if let Some(cb) = self.handler.ivars().count_btn.borrow().as_ref() {
            let txt = format!("{pdf_match_count} in PDF");
            cb.setTitle(&NSString::from_str(&txt));
        }
        if let Some(f) = self.handler.ivars().note_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(&note));
        }
        if let Some(sb) = self.handler.ivars().save_btn.borrow().as_ref() {
            let lbl = if is_existing {
                "Save"
            } else {
                "Save Highlight"
            };
            sb.setTitle(&NSString::from_str(lbl));
        }
        if let Some(db) = self.handler.ivars().delete_btn.borrow().as_ref() {
            db.setHidden(!is_existing);
        }

        self.handler.refresh_swatches(color);
        self.close();
        self.popover.showRelativeToRect_ofView_preferredEdge(
            anchor_rect,
            relative_to,
            NSRectEdge::MaxY,
        );
        if let Some(field) = self.handler.ivars().note_field.borrow().as_ref()
            && let Some(window) = field.window()
        {
            window.makeFirstResponder(Some(field));
        }
    }
}

pub fn clamp_anchor_rect(rect: NSRect, bounds: NSRect) -> NSRect {
    let min_x = bounds.origin.x + 4.0;
    let min_y = bounds.origin.y + 4.0;
    let max_x = (bounds.origin.x + bounds.size.width - 4.0).max(min_x + 4.0);
    let max_y = (bounds.origin.y + bounds.size.height - 4.0).max(min_y + 10.0);

    let x = rect.origin.x.clamp(min_x, max_x - 4.0);
    let y = rect.origin.y.clamp(min_y, max_y - 10.0);
    let w = rect.size.width.max(4.0).min(max_x - x);
    let h = rect.size.height.max(10.0).min(max_y - y);
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}
