//! The right side of the designer: options of what is selected, or of the whole design.

use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSBezelStyle, NSBezierPath, NSButton, NSColor, NSControl, NSFont, NSPopUpButton, NSSegmentSwitchTracking,
    NSSegmentedControl, NSTextField, NSView,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSRect, NSString};
use oxie_core::ControlAction;
use oxie_core::design::{Design, FONTS, Item, PALETTES, Part, TextAlign, Tone};

use crate::design_canvas::Desk;
use crate::design_draw::{rect, rgb};
use crate::field_options::action_of;

pub const WIDTH: f64 = 252.0;
const PAD: f64 = 16.0;
const WIDE: f64 = WIDTH - PAD * 2.0;

type Run = Rc<dyn Fn(&NSControl)>;

pub struct OptionsIvars {
    /// What each control does, by its tag.
    runs: RefCell<Vec<Run>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieDesignOptions"]
    #[ivars = OptionsIvars]
    pub struct Options;

    unsafe impl NSObjectProtocol for Options {}

    impl Options {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(designRun:))]
        fn run(&self, sender: &NSControl) {
            let run = self.ivars().runs.borrow().get(sender.tag() as usize).cloned();
            if let Some(run) = run {
                run(sender);
            }
        }
    }
);

pub struct SwatchIvars {
    colors: Vec<[u8; 3]>,
    /// Colors side by side in a wide one, or else a round one.
    wide: bool,
    chosen: bool,
}

define_class!(
    // A button that shows colors.
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieDesignSwatch"]
    #[ivars = SwatchIvars]
    struct Swatch;

    unsafe impl NSObjectProtocol for Swatch {}

    impl Swatch {
        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            let iv = self.ivars();
            let b = self.bounds().size;
            let inner = rect(3.0, 3.0, b.width - 6.0, b.height - 6.0);
            let round = |r: NSRect, corner: f64| {
                let corner = if iv.wide { corner } else { r.size.height * 0.5 };
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, corner, corner)
            };
            objc2_app_kit::NSGraphicsContext::saveGraphicsState_class();
            round(inner, 7.0).addClip();
            let w = inner.size.width / iv.colors.len() as f64;
            for (i, color) in iv.colors.iter().enumerate() {
                rgb(*color).setFill();
                NSBezierPath::fillRect(rect(inner.origin.x + i as f64 * w, inner.origin.y, w + 0.5, inner.size.height));
            }
            objc2_app_kit::NSGraphicsContext::restoreGraphicsState_class();
            NSColor::separatorColor().setStroke();
            round(rect(3.5, 3.5, b.width - 7.0, b.height - 7.0), 7.0).stroke();
            if iv.chosen {
                NSColor::controlAccentColor().setStroke();
                let ring = round(rect(1.0, 1.0, b.width - 2.0, b.height - 2.0), 9.0);
                ring.setLineWidth(2.0);
                ring.stroke();
            }
        }
    }
);

/// Puts controls beneath each other.
struct Builder<'a> {
    view: &'a Options,
    y: f64,
}

