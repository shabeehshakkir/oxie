//! The right side of the designer: options of what is selected, or of the whole design.

use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSBezelStyle, NSBezierPath, NSButton, NSColor, NSColorSpace, NSColorWell, NSControl, NSFont, NSFontManager, NSPopUpButton, NSSegmentSwitchTracking, NSCellImagePosition, NSSlider, NSTextAlignment,
    NSSegmentedControl, NSTextField, NSView,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSLocale, NSRect, NSSize, NSString};
use oxie_core::ControlAction;
use oxie_core::control::web_address;
use oxie_core::design::{Design, FONTS, Item, LARGEST_ZOOM, PALETTES, Part, TextAlign, Tone};
use oxie_core::design_check::check;
use oxie_core::design_table::Table;

use crate::design_canvas::Desk;
use crate::design_draw::{rect, rgb};
use crate::design_store;
use crate::field_options::action_of;
use crate::glass::sf_symbol_sized;

pub const WIDTH: f64 = 252.0;
const PAD: f64 = 16.0;
const WIDE: f64 = WIDTH - PAD * 2.0;
/// Tight, normal and loose.
const SPACINGS: [f64; 3] = [0.88, 1.0, 1.25];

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

    fn check(&mut self, title: &str, on: bool, run: impl Fn(bool) + 'static) {
        // SAFETY: It gets its target when it is put in place.
        let c = unsafe {
            NSButton::checkboxWithTitle_target_action(&NSString::from_str(title), None, None, self.mtm())
        };
        c.setState(isize::from(on));
        self.put(&c, rect(PAD, self.y, WIDE, 20.0), move |c| {
            run(c.downcast_ref::<NSButton>().is_some_and(|b| b.state() == 1));
        });
        self.y += 26.0;
    }

    /// `run` is called all the while it is moved.
    fn slider(&mut self, title: &str, range: [f64; 2], value: f64, run: impl Fn(f64) + 'static) {
        let label = self.label(title, 12.0, 0.0, &NSColor::secondaryLabelColor());
        label.setFrame(rect(PAD - 2.0, self.y + 3.0, 70.0, 16.0));
        // SAFETY: It gets its target when it is put in place.
        let s = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(value, range[0], range[1], None, None, self.mtm())
        };
        s.setContinuous(true);
        s.setAccessibilityLabel(Some(&NSString::from_str(title)));
        self.put(&s, rect(PAD + 66.0, self.y, WIDE - 64.0, 22.0), move |c| run(c.doubleValue()));
        self.y += 30.0;
    }

    /// Two small fields beside each other. An empty name leaves its place empty.
    fn numbers(&mut self, fields: [(&str, f64, bool); 2], run: impl Fn(usize, f64) + 'static) {
        let run = Rc::new(run);
        for (i, (name, value, enabled)) in fields.into_iter().enumerate() {
            let x = PAD + i as f64 * (WIDE * 0.5 + 4.0);
            let label = self.label(name, 12.0, 0.0, &NSColor::secondaryLabelColor());
            label.setFrame(rect(x - 2.0, self.y + 4.0, 16.0, 16.0));
            let shown = format!("{}", (value * 100.0).round() / 100.0);
            let f = NSTextField::textFieldWithString(&NSString::from_str(&shown), self.mtm());
            f.setUsesSingleLineMode(true);
            f.setEnabled(enabled);
            f.setAccessibilityLabel(Some(&NSString::from_str(name)));
            if let Some(cell) = f.cell() {
                cell.setSendsActionOnEndEditing(true);
            }
            let run = run.clone();
            self.put(&f, rect(x + 16.0, self.y, WIDE * 0.5 - 20.0, 24.0), move |c| {
                let typed = c.stringValue().to_string().replace(',', ".");
                match typed.trim().parse::<f64>() {
                    // Leaving the field without typing changes nothing.
                    Ok(_) if typed == shown => {}
                    Ok(n) if n.is_finite() && n.abs() < 5000.0 => run(i, n),
                    _ => c.setStringValue(&NSString::from_str(&shown)),
                }
            });
        }
        self.y += 30.0;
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
        match (desk.item(), desk.chosen()) {
            (Some(item), _) => show_item(&mut b, desk, &item, asks),
            (None, chosen) if !chosen.is_empty() => show_many(&mut b, desk, &chosen),
            _ => show_design(&mut b, desk),
        }
        let tall = b.y + 12.0;
        let room = self.enclosingScrollView().map_or(0.0, |s| s.contentSize().height);
        self.setFrameSize(NSSize::new(WIDTH, tall.max(room)));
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
        b.swatch(p.name, p.colors.to_vec(), true, i == design.palette, tile(b.y, i), move || d.edit(|d| d.palette = i));
        b.y += (i % 2) as f64 * 36.0;
    }
    show_own_colors(b, desk, &design);
    b.y += 12.0;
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
        // Two in a row.
        let half = (WIDE + 8.0) * 0.5;
        let place = rect(PAD - 4.0 + (i % 2) as f64 * (half + 2.0), b.y, half - 2.0, 30.0);
        b.put(&button, place, move |_| d.edit(|d| d.fonts = i));
        if i % 2 == 1 {
            b.y += 34.0;
        }
    }
    show_own_fonts(b, desk, &design);
    if design.folds.is_empty() {
        b.y += 12.0;
        show_pages(b, desk, &design);
    }
    b.y += 12.0;
    show_check(b, desk, &design);
}

/// What to look at before the design goes out.
fn show_check(b: &mut Builder, desk: &Rc<Desk>, design: &Design) {
    b.section("Before You Export");
    let found = check(design, |file| desk.pictures.pixels(file));
    if found.is_empty() {
        b.hint("Nothing to look at. It is ready.");
        return;
    }
    for finding in found {
        let title = NSString::from_str(&finding.problem.title(finding.places.len()));
        // SAFETY: It gets its target when it is put in place.
        let row = unsafe { NSButton::buttonWithTitle_target_action(&title, None, None, b.mtm()) };
        row.setBordered(false);
        row.setAlignment(NSTextAlignment::Left);
        row.setImage(sf_symbol_sized("exclamationmark.circle", "Look at this", 12.0, 0.0).as_deref());
        row.setImagePosition(NSCellImagePosition::ImageLeading);
        row.setContentTintColor(Some(&NSColor::systemOrangeColor()));
        row.setToolTip(Some(&NSString::from_str(finding.problem.advice())));
        let d = desk.clone();
        // The first one. Once it is put right, this leads to the next.
        b.put(&row, rect(PAD - 2.0, b.y, WIDE + 6.0, 22.0), move |_| d.go_to(finding.places[0]));
        b.y += 25.0;
    }
}

fn show_table(b: &mut Builder, desk: &Rc<Desk>, table: &Table) {
    b.section("Text Size");
    let d = desk.clone();
    b.choice(&["A−", &format!("{} pt", table.size.round()), "A+"], None, move |i| {
        d.edit_table(|t| t.size = (t.size + i as f64 - 1.0).clamp(5.0, 60.0));
    });
    let d = desk.clone();
    b.check("Header Row", table.header, move |on| d.edit_table(|t| t.header = on));
    let d = desk.clone();
    b.check("Striped Rows", table.stripes, move |on| d.edit_table(|t| t.stripes = on));
    b.y += 8.0;
    // Without a cell it is about the end of the table.
    let cell = desk.cell();
    let (row, column) = cell.unwrap_or((table.rows.len() - 1, table.columns() - 1));
    b.section(&if cell.is_some() { format!("Row {}", row + 1) } else { "Last Row".into() });
    let d = desk.clone();
    b.choice(&["Add Below", "Delete"], None, move |i| {
        d.edit_table(|t| if i == 0 { t.add_row(row) } else { t.remove_row(row) });
        if i == 0 && cell.is_some() {
            d.use_cell(Some((row + 1, column)));
        }
    });
    b.section(&if cell.is_some() { format!("Column {}", column + 1) } else { "Last Column".into() });
    let d = desk.clone();
    b.choice(&["Add After", "Delete"], None, move |i| {
        d.edit_table(|t| if i == 0 { t.add_column(column) } else { t.remove_column(column) });
        if i == 0 && cell.is_some() {
            d.use_cell(Some((row, column + 1)));
        }
    });
    if cell.is_some() {
        b.y -= 6.0;
        let d = desk.clone();
        b.choice(&["Left", "Center", "Right"], Some(table.aligns[column] as usize), move |i| {
            d.edit_table(|t| t.aligns[column] = TextAlign::ALL[i]);
        });
    } else {
        b.hint("Double-click a cell to type in it.");
        b.y += 6.0;
    }
}