impl Builder<'_> {
    fn mtm(&self) -> MainThreadMarker {
        self.view.mtm()
    }

    fn label(&self, text: &str, size: f64, weight: f64, color: &NSColor) -> Retained<NSTextField> {
        let l = NSTextField::labelWithString(&NSString::from_str(text), self.mtm());
        l.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
        l.setTextColor(Some(color));
        self.view.addSubview(&l);
        l
    }

    fn title(&mut self, text: &str) {
        self.label(text, 14.0, 0.4, &NSColor::labelColor()).setFrame(rect(PAD - 2.0, self.y, WIDE, 18.0));
        self.y += 32.0;
    }

    fn section(&mut self, text: &str) {
        self.label(text, 11.0, 0.3, &NSColor::secondaryLabelColor()).setFrame(rect(PAD - 2.0, self.y, WIDE, 15.0));
        self.y += 21.0;
    }

    fn hint(&mut self, text: &str) -> Retained<NSTextField> {
        let l = self.label(text, 11.0, 0.0, &NSColor::secondaryLabelColor());
        l.setFrame(rect(PAD - 2.0, self.y, WIDE + 4.0, 15.0));
        self.y += 22.0;
        l
    }

    /// Add a control that does `run`.
    fn put(&self, control: &NSControl, frame: NSRect, run: impl Fn(&NSControl) + 'static) {
        let mut runs = self.view.ivars().runs.borrow_mut();
        control.setTag(runs.len() as isize);
        runs.push(Rc::new(run));
        // SAFETY: The view has this action, and holds the control.
        unsafe {
            control.setTarget(Some(self.view));
            control.setAction(Some(sel!(designRun:)));
        }
        control.setFrame(frame);
        self.view.addSubview(control);
    }

    fn button(&mut self, title: &str, run: impl Fn() + 'static) {
        // SAFETY: It gets its target when it is put in place.
        let b = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(title), None, None, self.mtm()) };
        b.setBezelStyle(NSBezelStyle::Push);
        self.put(&b, rect(PAD - 4.0, self.y, WIDE + 8.0, 28.0), move |_| run());
        self.y += 36.0;
    }

    /// Buttons side by side. One of them can be on.
    fn choice(&mut self, titles: &[&str], on: Option<usize>, run: impl Fn(usize) + 'static) {
        let titles: Vec<_> = titles.iter().map(|t| NSString::from_str(t)).collect();
        let tracking = if on.is_some() { NSSegmentSwitchTracking::SelectOne } else { NSSegmentSwitchTracking::Momentary };
        // SAFETY: It gets its target when it is put in place.
        let s = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &NSArray::from_retained_slice(&titles),
                tracking,
                None,
                None,
                self.mtm(),
            )
        };
        if let Some(on) = on {
            s.setSelectedSegment(on as isize);
        }
        if titles.len() > 3 {
            s.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        }
        for i in 0..titles.len() {
            s.setWidth_forSegment((WIDE - 6.0) / titles.len() as f64, i as isize);
        }
        self.put(&s, rect(PAD - 2.0, self.y, WIDE + 4.0, 26.0), move |c| {
            if let Some(i) = c.downcast_ref::<NSSegmentedControl>().and_then(|s| usize::try_from(s.selectedSegment()).ok()) {
                run(i);
            }
        });
        self.y += 40.0;
    }

    fn swatch(&self, name: &str, colors: Vec<[u8; 3]>, wide: bool, chosen: bool, frame: NSRect, run: impl Fn() + 'static) {
        let this = self.mtm().alloc().set_ivars(SwatchIvars { colors, wide, chosen });
        let s: Retained<Swatch> = unsafe { msg_send![super(this), init] };
        s.setBordered(false);
        s.setTitle(&NSString::from_str(""));
        s.setToolTip(Some(&NSString::from_str(name)));
        s.setAccessibilityLabel(Some(&NSString::from_str(name)));
        self.put(&s, frame, move |_| run());
    }

    fn entry(&mut self, text: &str, run: impl Fn(String) + 'static) -> Retained<NSTextField> {
        let f = NSTextField::textFieldWithString(&NSString::from_str(text), self.mtm());
        f.setUsesSingleLineMode(true);
        if let Some(cell) = f.cell() {
            cell.setSendsActionOnEndEditing(true);
        }
        self.put(&f, rect(PAD, self.y, WIDE, 24.0), move |c| run(c.stringValue().to_string()));
        self.y += 36.0;
        f
    }
}

/// What the panel can ask for beyond changes to the design.
pub struct Asks {
    pub replace_picture: Rc<dyn Fn()>,
}

impl Options {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(OptionsIvars { runs: RefCell::default() });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    /// Show the options that apply now.
    pub fn show(&self, desk: &Rc<Desk>, asks: &Asks) {
        for v in self.subviews().iter() {
            v.removeFromSuperview();
        }
        self.ivars().runs.borrow_mut().clear();
        let mut b = Builder { view: self, y: 18.0 };
        match desk.item() {
            Some(item) => show_item(&mut b, desk, &item, asks),
            None => show_design(&mut b, desk),
        }
    }
}

fn show_design(b: &mut Builder, desk: &Rc<Desk>) {
    let design = desk.design.borrow();
    b.title("Whole Design");
    b.section("Name");
    let d = desk.clone();
    b.entry(&design.title, move |t| {
        let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
        if !t.is_empty() {
            d.edit(|d| d.title = t);
        }
    });
    b.section("Colors");
    for (i, p) in PALETTES.iter().enumerate() {
        let d = desk.clone();
        let frame = rect(PAD - 3.0, b.y, WIDE + 6.0, 34.0);
        b.swatch(p.name, p.colors.to_vec(), true, i == design.palette, frame, move || d.edit(|d| d.palette = i));
        b.y += 37.0;
    }
    b.y += 8.0;
    b.section("Fonts");
    for (i, f) in FONTS.iter().enumerate() {
        let d = desk.clone();
        // SAFETY: It gets its target when it is put in place.
        let button = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(f.name), None, None, b.mtm()) };
        button.setBezelStyle(NSBezelStyle::Push);
        button.setFont(NSFont::fontWithName_size(&NSString::from_str(f.heading), 14.0).as_deref());
        button.setToolTip(Some(&NSString::from_str(f.about)));
        if i == design.fonts {
            button.setBezelColor(Some(&NSColor::controlAccentColor()));
        }
        b.put(&button, rect(PAD - 4.0, b.y, WIDE + 8.0, 30.0), move |_| d.edit(|d| d.fonts = i));
        b.y += 34.0;
    }
}