/// Options of several items.
fn show_many(b: &mut Builder, desk: &Rc<Desk>, chosen: &[usize]) {
    b.title(&format!("{} Items", chosen.len()));
    let page = desk.page.get();
    for (title, names, down) in
        [("Align Across", ["Left", "Center", "Right"], false), ("Align Down", ["Top", "Middle", "Bottom"], true)]
    {
        b.section(title);
        let (d, all) = (desk.clone(), chosen.to_vec());
        b.choice(&names, None, move |i| d.edit(|d| d.align(page, &all, down, i as f64 * 0.5)));
    }
    if chosen.len() > 2 {
        b.section("Same Gaps");
        let (d, all) = (desk.clone(), chosen.to_vec());
        b.choice(&["Across", "Down"], None, move |i| d.edit(|d| d.space_out(page, &all, i == 1)));
    }
    show_order(b, desk);
    let group = {
        let d = desk.design.borrow();
        d.group_of(page, chosen[0]) == chosen
    };
    let d = desk.clone();
    b.button(if group { "Ungroup" } else { "Group" }, move || d.group(!group));
    let d = desk.clone();
    b.button("Delete", move || d.delete());
}

fn show_order(b: &mut Builder, desk: &Rc<Desk>) {
    b.section("Arrange");
    let d = desk.clone();
    b.choice(&["Back", "Backward", "Forward", "Front"], None, move |i| d.arrange(i >= 2, i == 0 || i == 3));
}

/// Sliders of a picture or shape. Each is one step to undo.
fn show_look(b: &mut Builder, desk: &Rc<Desk>, item: &Item) {
    let page = desk.page.get();
    let Some(at) = desk.selected() else { return };
    b.section("Look");
    let mut slider = |n: usize, title: &str, range: [f64; 2], value: f64, set: fn(&mut Item, f64)| {
        let d = desk.clone();
        b.slider(title, range, value, move |v| d.edit_along(n, |d| set(&mut d.pages[page].items[at], v)));
    };
    if let Part::Picture { file: Some(_), zoom, .. } = item.part {
        slider(10, "Zoom", [1.0, LARGEST_ZOOM], zoom, |i, v| {
            if let Part::Picture { zoom, .. } = &mut i.part {
                *zoom = v;
            }
        });
    }
    if !matches!(item.part, Part::Shape { round: true, .. }) {
        let most = item.w.min(item.h) * 0.5;
        slider(11, "Corners", [0.0, most], item.corner.min(most), |i, v| i.corner = v);
    }
    slider(12, "Opacity", [0.05, 1.0], item.opacity, |i, v| i.opacity = v);
    b.y += 10.0;
}

/// Exactly where it is, in millimetres or inches.
fn show_place(b: &mut Builder, desk: &Rc<Desk>, item: &Item) {
    let inches = !NSLocale::currentLocale().usesMetricSystem();
    let unit = if inches { 72.0 } else { 72.0 / 25.4 };
    b.section(if inches { "Place (inches)" } else { "Place (mm)" });
    let free = !item.locked;
    let d = desk.clone();
    b.numbers([("X", item.x / unit, free), ("Y", item.y / unit, free)], move |i, n| {
        d.edit_item(|item| *(if i == 0 { &mut item.x } else { &mut item.y }) = n * unit);
    });
    let d = desk.clone();
    let height = free && !item.has_own_height();
    b.numbers([("W", item.w / unit, free), ("H", item.h / unit, height)], move |i, n| {
        if n > 0.0 {
            d.edit_item(|item| *(if i == 0 { &mut item.w } else { &mut item.h }) = (n * unit).max(0.5));
        }
    });
    b.y += 6.0;
    let d = desk.clone();
    b.check("Lock", item.locked, move |on| d.edit_item(|i| i.locked = on));
    let can_repeat = desk.design.borrow().folds.is_empty() && !matches!(item.part, Part::Contents { .. });
    if can_repeat {
        let d = desk.clone();
        b.check("Also on Later Pages", item.repeat, move |on| d.edit_item(|i| i.repeat = on));
    }
    b.y += 8.0;
}

/// The place of a palette, two in a row.
fn tile(y: f64, i: usize) -> NSRect {
    let half = (WIDE + 6.0) * 0.5;
    rect(PAD - 3.0 + (i % 2) as f64 * half, y, half - 2.0, 34.0)
}

/// The user's colors. They can be changed once they are chosen.
fn show_own_colors(b: &mut Builder, desk: &Rc<Desk>, design: &Design) {
    let chosen = design.palette >= PALETTES.len();
    if !chosen {
        let d = desk.clone();
        // In the place that the others leave empty.
        // SAFETY: It gets its target when it is put in place.
        let own = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str("My Colors"), None, None, b.mtm()) };
        own.setBezelStyle(NSBezelStyle::Push);
        let place = tile(b.y, PALETTES.len());
        b.y += 36.0;
        b.put(&own, rect(place.origin.x, place.origin.y + 2.0, place.size.width, 30.0), move |_| {
            // Those of the brand, or else what the design has now.
            let colors = design_store::brand().colors;
            d.edit(|d| {
                let now = [Tone::Dark, Tone::Main, Tone::Accent, Tone::Light].map(|t| d.color(t));
                d.own.colors = Some(colors.unwrap_or(now));
                d.palette = PALETTES.len();
            });
        });
        return;
    }
    b.y += 38.0;
    let colors = [Tone::Dark, Tone::Main, Tone::Accent, Tone::Light].map(|t| design.color(t));
    for (i, color) in colors.into_iter().enumerate() {
        let quarter = (WIDE + 6.0) / 4.0;
        let well = NSColorWell::initWithFrame(b.mtm().alloc(), NSRect::ZERO);
        well.setColor(&rgb(color));
        let name = ["Dark: headings and text", "Main", "Accent: buttons", "Light: backgrounds"][i];
        well.setToolTip(Some(&NSString::from_str(name)));
        well.setAccessibilityLabel(Some(&NSString::from_str(name)));
        let d = desk.clone();
        b.put(&well, rect(PAD - 3.0 + i as f64 * quarter, b.y, quarter - 4.0, 30.0), move |c| {
            let Some(color) = c.downcast_ref::<NSColorWell>().and_then(|w| bytes_of(&w.color())) else { return };
            d.edit_along(i, |d| {
                if let Some(own) = &mut d.own.colors {
                    own[i] = color;
                }
            });
        });
    }
    b.y += 34.0;
    b.hint("Kept for your other designs");
}

fn bytes_of(color: &NSColor) -> Option<[u8; 3]> {
    let c = color.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
    let byte = |part: f64| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some([byte(c.redComponent()), byte(c.greenComponent()), byte(c.blueComponent())])
}

/// Fonts of the Mac that the user chose.
fn show_own_fonts(b: &mut Builder, desk: &Rc<Desk>, design: &Design) {
    let chosen = design.own.fonts.clone().filter(|_| design.fonts >= FONTS.len());
    let Some(own) = chosen else {
        let d = desk.clone();
        b.button("My Fonts", move || {
            let fonts = design_store::brand().fonts;
            d.edit(|d| {
                d.own.fonts = Some(fonts.unwrap_or_else(|| ["Georgia".into(), "Helvetica Neue".into()]));
                d.fonts = FONTS.len();
            });
        });
        return;
    };
    let families = NSFontManager::sharedFontManager(b.mtm()).availableFontFamilies();
    for (i, name) in own.iter().enumerate() {
        let popup = NSPopUpButton::initWithFrame_pullsDown(b.mtm().alloc(), NSRect::ZERO, false);
        popup.addItemsWithTitles(&families);
        // A design from another Mac may use one that is not here.
        if popup.indexOfItemWithTitle(&NSString::from_str(name)) < 0 {
            popup.addItemWithTitle(&NSString::from_str(name));
        }
        popup.selectItemWithTitle(&NSString::from_str(name));
        let label = b.label(["Headings", "Text"][i], 12.0, 0.0, &NSColor::secondaryLabelColor());
        label.setFrame(rect(PAD - 2.0, b.y + 5.0, 62.0, 16.0));
        let d = desk.clone();
        b.put(&popup, rect(PAD + 58.0, b.y, WIDE - 55.0, 26.0), move |c| {
            let title = c.downcast_ref::<NSPopUpButton>().and_then(|p| p.titleOfSelectedItem());
            if let Some(title) = title {
                d.edit(|d| {
                    if let Some(own) = &mut d.own.fonts {
                        own[i] = title.to_string();
                    }
                });
            }
        });
        b.y += 32.0;
    }
}

fn show_pages(b: &mut Builder, desk: &Rc<Desk>, design: &Design) {
    b.section("Pages");
    let d = desk.clone();
    b.check("Page Numbers", design.numbers, move |on| d.edit(|d| d.numbers = on));
    if design.numbers {
        let d = desk.clone();
        b.check("On the First Page Too", design.number_first, move |on| d.edit(|d| d.number_first = on));
    }
    if !design.has_contents() {
        b.y += 4.0;
        let d = desk.clone();
        b.button("Add Contents Page", move || {
            d.put(None);
            d.page.set(1);
            d.edit(|d| {
                d.add_contents();
            });
        });
    }
}