fn show_item(b: &mut Builder, desk: &Rc<Desk>, item: &Item, asks: &Asks) {
    let edit = |change: fn(&mut Part, usize)| {
        let d = desk.clone();
        move |i: usize| d.edit_item(|item| change(&mut item.part, i))
    };
    match &item.part {
        Part::Text { size, heading, align, .. } => {
            b.title("Text");
            b.section("Size");
            let d = desk.clone();
            let shown = format!("{} pt", size.round());
            b.choice(&["A−", &shown, "A+"], None, move |i| {
                d.edit_item(|item| {
                    if let Part::Text { size, .. } = &mut item.part {
                        // Larger ones in larger steps.
                        let step = if *size >= 24.0 { 2.0 } else { 1.0 };
                        *size = (*size + (i as f64 - 1.0) * step).clamp(6.0, 300.0);
                    }
                });
            });
            b.section("Style");
            b.choice(&["Heading", "Body"], Some(usize::from(!heading)), edit(|p, i| {
                if let Part::Text { heading, .. } = p {
                    *heading = i == 0;
                }
            }));
            b.section("Alignment");
            b.choice(&["Left", "Center", "Right"], Some(*align as usize), edit(|p, i| {
                if let Part::Text { align, .. } = p {
                    *align = TextAlign::ALL[i];
                }
            }));
        }
        Part::Picture { .. } => {
            b.title("Picture");
            let ask = asks.replace_picture.clone();
            b.button("Replace…", move || ask());
            b.hint("Or drop a picture on it.");
            b.y += 8.0;
        }
        Part::Shape { round, .. } => {
            b.title("Shape");
            b.section("Form");
            b.choice(&["Rectangle", "Oval"], Some(usize::from(*round)), edit(|p, i| {
                if let Part::Shape { round, .. } = p {
                    *round = i == 1;
                }
            }));
        }
        Part::Button { action, .. } => {
            b.title("Button");
            show_action(b, desk, action);
        }
    }
    let mut tone_of = item.clone();
    if let Some(tone) = tone_of.tone_mut().map(|t| *t) {
        b.section("Color");
        let design = desk.design.borrow();
        for (i, t) in Tone::ALL.into_iter().enumerate() {
            let d = desk.clone();
            let frame = rect(PAD - 3.0 + i as f64 * 40.0, b.y, 34.0, 34.0);
            let name = ["Dark", "Main", "Accent", "Light", "White"][i];
            b.swatch(name, vec![color_of(&design, t)], false, t == tone, frame, move || {
                d.edit_item(|item| {
                    if let Some(tone) = item.tone_mut() {
                        *tone = t;
                    }
                });
            });
        }
        b.y += 46.0;
    }
    b.section("Arrange");
    let d = desk.clone();
    b.choice(&["Back", "Backward", "Forward", "Front"], None, move |i| d.arrange(i >= 2, i == 0 || i == 3));
    let d = desk.clone();
    b.button("Delete", move || d.delete());
}

fn color_of(design: &Design, tone: Tone) -> [u8; 3] {
    design.color(tone)
}

/// Where a button leads.
fn show_action(b: &mut Builder, desk: &Rc<Desk>, action: &ControlAction) {
    b.section("Click");
    let popup = NSPopUpButton::initWithFrame_pullsDown(b.mtm().alloc(), NSRect::ZERO, false);
    for title in ["Do Nothing", "Go to Page", "Open Website or Email"] {
        popup.addItemWithTitle(&NSString::from_str(title));
    }
    let (chosen, target) = match action {
        ControlAction::Page(p) => (1, (p.0 + 1).to_string()),
        ControlAction::Web(address) => (2, address.clone()),
        _ => (0, String::new()),
    };
    popup.selectItemAtIndex(chosen);
    let place = rect(PAD - 3.0, b.y, WIDE + 6.0, 26.0);
    b.y += 34.0;
    let pages = desk.design.borrow().pages.len() as u32;
    let hint = {
        let y = b.y;
        b.y += 30.0;
        let hint = b.hint("");
        hint.setTextColor(Some(&NSColor::systemRedColor()));
        b.y = y;
        hint
    };
    let (d, p, h) = (desk.clone(), popup.clone(), hint.clone());
    let field = b.entry(&target, move |typed| {
        let chosen = p.indexOfSelectedItem();
        match action_of(chosen, &typed, pages) {
            Some(to) => d.edit_item(|item| {
                if let Part::Button { action, .. } = &mut item.part {
                    *action = to;
                }
            }),
            None if typed.trim().is_empty() => {}
            None => h.setStringValue(&NSString::from_str(&if chosen == 1 {
                format!("There are pages 1 to {pages}.")
            } else {
                "Type an address like example.com".into()
            })),
        }
    });
    let example = move |field: &NSTextField, chosen: isize| {
        field.setHidden(chosen == 0);
        let text = if chosen == 1 { format!("1 to {pages}") } else { "example.com".into() };
        field.setPlaceholderString(Some(&NSString::from_str(&text)));
    };
    example(&field, chosen);
    b.y += 14.0;
    let d = desk.clone();
    b.put(&popup, place, move |c| {
        let Some(chosen) = c.downcast_ref::<NSPopUpButton>().map(|p| p.indexOfSelectedItem()) else { return };
        example(&field, chosen);
        hint.setStringValue(&NSString::from_str(""));
        if chosen == 0 {
            d.edit_item(|item| {
                if let Part::Button { action, .. } = &mut item.part {
                    *action = ControlAction::None;
                }
            });
            return;
        }
        field.setStringValue(&NSString::from_str(""));
        if let Some(w) = field.window() {
            w.makeFirstResponder(Some(&field));
        }
    });
}