fn show_item(b: &mut Builder, desk: &Rc<Desk>, item: &Item, asks: &Asks) {
    let edit = |change: fn(&mut Part, usize)| {
        let d = desk.clone();
        move |i: usize| d.edit_item(|item| change(&mut item.part, i))
    };
    let look = |change: fn(&mut Part, usize)| {
        let d = desk.clone();
        move |i: usize| d.edit_look(|item| change(&mut item.part, i))
    };
    match &item.part {
        Part::Text { size, heading, align, list, spacing, .. } => {
            b.title("Text");
            let same = desk.selected().map_or(0, |i| desk.design.borrow().alike(desk.page.get(), i).len());
            if same > 1 {
                let d = desk.clone();
                b.check(&format!("Change All {same} Like This"), desk.alike.get(), move |on| d.alike.set(on));
                b.y += 6.0;
            }
            b.section("Size");
            let d = desk.clone();
            let shown = format!("{} pt", size.round());
            b.choice(&["A−", &shown, "A+"], None, move |i| {
                d.edit_look(|item| {
                    if let Part::Text { size, .. } = &mut item.part {
                        // Larger ones in larger steps.
                        let step = if *size >= 24.0 { 2.0 } else { 1.0 };
                        *size = (*size + (i as f64 - 1.0) * step).clamp(6.0, 300.0);
                    }
                });
            });
            b.section("Style");
            b.choice(&["Heading", "Body"], Some(usize::from(!heading)), look(|p, i| {
                if let Part::Text { heading, .. } = p {
                    *heading = i == 0;
                }
            }));
            if !list {
                b.section("Alignment");
                b.choice(&["Left", "Center", "Right"], Some(*align as usize), look(|p, i| {
                    if let Part::Text { align, .. } = p {
                        *align = TextAlign::ALL[i];
                    }
                }));
            }
            b.section("Line Spacing");
            let nearest = SPACINGS.iter().position(|s| (s - spacing).abs() < 0.05).unwrap_or(1);
            b.choice(&["Tight", "Normal", "Loose"], Some(nearest), look(|p, i| {
                if let Part::Text { spacing, .. } = p {
                    *spacing = SPACINGS[i];
                }
            }));
            let d = desk.clone();
            b.check("Bulleted List", *list, move |on| d.edit_look(|item| {
                if let Part::Text { list, .. } = &mut item.part {
                    *list = on;
                }
            }));
            b.y += 8.0;
        }
        Part::Contents { size, .. } => {
            b.title("Contents");
            b.section("Size");
            let d = desk.clone();
            b.choice(&["A−", &format!("{} pt", size.round()), "A+"], None, move |i| {
                d.edit_item(|item| {
                    if let Part::Contents { size, .. } = &mut item.part {
                        *size = (*size + i as f64 - 1.0).clamp(6.0, 40.0);
                    }
                });
            });
        }
        Part::Picture { file, .. } => {
            b.title("Picture");
            let ask = asks.replace_picture.clone();
            b.button("Replace…", move || ask());
            b.hint(if file.is_some() { "Double-click to move it in its frame." } else { "Or drop a picture on it." });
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
        Part::Table(table) => {
            b.title("Table");
            show_table(b, desk, table);
        }
        Part::Code { address } => {
            b.title("QR Code");
            b.section("Leads to");
            let y = b.y;
            b.y += 30.0;
            let hint = b.hint("");
            hint.setTextColor(Some(&NSColor::systemRedColor()));
            b.y = y;
            let d = desk.clone();
            let field = b.entry(address, move |typed| match web_address(&typed) {
                Some(to) => d.edit_item(|i| i.part = Part::Code { address: to }),
                None if typed.trim().is_empty() => {}
                None => hint.setStringValue(&NSString::from_str("Type an address like example.com")),
            });
            field.setPlaceholderString(Some(&NSString::from_str("example.com")));
            b.y += 14.0;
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
                d.edit_look(|item| {
                    if let Some(tone) = item.tone_mut() {
                        *tone = t;
                    }
                });
            });
        }
        b.y += 46.0;
    }
    if matches!(item.part, Part::Picture { .. } | Part::Shape { .. }) {
        show_look(b, desk, item);
    }
    show_place(b, desk, item);
    show_order(b, desk);
    if !item.locked {
        let d = desk.clone();
        b.button("Delete", move || d.delete());
    }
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

